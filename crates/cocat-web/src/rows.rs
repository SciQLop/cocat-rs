//! The rows of the event table: a catalogue's members or the trash, and how the table
//! filters and sorts them. Filtering and sorting give positions into the rows, so the
//! rows themselves are read once per room change.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};

use cocat_core::model::{self, EventRecord, Member, Status};
use cocat_core::query::search_box::{Shown, Words};
use cocat_core::rules::{Lookups, Predicate, RuleError};
use cocat_core::time::Timestamp;
use serde_json::{Map, Value};
use yrs::ReadTxn;

use crate::format::value_text;

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// `None` for an interval a rule derived: it is not an event of the room.
    pub uuid: Option<String>,
    pub start: i64,
    pub stop: i64,
    pub tags: Vec<String>,
    pub confidence: Option<f64>,
    pub status: Status,
    /// The event's author, else the name of what made it.
    pub author: Option<String>,
    pub attributes: Map<String, Value>,
    /// The events a derived interval came from.
    pub sources: Vec<String>,
    /// The public catalogue holding it, by name, for an event found in the public
    /// catalogues: it is not an event of the project.
    pub catalogue: Option<String>,
    /// Someone wrote a note on the event: the table marks the row.
    pub commented: bool,
    /// How many messages the event's discussion holds.
    pub messages: usize,
    /// The distance in nanoseconds to the nearest event of the catalogue a `closest` rule
    /// compares with.
    pub gap: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SortKey {
    Start,
    Duration,
    /// The public catalogue an event was found in.
    Catalogue,
    /// The distance to the nearest event of the catalogue compared with.
    Gap,
    Tags,
    Confidence,
    Status,
    Author,
    Attribute(String),
}

/// The members of a catalogue in time order; none for a catalogue the room does not hold.
pub fn rows<T: ReadTxn>(txn: &T, catalogue: &str) -> Result<Vec<Row>, RuleError> {
    let Some(members) = model::catalogue_members(txn, catalogue) else {
        return Ok(Vec::new());
    };
    let mut origins = OriginNames::new(txn);
    Ok(members?
        .into_iter()
        .map(|member| match member {
            Member::Event { record, gap } => Row {
                gap: gap.map(|seconds| (seconds * 1e9) as i64),
                ..event_row(record, &mut origins)
            },
            Member::Derived {
                start,
                stop,
                sources,
            } => Row {
                uuid: None,
                start: nanos(start),
                stop: nanos(stop),
                tags: Vec::new(),
                confidence: None,
                status: Status::default(),
                author: None,
                attributes: Map::new(),
                sources,
                catalogue: None,
                commented: false,
                messages: 0,
                gap: None,
            },
        })
        .collect())
}

/// One event as the table shows it, deleted or not.
pub fn event<T: ReadTxn>(txn: &T, uuid: &str) -> Option<Row> {
    let record = model::event(txn, uuid)?;
    Some(event_row(record, &mut OriginNames::new(txn)))
}

pub fn trash_rows<T: ReadTxn>(txn: &T) -> Vec<Row> {
    let mut origins = OriginNames::new(txn);
    model::trash(txn)
        .into_iter()
        .map(|record| event_row(record, &mut origins))
        .collect()
}

/// Every live event of the project, in time order: the "All events" page.
pub fn all_rows<T: ReadTxn>(txn: &T) -> Result<Vec<Row>, RuleError> {
    search_rows(txn, &Predicate::And(Vec::new()), None)
}

/// The positions of the rows a search keeps, tested as a smart catalogue would test them;
/// an event of a public catalogue is tested as the row shows it, being in no catalogue here.
pub fn matching<T: ReadTxn>(
    txn: &T,
    rows: &[Row],
    predicate: &Predicate,
) -> Result<Vec<usize>, RuleError> {
    let now = Timestamp::now();
    let search = model::Search::new(txn, predicate, now)?;
    let outside = Lookups::new(predicate, now, &mut |_| Ok(HashSet::new()))?;
    Ok((0..rows.len())
        .filter(|&index| {
            let row = &rows[index];
            match row.catalogue {
                Some(_) => model::record_matches(predicate, &outside, &row_record(row)),
                None => search.matches(txn, row.uuid.as_deref(), row.start, row.stop),
            }
        })
        .collect())
}

/// What a row shows, as an event record.
fn row_record(row: &Row) -> EventRecord {
    let time = |nanos| Timestamp::from_unix_nanos(nanos).unwrap_or_else(Timestamp::now);
    let mut record = EventRecord::new(
        row.uuid.clone().unwrap_or_default(),
        time(row.start),
        time(row.stop),
    );
    record.tags = row.tags.clone();
    record.confidence = row.confidence;
    record.status = row.status;
    record.author = row.author.clone();
    record.attributes = row.attributes.clone();
    record
}

/// The events a search finds, in all of the project or among one catalogue's members: what a
/// smart catalogue with that search would hold, before it is saved.
/// What catalogue `catalogue` would hold with `search` as its search: its picked live events
/// and every event the search finds, in time order.
pub fn preview_rows<T: ReadTxn>(
    txn: &T,
    catalogue: &str,
    search: Option<&Predicate>,
) -> Result<Vec<Row>, RuleError> {
    let now = Timestamp::now();
    let picked: HashSet<String> = model::listed_events(txn, catalogue).into_iter().collect();
    let found: HashSet<String> = match search {
        Some(search) => model::search(txn, search, now)?
            .into_iter()
            .map(|record| record.uuid)
            .collect(),
        None => HashSet::new(),
    };
    let mut origins = OriginNames::new(txn);
    Ok(model::search(txn, &Predicate::And(Vec::new()), now)?
        .into_iter()
        .filter(|record| picked.contains(&record.uuid) || found.contains(&record.uuid))
        .map(|record| event_row(record, &mut origins))
        .collect())
}

pub fn search_rows<T: ReadTxn>(
    txn: &T,
    predicate: &Predicate,
    source: Option<&str>,
) -> Result<Vec<Row>, RuleError> {
    let found = model::search(txn, predicate, Timestamp::now())?;
    let within: Option<Vec<String>> = match source {
        Some(catalogue) => Some(
            rows(txn, catalogue)?
                .into_iter()
                .filter_map(|row| row.uuid)
                .collect(),
        ),
        None => None,
    };
    let mut origins = OriginNames::new(txn);
    Ok(found
        .into_iter()
        .filter(|record| {
            within
                .as_ref()
                .is_none_or(|within| within.contains(&record.uuid))
        })
        .map(|record| event_row(record, &mut origins))
        .collect())
}

/// The positions of the rows the table's plain-words filter keeps, in order (see
/// `cocat_core::query::search_box::Words`).
pub fn filter(rows: &[Row], query: &str) -> Vec<usize> {
    let words = Words::new(query);
    (0..rows.len())
        .filter(|&index| {
            let row = &rows[index];
            words.matches(&Shown {
                start: row.start,
                tags: &row.tags,
                status: row.status,
                author: row.author.as_deref(),
                attributes: &row.attributes,
            })
        })
        .collect()
}

/// Sorts positions into `rows`; rows without the value sort last either way, and ties
/// keep their order.
pub fn sort(rows: &[Row], order: &mut [usize], key: &SortKey, descending: bool) {
    order.sort_by(|&left, &right| {
        let (left, right) = (&rows[left], &rows[right]);
        match (sort_value(left, key), sort_value(right, key)) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(left), Some(right)) if descending => right.cmp(&left),
            (Some(left), Some(right)) => left.cmp(&right),
        }
    });
}

/// The fixed columns the table shows for the rows in `order`, left to right. Tags,
/// confidence and author go when no row there holds one, duration when every row is an
/// instant, status when every row has the same; unless the table is sorted by them. An
/// empty table keeps them all, so its header reads as usual.
pub fn fixed_columns(rows: &[Row], order: &[usize], sorted: &SortKey) -> Vec<SortKey> {
    let shown = || order.iter().map(|&index| &rows[index]);
    let holds = |key: &SortKey| match key {
        SortKey::Duration => shown().any(|row| row.stop != row.start),
        SortKey::Status => shown().any(|row| row.status != rows[order[0]].status),
        SortKey::Tags => shown().any(|row| !row.tags.is_empty() || row.uuid.is_none()),
        SortKey::Confidence => shown().any(|row| row.confidence.is_some()),
        SortKey::Author => shown().any(|row| row.author.is_some()),
        SortKey::Catalogue => shown().any(|row| row.catalogue.is_some()),
        SortKey::Gap => shown().any(|row| row.gap.is_some()),
        _ => true,
    };
    let shows = |key: &SortKey| match key {
        // Only public events have one, and only a comparison's a gap: these columns never
        // say they are missing.
        SortKey::Catalogue | SortKey::Gap => holds(key),
        _ => order.is_empty() || key == sorted || holds(key),
    };
    [
        SortKey::Start,
        SortKey::Duration,
        SortKey::Gap,
        SortKey::Catalogue,
        SortKey::Tags,
        SortKey::Confidence,
        SortKey::Status,
        SortKey::Author,
    ]
    .into_iter()
    .filter(|key| shows(key))
    .collect()
}

/// The position in `order` a key moves the selection to, one row on or back from
/// `selected`, or to the first row when none is; the ends hold. An event is found by its
/// uuid, since the selection may predate an edit; an interval a rule derived, by its times.
pub fn stepped(
    rows: &[Row],
    order: &[usize],
    selected: Option<&Row>,
    forward: bool,
) -> Option<usize> {
    let same = |row: &Row, picked: &Row| match (&row.uuid, &picked.uuid) {
        (Some(uuid), Some(picked)) => uuid == picked,
        (None, None) => (row.start, row.stop) == (picked.start, picked.stop),
        _ => false,
    };
    let current =
        selected.and_then(|picked| order.iter().copied().find(|&at| same(&rows[at], picked)));
    let next = crate::review::step(order, current, forward)?;
    order.iter().position(|&at| at == next)
}

/// What the table says of the fixed columns [`fixed_columns`] left out, so nobody looks for
/// them: "No tags or author in these events."
pub fn left_out(shown: &[SortKey]) -> Option<String> {
    let missing: Vec<&str> = [
        (SortKey::Tags, "tags"),
        (SortKey::Confidence, "confidence"),
        (SortKey::Author, "author"),
    ]
    .into_iter()
    .filter(|(key, _)| !shown.contains(key))
    .map(|(_, word)| word)
    .collect();
    let list = match missing.as_slice() {
        [] => return None,
        [only] => (*only).to_owned(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    };
    Some(format!("No {list} in these events."))
}

/// What the table says of the fixed columns [`fixed_columns`] left out because every row
/// says the same: "Every event here is confirmed and an instant."
pub fn alike(rows: &[Row], order: &[usize], shown: &[SortKey]) -> Option<String> {
    let first = &rows[*order.first()?];
    let said: Vec<&str> = [
        (SortKey::Status, first.status.name()),
        (SortKey::Duration, "an instant"),
    ]
    .into_iter()
    .filter(|(key, _)| !shown.contains(key))
    .map(|(_, word)| word)
    .collect();
    (!said.is_empty()).then(|| format!("Every event here is {}.", said.join(" and ")))
}

/// Every attribute key the rows hold, sorted: the columns the table can show.
pub fn attribute_keys(rows: &[Row]) -> Vec<String> {
    let keys: BTreeSet<&String> = rows.iter().flat_map(|row| row.attributes.keys()).collect();
    keys.into_iter().cloned().collect()
}

#[derive(PartialEq, PartialOrd)]
enum SortValue {
    Number(f64),
    Text(String),
}

impl SortValue {
    fn cmp(&self, other: &Self) -> Ordering {
        self.partial_cmp(other).unwrap_or(Ordering::Equal)
    }
}

fn sort_value(row: &Row, key: &SortKey) -> Option<SortValue> {
    let position = |status| Status::ALL.iter().position(|known| *known == status);
    match key {
        SortKey::Start => Some(SortValue::Number(row.start as f64)),
        SortKey::Duration => Some(SortValue::Number((row.stop - row.start) as f64)),
        SortKey::Tags => (!row.tags.is_empty()).then(|| SortValue::Text(row.tags.join(" "))),
        SortKey::Confidence => row.confidence.map(SortValue::Number),
        SortKey::Status => position(row.status).map(|index| SortValue::Number(index as f64)),
        SortKey::Author => row.author.clone().map(SortValue::Text),
        SortKey::Catalogue => row.catalogue.clone().map(SortValue::Text),
        SortKey::Gap => row.gap.map(|gap| SortValue::Number(gap as f64)),
        SortKey::Attribute(key) => row.attributes.get(key).map(|value| match value {
            Value::Number(number) => SortValue::Number(number.as_f64().unwrap_or_default()),
            other => SortValue::Text(value_text(other)),
        }),
    }
}

fn event_row<T: ReadTxn>(mut record: EventRecord, origins: &mut OriginNames<'_, T>) -> Row {
    let author = record
        .author
        .take()
        .or_else(|| origins.name(record.origin.as_deref()?));
    let commented = model::comment(origins.txn, &record.uuid).is_some();
    let messages = origins.messages(&record.uuid);
    Row {
        author,
        commented,
        messages,
        gap: None,
        ..record_row(record)
    }
}

/// An event read from the server rather than the project: its origin's name is unknown.
pub fn record_row(record: EventRecord) -> Row {
    Row {
        uuid: Some(record.uuid),
        start: nanos(record.start),
        stop: nanos(record.stop),
        tags: record.tags,
        confidence: record.confidence,
        status: record.status,
        author: record.author,
        attributes: record.attributes,
        sources: Vec::new(),
        catalogue: None,
        commented: false,
        messages: 0,
        gap: None,
    }
}

/// An event found in the public catalogue named `catalogue`.
pub fn public_row(record: EventRecord, catalogue: String) -> Row {
    Row {
        catalogue: Some(catalogue),
        ..record_row(record)
    }
}

/// A room stores times as nanoseconds, so every time it gives back fits.
fn nanos(time: cocat_core::time::Timestamp) -> i64 {
    time.unix_nanos().unwrap_or_default()
}

/// The names of origins, looked up once each: thousands of events share a few.
struct OriginNames<'t, T> {
    txn: &'t T,
    names: HashMap<String, Option<String>>,
    /// Read once per table, on the first row that asks.
    messages: Option<HashMap<String, usize>>,
}

impl<'t, T: ReadTxn> OriginNames<'t, T> {
    fn new(txn: &'t T) -> Self {
        Self {
            txn,
            names: HashMap::new(),
            messages: None,
        }
    }

    fn messages(&mut self, event: &str) -> usize {
        let txn = self.txn;
        let sizes = self
            .messages
            .get_or_insert_with(|| model::thread_sizes(txn));
        sizes.get(event).copied().unwrap_or_default()
    }

    fn name(&mut self, id: &str) -> Option<String> {
        let txn = self.txn;
        self.names
            .entry(id.to_owned())
            .or_insert_with(|| model::origin(txn, id).map(|origin| origin.name))
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use cocat_core::model::Status;
    use serde_json::json;
    use yrs::Transact;

    use super::*;
    use crate::fixture::{DAY0, SECOND, room};

    fn uuids(rows: &[Row], order: &[usize]) -> Vec<String> {
        order
            .iter()
            .map(|&index| rows[index].uuid.clone().unwrap_or_default())
            .collect()
    }

    fn catalogue(uuid: &str) -> Vec<Row> {
        rows(&room().transact(), uuid).unwrap()
    }

    fn search(text: &str) -> Predicate {
        cocat_core::query::parse(text, &[]).unwrap()
    }

    #[test]
    fn all_events_are_the_projects_live_events() {
        let doc = room();
        let rows = all_rows(&doc.transact()).unwrap();
        let ids: Vec<_> = rows.iter().filter_map(|row| row.uuid.clone()).collect();
        assert_eq!(ids, ["e1", "e2", "e3"], "e4 is in the trash");
    }

    #[test]
    fn a_search_keeps_the_rows_a_smart_catalogue_would() {
        let doc = room();
        let txn = doc.transact();
        let rows = rows(&txn, "c-static").unwrap();
        let kept = matching(&txn, &rows, &search("confidence:>=0.9")).unwrap();
        assert_eq!(uuids(&rows, &kept), ["e3"]);
    }

    #[test]
    fn a_comparisons_rows_carry_their_gap_and_the_table_shows_it() {
        use crate::compare::{Kept, rule};
        let doc = room();
        let compared = rule("c-static", "c-smart", Kept::Gaps, 0.0);
        let made =
            crate::edit::new_smart_catalogue(&mut doc.transact_mut(), "Gaps", "me", &compared)
                .unwrap();
        let txn = doc.transact();
        let rows = rows(&txn, &made).unwrap();
        assert!(!rows.is_empty() && rows.iter().all(|row| row.gap.is_some()));
        let order: Vec<usize> = (0..rows.len()).collect();
        assert!(fixed_columns(&rows, &order, &SortKey::Start).contains(&SortKey::Gap));
        let plain = catalogue("c-static");
        let order: Vec<usize> = (0..plain.len()).collect();
        assert!(!fixed_columns(&plain, &order, &SortKey::Start).contains(&SortKey::Gap));
    }

    #[test]
    fn the_keys_step_through_the_rows_in_table_order() {
        let rows = catalogue("c-static");
        let order: Vec<usize> = (0..rows.len()).rev().collect();
        assert_eq!(
            stepped(&rows, &order, None, true),
            Some(0),
            "none picked: the first"
        );
        let first = &rows[order[0]];
        assert_eq!(stepped(&rows, &order, Some(first), true), Some(1));
        assert_eq!(
            stepped(&rows, &order, Some(first), false),
            Some(0),
            "stays at the top"
        );
        let edited = Row {
            start: first.start + 1,
            ..first.clone()
        };
        assert_eq!(
            stepped(&rows, &order, Some(&edited), true),
            Some(1),
            "an event is found by its uuid, even edited since"
        );
        assert_eq!(stepped(&rows, &[], Some(first), true), None);
    }

    #[test]
    fn a_row_counts_its_events_messages() {
        let doc = room();
        for text in ["one", "two"] {
            let message = model::NewMessage {
                event: "e1".into(),
                author: "a@x.org".into(),
                at: 1,
                text: text.into(),
                mentions: Vec::new(),
                reply_to: None,
            };
            model::post_message(&mut doc.transact_mut(), message).unwrap();
        }
        let txn = doc.transact();
        let counted: Vec<(Option<String>, usize)> = rows(&txn, "c-static")
            .unwrap()
            .into_iter()
            .map(|row| (row.uuid, row.messages))
            .filter(|(_, messages)| *messages > 0)
            .collect();
        assert_eq!(counted, [(Some("e1".into()), 2)]);
    }

    #[test]
    fn a_row_says_whether_its_event_has_a_comment() {
        let doc = room();
        model::set_comment(&mut doc.transact_mut(), "e1", Some("check the field"));
        let txn = doc.transact();
        let commented: Vec<(Option<String>, bool)> = rows(&txn, "c-static")
            .unwrap()
            .into_iter()
            .map(|row| (row.uuid, row.commented))
            .collect();
        assert!(
            commented.contains(&(Some("e1".into()), true)),
            "{commented:?}"
        );
        assert!(
            commented.iter().filter(|(_, has)| *has).count() == 1,
            "{commented:?}"
        );
    }

    #[test]
    fn a_preview_holds_the_picked_events_and_what_the_search_finds() {
        let doc = room();
        let txn = doc.transact();
        let ids = |rows: Vec<Row>| -> Vec<String> {
            rows.into_iter().filter_map(|row| row.uuid).collect()
        };
        let found = preview_rows(&txn, "c-static", Some(&search("status:preliminary"))).unwrap();
        assert_eq!(ids(found), ["e1", "e2", "e3"], "e4 is picked but deleted");
        let picked = preview_rows(&txn, "c-static", None).unwrap();
        assert_eq!(ids(picked), ["e1", "e3"]);
    }

    #[test]
    fn a_search_finds_live_events_in_all_the_project_or_one_catalogue() {
        let doc = room();
        let txn = doc.transact();
        let ids = |rows: Vec<Row>| -> Vec<String> {
            rows.into_iter().filter_map(|row| row.uuid).collect()
        };
        let everywhere = search_rows(&txn, &search("tag:sw"), None).unwrap();
        assert_eq!(ids(everywhere), ["e1", "e2", "e3"], "e4 is deleted");
        let within = search_rows(&txn, &search("tag:sw"), Some("c-static")).unwrap();
        assert_eq!(ids(within), ["e1", "e3"]);
    }

    #[test]
    fn a_static_catalogue_lists_its_live_events_in_time_order() {
        let rows = catalogue("c-static");
        assert_eq!(uuids(&rows, &[0, 1]), ["e1", "e3"]);
        assert_eq!(
            rows[0],
            Row {
                uuid: Some("e1".into()),
                start: DAY0 + (14 * 3600 + 2 * 60 + 11) * SECOND,
                stop: DAY0 + (14 * 3600 + 2 * 60 + 52) * SECOND,
                tags: vec!["sheath".into(), "sw".into()],
                confidence: Some(0.82),
                status: Status::Confirmed,
                author: Some("alexis.jeandet".into()),
                attributes: json!({"spacecraft": "MMS1", "amplitude": 2.4})
                    .as_object()
                    .cloned()
                    .unwrap(),
                sources: Vec::new(),
                catalogue: None,
                commented: false,
                messages: 0,
                gap: None,
            }
        );
    }

    #[test]
    fn an_event_without_an_author_shows_what_made_it() {
        let rows = catalogue("c-smart");
        assert_eq!(rows[1].uuid.as_deref(), Some("e2"));
        assert_eq!(rows[1].author.as_deref(), Some("sw-finder"));
    }

    #[test]
    fn derived_intervals_are_rows_without_a_uuid_with_their_sources() {
        let rows = catalogue("c-merged");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].uuid, None);
        assert_eq!(rows[0].sources, ["e1", "e2"]);
        assert_eq!(rows[0].start, DAY0 + (14 * 3600 + 2 * 60 + 11) * SECOND);
        assert_eq!(rows[1].sources, ["e3"]);
    }

    #[test]
    fn a_rule_that_fails_gives_the_core_error() {
        let error = rows(&room().transact(), "c-loop").unwrap_err();
        assert_eq!(
            error.to_string(),
            "the rule reaches catalogue c-loop again through itself"
        );
    }

    #[test]
    fn an_unknown_catalogue_has_no_rows() {
        assert!(catalogue("nope").is_empty());
    }

    #[test]
    fn one_event_reads_as_the_row_a_list_shows() {
        let doc = room();
        let one = event(&doc.transact(), "e2").unwrap();
        assert_eq!(one, catalogue("c-smart")[1]);
        assert_eq!(event(&doc.transact(), "nope"), None);
    }

    #[test]
    fn the_trash_lists_the_trashed_events() {
        let rows = trash_rows(&room().transact());
        assert_eq!(uuids(&rows, &[0]), ["e4"]);
        assert_eq!(rows.len(), 1);
    }

    fn filtered(query: &str) -> Vec<String> {
        let rows = catalogue("c-smart");
        uuids(&rows, &filter(&rows, query))
    }

    #[test]
    fn the_filter_matches_tags_status_author_and_attribute_values() {
        assert_eq!(filtered("burst"), ["e3"]);
        assert_eq!(filtered("preliminary"), ["e2"]);
        assert_eq!(filtered("lavraud"), ["e3"]);
        assert_eq!(filtered("mms2"), ["e2"]);
        assert_eq!(filtered("SW"), ["e1", "e2", "e3"]);
    }

    #[test]
    fn every_word_of_the_filter_must_match() {
        assert_eq!(filtered("sw mms1"), ["e1"]);
        assert!(filtered("burst mms1").is_empty());
    }

    #[test]
    fn the_filter_matches_the_start_by_its_prefix() {
        assert_eq!(filtered("2019-11-05"), ["e2"]);
        assert_eq!(filtered("2019-11-03 14:02"), ["e1"]);
        assert!(filtered("14:02").is_empty());
    }

    #[test]
    fn an_empty_filter_keeps_everything() {
        assert_eq!(filtered("  "), ["e1", "e2", "e3"]);
    }

    fn sorted(key: SortKey, descending: bool) -> Vec<String> {
        let rows = catalogue("c-smart");
        let mut order = filter(&rows, "");
        sort(&rows, &mut order, &key, descending);
        uuids(&rows, &order)
    }

    #[test]
    fn rows_sort_by_any_column_both_ways() {
        assert_eq!(sorted(SortKey::Duration, true), ["e3", "e1", "e2"]);
        assert_eq!(sorted(SortKey::Confidence, false), ["e2", "e1", "e3"]);
        assert_eq!(sorted(SortKey::Author, false), ["e1", "e3", "e2"]);
        assert_eq!(sorted(SortKey::Status, false), ["e2", "e1", "e3"]);
        assert_eq!(sorted(SortKey::Start, true), ["e3", "e2", "e1"]);
    }

    #[test]
    fn rows_without_the_value_sort_last_both_ways() {
        let key = || SortKey::Attribute("spacecraft".into());
        assert_eq!(sorted(key(), false), ["e1", "e2", "e3"]);
        assert_eq!(sorted(key(), true), ["e2", "e1", "e3"]);
    }

    #[test]
    fn the_attribute_columns_are_every_key_the_rows_hold() {
        let rows = catalogue("c-smart");
        assert_eq!(attribute_keys(&rows), ["amplitude", "region", "spacecraft"]);
    }

    fn plain(uuid: &str) -> Row {
        Row {
            uuid: Some(uuid.into()),
            start: 0,
            stop: 1,
            tags: Vec::new(),
            confidence: None,
            status: Status::Confirmed,
            author: None,
            attributes: serde_json::Map::new(),
            sources: Vec::new(),
            catalogue: None,
            commented: false,
            messages: 0,
            gap: None,
        }
    }

    #[test]
    fn a_column_no_shown_event_fills_is_left_out_unless_it_sorts() {
        let mut tagged = plain("a");
        tagged.tags = vec!["mms".into()];
        let rows = [plain("b"), tagged];
        let shown = |order: &[usize], sorted: SortKey| fixed_columns(&rows, order, &sorted);
        use SortKey::*;
        assert_eq!(shown(&[0, 1], Start), [Start, Duration, Tags]);
        assert_eq!(
            shown(&[0], Start),
            [Start, Duration],
            "only what the view shows counts"
        );
        assert_eq!(
            shown(&[0], Author),
            [Start, Duration, Author],
            "the sorted column stays"
        );
        assert_eq!(
            shown(&[], Start),
            [Start, Duration, Tags, Confidence, Status, Author],
            "an empty table keeps its header"
        );
    }

    #[test]
    fn a_column_where_every_event_says_the_same_goes_into_the_note() {
        let mut instant = plain("a");
        instant.stop = instant.start;
        let mut reviewed = plain("b");
        reviewed.status = model::Status::Reviewed;
        let rows = [instant.clone(), reviewed, instant];
        let shown = |order: &[usize]| fixed_columns(&rows, order, &SortKey::Start);
        use SortKey::*;
        assert_eq!(shown(&[0, 1]), [Start, Duration, Status]);
        assert_eq!(shown(&[0, 2]), [Start]);
        assert_eq!(
            alike(&rows, &[0, 2], &shown(&[0, 2])).as_deref(),
            Some("Every event here is confirmed and an instant.")
        );
        assert_eq!(
            alike(&rows, &[1], &shown(&[1])).as_deref(),
            Some("Every event here is reviewed.")
        );
        assert_eq!(alike(&rows, &[0, 1], &shown(&[0, 1])), None);
        assert_eq!(
            fixed_columns(&rows, &[0, 2], &Status),
            [Start, Status],
            "the sorted column stays"
        );
    }

    #[test]
    fn a_search_filters_public_rows_by_what_they_show() {
        let doc = room();
        let at = Timestamp::from_unix_nanos(0).unwrap();
        let mut shock = EventRecord::new("p1", at, at);
        shock.tags = vec!["shock".into()];
        let rows = [
            public_row(shock, "Shocks".into()),
            public_row(EventRecord::new("p2", at, at), "Shocks".into()),
        ];
        let kept = matching(&doc.transact(), &rows, &search("tag:shock")).unwrap();
        assert_eq!(kept, [0]);
    }

    #[test]
    fn events_found_in_the_public_catalogues_name_theirs_in_a_column() {
        let at = Timestamp::from_unix_nanos(0).unwrap();
        let mut found = public_row(EventRecord::new("p", at, at), "DONKI CMEs".into());
        found.tags = vec!["cme".into()];
        let rows = [found];
        let columns = fixed_columns(&rows, &[0], &SortKey::Start);
        assert_eq!(
            columns,
            [SortKey::Start, SortKey::Catalogue, SortKey::Tags],
            "an instant has no duration, one status for all goes in the note"
        );
        assert!(!fixed_columns(&rows, &[], &SortKey::Catalogue).contains(&SortKey::Catalogue));
        assert_eq!(
            left_out(&columns).as_deref(),
            Some("No confidence or author in these events.")
        );
    }

    #[test]
    fn the_table_says_which_columns_it_left_out() {
        use SortKey::*;
        assert_eq!(
            left_out(&[Start, Duration, Tags, Confidence, Status, Author]),
            None
        );
        assert_eq!(
            left_out(&[Start, Duration, Status]).as_deref(),
            Some("No tags, confidence or author in these events.")
        );
        assert_eq!(
            left_out(&[Start, Duration, Tags, Status, Author]).as_deref(),
            Some("No confidence in these events.")
        );
        assert_eq!(
            left_out(&[Start, Duration, Status, Author]).as_deref(),
            Some("No tags or confidence in these events.")
        );
    }
}
