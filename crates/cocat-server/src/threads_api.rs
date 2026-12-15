//! Messages under events: a server feature that clients opt into through these routes.
//! They live in the server's database, outside the projects' documents, so they never
//! weigh on a project's sync, history restores leave them alone, and each one is signed with
//! the account of the session that posted it. Viewers post too; public projects refuse.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use cocat_core::model;
use cocat_core::role::Role;
use serde::{Deserialize, Serialize};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;
use yrs::{Doc, Transact};

use crate::api::{ApiError, ApiPath, CurrentUser, JsonBody, membership};
use crate::db::{self, MessageRow};
use crate::links::segment;
use crate::mail;
use crate::mentions::mentions;
use crate::openapi::Detail;
use crate::{AppState, room};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(read_thread, post_message))
        .routes(routes!(delete_message))
        .routes(routes!(counts))
        .routes(routes!(people))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
struct Thread {
    /// Oldest first.
    messages: Vec<MessageRow>,
}

#[utoipa::path(
    get,
    path = "/api/rooms/{room_id}/events/{event}/messages",
    params(
        ("room_id" = String, Path, description = "Project id (a room in the API)"),
        ("event" = String, Path, description = "The event the messages are about"),
    ),
    security(("cookie" = [])),
    responses(
        (status = 200, description = "The event's messages; reading them sees the caller's mentions there", body = Thread),
        (status = 401, description = "No valid session", body = Detail),
        (status = 403, description = "A public project, which has no messages", body = Detail),
        (status = 404, description = "Not a member", body = Detail),
    )
)]
async fn read_thread(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    ApiPath((room_id, event)): ApiPath<(String, String)>,
) -> Result<Json<Thread>, ApiError> {
    member_of_private(&state, &room_id, user.id).await?;
    let messages = db::thread(&state.pool, &room_id, &event).await?;
    db::see_mentions(&state.pool, user.id, &room_id, &event, room::now_ms()).await?;
    Ok(Json(Thread { messages }))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
struct MessageIn {
    text: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
struct Posted {
    id: String,
}

#[utoipa::path(
    post,
    path = "/api/rooms/{room_id}/events/{event}/messages",
    params(
        ("room_id" = String, Path, description = "Project id (a room in the API)"),
        ("event" = String, Path, description = "The event the message is about"),
    ),
    request_body = MessageIn,
    security(("cookie" = [])),
    responses(
        (status = 201, description = "Posted, signed with the caller's account", body = Posted),
        (status = 401, description = "No valid session", body = Detail),
        (status = 403, description = "A public project, where nobody posts", body = Detail),
        (status = 404, description = "Not a member, or no such event", body = Detail),
        (status = 422, description = "No text", body = Detail),
    )
)]
async fn post_message(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    ApiPath((room_id, event)): ApiPath<(String, String)>,
    JsonBody(body): JsonBody<MessageIn>,
) -> Result<(StatusCode, Json<Posted>), ApiError> {
    member_of_private(&state, &room_id, user.id).await?;
    if body.text.trim().is_empty() {
        return Err(ApiError::Unprocessable(
            "A message needs some text".to_owned(),
        ));
    }
    if !event_exists(&state, &room_id, &event).await? {
        return Err(ApiError::NotFound(
            "No such event in this project".to_owned(),
        ));
    }
    let message = MessageRow {
        id: Uuid::new_v4().to_string(),
        author: user.email.clone(),
        at_ms: room::now_ms(),
        text: body.text,
        deleted: false,
    };
    db::insert_message(&state.pool, &room_id, &event, &user, &message).await?;
    record_mentions(&state, &room_id, &event, user.id, &message).await?;
    Ok((StatusCode::CREATED, Json(Posted { id: message.id })))
}

#[utoipa::path(
    delete,
    path = "/api/rooms/{room_id}/messages/{message}",
    params(
        ("room_id" = String, Path, description = "Project id (a room in the API)"),
        ("message" = String, Path, description = "The message's id"),
    ),
    security(("cookie" = [])),
    responses(
        (status = 204, description = "Deleted: emptied, its place kept, its mentions forgotten"),
        (status = 401, description = "No valid session", body = Detail),
        (status = 403, description = "Neither its author nor an owner", body = Detail),
        (status = 404, description = "Not a member, or no such message", body = Detail),
    )
)]
async fn delete_message(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    ApiPath((room_id, message)): ApiPath<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let role = member_of_private(&state, &room_id, user.id).await?;
    let author = db::message_author(&state.pool, &room_id, &message)
        .await?
        .ok_or_else(|| ApiError::NotFound("No such message".to_owned()))?;
    if role != Role::Owner && author != Some(user.id) {
        return Err(ApiError::Forbidden(
            "Only its author or an owner deletes a message".to_owned(),
        ));
    }
    db::delete_message(&state.pool, &room_id, &message).await?;
    db::forget_mentions(&state.pool, &room_id, &message).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
struct Counts {
    /// Messages not deleted, by event; events without any are left out.
    counts: BTreeMap<String, i64>,
}

#[utoipa::path(
    get,
    path = "/api/rooms/{room_id}/messages/counts",
    params(("room_id" = String, Path, description = "Project id (a room in the API)")),
    security(("cookie" = [])),
    responses(
        (status = 200, description = "How many messages each event has", body = Counts),
        (status = 401, description = "No valid session", body = Detail),
        (status = 403, description = "A public project, which has no messages", body = Detail),
        (status = 404, description = "Not a member", body = Detail),
    )
)]
async fn counts(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    ApiPath(room_id): ApiPath<String>,
) -> Result<Json<Counts>, ApiError> {
    member_of_private(&state, &room_id, user.id).await?;
    let counts = db::message_counts(&state.pool, &room_id).await?;
    Ok(Json(Counts { counts }))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
struct People {
    emails: Vec<String>,
}

#[utoipa::path(
    get,
    path = "/api/rooms/{room_id}/people",
    params(("room_id" = String, Path, description = "Project id (a room in the API)")),
    security(("cookie" = [])),
    responses(
        (status = 200, description = "Everyone a message can mention: members, directly or through a group", body = People),
        (status = 401, description = "No valid session", body = Detail),
        (status = 403, description = "A public project, where nobody posts", body = Detail),
        (status = 404, description = "Not a member", body = Detail),
    )
)]
async fn people(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    ApiPath(room_id): ApiPath<String>,
) -> Result<Json<People>, ApiError> {
    member_of_private(&state, &room_id, user.id).await?;
    let people = db::room_people(&state.pool, &room_id).await?;
    Ok(Json(People {
        emails: people.into_iter().map(|(_, email)| email).collect(),
    }))
}

/// The caller's role in a project that is not public: anyone signed in reads a public
/// one, and messages there would be open to all.
async fn member_of_private(state: &AppState, room_id: &str, user: Uuid) -> Result<Role, ApiError> {
    let role = membership(state, room_id, user).await?;
    if db::is_public(&state.pool, room_id).await? {
        return Err(ApiError::Forbidden(
            "Public projects have no messages".to_owned(),
        ));
    }
    Ok(role)
}

async fn event_exists(state: &AppState, room_id: &str, event: &str) -> Result<bool, ApiError> {
    let event = event.to_owned();
    Ok(state
        .rooms
        .read(room_id, move |doc: &Doc| {
            model::event(&doc.transact(), &event).is_some()
        })
        .await?)
}

/// Records a mention for each other member the message names.
async fn record_mentions(
    state: &AppState,
    room_id: &str,
    event: &str,
    author: Uuid,
    message: &MessageRow,
) -> Result<(), ApiError> {
    let others: Vec<(Uuid, String)> = db::room_people(&state.pool, room_id)
        .await?
        .into_iter()
        .filter(|(id, _)| *id != author)
        .collect();
    let emails: Vec<String> = others.iter().map(|(_, email)| email.clone()).collect();
    let named = mentions(&message.text, &emails);
    let mentioned: Vec<Uuid> = others
        .iter()
        .filter(|(_, email)| named.contains(email))
        .map(|(id, _)| *id)
        .collect();
    mail_mentioned(state, room_id, event, message, named);
    let row = db::MentionRow {
        room_id: room_id.to_owned(),
        room_name: String::new(),
        event: event.to_owned(),
        message: message.id.clone(),
        author: message.author.clone(),
        text: message.text.clone(),
        at_ms: message.at_ms,
    };
    Ok(db::add_mentions(&state.pool, &mentioned, &row).await?)
}

async fn confirmed(state: &AppState, email: &str) -> bool {
    matches!(
        db::user_by_email(&state.pool, email).await,
        Ok(Some(user)) if user.is_active && user.is_verified
    )
}

/// Mails the members `named` in `message` a link to its thread, in the background, so a
/// relay that stalls or refuses never slows or fails the post. Only confirmed addresses
/// get it: else anyone could sign a stranger's address up and have the server mail them.
// simplify: no cap on mention mails per author; add one if members start spamming.
fn mail_mentioned(
    state: &AppState,
    room_id: &str,
    event: &str,
    message: &MessageRow,
    named: Vec<String>,
) {
    if state.mailer.is_none() || named.is_empty() {
        return;
    }
    let (state, room_id, message) = (state.clone(), room_id.to_owned(), message.clone());
    let link = state.links.ui(&format!(
        "/rooms/{}/browse#all&event={}",
        segment(&room_id),
        segment(event)
    ));
    tokio::spawn(async move {
        let (Some(mailer), Ok(Some(room_name))) =
            (&state.mailer, db::room_name(&state.pool, &room_id).await)
        else {
            return;
        };
        let (subject, body) = mail::mention_mail(&room_name, &message.author, &message.text, &link);
        for to in named.iter().filter(|to| !mail::is_placeholder(to)) {
            if !confirmed(&state, to).await {
                continue;
            }
            if let Err(error) = mailer.send(to, &subject, &body).await {
                tracing::warn!(%error, "could not mail a mention");
            }
        }
    });
}
