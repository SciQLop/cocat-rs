//! The messages under a project's events: reading and posting them, deleting one, how many
//! each event has, who a message can mention, and the mentions waiting for the caller.
//! Public projects have none: the server refuses with 403.

use std::collections::BTreeMap;

use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::login::{LoginError, send};
use crate::projects::{api_request, room_request};

/// The event's messages, oldest first, as the server gives them (`id`, `author` email,
/// `at_ms`, `text`, `deleted`). Reading them sees the caller's mentions under the event, so
/// read a thread only when someone opens it.
pub async fn event_messages(
    url: &str,
    cookie: &str,
    room_id: &str,
    event: &str,
) -> Result<Vec<Value>, LoginError> {
    #[derive(Deserialize)]
    struct Thread {
        messages: Vec<Value>,
    }
    let request = room_request(
        Method::GET,
        url,
        cookie,
        room_id,
        &["events", event, "messages"],
    )?;
    let thread: Thread = send(request).await?.json().await?;
    Ok(thread.messages)
}

/// Posts `text` under the event, signed with the caller's account; the new message's id.
/// The members it names as `@email` are told.
pub async fn post_message(
    url: &str,
    cookie: &str,
    room_id: &str,
    event: &str,
    text: &str,
) -> Result<String, LoginError> {
    #[derive(Serialize)]
    struct MessageIn<'a> {
        text: &'a str,
    }
    #[derive(Deserialize)]
    struct Posted {
        id: String,
    }
    let request = room_request(
        Method::POST,
        url,
        cookie,
        room_id,
        &["events", event, "messages"],
    )?
    .json(&MessageIn { text });
    let posted: Posted = send(request).await?.json().await?;
    Ok(posted.id)
}

/// Empties a message, keeping its place in the thread; its author or an owner may.
pub async fn delete_message(
    url: &str,
    cookie: &str,
    room_id: &str,
    message: &str,
) -> Result<(), LoginError> {
    let request = room_request(Method::DELETE, url, cookie, room_id, &["messages", message])?;
    send(request).await?;
    Ok(())
}

/// How many messages each event has, deleted ones left out; events without any are absent.
pub async fn message_counts(
    url: &str,
    cookie: &str,
    room_id: &str,
) -> Result<BTreeMap<String, i64>, LoginError> {
    #[derive(Deserialize)]
    struct Counts {
        counts: BTreeMap<String, i64>,
    }
    let request = room_request(Method::GET, url, cookie, room_id, &["messages", "counts"])?;
    let counts: Counts = send(request).await?.json().await?;
    Ok(counts.counts)
}

/// The emails a message in the project can mention: its members, directly or by a group.
pub async fn room_people(
    url: &str,
    cookie: &str,
    room_id: &str,
) -> Result<Vec<String>, LoginError> {
    #[derive(Deserialize)]
    struct People {
        emails: Vec<String>,
    }
    let request = room_request(Method::GET, url, cookie, room_id, &["people"])?;
    let people: People = send(request).await?.json().await?;
    Ok(people.emails)
}

/// The messages that mention the caller and that they have not read yet, newest first
/// (`room`, `room_name`, `event`, `message`, `author` email, `text`, `at_ms`).
// simplify: the home route also gathers the caller's invitations, reviews and projects;
// add a route of its own if polling it shows.
pub async fn mentions(url: &str, cookie: &str) -> Result<Vec<Value>, LoginError> {
    #[derive(Deserialize)]
    struct Home {
        mentions: Vec<Value>,
    }
    let request = api_request(Method::GET, url, cookie, &["me", "home"])?;
    let home: Home = send(request).await?.json().await?;
    Ok(home.mentions)
}
