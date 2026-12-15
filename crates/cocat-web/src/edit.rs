//! The page's writes. Each takes the caller's transaction, so one edit is one transaction,
//! and checks everything it was given before it writes anything: a refused edit leaves the
//! room as it was.

use cocat_core::model::{self, EventField, EventRecord, Hop, NewCatalogue, Status, WriteError};
use cocat_core::rules::{self, RuleError};
use cocat_core::time::Timestamp;
use serde_json::{Map, Value};
use thiserror::Error;
use yrs::{ReadTxn, TransactionMut};

use crate::catalogues::DESCRIPTION;
use crate::format::time_text;
use crate::rule_text::describe;
use crate::session::RoomConfig;

const MINUTE: i64 = 60 * 1_000_000_000;

#[derive(Debug, Error)]
pub enum EditError {
    #[error("this event is no longer in the project")]
    NoEvent,
    #[error("this catalogue is no longer in the project")]
    NoCatalogue,
    #[error("{0} is not a status an event can be given here")]
    Status(String),
    #[error("{0:?} is not a number")]
    Number(String),
    #[error("{0:?} is not a time: write it as 2019-11-03 14:02:11")]
    Time(String),
    #[error("the stop is before the start")]
    StopBeforeStart,
    #[error("an attribute needs a name")]
    NoKey,
    #[error("a catalogue needs a name")]
    NoName,
    #[error("the rule is not JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Rule(#[from] RuleError),
    #[error(transparent)]
    Search(#[from] cocat_core::query::QueryError),
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error(transparent)]
    Link(#[from] model::LinkError),
    #[error("this link is no longer in the project")]
    NoLink,
}

/// The statuses a person picks from: `deleted` is the trash's, reached by trashing.
pub const STATUSES: [Status; 5] = [
    Status::Preliminary,
    Status::Confirmed,
    Status::Reviewed,
    Status::Final,
    Status::Rejected,
];

pub fn set_status(txn: &mut TransactionMut<'_>, uuid: &str, name: &str) -> Result<(), EditError> {
    let status = Status::from_name(name)
        .filter(|status| STATUSES.contains(status))
        .ok_or_else(|| EditError::Status(name.to_owned()))?;
    set_field(txn, uuid, &EventField::Status(status))
}

/// An empty text removes the confidence.
pub fn set_confidence(
    txn: &mut TransactionMut<'_>,
    uuid: &str,
    text: &str,
) -> Result<(), EditError> {
    let text = text.trim();
    let confidence = match text {
        "" => None,
        _ => Some(
            text.parse::<f64>()
                .map_err(|_| EditError::Number(text.to_owned()))?,
        ),
    };
    set_field(txn, uuid, &EventField::Confidence(confidence))
}

/// Sets the range from the texts the panel shows. A text left as shown keeps the exact time
/// it shows to the second only.
pub fn set_range(
    txn: &mut TransactionMut<'_>,
    uuid: &str,
    start: &str,
    stop: &str,
) -> Result<(), EditError> {
    let record = existing(txn, uuid)?;
    let (start, stop) = (time_or(start, record.start)?, time_or(stop, record.stop)?);
    if stop < start {
        return Err(EditError::StopBeforeStart);
    }
    found(
        model::set_event_range(txn, uuid, start, stop)?,
        EditError::NoEvent,
    )
}

/// Adds the tags of a comma-separated list the event does not carry yet.
pub fn add_tags(txn: &mut TransactionMut<'_>, uuid: &str, list: &str) -> Result<(), EditError> {
    let mut tags = existing(txn, uuid)?.tags;
    tags.extend(tag_list(list));
    set_field(txn, uuid, &EventField::Tags(tags))
}

/// The tags of a comma-separated list, blanks dropped.
fn tag_list(list: &str) -> impl Iterator<Item = String> + '_ {
    list.split(',')
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned)
}

pub fn remove_tag(txn: &mut TransactionMut<'_>, uuid: &str, tag: &str) -> Result<(), EditError> {
    let mut tags = existing(txn, uuid)?.tags;
    tags.retain(|kept| kept != tag);
    set_field(txn, uuid, &EventField::Tags(tags))
}

/// A blank text removes the comment.
pub fn set_comment(txn: &mut TransactionMut<'_>, uuid: &str, text: &str) -> Result<(), EditError> {
    let text = text.trim();
    found(
        model::set_comment(txn, uuid, (!text.is_empty()).then_some(text)),
        EditError::NoEvent,
    )
}

/// What the event panel may change of an event, as it was before an edit: the edit's undo
/// puts it back.
#[derive(Debug, Clone, PartialEq)]
pub struct Before {
    record: EventRecord,
    comment: Option<String>,
}

pub fn before<T: ReadTxn>(txn: &T, uuid: &str) -> Option<Before> {
    Some(Before {
        record: model::event(txn, uuid)?,
        comment: model::comment(txn, uuid),
    })
}

/// Puts back what [`before`] read, one field at a time and only where it differs: what
/// someone else changed meanwhile in another field stays.
pub fn put_back(txn: &mut TransactionMut<'_>, before: &Before) -> Result<(), EditError> {
    let was = &before.record;
    let uuid = was.uuid.as_str();
    let now = existing(txn, uuid)?;
    if (now.start, now.stop) != (was.start, was.stop) {
        model::set_event_range(txn, uuid, was.start, was.stop)?;
    }
    let fields = [
        (now.status != was.status, EventField::Status(was.status)),
        (
            now.confidence != was.confidence,
            EventField::Confidence(was.confidence),
        ),
        (now.tags != was.tags, EventField::Tags(was.tags.clone())),
    ];
    for (_, field) in fields.iter().filter(|(changed, _)| *changed) {
        set_field(txn, uuid, field)?;
    }
    put_back_attributes(txn, uuid, &now.attributes, &was.attributes)?;
    if model::comment(txn, uuid) != before.comment {
        model::set_comment(txn, uuid, before.comment.as_deref());
    }
    Ok(())
}

fn put_back_attributes(
    txn: &mut TransactionMut<'_>,
    uuid: &str,
    now: &Map<String, Value>,
    was: &Map<String, Value>,
) -> Result<(), EditError> {
    let added: Vec<String> = now
        .keys()
        .filter(|key| !was.contains_key(*key))
        .cloned()
        .collect();
    if !added.is_empty() {
        model::remove_event_attributes(txn, uuid, &added);
    }
    let changed: Map<String, Value> = was
        .iter()
        .filter(|(key, value)| now.get(*key) != Some(value))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    if !changed.is_empty() {
        model::set_event_attributes(txn, uuid, &changed)?;
    }
    Ok(())
}

/// What a typed attribute value means: JSON when it reads as JSON (`2.4`, `true`,
/// `"2.4"`), else the text itself.
pub fn attribute_value(text: &str) -> Value {
    let text = text.trim();
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()))
}

pub fn set_attribute(
    txn: &mut TransactionMut<'_>,
    uuid: &str,
    key: &str,
    value: &str,
) -> Result<(), EditError> {
    let key = key.trim();
    if key.is_empty() {
        return Err(EditError::NoKey);
    }
    let attributes = Map::from_iter([(key.to_owned(), attribute_value(value))]);
    model::set_event_attributes(txn, uuid, &attributes)?
        .map(drop)
        .ok_or(EditError::NoEvent)
}

pub fn remove_attribute(
    txn: &mut TransactionMut<'_>,
    uuid: &str,
    key: &str,
) -> Result<(), EditError> {
    found(
        model::remove_event_attributes(txn, uuid, &[key.to_owned()]),
        EditError::NoEvent,
    )
}

pub fn trash_event(txn: &mut TransactionMut<'_>, uuid: &str) -> Result<(), EditError> {
    found(model::delete_event(txn, uuid), EditError::NoEvent)
}

pub fn restore_event(txn: &mut TransactionMut<'_>, uuid: &str) -> Result<(), EditError> {
    found(model::restore_event(txn, uuid), EditError::NoEvent)
}

pub fn purge_event(txn: &mut TransactionMut<'_>, uuid: &str) -> Result<(), EditError> {
    found(model::purge_event(txn, uuid), EditError::NoEvent)
}

pub fn list_event(
    txn: &mut TransactionMut<'_>,
    catalogue: &str,
    event: &str,
) -> Result<(), EditError> {
    found(
        model::add_catalogue_events(txn, catalogue, &[event.to_owned()]),
        EditError::NoCatalogue,
    )
}

pub fn unlist_event(
    txn: &mut TransactionMut<'_>,
    catalogue: &str,
    event: &str,
) -> Result<(), EditError> {
    found(
        model::remove_catalogue_events(txn, catalogue, &[event.to_owned()]),
        EditError::NoCatalogue,
    )
}

/// A new event from a minute before `now` to a minute after, listed in `catalogue` when
/// one is given. Answers its uuid.
pub fn new_event(
    txn: &mut TransactionMut<'_>,
    catalogue: Option<&str>,
    now: Timestamp,
    author: &str,
) -> Result<String, EditError> {
    let shifted = |by: i64| {
        now.unix_nanos()
            .and_then(|nanos| Timestamp::from_unix_nanos(nanos + by))
            .ok_or(WriteError::Time(now))
    };
    let mut record = EventRecord::new(new_uuid(), shifted(-MINUTE)?, shifted(MINUTE)?);
    record.author = Some(author.to_owned());
    model::create_event(txn, &record)?;
    if let Some(catalogue) = catalogue {
        model::add_catalogue_events(txn, catalogue, &[record.uuid.clone()]);
    }
    Ok(record.uuid)
}

/// Answers the new catalogue's uuid.
pub fn new_catalogue(
    txn: &mut TransactionMut<'_>,
    name: &str,
    author: &str,
) -> Result<String, EditError> {
    let catalogue = named(name, author)?;
    model::create_catalogue(txn, &catalogue)?;
    Ok(catalogue.uuid)
}

/// The final catalogue `uuid` holding `events` and nothing else: made when missing, its old
/// events purged and itself out of the trash when deciding again.
pub fn write_final_catalogue(
    txn: &mut TransactionMut<'_>,
    uuid: &str,
    name: &str,
    author: &str,
    events: &[EventRecord],
) -> Result<(), EditError> {
    if model::catalogue(txn, uuid).is_none() {
        model::create_catalogue(txn, &final_catalogue(uuid, name, author))?;
    }
    for old in model::listed_events(txn, uuid) {
        model::purge_event(txn, &old);
    }
    model::restore_catalogue(txn, uuid);
    for event in events {
        model::create_event(txn, event)?;
    }
    let uuids: Vec<String> = events.iter().map(|event| event.uuid.clone()).collect();
    model::add_catalogue_events(txn, uuid, &uuids);
    Ok(())
}

/// The rule a text holds, when it is JSON and a rule.
pub fn check_rule(text: &str) -> Result<Value, EditError> {
    let rule: Value = serde_json::from_str(text)?;
    rules::parse(&rule)?;
    Ok(rule)
}

/// What the rule editor says of the text typed so far: the rule in words, or why it is not
/// one. `name` gives a catalogue's name from its uuid.
pub fn rule_preview(
    text: &str,
    name: &dyn Fn(&str) -> Option<String>,
) -> Result<String, EditError> {
    Ok(describe(&check_rule(text)?, name)?)
}

/// What the rule editor opens with: the catalogue's rule, or for a catalogue without one an
/// example to change, so "Add a rule" starts from something that reads.
pub fn rule_text(rule: Option<&Value>) -> String {
    let example = serde_json::json!({
        "filter": {"all": true},
        "where": {"cmp": ["confidence", ">=", 0.8]},
    });
    serde_json::to_string_pretty(rule.unwrap_or(&example)).unwrap_or_default()
}

pub fn set_rule(txn: &mut TransactionMut<'_>, uuid: &str, text: &str) -> Result<(), EditError> {
    let rule = check_rule(text)?;
    found(
        model::set_catalogue_rule(txn, uuid, Some(&rule))?,
        EditError::NoCatalogue,
    )
}

/// A smart catalogue named `name` with `rule`. Answers its uuid.
pub fn new_smart_catalogue(
    txn: &mut TransactionMut<'_>,
    name: &str,
    author: &str,
    rule: &Value,
) -> Result<String, EditError> {
    let uuid = new_catalogue(txn, name, author)?;
    replace_rule(txn, &uuid, rule)?;
    Ok(uuid)
}

/// A smart catalogue named `name` whose search is `rule`, typed as `text`: it shows again
/// as typed. Answers its uuid.
pub fn new_smart_search(
    txn: &mut TransactionMut<'_>,
    name: &str,
    author: &str,
    rule: &Value,
    text: &str,
) -> Result<String, EditError> {
    let uuid = new_catalogue(txn, name, author)?;
    found(
        model::set_catalogue_search(txn, &uuid, rule, text.trim())?,
        EditError::NoCatalogue,
    )?;
    Ok(uuid)
}

/// Makes `text` the search of catalogue `uuid`, beside its picked events: it then also holds
/// every event the search finds in the project, or with `public` in the public catalogues,
/// which `catalogues` then names. An empty text removes its search.
pub fn save_search(
    txn: &mut TransactionMut<'_>,
    uuid: &str,
    text: &str,
    catalogues: &[(String, String)],
    public: bool,
) -> Result<(), EditError> {
    if text.trim().is_empty() {
        return remove_search(txn, uuid);
    }
    let predicate = cocat_core::query::parse(text, catalogues)?;
    let rule = match public {
        true => cocat_core::query::public_rule(&predicate),
        false => cocat_core::query::rule(&predicate, None),
    };
    found(
        model::set_catalogue_search(txn, uuid, &rule, text.trim())?,
        EditError::NoCatalogue,
    )
}

/// Catalogue `uuid` without its search: it keeps the events it lists and stops adding any.
pub fn remove_search(txn: &mut TransactionMut<'_>, uuid: &str) -> Result<(), EditError> {
    found(
        model::set_catalogue_rule(txn, uuid, None)?,
        EditError::NoCatalogue,
    )
}

pub fn replace_rule(
    txn: &mut TransactionMut<'_>,
    uuid: &str,
    rule: &Value,
) -> Result<(), EditError> {
    found(
        model::set_catalogue_rule(txn, uuid, Some(rule))?,
        EditError::NoCatalogue,
    )
}

/// A static catalogue named `name` listing what catalogue `uuid` holds now. Answers its uuid.
pub fn materialize(
    txn: &mut TransactionMut<'_>,
    uuid: &str,
    name: &str,
    project: &RoomConfig,
) -> Result<String, EditError> {
    let catalogue = named(name, &project.user_email)?;
    let smart = model::catalogue(txn, uuid).ok_or(EditError::NoCatalogue)?;
    let hop = Hop {
        project: project.room_id.clone(),
        project_name: project.room_name.clone(),
        catalogue: smart.uuid,
        catalogue_name: smart.name,
        version: None,
        at: Timestamp::now().unix_millis(),
        by: Some(project.user_email.clone()),
    };
    found(
        model::materialize(txn, uuid, &catalogue, hop)?,
        EditError::NoCatalogue,
    )?;
    Ok(catalogue.uuid)
}

/// Links catalogue `uuid`, named `name`, of `source` into `project`, which must be its
/// owner's own ("My catalogues": `personal`). Answers the link's id.
pub fn link_catalogue(
    txn: &mut TransactionMut<'_>,
    project: &RoomConfig,
    personal: bool,
    source: &crate::projects::Project,
    uuid: &str,
    name: &str,
) -> Result<String, EditError> {
    let link = model::NewLink {
        project: source.id.clone(),
        project_name: source.name.clone(),
        catalogue: uuid.to_owned(),
        name: name.to_owned(),
        by: Some(project.user_email.clone()),
        at: Timestamp::now().unix_millis(),
    };
    Ok(model::add_link(txn, &project.room_id, personal, link)?)
}

pub fn unlink(txn: &mut TransactionMut<'_>, id: &str) -> Result<(), EditError> {
    found(model::remove_link(txn, id), EditError::NoLink)
}

pub fn trash_catalogue(txn: &mut TransactionMut<'_>, uuid: &str) -> Result<(), EditError> {
    found(model::delete_catalogue(txn, uuid), EditError::NoCatalogue)
}

pub fn rename_catalogue(
    txn: &mut TransactionMut<'_>,
    uuid: &str,
    name: &str,
) -> Result<(), EditError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(EditError::NoName);
    }
    found(
        model::rename_catalogue(txn, uuid, name),
        EditError::NoCatalogue,
    )
}

fn catalogue_tags(txn: &TransactionMut<'_>, uuid: &str) -> Result<Vec<String>, EditError> {
    model::catalogue(txn, uuid)
        .map(|catalogue| catalogue.tags)
        .ok_or(EditError::NoCatalogue)
}

pub fn add_catalogue_tags(
    txn: &mut TransactionMut<'_>,
    uuid: &str,
    list: &str,
) -> Result<(), EditError> {
    let mut tags = catalogue_tags(txn, uuid)?;
    tags.extend(tag_list(list));
    found(
        model::set_catalogue_tags(txn, uuid, &tags),
        EditError::NoCatalogue,
    )
}

pub fn remove_catalogue_tag(
    txn: &mut TransactionMut<'_>,
    uuid: &str,
    tag: &str,
) -> Result<(), EditError> {
    let mut tags = catalogue_tags(txn, uuid)?;
    tags.retain(|kept| kept != tag);
    found(
        model::set_catalogue_tags(txn, uuid, &tags),
        EditError::NoCatalogue,
    )
}

pub fn set_catalogue_attribute(
    txn: &mut TransactionMut<'_>,
    uuid: &str,
    key: &str,
    value: &str,
) -> Result<(), EditError> {
    let key = key.trim();
    if key.is_empty() {
        return Err(EditError::NoKey);
    }
    let attributes = Map::from_iter([(key.to_owned(), attribute_value(value))]);
    found(
        model::set_catalogue_attributes(txn, uuid, &attributes)?,
        EditError::NoCatalogue,
    )
}

pub fn remove_catalogue_attribute(
    txn: &mut TransactionMut<'_>,
    uuid: &str,
    key: &str,
) -> Result<(), EditError> {
    found(
        model::remove_catalogue_attributes(txn, uuid, &[key.to_owned()]),
        EditError::NoCatalogue,
    )
}

/// The catalogue's `description` attribute, always kept as text; a blank one removes it.
pub fn set_description(
    txn: &mut TransactionMut<'_>,
    uuid: &str,
    text: &str,
) -> Result<(), EditError> {
    let text = text.trim();
    if text.is_empty() {
        return remove_catalogue_attribute(txn, uuid, DESCRIPTION);
    }
    let attributes = Map::from_iter([(DESCRIPTION.to_owned(), Value::String(text.to_owned()))]);
    found(
        model::set_catalogue_attributes(txn, uuid, &attributes)?,
        EditError::NoCatalogue,
    )
}

pub fn restore_catalogue(txn: &mut TransactionMut<'_>, uuid: &str) -> Result<(), EditError> {
    found(model::restore_catalogue(txn, uuid), EditError::NoCatalogue)
}

pub fn purge_catalogue(txn: &mut TransactionMut<'_>, uuid: &str) -> Result<(), EditError> {
    found(model::purge_catalogue(txn, uuid), EditError::NoCatalogue)
}

fn set_field(
    txn: &mut TransactionMut<'_>,
    uuid: &str,
    field: &EventField,
) -> Result<(), EditError> {
    found(
        model::set_event_field(txn, uuid, field)?,
        EditError::NoEvent,
    )
}

fn existing(txn: &TransactionMut<'_>, uuid: &str) -> Result<EventRecord, EditError> {
    model::event(txn, uuid).ok_or(EditError::NoEvent)
}

fn found(written: bool, missing: EditError) -> Result<(), EditError> {
    if written { Ok(()) } else { Err(missing) }
}

fn time_or(text: &str, current: Timestamp) -> Result<Timestamp, EditError> {
    if current.unix_nanos().map(time_text).as_deref() == Some(text.trim()) {
        return Ok(current);
    }
    Timestamp::parse(text).ok_or_else(|| EditError::Time(text.trim().to_owned()))
}

fn named(name: &str, author: &str) -> Result<NewCatalogue, EditError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(EditError::NoName);
    }
    Ok(NewCatalogue {
        uuid: new_uuid(),
        name: name.to_owned(),
        author: Some(author.to_owned()),
        ..NewCatalogue::default()
    })
}

fn final_catalogue(uuid: &str, name: &str, author: &str) -> NewCatalogue {
    NewCatalogue {
        uuid: uuid.to_owned(),
        name: name.to_owned(),
        author: Some(author.to_owned()),
        ..NewCatalogue::default()
    }
}

fn new_uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[cfg(test)]
mod tests {
    use cocat_core::model::{self, Status};
    use serde_json::json;
    use yrs::updates::decoder::Decode;
    use yrs::{Doc, ReadTxn, StateVector, Transact, Update};

    use cocat_core::role::Role;

    use super::*;
    use crate::fixture::{DAY0, SECOND, at, room};

    fn edited<R>(doc: &Doc, edit: impl FnOnce(&mut TransactionMut<'_>) -> R) -> R {
        edit(&mut doc.transact_mut())
    }

    #[test]
    fn an_edit_is_undone_field_by_field() {
        let doc = room();
        let was = before(&doc.transact(), "e1").unwrap();
        let comment = model::comment(&doc.transact(), "e1");
        edited(&doc, |txn| {
            set_range(txn, "e1", "2020-01-01 00:00:00", "2020-01-02 00:00:00").unwrap();
            set_status(txn, "e1", "rejected").unwrap();
            set_confidence(txn, "e1", "0.1").unwrap();
            add_tags(txn, "e1", "typo").unwrap();
            set_attribute(txn, "e1", "added", "1").unwrap();
            set_comment(txn, "e1", "oops").unwrap();
        });
        edited(&doc, |txn| put_back(txn, &was)).unwrap();
        let txn = doc.transact();
        assert_eq!(before(&txn, "e1").unwrap(), was);
        assert_eq!(model::comment(&txn, "e1"), comment);
    }

    #[test]
    fn an_undo_keeps_what_someone_else_changed_meanwhile() {
        let doc = room();
        let was = before(&doc.transact(), "e1").unwrap();
        edited(&doc, |txn| set_status(txn, "e1", "rejected")).unwrap();
        edited(&doc, |txn| set_comment(txn, "e1", "seen by bob")).unwrap();
        let mine_only = Before {
            comment: Some("seen by bob".into()),
            ..was
        };
        edited(&doc, |txn| put_back(txn, &mine_only)).unwrap();
        let txn = doc.transact();
        assert_eq!(model::comment(&txn, "e1").as_deref(), Some("seen by bob"));
        assert_ne!(model::event(&txn, "e1").unwrap().status, Status::Rejected);
    }

    #[test]
    fn deciding_again_rewrites_the_same_catalogue() {
        let doc = room();
        let final_event = |uuid: &str| {
            let mut record = event(&doc, "e1");
            record.uuid = uuid.to_owned();
            record
        };
        let first = [final_event("f1"), final_event("f2")];
        edited(&doc, |txn| {
            write_final_catalogue(txn, "c-final", "Spring", "ann@x.org", &first)
        })
        .unwrap();
        edited(&doc, |txn| model::delete_catalogue(txn, "c-final"));
        let again = [final_event("f3")];
        edited(&doc, |txn| {
            write_final_catalogue(txn, "c-final", "Spring", "ann@x.org", &again)
        })
        .unwrap();

        let txn = doc.transact();
        let finals: Vec<_> = model::all_catalogues(&txn)
            .into_iter()
            .filter(|catalogue| catalogue.name == "Spring")
            .collect();
        assert_eq!(finals.len(), 1);
        assert!(!finals[0].deleted);
        assert_eq!(finals[0].uuid, "c-final");
        assert_eq!(model::listed_events(&txn, "c-final"), ["f3"]);
        assert!(model::event(&txn, "f1").is_none());
        assert!(model::event(&txn, "e1").is_some());
    }

    fn project() -> RoomConfig {
        RoomConfig {
            room_id: "lab".into(),
            room_name: "Lab".into(),
            role: Role::Owner,
            ws_url: "wss://cocat.example.org/room/lab".into(),
            api_url: "https://cocat.example.org/api".into(),
            user_email: "ann@example.org".into(),
            admin: false,
            files: false,
            file_max: None,
        }
    }

    fn event(doc: &Doc, uuid: &str) -> model::EventRecord {
        model::event(&doc.transact(), uuid).unwrap()
    }

    /// An edit refused by its validation leaves the room as it was.
    fn refused(
        doc: &Doc,
        edit: impl FnOnce(&mut TransactionMut<'_>) -> Result<(), EditError>,
    ) -> String {
        let before = doc.transact().state_vector();
        let error = edited(doc, edit).unwrap_err().to_string();
        assert_eq!(doc.transact().state_vector(), before, "{error}");
        error
    }

    #[test]
    fn the_status_is_set_by_its_name() {
        let doc = room();
        edited(&doc, |txn| set_status(txn, "e1", "reviewed")).unwrap();
        assert_eq!(event(&doc, "e1").status, Status::Reviewed);
    }

    #[test]
    fn an_unknown_status_writes_nothing() {
        let doc = room();
        let error = refused(&doc, |txn| set_status(txn, "e1", "deleted"));
        assert_eq!(error, "deleted is not a status an event can be given here");
    }

    #[test]
    fn the_confidence_is_a_number_between_0_and_1_or_nothing() {
        let doc = room();
        edited(&doc, |txn| set_confidence(txn, "e1", " 0.9 ")).unwrap();
        assert_eq!(event(&doc, "e1").confidence, Some(0.9));
        edited(&doc, |txn| set_confidence(txn, "e1", "")).unwrap();
        assert_eq!(event(&doc, "e1").confidence, None);
    }

    #[test]
    fn a_confidence_outside_0_and_1_writes_nothing() {
        let doc = room();
        let error = refused(&doc, |txn| set_confidence(txn, "e1", "1.5"));
        assert_eq!(error, "confidence 1.5 is not between 0 and 1");
        let error = refused(&doc, |txn| set_confidence(txn, "e1", "high"));
        assert_eq!(error, "\"high\" is not a number");
    }

    #[test]
    fn the_range_is_set_from_its_texts() {
        let doc = room();
        edited(&doc, |txn| {
            set_range(txn, "e1", "2019-11-03 14:00:00", "2019-11-03 14:05:00")
        })
        .unwrap();
        let record = event(&doc, "e1");
        assert_eq!(record.start, at(DAY0 + 14 * 3600 * SECOND));
        assert_eq!(record.stop, at(DAY0 + (14 * 3600 + 300) * SECOND));
    }

    #[test]
    fn a_range_text_left_as_shown_keeps_its_exact_time() {
        let doc = room();
        let precise = at(DAY0 + 14 * 3600 * SECOND + 250_000_000);
        edited(&doc, |txn| {
            model::set_event_range(txn, "e1", precise, at(DAY0 + 15 * 3600 * SECOND))
        })
        .unwrap();
        edited(&doc, |txn| {
            set_range(txn, "e1", "2019-11-03 14:00:00", "2019-11-03 16:00:00")
        })
        .unwrap();
        assert_eq!(event(&doc, "e1").start, precise);
    }

    #[test]
    fn a_stop_before_its_start_writes_nothing() {
        let doc = room();
        let error = refused(&doc, |txn| {
            set_range(txn, "e1", "2019-11-03 14:00:00", "2019-11-03 13:00:00")
        });
        assert_eq!(error, "the stop is before the start");
    }

    #[test]
    fn a_time_that_does_not_read_writes_nothing() {
        let doc = room();
        let error = refused(&doc, |txn| {
            set_range(txn, "e1", "yesterday", "2019-11-03 13:00:00")
        });
        assert_eq!(
            error,
            "\"yesterday\" is not a time: write it as 2019-11-03 14:02:11"
        );
    }

    #[test]
    fn tags_are_added_from_a_comma_list_once_each_and_removed_one_by_one() {
        let doc = room();
        edited(&doc, |txn| add_tags(txn, "e1", "burst, sw ,, kaw")).unwrap();
        assert_eq!(event(&doc, "e1").tags, ["burst", "kaw", "sheath", "sw"]);
        edited(&doc, |txn| remove_tag(txn, "e1", "sheath")).unwrap();
        assert_eq!(event(&doc, "e1").tags, ["burst", "kaw", "sw"]);
    }

    #[test]
    fn the_comment_is_set_and_an_empty_one_removed() {
        let doc = room();
        edited(&doc, |txn| set_comment(txn, "e1", "Clear crossing")).unwrap();
        assert_eq!(
            model::comment(&doc.transact(), "e1").as_deref(),
            Some("Clear crossing")
        );
        edited(&doc, |txn| set_comment(txn, "e1", "  ")).unwrap();
        assert_eq!(model::comment(&doc.transact(), "e1"), None);
    }

    #[test]
    fn attribute_values_read_as_json_else_as_text() {
        assert_eq!(attribute_value("2.4"), json!(2.4));
        assert_eq!(attribute_value("true"), json!(true));
        assert_eq!(attribute_value("\"2.4\""), json!("2.4"));
        assert_eq!(attribute_value(" MMS1 "), json!("MMS1"));
    }

    #[test]
    fn attributes_are_added_changed_and_removed() {
        let doc = room();
        edited(&doc, |txn| {
            set_attribute(txn, "e1", " region ", "foreshock")
        })
        .unwrap();
        edited(&doc, |txn| set_attribute(txn, "e1", "amplitude", "3.1")).unwrap();
        edited(&doc, |txn| remove_attribute(txn, "e1", "spacecraft")).unwrap();
        assert_eq!(
            json!(event(&doc, "e1").attributes),
            json!({"region": "foreshock", "amplitude": 3.1})
        );
    }

    #[test]
    fn an_attribute_without_a_name_writes_nothing() {
        let doc = room();
        let error = refused(&doc, |txn| set_attribute(txn, "e1", " ", "1"));
        assert_eq!(error, "an attribute needs a name");
    }

    #[test]
    fn an_edit_of_an_event_the_room_lost_says_so() {
        let doc = room();
        let error = refused(&doc, |txn| set_status(txn, "gone", "final"));
        assert_eq!(error, "this event is no longer in the project");
    }

    #[test]
    fn an_event_goes_to_the_trash_comes_back_and_is_purged() {
        let doc = room();
        edited(&doc, |txn| trash_event(txn, "e1")).unwrap();
        assert_eq!(event(&doc, "e1").status, Status::Deleted);
        edited(&doc, |txn| restore_event(txn, "e1")).unwrap();
        assert_eq!(event(&doc, "e1").status, Status::Confirmed);
        edited(&doc, |txn| purge_event(txn, "e1")).unwrap();
        assert!(model::event(&doc.transact(), "e1").is_none());
    }

    #[test]
    fn an_event_is_listed_in_and_taken_out_of_a_catalogue() {
        let doc = room();
        edited(&doc, |txn| list_event(txn, "c-static", "e2")).unwrap();
        assert_eq!(model::event_catalogues(&doc.transact(), "e2"), ["c-static"]);
        edited(&doc, |txn| unlist_event(txn, "c-static", "e2")).unwrap();
        assert!(model::event_catalogues(&doc.transact(), "e2").is_empty());
    }

    #[test]
    fn a_new_event_spans_a_minute_each_side_of_now_in_the_catalogue() {
        let doc = room();
        let now = at(DAY0 + 10 * SECOND * 3600);
        let uuid = edited(&doc, |txn| {
            new_event(txn, Some("c-static"), now, "ann@example.org")
        })
        .unwrap();
        let record = event(&doc, &uuid);
        assert_eq!(record.start, at(DAY0 + (10 * 3600 - 60) * SECOND));
        assert_eq!(record.stop, at(DAY0 + (10 * 3600 + 60) * SECOND));
        assert_eq!(record.author.as_deref(), Some("ann@example.org"));
        assert_eq!(
            model::event_catalogues(&doc.transact(), &uuid),
            ["c-static"]
        );
    }

    #[test]
    fn a_new_catalogue_needs_a_name() {
        let doc = room();
        let uuid = edited(&doc, |txn| {
            new_catalogue(txn, " Quiet times ", "ann@example.org")
        })
        .unwrap();
        let catalogue = model::catalogue(&doc.transact(), &uuid).unwrap();
        assert_eq!(catalogue.name, "Quiet times");
        assert_eq!(catalogue.author.as_deref(), Some("ann@example.org"));
        let error = refused(&doc, |txn| {
            new_catalogue(txn, "  ", "ann@example.org").map(drop)
        });
        assert_eq!(error, "a catalogue needs a name");
    }

    #[test]
    fn a_new_rule_starts_from_an_example_that_reads() {
        let text = rule_text(None);

        assert_eq!(
            rule_preview(&text, &|_| None).unwrap(),
            rule_preview(
                r#"{"filter": {"all": true}, "where": {"cmp": ["confidence", ">=", 0.8]}}"#,
                &|_| None
            )
            .unwrap()
        );
    }

    #[test]
    fn an_existing_rule_opens_as_itself() {
        let rule = json!({"filter": {"all": true}, "where": {"contains": ["tags", "shock"]}});

        assert_eq!(check_rule(&rule_text(Some(&rule))).unwrap(), rule);
    }

    #[test]
    fn a_rule_is_checked_before_it_is_saved() {
        let rule =
            check_rule(r#"{"filter": {"all": true}, "where": {"contains": ["tags", "sw"]}}"#);
        assert_eq!(
            rule.unwrap(),
            json!({"filter": {"all": true}, "where": {"contains": ["tags", "sw"]}})
        );
        assert_eq!(
            check_rule(r#"{"filter": {"all": true}"#)
                .unwrap_err()
                .to_string(),
            "the rule is not JSON: EOF while parsing an object at line 1 column 24"
        );
        assert_eq!(
            check_rule(r#"{"filter": {"all": false}}"#)
                .unwrap_err()
                .to_string(),
            "rule.filter.all: \"all\" must be true"
        );
    }

    #[test]
    fn a_rule_being_typed_reads_in_words_or_gives_its_error() {
        let name = |uuid: &str| (uuid == "c-static").then(|| "Bow shock crossings".to_owned());
        assert_eq!(
            rule_preview(r#"{"catalogue": "c-static"}"#, &name).unwrap(),
            "“Bow shock crossings”"
        );
        assert!(rule_preview("[", &name).is_err());
    }

    #[test]
    fn a_valid_rule_is_saved_and_an_invalid_one_writes_nothing() {
        let doc = room();
        edited(&doc, |txn| {
            set_rule(txn, "c-smart", r#"{"catalogue": "c-static"}"#)
        })
        .unwrap();
        let rule = model::catalogue(&doc.transact(), "c-smart").unwrap().rule;
        assert_eq!(rule, Some(json!({"catalogue": "c-static"})));
        refused(&doc, |txn| set_rule(txn, "c-smart", "{"));
    }

    #[test]
    fn materializing_makes_a_static_catalogue_of_the_members() {
        let doc = room();
        let uuid = edited(&doc, |txn| {
            materialize(txn, "c-smart", "Waves, frozen", &project())
        })
        .unwrap();
        let catalogue = model::catalogue(&doc.transact(), &uuid).unwrap();
        assert_eq!(catalogue.name, "Waves, frozen");
        assert_eq!(catalogue.rule, None);
        assert_eq!(catalogue.event_count, 3);
    }

    #[test]
    fn a_frozen_catalogue_records_the_smart_one_and_who_froze_it() {
        let doc = room();
        let uuid = edited(&doc, |txn| {
            materialize(txn, "c-smart", "Waves, frozen", &project())
        })
        .unwrap();
        let [hop] = model::catalogue(&doc.transact(), &uuid)
            .unwrap()
            .copied_from
            .try_into()
            .unwrap();
        assert_eq!(
            (hop.project.as_str(), hop.project_name.as_str()),
            ("lab", "Lab")
        );
        assert_eq!(hop.catalogue, "c-smart");
        assert_eq!(hop.version, None);
        assert!(hop.at > 0);
        assert_eq!(hop.by.as_deref(), Some("ann@example.org"));
    }

    #[test]
    fn a_catalogue_gets_tags_attributes_and_a_description_of_its_own() {
        let doc = room();
        let read = || model::catalogue(&doc.transact(), "c-static").unwrap();
        edited(&doc, |txn| {
            add_catalogue_tags(txn, "c-static", "mms, bow shock")
        })
        .unwrap();
        edited(&doc, |txn| remove_catalogue_tag(txn, "c-static", "mms")).unwrap();
        edited(&doc, |txn| {
            set_catalogue_attribute(txn, "c-static", "mission", "MMS")
        })
        .unwrap();
        edited(&doc, |txn| {
            set_description(txn, "c-static", "  2.5\nSeen by MMS1. ")
        })
        .unwrap();
        let catalogue = read();
        assert_eq!(catalogue.tags, ["bow shock"]);
        assert_eq!(catalogue.attributes["mission"], json!("MMS"));
        assert_eq!(
            crate::catalogues::description(&catalogue.attributes).as_deref(),
            Some("2.5\nSeen by MMS1."),
            "a description stays text, even when it reads as a number"
        );
        assert_eq!(
            crate::catalogues::attribute_rows(&catalogue.attributes),
            [("mission".to_owned(), "MMS".to_owned())],
            "the description has a field of its own"
        );
        edited(&doc, |txn| set_description(txn, "c-static", "  ")).unwrap();
        edited(&doc, |txn| {
            remove_catalogue_attribute(txn, "c-static", "mission")
        })
        .unwrap();
        assert!(read().attributes.is_empty());
        assert!(matches!(
            edited(&doc, |txn| set_catalogue_attribute(
                txn, "c-static", " ", "x"
            )),
            Err(EditError::NoKey)
        ));
        assert!(matches!(
            edited(&doc, |txn| add_catalogue_tags(txn, "missing", "x")),
            Err(EditError::NoCatalogue)
        ));
    }

    #[test]
    fn a_catalogue_is_renamed_and_a_blank_name_is_refused() {
        let doc = room();
        edited(&doc, |txn| {
            rename_catalogue(txn, "c-static", "  Bow shocks 2015 ")
        })
        .unwrap();
        let name = model::catalogue(&doc.transact(), "c-static").unwrap().name;
        assert_eq!(name, "Bow shocks 2015");
        assert!(matches!(
            edited(&doc, |txn| rename_catalogue(txn, "c-static", "  ")),
            Err(EditError::NoName)
        ));
        assert!(matches!(
            edited(&doc, |txn| rename_catalogue(txn, "missing", "x")),
            Err(EditError::NoCatalogue)
        ));
    }

    #[test]
    fn a_catalogue_goes_to_the_trash_comes_back_and_is_purged() {
        let doc = room();
        edited(&doc, |txn| trash_catalogue(txn, "c-static")).unwrap();
        assert!(
            model::catalogue(&doc.transact(), "c-static")
                .unwrap()
                .deleted
        );
        edited(&doc, |txn| restore_catalogue(txn, "c-static")).unwrap();
        assert!(
            !model::catalogue(&doc.transact(), "c-static")
                .unwrap()
                .deleted
        );
        edited(&doc, |txn| purge_catalogue(txn, "c-static")).unwrap();
        assert!(model::catalogue(&doc.transact(), "c-static").is_none());
    }

    fn exchange(from: &Doc, to: &Doc) {
        let update = from
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        to.transact_mut()
            .apply_update(Update::decode_v1(&update).unwrap())
            .unwrap();
    }

    #[test]
    fn two_replicas_editing_one_confidence_at_once_converge() {
        let (left, right) = (room(), Doc::new());
        exchange(&left, &right);
        edited(&left, |txn| set_confidence(txn, "e1", "0.1")).unwrap();
        edited(&right, |txn| set_confidence(txn, "e1", "0.9")).unwrap();
        exchange(&left, &right);
        exchange(&right, &left);
        let (mine, theirs) = (
            event(&left, "e1").confidence,
            event(&right, "e1").confidence,
        );
        assert_eq!(mine, theirs);
        assert!(mine == Some(0.1) || mine == Some(0.9));
    }

    #[test]
    fn a_search_saved_into_a_catalogue_becomes_its_rule_and_an_empty_one_removes_it() {
        let doc = room();
        let names = model::catalogue_names(&doc.transact());
        edited(&doc, |txn| {
            save_search(txn, "c-static", " tag:sw ", &names, false)
        })
        .unwrap();
        let rule = |doc: &Doc| model::catalogue(&doc.transact(), "c-static").unwrap().rule;
        let sw = json!({"filter": {"all": true}, "where": {"contains": ["tags", "sw"]}});
        assert_eq!(rule(&doc), Some(sw));
        edited(&doc, |txn| {
            save_search(txn, "c-static", "  ", &names, false)
        })
        .unwrap();
        assert_eq!(rule(&doc), None);
        let listed = model::listed_events(&doc.transact(), "c-static");
        assert_eq!(listed, ["e1", "e3", "e4"], "the picked events stay");
    }

    #[test]
    fn removing_the_search_keeps_the_picked_events_only() {
        let doc = room();
        let names = model::catalogue_names(&doc.transact());
        edited(&doc, |txn| {
            save_search(txn, "c-static", "tag:sw", &names, false)
        })
        .unwrap();
        edited(&doc, |txn| remove_search(txn, "c-static")).unwrap();
        let catalogue = model::catalogue(&doc.transact(), "c-static").unwrap();
        assert_eq!(catalogue.rule, None);
        let listed = model::listed_events(&doc.transact(), "c-static");
        assert_eq!(listed, ["e1", "e3", "e4"]);
        assert!(matches!(
            edited(&doc, |txn| remove_search(txn, "nowhere")),
            Err(EditError::NoCatalogue)
        ));
    }

    #[test]
    fn a_smart_catalogue_made_from_a_search_shows_it_as_typed() {
        let doc = room();
        let rule =
            cocat_core::query::rule(&cocat_core::query::parse("start:>2018", &[]).unwrap(), None);
        let made = edited(&doc, |txn| {
            new_smart_search(txn, "Late", "me", &rule, "start:>2018 ")
        })
        .unwrap();
        let txn = doc.transact();
        let rule = model::catalogue(&txn, &made).unwrap().rule;
        let typed = model::search_text(&txn, &made);
        let shown = crate::search::own_of(rule.as_ref(), typed.as_deref(), &[], &[]);
        assert_eq!(shown.flatten().unwrap().text, "start:>2018");
    }

    #[test]
    fn a_saved_search_shows_again_as_it_was_typed_whatever_it_searches() {
        let doc = room();
        let names = model::catalogue_names(&doc.transact());
        let public = [("public.donki.cme".to_owned(), "DONKI CMEs".to_owned())];
        for (text, public_side) in [
            ("start:>2018", false),
            ("start:<2020 catalogue:\"DONKI CMEs\"", true),
        ] {
            let scope: &[(String, String)] = if public_side { &public } else { &names };
            edited(&doc, |txn| {
                save_search(txn, "c-static", text, scope, public_side)
            })
            .unwrap();
            let own = doc.transact();
            let rule = model::catalogue(&own, "c-static").unwrap().rule;
            let typed = model::search_text(&own, "c-static");
            let shown = crate::search::own_of(rule.as_ref(), typed.as_deref(), &names, &public);
            let shown = shown.flatten().expect("the search shows");
            assert_eq!((shown.text.as_str(), shown.public), (text, public_side));
        }
    }

    #[test]
    fn a_search_saved_for_the_public_catalogues_names_them() {
        let doc = room();
        let public = [("public.donki.cme".to_owned(), "DONKI CMEs".to_owned())];
        let text = "tag:sw catalogue:\"DONKI CMEs\"";
        edited(&doc, |txn| {
            save_search(txn, "c-static", text, &public, true)
        })
        .unwrap();
        let rule = model::catalogue(&doc.transact(), "c-static")
            .unwrap()
            .rule
            .unwrap();
        assert_eq!(rule["filter"], json!({"public": true}));
        assert_eq!(
            rule["where"]["and"][1],
            json!({"in_catalogue": "public.donki.cme"})
        );
    }

    fn lab() -> crate::projects::Project {
        crate::projects::Project {
            id: "other".into(),
            name: "Other lab".into(),
            role: Role::Viewer,
            editors_can_share: true,
            personal: false,
            files: false,
        }
    }

    #[test]
    fn a_link_names_who_made_it_and_where_it_points() {
        let doc = Doc::new();
        let id = edited(&doc, |txn| {
            link_catalogue(txn, &project(), true, &lab(), "c9", "Shocks")
        })
        .unwrap();
        let links = model::links(&doc.transact());
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].id, id);
        assert_eq!(links[0].project_name, "Other lab");
        assert_eq!(links[0].by.as_deref(), Some("ann@example.org"));
        assert!(links[0].at > 1_700_000_000_000);
        let again = edited(&doc, |txn| {
            link_catalogue(txn, &project(), true, &lab(), "c9", "Shocks")
        });
        assert_eq!(
            again.unwrap_err().to_string(),
            "that catalogue is already linked"
        );
    }

    #[test]
    fn a_link_goes_only_into_my_catalogues() {
        let doc = Doc::new();
        let refused = edited(&doc, |txn| {
            link_catalogue(txn, &project(), false, &lab(), "c9", "Shocks")
        });
        assert_eq!(
            refused.unwrap_err().to_string(),
            "Links go into My catalogues: share the project or copy the catalogue to show it elsewhere"
        );
    }

    #[test]
    fn removing_a_link_that_is_gone_says_so() {
        let doc = Doc::new();
        let id = edited(&doc, |txn| {
            link_catalogue(txn, &project(), true, &lab(), "c9", "Shocks")
        })
        .unwrap();
        edited(&doc, |txn| unlink(txn, &id)).unwrap();
        assert!(model::links(&doc.transact()).is_empty());
        assert!(matches!(
            edited(&doc, |txn| unlink(txn, &id)),
            Err(EditError::NoLink)
        ));
    }
}
