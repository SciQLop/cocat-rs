//! Bringing another room document into this one, as one write of this one.
//!
//! What both documents share a history of merges as CRDT edits do: the later edit wins,
//! field by field. An object both created on their own under one uuid (one tscat database
//! imported on two computers) is a twin: the CRDT would keep one of the two versions whole,
//! picked by client id. So twins are written again after the raw merge, with the version
//! chosen, which makes the outcome the same on every replica.

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;
use yrs::branch::Branch;
use yrs::types::ToJson;
use yrs::updates::decoder::Decode;
use yrs::{
    Any, BranchID, Doc, Map as _, MapPrelim, MapRef, Out, ReadTxn, StateVector, Transact,
    TransactionMut, Update, WriteTxn,
};

use super::read::{members, object};
use super::restore::copy;
use super::{CATALOGUES, COMMENTS, EVENTS, LINKS, ORIGINS, REGISTRY};

/// Which version of a catalogue both documents created on their own ends up in the target.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Choice {
    /// The target's version, joined by the source's members that are events new to the target.
    #[default]
    Target,
    /// The source's version, members included.
    Source,
    /// The target's version under its uuid, and the source's as a new catalogue.
    Both,
}

/// What a merge did. `catalogues` and `events` count the objects new to the target.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Merged {
    pub catalogues: usize,
    pub events: usize,
    /// Twins written with the target's version.
    pub kept: usize,
    /// The uuids [`conflicts`] finds: catalogues, then events.
    pub conflicts: Vec<String>,
    /// The new uuid of each source catalogue or event that `Choice::Both` copied.
    pub copies: BTreeMap<String, String>,
}

/// The twin catalogues and events whose versions differ, without merging: what a caller
/// asks the user about before choosing.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Conflicts {
    pub catalogues: Vec<String>,
    pub events: Vec<String>,
}

#[derive(Debug, Error, PartialEq, Eq)]
#[error("the other project's changes could not be applied")]
pub struct MergeError;

/// A twin catalogue conflicts when its versions differ or when it lists, on either side, a
/// twin event whose versions differ: choosing its version chooses theirs too.
pub fn conflicts<T: ReadTxn, S: ReadTxn>(target: &T, source: &S) -> Conflicts {
    let events: Vec<String> = twins(target, source, EVENTS)
        .into_iter()
        .filter(|uuid| differs(target, source, EVENTS, uuid))
        .collect();
    let lists_one = |catalogue: &str| {
        events
            .iter()
            .any(|event| lists(target, catalogue, event) || lists(source, catalogue, event))
    };
    let catalogues = twins(target, source, CATALOGUES)
        .into_iter()
        .filter(|uuid| differs(target, source, CATALOGUES, uuid) || lists_one(uuid))
        .collect();
    Conflicts { catalogues, events }
}

/// Applies what `source` holds and the target lacks, then writes every twin with the
/// version `choose` picks for its catalogue (twin events follow their catalogues).
pub fn merge(
    txn: &mut TransactionMut<'_>,
    source: &Doc,
    choose: impl Fn(&str) -> Choice,
) -> Result<Merged, MergeError> {
    // A project merged into itself would wait on its own write. Any other source is waited
    // for: a room's sync task may be writing it, and a merge must not fail for that.
    if source.guid() == txn.doc().guid() {
        return Err(MergeError);
    }
    let source = source.transact();
    let plan = Plan::new(txn, &source, choose);
    apply_missing(txn, &source)?;
    Ok(plan.write(txn, &source))
}

fn apply_missing<S: ReadTxn>(txn: &mut TransactionMut<'_>, source: &S) -> Result<(), MergeError> {
    let missing = source.encode_state_as_update_v1(&txn.state_vector());
    let update = Update::decode_v1(&missing).map_err(|_| MergeError)?;
    txn.apply_update(update).map_err(|_| MergeError)
}

/// The target's twins and everything needed to write them again, read before the raw
/// merge replaces some of them.
struct Plan {
    merged: Merged,
    held_events: BTreeSet<String>,
    catalogues: Vec<(String, Choice, MapPrelim)>,
    events: Vec<(String, Side, Version)>,
    others: Vec<(&'static str, String, MapPrelim)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Target,
    Source,
}

/// An event as the target held it: its map and its comment.
type Version = (MapPrelim, Option<Any>);

impl Plan {
    fn new<S: ReadTxn>(
        txn: &TransactionMut<'_>,
        source: &S,
        choose: impl Fn(&str) -> Choice,
    ) -> Self {
        let found = conflicts(txn, source);
        let choices: BTreeMap<String, Choice> = found
            .catalogues
            .iter()
            .map(|uuid| (uuid.clone(), choose(uuid)))
            .collect();
        let catalogues = found
            .catalogues
            .iter()
            .map(|uuid| (uuid.clone(), choices[uuid], map_of(txn, CATALOGUES, uuid)))
            .collect();
        let events = found
            .events
            .iter()
            .map(|uuid| {
                let side = event_side(txn, source, &choices, uuid);
                (
                    uuid.clone(),
                    side,
                    (map_of(txn, EVENTS, uuid), comment(txn, uuid)),
                )
            })
            .collect();
        let others = [REGISTRY, ORIGINS, LINKS]
            .into_iter()
            .flat_map(|root| {
                twins(txn, source, root)
                    .into_iter()
                    .filter(move |key| differs(txn, source, root, key))
                    .map(move |key| (root, key.clone(), map_of(txn, root, &key)))
            })
            .collect();
        let new = |root| {
            let held = keys(txn, root);
            keys(source, root).difference(&held).count()
        };
        let merged = Merged {
            catalogues: new(CATALOGUES),
            events: new(EVENTS),
            conflicts: [found.catalogues, found.events].concat(),
            ..Merged::default()
        };
        Plan {
            merged,
            held_events: keys(txn, EVENTS),
            catalogues,
            events,
            others,
        }
    }

    fn write<S: ReadTxn>(self, txn: &mut TransactionMut<'_>, source: &S) -> Merged {
        let Plan {
            mut merged,
            held_events,
            catalogues,
            events,
            others,
        } = self;
        for (uuid, side, version) in events {
            merged.kept += usize::from(side == Side::Target);
            write_event(txn, source, &uuid, side, version);
        }
        for (root, key, map) in others {
            merged.kept += 1;
            txn.get_or_insert_map(root).insert(txn, key.as_str(), map);
        }
        let differing: BTreeSet<String> = merged.conflicts.iter().cloned().collect();
        for (uuid, choice, map) in catalogues {
            merged.kept += usize::from(choice != Choice::Source);
            match choice {
                Choice::Target => keep_catalogue(txn, source, &uuid, map, &held_events),
                Choice::Source => insert(txn, CATALOGUES, &uuid, map_of(source, CATALOGUES, &uuid)),
                Choice::Both => {
                    insert(txn, CATALOGUES, &uuid, map);
                    copy_catalogue(txn, source, &uuid, &differing, &mut merged.copies);
                }
            }
        }
        merged
    }
}

/// A twin event takes the source's version only when a catalogue chosen `Source` lists it
/// and no twin catalogue kept as the target's does.
fn event_side<T: ReadTxn, S: ReadTxn>(
    target: &T,
    source: &S,
    choices: &BTreeMap<String, Choice>,
    event: &str,
) -> Side {
    let chosen = |choice: Choice| {
        choices
            .iter()
            .filter(move |(_, chosen)| **chosen == choice)
            .map(|(catalogue, _)| catalogue.as_str())
    };
    let wanted = chosen(Choice::Source).any(|catalogue| lists(source, catalogue, event));
    let kept = chosen(Choice::Target)
        .any(|catalogue| lists(target, catalogue, event) || lists(source, catalogue, event));
    if wanted && !kept {
        Side::Source
    } else {
        Side::Target
    }
}

fn write_event<S: ReadTxn>(
    txn: &mut TransactionMut<'_>,
    source: &S,
    uuid: &str,
    side: Side,
    kept: Version,
) {
    let (map, comment) = match side {
        Side::Target => kept,
        Side::Source => (map_of(source, EVENTS, uuid), self::comment(source, uuid)),
    };
    insert(txn, EVENTS, uuid, map);
    set_comment(txn, uuid, comment);
}

fn keep_catalogue<S: ReadTxn>(
    txn: &mut TransactionMut<'_>,
    source: &S,
    uuid: &str,
    map: MapPrelim,
    held_events: &BTreeSet<String>,
) {
    insert(txn, CATALOGUES, uuid, map);
    let joining: Vec<String> = source_members(source, uuid)
        .into_iter()
        .filter(|event| !held_events.contains(event))
        .collect();
    super::add_catalogue_events(txn, uuid, &joining);
}

/// The source's catalogue as a new one, with its own copy of every member event whose two
/// versions differ, so neither version of anything is lost.
fn copy_catalogue<S: ReadTxn>(
    txn: &mut TransactionMut<'_>,
    source: &S,
    uuid: &str,
    differing: &BTreeSet<String>,
    copies: &mut BTreeMap<String, String>,
) {
    let members: Vec<String> = source_members(source, uuid)
        .into_iter()
        .map(|event| match differing.contains(&event) {
            true => copy_event(txn, source, &event, copies),
            false => event,
        })
        .collect();
    let new = new_uuid();
    let mut map = map_of(source, CATALOGUES, uuid);
    map.remove("events");
    insert(txn, CATALOGUES, &new, map);
    super::add_catalogue_events(txn, &new, &members);
    copies.insert(uuid.to_owned(), new);
}

fn copy_event<S: ReadTxn>(
    txn: &mut TransactionMut<'_>,
    source: &S,
    uuid: &str,
    copies: &mut BTreeMap<String, String>,
) -> String {
    if let Some(done) = copies.get(uuid) {
        return done.clone();
    }
    let new = new_uuid();
    insert(txn, EVENTS, &new, map_of(source, EVENTS, uuid));
    set_comment(txn, &new, comment(source, uuid));
    copies.insert(uuid.to_owned(), new.clone());
    new
}

/// The keys both documents hold as maps that neither created knowing the other's: the
/// entries are concurrent, so the CRDT alone would keep one and drop the other.
fn twins<T: ReadTxn, S: ReadTxn>(target: &T, source: &S, root: &str) -> Vec<String> {
    let (target_state, source_state) = (target.state_vector(), source.state_vector());
    let Some(held) = target.get_map(root) else {
        return Vec::new();
    };
    super::read::entries(source, root)
        .into_iter()
        .filter(|(key, theirs)| match held.get(target, key) {
            Some(Out::YMap(ours)) => concurrent(&ours, theirs, &target_state, &source_state),
            _ => false,
        })
        .map(|(key, _)| key)
        .collect()
}

fn concurrent(
    ours: &MapRef,
    theirs: &MapRef,
    our_state: &StateVector,
    their_state: &StateVector,
) -> bool {
    match (item(ours), item(theirs)) {
        (Some(ours), Some(theirs)) => !seen(their_state, &ours) && !seen(our_state, &theirs),
        _ => false,
    }
}

/// A state vector holds the next clock of each client. `StateVector::contains` compares with
/// `<=`, which says every peer has seen any client's first item.
fn seen(state: &StateVector, id: &yrs::ID) -> bool {
    id.clock < state.get(&id.client)
}

fn item(map: &MapRef) -> Option<yrs::ID> {
    match AsRef::<Branch>::as_ref(map).id() {
        BranchID::Nested(id) => Some(id),
        BranchID::Root(_) => None,
    }
}

fn differs<T: ReadTxn, S: ReadTxn>(target: &T, source: &S, root: &str, key: &str) -> bool {
    json(target, root, key) != json(source, root, key)
        || (root == EVENTS && comment(target, key) != comment(source, key))
}

fn json<T: ReadTxn>(txn: &T, root: &str, key: &str) -> Option<Any> {
    Some(object(txn, root, key)?.to_json(txn))
}

fn lists<T: ReadTxn>(txn: &T, catalogue: &str, event: &str) -> bool {
    object(txn, CATALOGUES, catalogue)
        .is_some_and(|map| members(txn, &map).iter().any(|member| member == event))
}

fn source_members<S: ReadTxn>(source: &S, catalogue: &str) -> Vec<String> {
    object(source, CATALOGUES, catalogue)
        .map(|map| members(source, &map))
        .unwrap_or_default()
}

fn map_of<S: ReadTxn>(txn: &S, root: &str, key: &str) -> MapPrelim {
    object(txn, root, key)
        .map(|map| copy(txn, &map))
        .unwrap_or_default()
}

fn insert(txn: &mut TransactionMut<'_>, root: &str, key: &str, map: MapPrelim) {
    txn.get_or_insert_map(root).insert(txn, key, map);
}

fn comment<T: ReadTxn>(txn: &T, event: &str) -> Option<Any> {
    match txn.get_map(COMMENTS)?.get(txn, event)? {
        Out::Any(any) => Some(any),
        _ => None,
    }
}

fn set_comment(txn: &mut TransactionMut<'_>, event: &str, comment: Option<Any>) {
    let comments = txn.get_or_insert_map(COMMENTS);
    match comment {
        Some(comment) => {
            comments.insert(txn, event, comment);
        }
        None => {
            comments.remove(txn, event);
        }
    }
}

fn keys<T: ReadTxn>(txn: &T, root: &str) -> BTreeSet<String> {
    txn.get_map(root)
        .map(|map| map.keys(txn).map(str::to_owned).collect())
        .unwrap_or_default()
}

fn new_uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}
