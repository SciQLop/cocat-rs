//! A public catalogue's list and event pages, read from the snapshot the public search keeps
//! of it rather than from its room. Opening McPherron's 314,560 substorm onsets loaded its
//! 205 MB room for the list and again for each page, seven seconds apiece; its snapshot is
//! read once and its pages are then cut from memory.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use cocat_core::model::{CatalogueSummary, EventRecord};
use cocat_core::room_id::is_public_id;
use cocat_core::time::Timestamp;
use serde::Deserialize;

use crate::AppState;
use crate::catalogues_api::Range;
use crate::public_search::{Listed, current_snapshot, snapshot_header};

/// What the snapshots read may weigh, in bytes of JSON; the least recently read go first.
const PAGES_BYTES: usize = 256 << 20;

/// The snapshots read, by room.
#[derive(Debug, Clone, Default)]
pub struct Pages {
    read: Arc<Mutex<Read>>,
}

#[derive(Debug, Default)]
struct Read {
    clock: u64,
    rooms: HashMap<String, (u64, Arc<Paged>)>,
}

/// One snapshot as read: its catalogues, its events in start order, and their statistics as
/// JSON once asked for.
// simplify: the statistics live as long as the snapshot stays read; a snapshot pushed out of
// `PAGES_BYTES` is counted again on the next ask (~1 s for 300k events). Write them beside the
// index file if that shows.
#[derive(Debug)]
struct Paged {
    stamp: String,
    listed: Listed,
    lines: Vec<Line>,
    stats: OnceLock<Box<str>>,
}

#[derive(Debug)]
struct Line {
    start: Timestamp,
    stop: Timestamp,
    uuid: String,
    json: Box<str>,
}

/// The fields of an event line a page needs; serde skips the rest.
#[derive(Deserialize)]
struct Head {
    uuid: String,
    start: Timestamp,
    stop: Timestamp,
}

impl Paged {
    fn bytes(&self) -> usize {
        self.lines.iter().map(|line| line.json.len() + 64).sum()
    }
}

impl Pages {
    fn get(&self, room_id: &str, stamp: &str) -> Option<Arc<Paged>> {
        let mut read = self.read.lock().ok()?;
        read.clock += 1;
        let clock = read.clock;
        let (used, paged) = read.rooms.get_mut(room_id)?;
        *used = clock;
        (paged.stamp == stamp).then(|| Arc::clone(paged))
    }

    fn keep(&self, room_id: &str, paged: Arc<Paged>) {
        let Ok(mut read) = self.read.lock() else {
            return;
        };
        read.clock += 1;
        let clock = read.clock;
        read.rooms.insert(room_id.to_owned(), (clock, paged));
        // simplify: weighs every kept snapshot on each keep; a few dozen at most fit.
        while read.rooms.len() > 1
            && read
                .rooms
                .values()
                .map(|(_, paged)| paged.bytes())
                .sum::<usize>()
                > PAGES_BYTES
        {
            let oldest = read
                .rooms
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(id, _)| id.clone());
            match oldest {
                Some(oldest) => read.rooms.remove(&oldest),
                None => break,
            };
        }
    }
}

/// The catalogues of the public catalogue `room_id`; `None` when its room should answer: it
/// is not public, it is open (and may hold edits not written yet), or it has no snapshot.
pub(crate) async fn catalogues(state: &AppState, room_id: &str) -> Option<Vec<CatalogueSummary>> {
    Some(paged(state, room_id).await?.listed.catalogues.clone())
}

/// One page of `catalogue`'s events as the JSON the events route answers; `None` as for
/// [`catalogues`], or when the snapshot's lines are not that catalogue's events.
pub(crate) async fn events(
    state: &AppState,
    room_id: &str,
    catalogue: &str,
    range: &Range,
) -> Option<String> {
    let paged = paged(state, room_id).await?;
    if paged.listed.whole.as_deref() != Some(catalogue) {
        return None;
    }
    let (lines, next) = range.pick(&paged.lines, |line| {
        (line.start, line.stop, line.uuid.as_str())
    });
    let events: Vec<&str> = lines.iter().map(|line| &*line.json).collect();
    Some(format!(
        r#"{{"events":[{}],"next":{},"origins":{}}}"#,
        events.join(","),
        serde_json::to_string(&next).ok()?,
        serde_json::to_string(&paged.listed.origins).ok()?,
    ))
}

/// `catalogue`'s statistics as the JSON the statistics route answers, counted once per version
/// of the snapshot; `None` as for [`events`].
pub(crate) async fn stats(state: &AppState, room_id: &str, catalogue: &str) -> Option<Box<str>> {
    let paged = paged(state, room_id).await?;
    if paged.listed.whole.as_deref() != Some(catalogue) {
        return None;
    }
    if let Some(json) = paged.stats.get() {
        return Some(json.clone());
    }
    tokio::task::spawn_blocking(move || paged.stats.get_or_init(|| count(&paged.lines)).clone())
        .await
        .ok()
}

fn count(lines: &[Line]) -> Box<str> {
    let events: Vec<EventRecord> = lines
        .iter()
        .filter_map(|line| serde_json::from_str(&line.json).ok())
        .collect();
    let stats = cocat_core::stats::whole(&events.iter().collect::<Vec<_>>());
    serde_json::to_string(&stats).unwrap_or_default().into()
}

async fn paged(state: &AppState, room_id: &str) -> Option<Arc<Paged>> {
    if !is_public_id(room_id) || state.rooms.is_open(room_id) {
        return None;
    }
    let path = current_snapshot(state, room_id).await.ok()?;
    let stamp = snapshot_header(&path)?.stamp().to_owned();
    let pages = &state.rooms.public_index().pages;
    if let Some(paged) = pages.get(room_id, &stamp) {
        return Some(paged);
    }
    let paged = Arc::new(
        tokio::task::spawn_blocking(move || read(&path))
            .await
            .ok()??,
    );
    pages.keep(room_id, Arc::clone(&paged));
    Some(paged)
}

/// The snapshot at `path`, its events sorted as the cursor orders them.
fn read(path: &std::path::Path) -> Option<Paged> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    let header: crate::public_search::Header = serde_json::from_str(lines.next()?).ok()?;
    let stamp = header.stamp().to_owned();
    let listed = header.into_pages()?;
    let mut events: Vec<Line> = lines
        .filter_map(|json| {
            let head: Head = serde_json::from_str(json).ok()?;
            Some(Line {
                start: head.start,
                stop: head.stop,
                uuid: head.uuid,
                json: json.into(),
            })
        })
        .collect();
    events.sort_by(|a, b| (a.start.unix_micros(), &a.uuid).cmp(&(b.start.unix_micros(), &b.uuid)));
    Some(Paged {
        stamp,
        listed,
        lines: events,
        stats: OnceLock::new(),
    })
}
