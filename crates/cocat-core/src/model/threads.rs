//! Discussions under events. They live in the `threads` root, one map per message keyed
//! by a fresh uuid, as links do: two first posters under one event never write the same
//! key, where a map per event would keep only one of two made at once. Read defensively:
//! what does not parse is skipped, and so are messages of an event no longer in the room,
//! which a client older than threads may have purged.
//!
//! The event's note stays in `comments`, which older clients read and edit.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use yrs::types::ToJson;
use yrs::{Any, In, Map as _, MapPrelim, MapRef, ReadTxn, TransactionMut, WriteTxn};

use super::EVENTS;
use super::read::{entries, object};
use super::values::typed;

pub const THREADS: &str = "threads";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Message {
    pub id: String,
    pub event: String,
    pub author: String,
    /// Milliseconds since the epoch.
    pub at: i64,
    /// Empty once deleted.
    pub text: String,
    pub mentions: Vec<String>,
    pub reply_to: Option<String>,
    pub deleted: bool,
}

/// What the server supplies to post a message; it fills in the author and the time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMessage {
    pub event: String,
    pub author: String,
    pub at: i64,
    pub text: String,
    pub mentions: Vec<String>,
    pub reply_to: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum MessageError {
    #[error("no such event in this project")]
    NoSuchEvent,
    #[error("a message needs some text")]
    Empty,
}

#[derive(Deserialize)]
struct Stored {
    event: String,
    author: String,
    at: i64,
    #[serde(default)]
    text: String,
    #[serde(default)]
    mentions: Vec<String>,
    #[serde(default)]
    reply_to: Option<String>,
    #[serde(default)]
    deleted: bool,
}

/// The event's messages, oldest first, ties by id so every client agrees.
pub fn thread<T: ReadTxn>(txn: &T, event: &str) -> Vec<Message> {
    if object(txn, EVENTS, event).is_none() {
        return Vec::new();
    }
    let mut messages: Vec<Message> = stored(txn)
        .into_iter()
        .filter(|message| message.event == event)
        .collect();
    messages.sort_by(|left, right| (left.at, &left.id).cmp(&(right.at, &right.id)));
    messages
}

/// How many messages, not deleted, each event still in the room has.
pub fn thread_sizes<T: ReadTxn>(txn: &T) -> HashMap<String, usize> {
    let mut sizes: BTreeMap<String, usize> = BTreeMap::new();
    for message in stored(txn).into_iter().filter(|message| !message.deleted) {
        *sizes.entry(message.event).or_default() += 1;
    }
    sizes
        .into_iter()
        .filter(|(event, _)| object(txn, EVENTS, event).is_some())
        .collect()
}

pub fn message<T: ReadTxn>(txn: &T, id: &str) -> Option<Message> {
    stored(txn).into_iter().find(|message| message.id == id)
}

/// Adds a message and returns its id.
pub fn post_message(
    txn: &mut TransactionMut<'_>,
    message: NewMessage,
) -> Result<String, MessageError> {
    if object(txn, EVENTS, &message.event).is_none() {
        return Err(MessageError::NoSuchEvent);
    }
    if message.text.trim().is_empty() {
        return Err(MessageError::Empty);
    }
    let id = uuid::Uuid::new_v4().to_string();
    txn.get_or_insert_map(THREADS)
        .insert(txn, id.as_str(), message_map(&message));
    Ok(id)
}

/// Empties a message and marks it deleted, so the replies keep their place; false when
/// there is none by that id.
pub fn delete_message(txn: &mut TransactionMut<'_>, id: &str) -> bool {
    let Some(yrs::Out::YMap(stored)) = txn.get_or_insert_map(THREADS).get(txn, id) else {
        return false;
    };
    stored.insert(txn, "text", "");
    stored.insert(txn, "deleted", true);
    true
}

/// Removes the messages of an event, as purging it does.
pub(super) fn purge_thread(txn: &mut TransactionMut<'_>, event: &str) {
    let Some(root) = txn.get_map(THREADS) else {
        return;
    };
    let gone: Vec<String> = stored(txn)
        .into_iter()
        .filter(|message| message.event == event)
        .map(|message| message.id)
        .collect();
    gone.iter().for_each(|id| {
        root.remove(txn, id);
    });
}

/// The members `text` mentions, as `@` then their email, case ignored; each once, in the
/// order of `members`.
pub fn mentions(text: &str, members: &[String]) -> Vec<String> {
    let text = text.to_lowercase();
    members
        .iter()
        .filter(|member| mentioned(&text, &member.to_lowercase()))
        .cloned()
        .collect()
}

/// `@email` where the address ends: `@bob@x.org` does not mention `bob@x.or`, but a
/// sentence may end right after it.
fn mentioned(text: &str, email: &str) -> bool {
    let tag = format!("@{email}");
    text.match_indices(&tag)
        .any(|(at, _)| !continues_address(&text[at + tag.len()..]))
}

fn continues_address(rest: &str) -> bool {
    let mut chars = rest.chars();
    match chars.next() {
        Some('.') => chars.next().is_some_and(char::is_alphanumeric),
        Some(next) => next.is_alphanumeric() || "-_+@".contains(next),
        None => false,
    }
}

fn stored<T: ReadTxn>(txn: &T) -> Vec<Message> {
    entries(txn, THREADS)
        .into_iter()
        .filter_map(|(id, map): (String, MapRef)| {
            let stored: Stored = typed(&map.to_json(txn))?;
            Some(Message {
                id,
                event: stored.event,
                author: stored.author,
                at: stored.at,
                text: stored.text,
                mentions: stored.mentions,
                reply_to: stored.reply_to,
                deleted: stored.deleted,
            })
        })
        .collect()
}

fn message_map(message: &NewMessage) -> MapPrelim {
    let mentions: Vec<Any> = message
        .mentions
        .iter()
        .map(|m| Any::from(m.as_str()))
        .collect();
    let reply_to = message.reply_to.as_deref().map(Any::from);
    MapPrelim::from_iter(
        [
            ("event", Some(Any::from(message.event.as_str()))),
            ("author", Some(Any::from(message.author.as_str()))),
            ("at", Some(Any::from(message.at))),
            ("text", Some(Any::from(message.text.as_str()))),
            ("mentions", Some(Any::from(mentions))),
            ("reply_to", reply_to),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key.to_owned(), In::Any(value?)))),
    )
}
