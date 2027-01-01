//! A room: one yrs document, its local cache and the background task that keeps it in step
//! with the server.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use cocat_core::model;
use cocat_core::role::Role;
use cocat_core::store::{FileRoomStore, StoreError};
use thiserror::Error;
use tokio::sync::{Notify, broadcast};
use url::Url;
use yrs::types::DeepObservable;
use yrs::updates::decoder::Decode;
use yrs::{
    Doc, Origin, ReadTxn, StateVector, Transact, TransactionMut, UndoManager, Update, WriteTxn,
};

use crate::access::Access;
use crate::changes::{self, Change, Observation, Root};
use crate::login::Credentials;

/// The origin of a transaction that applies what the server sent.
pub(crate) const REMOTE_ORIGIN: &str = "cocat-client:remote";
/// The origin of a transaction a caller opened through [`Room::write`].
pub(crate) const LOCAL_ORIGIN: &str = "cocat-client:local";
/// The origin of the transaction that replays the cache when a room opens.
pub(crate) const REPLAY_ORIGIN: &str = "cocat-client:replay";

/// How many change batches a slow listener may fall behind before it starts missing them.
const CHANGES: usize = 1024;

/// Where the room stands with the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// No session is running: the room works from its cache.
    Offline,
    /// A session is being opened, or was lost and is being retried.
    Connecting,
    /// The room has exchanged its state with the server at least once this session.
    Synced,
    /// The server refused the session; the room will not retry until it is given a new cookie.
    Unauthorized,
    /// The session is fine but the account is no longer in this project; the room will not
    /// retry.
    NoAccess,
    /// A local change is larger than the server takes in one message; the room will not
    /// retry, since it would only send the same change again.
    TooLarge,
    /// A local change would take the project past its storage limit on the server; the room
    /// will not retry, for the same reason.
    StorageFull,
}

#[derive(Debug, Error)]
pub enum RoomError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("the cache holds a record that is not a document update")]
    Cache,
    #[error("the cache of the first layout could not be removed: {0}")]
    Discard(#[source] std::io::Error),
    #[error(transparent)]
    Url(#[from] url::ParseError),
    #[error("a room url must be http, https, ws or wss")]
    Scheme,
    #[error("the sync thread could not start: {0}")]
    Runtime(#[source] std::io::Error),
    #[error("the document refused an observer")]
    Observer,
    #[error("the server refused the session")]
    Unauthorized,
    #[error("this account is no longer in the project")]
    NoAccess,
    #[error(
        "a change of {:.1} MB is larger than the {:.0} MB the server takes at once, so this \
         project no longer syncs. Make big imports in smaller parts; the change stays in the \
         local copy until then",
        megabytes(*.bytes),
        megabytes(*.limit)
    )]
    TooLarge { bytes: usize, limit: usize },
    #[error(
        "the project reached its storage limit on the server, so it no longer syncs. The \
         changes stay in the local copy; ask the server's administrator for more room, then \
         open the project again"
    )]
    StorageFull,
    #[error("the room did not reach {0:?} in time")]
    TimedOut(Status),
    #[error("the room is not connected")]
    Offline,
    #[error("the server did not acknowledge the room's changes in time")]
    Unacknowledged,
    #[error("this project is read-only: it is a past version")]
    Past,
    #[error("this project is read-only for you ({})", .0.as_str())]
    ReadOnly(Role),
    #[error("the other project's state could not be applied")]
    Merge,
}

/// A room: the document, the cache and the session to the server.
pub struct Room {
    inner: Arc<Inner>,
    session: Mutex<Option<Session>>,
    /// The server url and cookie of the last connect, for the calls beside the socket.
    server: Mutex<Option<(String, String)>>,
    /// The last answer of each search of the public catalogues, and when it was read.
    public_answers: Mutex<HashMap<(&'static str, String), PublicAnswer>>,
    /// The public catalogues' names and attribute keys as the server last listed them, and when.
    public_names: Mutex<Option<(Instant, PublicListing)>>,
}

/// An answer of the public catalogues, and when it was read.
type PublicAnswer = (Instant, crate::PublicSearch);

/// What a search of the public catalogues can name, as the server listed them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PublicListing {
    /// Each catalogue's (id, name).
    pub names: Vec<(String, String)>,
    /// Every attribute key their events carry, sorted; `None` unless the server sent each
    /// catalogue's (an older server sends none).
    pub attributes: Option<Vec<String>>,
    /// The values of their text attributes, each once, for the completions: those of the
    /// catalogues the server sent them for.
    pub attribute_values: std::collections::BTreeMap<String, Vec<String>>,
}

impl PublicListing {
    fn of(listed: Vec<crate::PublicCatalogue>) -> Self {
        let attributes = listed
            .iter()
            .map(|catalogue| catalogue.attributes.clone())
            .collect::<Option<Vec<_>>>()
            .map(|keys| {
                let keys: std::collections::BTreeSet<String> = keys.into_iter().flatten().collect();
                keys.into_iter().collect()
            });
        let attribute_values = cocat_core::query::search_box::merged_values(
            listed
                .iter()
                .filter_map(|catalogue| catalogue.attribute_values.as_ref()),
        );
        let names = listed.into_iter().map(|c| (c.id, c.name)).collect();
        Self {
            names,
            attributes,
            attribute_values,
        }
    }
}

/// How long an answer of the public catalogues is shown before the server is asked again.
/// A smart catalogue is read after every edit of its project, which never changes this
/// answer; the public catalogues themselves change a few times a day.
pub const PUBLIC_FRESH: Duration = Duration::from_secs(60);

/// How long the public catalogues' names are waited for to print a saved search: a server
/// that does not answer leaves the search printed by id, not frozen.
const PUBLIC_NAMES_WAIT: Duration = Duration::from_secs(5);

/// How long they are waited for to read a search of them, check it or complete it: a server
/// counting its public catalogues after a start takes seconds to list them.
const PUBLIC_LIST_WAIT: Duration = Duration::from_secs(60);

/// What the sync task and the document observers share.
pub(crate) struct Inner {
    /// Replaced, never edited back, when a read-only room drops changes the server lacks.
    doc: Mutex<Doc>,
    pub(crate) access: Access,
    pub(crate) room_id: String,
    /// `None` for a past version, which is never written or connected.
    pub(crate) cache: Option<Arc<Mutex<FileRoomStore>>>,
    pub(crate) outbox: Arc<Outbox>,
    /// Whether a session socket is open; only then can a local update be sent at once.
    pub(crate) online: Arc<AtomicBool>,
    pub(crate) changes: broadcast::Sender<Vec<Change>>,
    pub(crate) pending: Arc<Mutex<Vec<Observation>>>,
    pub(crate) subscribers: Subscribers,
    /// While a batch is open, local updates are collected here instead of queued at once.
    pub(crate) batching: Arc<AtomicBool>,
    pub(crate) batched: Arc<Mutex<Vec<Vec<u8>>>>,
    /// What takes a batch's edits back. It watches the batch as it happens: a deleted value
    /// is gone once its transaction ends, unless an undo manager kept it. Made with the
    /// document, before another thread can hold it: making one registers observers, which
    /// yrs 0.28 does without waiting for the document, and unwraps. One for all the batches,
    /// recording only while `batching` is set: see [`retire`] for what dropping one takes.
    undo: Mutex<Option<UndoManager>>,
    pub(crate) status: StatusCell,
    pub(crate) ack: AckCell,
    /// Read when a session starts; tests shorten it.
    pub(crate) heartbeat: Mutex<crate::sync::Heartbeat>,
}

/// Every listener of a room's changes, called on the thread that applied them.
pub(crate) type Subscribers = Arc<Mutex<Vec<Arc<dyn Fn(Vec<Change>) + Send + Sync>>>>;

/// Something the session has to send, in the order the document produced it.
pub(crate) enum Outgoing {
    /// A local transaction's update.
    Update(Vec<u8>),
    /// Asks the session for a state vector once everything before it is sent: the server's
    /// answer then proves it applied those updates.
    Ack,
}

/// The local updates waiting to be sent, from whatever thread made them.
pub(crate) struct Outbox {
    updates: Mutex<Vec<Outgoing>>,
    ready: Notify,
}

impl Outbox {
    fn new() -> Outbox {
        Outbox {
            updates: Mutex::new(Vec::new()),
            ready: Notify::new(),
        }
    }

    pub(crate) fn push(&self, update: Vec<u8>) {
        lock(&self.updates).push(Outgoing::Update(update));
        self.ready.notify_one();
    }

    pub(crate) fn request_ack(&self) {
        lock(&self.updates).push(Outgoing::Ack);
        self.ready.notify_one();
    }

    /// Resolves once an update is waiting, or at once if one already is.
    pub(crate) async fn ready(&self) {
        self.ready.notified().await;
    }

    pub(crate) fn drain(&self) -> Vec<Outgoing> {
        std::mem::take(&mut *lock(&self.updates))
    }
}

/// How many times the server has answered a state vector, and a way to wait for the next one.
pub(crate) struct AckCell {
    generation: Mutex<u64>,
    changed: Condvar,
}

impl AckCell {
    fn new() -> AckCell {
        AckCell {
            generation: Mutex::new(0),
            changed: Condvar::new(),
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        *lock(&self.generation)
    }

    pub(crate) fn acknowledge(&self) {
        *lock(&self.generation) += 1;
        self.changed.notify_all();
    }

    /// Wakes the callers of [`AckCell::wait`] without an answer, to read a session that ended.
    pub(crate) fn wake(&self) {
        let _seen = lock(&self.generation);
        self.changed.notify_all();
    }

    fn wait(
        &self,
        generation: u64,
        timeout: Duration,
        ended: impl Fn() -> Option<RoomError>,
    ) -> Result<(), RoomError> {
        let deadline = Instant::now() + timeout;
        let mut seen = lock(&self.generation);
        while *seen <= generation {
            if let Some(ending) = ended() {
                return Err(ending);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(RoomError::Unacknowledged);
            }
            let (next, _) = self
                .changed
                .wait_timeout(seen, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            seen = next;
        }
        Ok(())
    }
}

/// The status, and a way for a blocking caller to wait for one.
pub(crate) struct StatusCell {
    status: Mutex<Status>,
    /// The size of the change that stopped the room, and the server's limit, once it is
    /// [`Status::TooLarge`].
    oversize: Mutex<(usize, usize)>,
    changed: Condvar,
}

impl StatusCell {
    fn new() -> StatusCell {
        StatusCell {
            status: Mutex::new(Status::Offline),
            oversize: Mutex::new((0, 0)),
            changed: Condvar::new(),
        }
    }

    pub(crate) fn get(&self) -> Status {
        *lock(&self.status)
    }

    pub(crate) fn set(&self, status: Status) {
        *lock(&self.status) = status;
        self.changed.notify_all();
    }

    pub(crate) fn set_too_large(&self, bytes: usize, limit: usize) {
        *lock(&self.oversize) = (bytes, limit);
        self.set(Status::TooLarge);
    }

    /// The error of a status the room will not leave by itself.
    pub(crate) fn ended(&self) -> Option<RoomError> {
        self.ending(self.get())
    }

    fn ending(&self, status: Status) -> Option<RoomError> {
        match status {
            Status::Unauthorized => Some(RoomError::Unauthorized),
            Status::NoAccess => Some(RoomError::NoAccess),
            Status::StorageFull => Some(RoomError::StorageFull),
            Status::TooLarge => {
                let (bytes, limit) = *lock(&self.oversize);
                Some(RoomError::TooLarge { bytes, limit })
            }
            _ => None,
        }
    }

    fn wait(&self, wanted: Status, timeout: Duration) -> Result<(), RoomError> {
        let deadline = Instant::now() + timeout;
        let mut status = lock(&self.status);
        while *status != wanted {
            if let Some(ending) = self.ending(*status) {
                return Err(ending);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(RoomError::TimedOut(wanted));
            }
            let (next, _) = self
                .changed
                .wait_timeout(status, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            status = next;
        }
        Ok(())
    }
}

/// The running sync task, and the runtime it was spawned on; the room owns the runtime so a
/// caller needs no async setup to use a room.
struct Session {
    runtime: tokio::runtime::Runtime,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Room {
    fn drop(&mut self) {
        self.close();
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(undo) = lock(&self.undo).take() {
            retire(undo);
        }
    }
}

impl Room {
    /// Opens the cache of one room. Everything the cache holds is in the document by the time
    /// this returns, and the room works offline until [`Room::connect`], with the role the
    /// last connect learned.
    pub fn open(cache_dir: &Path, room_id: &str) -> Result<Room, RoomError> {
        let (store, doc) = load_cache(cache_dir, room_id)?;
        let access = Access::remembered(store.path());
        let cache = Arc::new(Mutex::new(store));
        let room = Room::new(doc.clone(), room_id, Some(Arc::clone(&cache)), access);
        observe(&doc, &room.inner, cache)?;
        Ok(room)
    }

    /// The room as it was at a past version, from the state the server sends for it: no
    /// cache, no session, and [`Room::connect`] refuses.
    pub fn past(room_id: &str, state: &[u8]) -> Result<Room, RoomError> {
        let doc = replay(vec![Bytes::copy_from_slice(state)])?;
        Ok(Room::new(doc, room_id, None, Access::none()))
    }

    pub fn is_past(&self) -> bool {
        self.inner.cache.is_none()
    }

    /// The role the server gave this account when the room last connected, `None` before
    /// the first connect to a server that says.
    pub fn role(&self) -> Option<Role> {
        self.inner.access.role()
    }

    /// Whether a write would be refused: a past version, or a role that cannot write.
    pub fn is_read_only(&self) -> bool {
        self.read_only().is_some()
    }

    fn read_only(&self) -> Option<RoomError> {
        if self.is_past() {
            return Some(RoomError::Past);
        }
        self.role()
            .filter(|role| !role.can_write())
            .map(RoomError::ReadOnly)
    }

    #[cfg(test)]
    pub(crate) fn inner(&self) -> &Arc<Inner> {
        &self.inner
    }

    fn new(
        doc: Doc,
        room_id: &str,
        cache: Option<Arc<Mutex<FileRoomStore>>>,
        access: Access,
    ) -> Room {
        let (changes, _) = broadcast::channel(CHANGES);
        let batching = Arc::new(AtomicBool::new(false));
        let undo = batch_undo(&doc, Arc::clone(&batching));
        let inner = Arc::new(Inner {
            doc: Mutex::new(doc),
            access,
            room_id: room_id.to_owned(),
            cache,
            outbox: Arc::new(Outbox::new()),
            online: Arc::new(AtomicBool::new(false)),
            changes,
            pending: Arc::new(Mutex::new(Vec::new())),
            subscribers: Arc::new(Mutex::new(Vec::new())),
            batching,
            batched: Arc::new(Mutex::new(Vec::new())),
            undo: Mutex::new(Some(undo)),
            status: StatusCell::new(),
            ack: AckCell::new(),
            heartbeat: Mutex::new(crate::sync::HEARTBEAT),
        });
        Room {
            inner,
            session: Mutex::new(None),
            server: Mutex::new(None),
            public_answers: Mutex::new(HashMap::new()),
            public_names: Mutex::new(None),
        }
    }

    /// The server url and cookie of the last connect or [`Room::use_server`].
    pub fn server(&self) -> Option<(String, String)> {
        lock(&self.server).clone()
    }

    /// The server to ask what is read over HTTP (the public catalogues' search), without
    /// syncing the room: for a project kept on this computer. [`Room::connect`] sets it too.
    /// The public catalogues are asked again at the next search.
    pub fn use_server(&self, url: &str, cookie: &str) {
        self.set_server(Some((url.to_owned(), cookie.to_owned())));
    }

    /// No server any more (signed out): the public catalogues answer as last kept.
    pub fn forget_server(&self) {
        self.set_server(None);
    }

    fn set_server(&self, server: Option<(String, String)>) {
        *lock(&self.server) = server;
        lock(&self.public_answers).clear();
        *lock(&self.public_names) = None;
    }

    /// The public catalogues' (id, name), to print a saved search of them as it was typed:
    /// [`Room::listed_public_names`], waited for 5 s at most; empty when unknown.
    pub async fn public_names(&self) -> Vec<(String, String)> {
        self.public_listing_within(PUBLIC_NAMES_WAIT)
            .await
            .map(|listing| listing.names)
            .unwrap_or_default()
    }

    /// The public catalogues' (id, name): the one list a search of them, its check and its
    /// completions read `catalogue:` with. Asked again once [`PUBLIC_FRESH`] has passed, as
    /// the answers are; when the server cannot answer, the last list kept. None with no
    /// server, or when it never listed them.
    pub async fn listed_public_names(&self) -> Option<Vec<(String, String)>> {
        Some(self.listed_public().await?.names)
    }

    /// The public catalogues' names and their events' attribute keys, as
    /// [`Room::listed_public_names`] asks for them.
    pub async fn listed_public(&self) -> Option<PublicListing> {
        self.public_listing_within(PUBLIC_LIST_WAIT).await
    }

    async fn public_listing_within(&self, wait: Duration) -> Option<PublicListing> {
        let kept = lock(&self.public_names).clone();
        if let Some((read, listing)) = &kept
            && read.elapsed() < PUBLIC_FRESH
        {
            return Some(listing.clone());
        }
        let (url, cookie) = self.server()?;
        let listed = crate::public_catalogues(&url, &cookie);
        match tokio::time::timeout(wait, listed).await {
            Ok(Ok(listed)) => {
                let listing = PublicListing::of(listed);
                *lock(&self.public_names) = Some((Instant::now(), listing.clone()));
                Some(listing)
            }
            Ok(Err(_)) | Err(_) => kept.map(|(_, listing)| listing),
        }
    }

    /// What `query` finds in the public catalogues, as the server last answered: asked again
    /// once [`PUBLIC_FRESH`] has passed, kept beside the room's cache. With no server, the
    /// answer kept the last time; `None` when there is neither.
    pub async fn search_public(
        &self,
        query: crate::PublicQuery<'_>,
    ) -> Option<Result<crate::PublicSearch, crate::LoginError>> {
        let asked = query.parameter();
        if let Some((read, answer)) = lock(&self.public_answers).get(&asked)
            && read.elapsed() < PUBLIC_FRESH
        {
            return Some(Ok(answer.clone()));
        }
        let found = self.ask_public(query).await;
        if let Some(Ok(answer)) = &found {
            lock(&self.public_answers).insert(asked, (Instant::now(), answer.clone()));
        }
        found
    }

    async fn ask_public(
        &self,
        query: crate::PublicQuery<'_>,
    ) -> Option<Result<crate::PublicSearch, crate::LoginError>> {
        let cache = self
            .inner
            .cache
            .as_ref()
            .and_then(|store| lock(store).path().parent().map(Path::to_path_buf));
        match self.server() {
            Some((url, cookie)) => {
                Some(crate::search_public(&url, &cookie, query, cache.as_deref()).await)
            }
            None => crate::kept_public(query, cache.as_deref()?).map(Ok),
        }
    }

    /// Runs `edit` in one transaction, which is one update for the server and for the cache.
    /// A read-only room refuses before it touches the document: the server would drop the
    /// change, and the cache would keep it.
    pub fn write<T>(
        &self,
        edit: impl FnOnce(&mut TransactionMut<'_>) -> T,
    ) -> Result<T, RoomError> {
        if let Some(refusal) = self.read_only() {
            return Err(refusal);
        }
        let doc = self.doc();
        let mut txn = doc.transact_mut_with(LOCAL_ORIGIN);
        Ok(edit(&mut txn))
    }

    /// Brings in what `source` holds and this room lacks, as one local edit: it is cached, sent
    /// to the server and refused on a read-only room like any other write. `source` is left
    /// as it is, and merging it again adds only what it gained since. A catalogue both
    /// created on their own takes the version `choose` picks (see [`model::merge`]).
    pub fn merge(
        &self,
        source: &Room,
        choose: impl Fn(&str) -> model::Choice,
    ) -> Result<model::Merged, RoomError> {
        let source = source.doc();
        self.write(|txn| model::merge(txn, &source, choose))?
            .map_err(|_| RoomError::Merge)
    }

    /// The catalogues and events both rooms created on their own and hold different
    /// versions of: what [`Room::merge`] would ask `choose` about.
    pub fn merge_conflicts(&self, source: &Room) -> model::Conflicts {
        let (doc, source) = (self.doc(), source.doc());
        model::conflicts(&doc.transact(), &source.transact())
    }

    /// Calls `listener` with every batch of remote changes, on the thread that applied them.
    pub fn subscribe(&self, listener: impl Fn(Vec<Change>) + Send + Sync + 'static) {
        lock(&self.inner.subscribers).push(Arc::new(listener));
    }

    /// Starts one batch: the local edits that follow are sent to the server as one update,
    /// so the others see them in one transaction.
    pub fn begin_batch(&self) {
        lock(&self.inner.batched).clear();
        // Taken out while it works: its transactions run the room's observers.
        let kept = lock(&self.inner.undo).take();
        if let Some(mut undo) = kept {
            undo.clear_all();
            widen(&mut undo);
            self.inner.put_back(undo);
        }
        self.inner.batching.store(true, Ordering::Relaxed);
    }

    /// Ends the batch opened by [`Room::begin_batch`] with its edits taken back: the room
    /// holds what it held before the batch, and the server gets the batch and its undoing as
    /// one update, which changes nothing there either.
    pub fn abandon_batch(&self) {
        // Taken out first: undoing is a transaction, and the room's observers must not find
        // the lock held.
        let undo = lock(&self.inner.undo).take();
        if let Some(mut undo) = undo {
            while undo.undo_blocking() {}
            self.inner.put_back(undo);
        }
        self.end_batch();
    }

    /// Ends the batch opened by [`Room::begin_batch`] and queues its merged update.
    pub fn end_batch(&self) {
        self.inner.batching.store(false, Ordering::Relaxed);
        let kept = lock(&self.inner.undo).take();
        if let Some(mut undo) = kept {
            undo.clear_all();
            self.inner.put_back(undo);
        }
        let updates = std::mem::take(&mut *lock(&self.inner.batched));
        if updates.is_empty() {
            return;
        }
        let merged = match merge(&updates) {
            Some(merged) => merged,
            None => {
                tracing::error!("the batch could not be merged; sending its parts");
                for update in updates {
                    self.queue(update);
                }
                return;
            }
        };
        self.queue(merged);
    }

    fn queue(&self, update: Vec<u8>) {
        if self.inner.online.load(Ordering::Relaxed) {
            self.inner.outbox.push(update);
        }
    }

    /// The document as it is now; a read-only room that dropped its local changes holds a
    /// new one from then on.
    pub fn doc(&self) -> Doc {
        self.inner.doc()
    }

    pub fn room_id(&self) -> &str {
        &self.inner.room_id
    }

    pub fn status(&self) -> Status {
        self.inner.status.get()
    }

    pub fn changes(&self) -> broadcast::Receiver<Vec<Change>> {
        self.inner.changes.subscribe()
    }

    /// Blocks until the room reaches `status`, or the timeout passes.
    pub fn wait_for(&self, status: Status, timeout: Duration) -> Result<(), RoomError> {
        self.inner.status.wait(status, timeout)
    }

    /// Blocks until the room has exchanged its state with the server at least once.
    pub fn wait_synced(&self, timeout: Duration) -> Result<(), RoomError> {
        self.wait_for(Status::Synced, timeout)
    }

    /// Blocks until the server has processed every local change made so far.
    ///
    /// The session sends a state vector after those changes, and the server handles one
    /// socket's frames in order, so its answer to that vector is the proof.
    pub fn save(&self, timeout: Duration) -> Result<(), RoomError> {
        let status = &self.inner.status;
        if let Some(ending) = status.ended() {
            return Err(ending);
        }
        if !self.inner.online.load(Ordering::Relaxed) {
            return Err(RoomError::Offline);
        }
        let generation = self.inner.ack.generation();
        self.inner.outbox.request_ack();
        self.inner.ack.wait(generation, timeout, || status.ended())
    }

    /// How often the next sessions ping the server, and how long a synced one waits for any
    /// frame before it reconnects. For tests: the defaults suit every real network.
    #[doc(hidden)]
    pub fn set_heartbeat(&self, every: Duration, silence: Duration) {
        *lock(&self.inner.heartbeat) = crate::sync::Heartbeat { every, silence };
    }

    /// Starts a session on a runtime the room owns and returns at once. A previous session is
    /// dropped first, so this doubles as "use this cookie now".
    pub fn connect(&self, url: &str, cookie: &str) -> Result<(), RoomError> {
        self.connect_with(url, cookie, None)
    }

    /// Like [`Room::connect`], and when the server refuses the cookie the session logs in
    /// again with `credentials`, once, before it gives up as [`Status::Unauthorized`].
    pub fn connect_with(
        &self,
        url: &str,
        cookie: &str,
        credentials: Option<Credentials>,
    ) -> Result<(), RoomError> {
        if self.is_past() {
            return Err(RoomError::Past);
        }
        self.use_server(url, cookie);
        let url = websocket_url(url, &self.inner.room_id)?;
        self.stop();
        // Set before spawning: a caller that just gave a new cookie must not read the old
        // refusal while the new session is still starting.
        self.inner.status.set(Status::Connecting);

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(RoomError::Runtime)?;
        let inner = Arc::clone(&self.inner);
        let cookie = cookie.to_owned();
        let task = runtime.spawn(crate::sync::run(inner, url, cookie, credentials));
        *lock(&self.session) = Some(Session { runtime, task });
        Ok(())
    }

    /// Stops the session and writes the cache to the disk.
    pub fn close(&self) {
        self.stop();
        self.inner.status.set(Status::Offline);
        let Some(cache) = &self.inner.cache else {
            return;
        };
        // Logged once the lock is released: a log record may wait for a host's lock (Python's
        // GIL), which must never be taken while holding the cache.
        let flushed = lock(cache).flush();
        if let Err(error) = flushed {
            tracing::error!(%error, "the cache could not be flushed");
        }
    }

    fn stop(&self) {
        let Some(session) = lock(&self.session).take() else {
            return;
        };
        self.inner.online.store(false, Ordering::Relaxed);
        session.task.abort();
        // Dropping a runtime blocks until its threads stop, which panics when the room is
        // closed from inside another runtime; the cache is already on disk at this point.
        session.runtime.shutdown_background();
    }
}

/// The cache file and the document it holds. A cache of the first layout is discarded: it is
/// only a copy of the server's room, which a v2 server serves migrated.
fn load_cache(cache_dir: &Path, room_id: &str) -> Result<(FileRoomStore, Doc), RoomError> {
    let (store, records) = FileRoomStore::open(cache_dir, room_id)?;
    let doc = replay(records)?;
    if !model::is_v1(&doc.transact()) {
        return Ok((store, doc));
    }
    tracing::info!(room = room_id, "discarding a cache of the first layout");
    let path = store.path().to_owned();
    drop(store);
    fs::remove_file(&path).map_err(RoomError::Discard)?;
    let (store, _) = FileRoomStore::open(cache_dir, room_id)?;
    Ok((store, Doc::new()))
}

fn replay(records: Vec<Bytes>) -> Result<Doc, RoomError> {
    let doc = Doc::new();
    for record in records {
        let update = Update::decode_v1(&record).map_err(|_| RoomError::Cache)?;
        doc.transact_mut_with(REPLAY_ORIGIN)
            .apply_update(update)
            .map_err(|_| RoomError::Cache)?;
    }
    Ok(doc)
}

/// An undo manager that gathers every local edit made while `batching` is set into one step,
/// over every root the model writes and any other root the document already holds.
fn batch_undo(doc: &Doc, batching: Arc<AtomicBool>) -> UndoManager {
    let mut undo = UndoManager::with_options(yrs::undo::Options {
        capture_timeout_millis: u64::MAX,
        tracked_origins: [Origin::from(LOCAL_ORIGIN)].into(),
        capture_transaction: Some(Arc::new(move |_| batching.load(Ordering::Relaxed))),
        ..Default::default()
    });
    let roots = {
        let mut txn = doc.transact_mut_with(REPLAY_ORIGIN);
        let mut names: Vec<String> = txn.root_refs().map(|(name, _)| name.to_owned()).collect();
        names.extend(MODEL_ROOTS.iter().map(|name| (*name).to_owned()));
        names.sort();
        names.dedup();
        names
            .iter()
            .map(|name| txn.get_or_insert_map(name.as_str()))
            .collect::<Vec<_>>()
    };
    for root in &roots {
        undo.expand_scope(doc, root);
    }
    undo
}

/// Drops an undo manager whose document nobody will edit through the room again. Dropped as it is,
/// it unhooks itself from the document without waiting, and panics when another thread holds it
/// (yrs 0.28, `UndoManager::drop`). Destroying the document first waits, unhooks every observer
/// and takes the document out of the manager, which then has nothing left to unhook; whoever
/// still holds the document reads it as before.
fn retire(undo: UndoManager) {
    let documents: Vec<Doc> = undo.docs().cloned().collect();
    for doc in documents {
        // simplify: read at this very moment, maybe by this thread, which would wait for itself:
        // the manager is leaked, and the whole document with it, until the program ends.
        if doc.try_transact_mut().is_err() {
            tracing::warn!("a closed project was being read: its memory is not given back");
            std::mem::forget(undo);
            return;
        }
        doc.destroy(None);
    }
}

/// Adds the roots its document gained since the undo manager was made. Done inside one
/// transaction, so no other thread's transaction reads the manager's scope meanwhile; the
/// manager already watches this document, so it registers nothing on it.
fn widen(undo: &mut UndoManager) {
    // Its own document, never the room's current one: a document new to the manager would
    // have it register observers while this transaction holds the document.
    let Some(doc) = undo.docs().next().cloned() else {
        return;
    };
    let mut txn = doc.transact_mut_with(REPLAY_ORIGIN);
    let mut names: Vec<String> = txn.root_refs().map(|(name, _)| name.to_owned()).collect();
    names.extend(MODEL_ROOTS.iter().map(|name| (*name).to_owned()));
    names.sort();
    names.dedup();
    for name in &names {
        let root = txn.get_or_insert_map(name.as_str());
        undo.expand_scope(&doc, &root);
    }
}

/// The roots the catalogue model writes; a batch may create one the document lacks so far.
const MODEL_ROOTS: [&str; 7] = [
    model::CATALOGUES,
    model::EVENTS,
    model::ORIGINS,
    model::COMMENTS,
    model::REGISTRY,
    model::META,
    model::LINKS,
];

/// One update holding what every update holds, so the others see one transaction.
fn merge(updates: &[Vec<u8>]) -> Option<Vec<u8>> {
    let doc = Doc::new();
    let mut txn = doc.transact_mut();
    for update in updates {
        let update = Update::decode_v1(update).ok()?;
        txn.apply_update(update).ok()?;
    }
    drop(txn);
    Some(
        doc.transact()
            .encode_state_as_update_v1(&StateVector::default()),
    )
}

impl Inner {
    pub(crate) fn doc(&self) -> Doc {
        lock(&self.doc).clone()
    }

    /// Drops the cache and the document for an empty one, which the session then fills from
    /// the server. A read-only room cannot undo its local changes any other way: the server
    /// will never take them, and a document only grows.
    pub(crate) fn start_over(self: &Arc<Self>) -> Result<(), RoomError> {
        let Some(cache) = &self.cache else {
            return Ok(());
        };
        lock(cache).clear()?;
        self.outbox.drain();
        let doc = Doc::new();
        let undo = batch_undo(&doc, Arc::clone(&self.batching));
        observe(&doc, self, Arc::clone(cache))?;
        *lock(&self.doc) = doc;
        let old = lock(&self.undo).replace(undo);
        if let Some(old) = old {
            retire(old);
        }
        Ok(())
    }

    /// Returns the batches' undo manager to its slot, unless the room started over meanwhile
    /// and holds the new document's manager there.
    fn put_back(&self, undo: UndoManager) {
        let mut slot = lock(&self.undo);
        if slot.is_none() {
            *slot = Some(undo);
            return;
        }
        drop(slot);
        retire(undo);
    }
}

/// Registers the observers that cache, forward and translate document changes.
fn observe(
    doc: &Doc,
    inner: &Arc<Inner>,
    cache: Arc<Mutex<FileRoomStore>>,
) -> Result<(), RoomError> {
    // The deep observers come first: getting a root map out of the document is itself a
    // transaction, and nothing a room opens should look like a local edit to the cache.
    for (root, name) in [
        (Root::Catalogues, model::CATALOGUES),
        (Root::Events, model::EVENTS),
        (Root::Comments, model::COMMENTS),
    ] {
        let pending = Arc::clone(&inner.pending);
        let map = doc.transact_mut_with(REPLAY_ORIGIN).get_or_insert_map(name);
        map.observe_deep("cocat-client:changes", move |txn, events| {
            if !is_remote(txn) {
                return;
            }
            changes::observe(root, events, txn, &mut lock(&pending));
        });
    }

    let outbox = Arc::clone(&inner.outbox);
    let online = Arc::clone(&inner.online);
    let batching = Arc::clone(&inner.batching);
    let batched = Arc::clone(&inner.batched);
    doc.observe_update_v1("cocat-client:cache", move |txn, update| {
        // Every update is appended, local or remote: the cache is the room's copy on disk,
        // so a room opens offline with what the server already sent and a reconnect asks
        // the server only for what changed since.
        // simplify: the file only ever grows. Rewriting it as one state update when a room
        // opens and the file is much larger than that (and compaction is wanted back) is
        // the upgrade path.
        // Each result is logged after its lock is released: a log record may wait for a host's
        // lock (Python's GIL) while that host waits for the cache.
        let appended = lock(&cache).append(Bytes::copy_from_slice(&update.update));
        if let Err(error) = appended {
            tracing::error!(%error, "the cache rejected an update");
            return;
        }
        let written = lock(&cache).write();
        if let Err(error) = written {
            tracing::error!(%error, "the cache could not write an update");
        }
        // What the server sent, or the cache replayed, is not news to the server: echoing it
        // back doubled the traffic, and past a reader's 16 MiB stopped the room as too large.
        // Unsent work from the cache reaches the server in the handshake diff.
        if is_remote(txn) || is_replay(txn) {
            return;
        }
        if batching.load(Ordering::Relaxed) {
            lock(&batched).push(update.update.clone());
            return;
        }
        // Offline work needs no outbox: the handshake diff carries it to the server on
        // the next connect, so queuing it would only grow without a reader.
        if online.load(Ordering::Relaxed) {
            outbox.push(update.update.clone());
        }
    })
    .map_err(|_| RoomError::Observer)?;

    let pending = Arc::clone(&inner.pending);
    let sender = inner.changes.clone();
    let subscribers = Arc::clone(&inner.subscribers);
    doc.observe_after_transaction("cocat-client:batch", move |txn| {
        let observations = std::mem::take(&mut *lock(&pending));
        if observations.is_empty() {
            return;
        }
        let batch = changes::finish(&observations, txn);
        if batch.is_empty() {
            return;
        }
        for subscriber in lock(&subscribers).iter() {
            subscriber(batch.clone());
        }
        // A closed channel means nobody listens any more; the changes are not news.
        let _ = sender.send(batch);
    })
    .map_err(|_| RoomError::Observer)?;
    Ok(())
}

/// Whether this transaction applies what the server sent.
pub(crate) fn is_remote(txn: &TransactionMut<'_>) -> bool {
    txn.origin()
        .is_some_and(|origin| *origin == Origin::from(REMOTE_ORIGIN))
}

/// Whether this transaction loads what the cache on disk already holds.
fn is_replay(txn: &TransactionMut<'_>) -> bool {
    txn.origin()
        .is_some_and(|origin| *origin == Origin::from(REPLAY_ORIGIN))
}

/// The room's websocket address, keeping any path prefix the server url carries. A proposal
/// document's id is `project/doc`, which the server routes as two segments.
fn websocket_url(base: &str, room_id: &str) -> Result<Url, RoomError> {
    let mut url = Url::parse(base)?;
    let scheme = match url.scheme() {
        "http" => "ws",
        "https" => "wss",
        "ws" => "ws",
        "wss" => "wss",
        _ => return Err(RoomError::Scheme),
    };
    url.set_scheme(scheme).map_err(|_| RoomError::Scheme)?;
    url.path_segments_mut()
        .map_err(|_| RoomError::Scheme)?
        .pop_if_empty()
        .push("room")
        .extend(room_id.split('/'));
    Ok(url)
}

/// Locks, treating a poisoned mutex as usable: the data is a plain value or a record list, and
/// a panic elsewhere must not turn every later change into a panic of its own.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn megabytes(bytes: usize) -> f64 {
    bytes as f64 / 1e6
}

#[cfg(test)]
mod tests {
    use super::websocket_url;

    #[test]
    fn a_document_room_url_keeps_its_slash_as_a_path_segment() {
        let url = websocket_url("http://localhost:8000/", "proj/doc").unwrap();
        assert_eq!(url.as_str(), "ws://localhost:8000/room/proj/doc");
    }

    #[test]
    fn a_plain_room_url_escapes_what_a_segment_cannot_hold() {
        let url = websocket_url("http://localhost:8000/", "my room").unwrap();
        assert_eq!(url.as_str(), "ws://localhost:8000/room/my%20room");
    }
}
