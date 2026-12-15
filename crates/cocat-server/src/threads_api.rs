//! Messages under events. The server writes them into the project on the poster's behalf,
//! as review rounds do: it signs them with the session's account, so a message cannot
//! claim another author, and viewers can post without writing anything else.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use cocat_core::model::{self, MessageError, NewMessage};
use cocat_core::role::Role;
use serde::{Deserialize, Serialize};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;
use yrs::Transact;

use crate::api::{ApiError, ApiPath, CurrentUser, JsonBody, membership};
use crate::history::diff::replay_until;
use crate::openapi::Detail;
use crate::room::{self, Author};
use crate::{AppState, db};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(post_message))
        .routes(routes!(delete_message))
        .routes(routes!(see_mentions))
        .routes(routes!(people))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
struct MessageIn {
    text: String,
    /// The message this one answers.
    #[serde(default)]
    reply_to: Option<String>,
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
    let people = db::room_people(&state.pool, &room_id).await?;
    let others: Vec<String> = people
        .iter()
        .filter(|(id, _)| *id != user.id)
        .map(|(_, email)| email.clone())
        .collect();
    let message = NewMessage {
        event: event.clone(),
        author: user.email.clone(),
        at: room::now_ms(),
        mentions: model::mentions(&body.text, &others),
        text: body.text,
        reply_to: body.reply_to,
    };
    let posted = message.clone();
    let (id, update) = write(&state, &room_id, move |txn| {
        model::post_message(txn, posted)
    })
    .await?;
    let id = id.map_err(message_error)?;
    state
        .rooms
        .write_as(
            &room_id,
            allowance(&state, &room_id).await?,
            Author::Client(user.id),
            update,
        )
        .await?;
    record_mentions(&state, &room_id, &people, &id, &message).await?;
    Ok((StatusCode::CREATED, Json(Posted { id })))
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
        (status = 204, description = "Deleted: emptied, its place kept for the replies"),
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
    let (email, owner) = (user.email.clone(), role == Role::Owner);
    let deleted = message.clone();
    let (allowed, update) = write(&state, &room_id, move |txn| {
        let allowed = owner || model::message(txn, &deleted)?.author == email;
        if allowed {
            model::delete_message(txn, &deleted);
        }
        Some(allowed)
    })
    .await?;
    match allowed {
        None => return Err(ApiError::NotFound("No such message".to_owned())),
        Some(false) => {
            return Err(ApiError::Forbidden(
                "Only its author or an owner deletes a message".to_owned(),
            ));
        }
        Some(true) => {}
    }
    state
        .rooms
        .write_as(
            &room_id,
            allowance(&state, &room_id).await?,
            Author::Client(user.id),
            update,
        )
        .await?;
    db::forget_mentions(&state.pool, &room_id, &message).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/rooms/{room_id}/events/{event}/mentions/seen",
    params(
        ("room_id" = String, Path, description = "Project id (a room in the API)"),
        ("event" = String, Path, description = "The event the caller opened"),
    ),
    security(("cookie" = [])),
    responses(
        (status = 204, description = "The caller's mentions under the event are seen"),
        (status = 401, description = "No valid session", body = Detail),
        (status = 404, description = "Not a member", body = Detail),
    )
)]
async fn see_mentions(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    ApiPath((room_id, event)): ApiPath<(String, String)>,
) -> Result<StatusCode, ApiError> {
    membership(&state, &room_id, user.id).await?;
    db::see_mentions(&state.pool, user.id, &room_id, &event, room::now_ms()).await?;
    Ok(StatusCode::NO_CONTENT)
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
/// one, and posting there would be open to all.
async fn member_of_private(state: &AppState, room_id: &str, user: Uuid) -> Result<Role, ApiError> {
    let role = membership(state, room_id, user).await?;
    if db::is_public(&state.pool, room_id).await? {
        return Err(ApiError::Forbidden(
            "Nobody posts in a public project".to_owned(),
        ));
    }
    Ok(role)
}

/// Runs `edit` on the project as it stands and answers its result with the update it made.
async fn write<T: Send + 'static>(
    state: &AppState,
    room_id: &str,
    edit: impl FnOnce(&mut yrs::TransactionMut<'_>) -> T + Send + 'static,
) -> Result<(T, Vec<u8>), ApiError> {
    Ok(state
        .rooms
        .read_log(room_id, 1, move |records, _| {
            let present = replay_until(records, u64::MAX);
            let mut txn = present.transact_mut();
            let answer = edit(&mut txn);
            (answer, txn.encode_update_v1())
        })
        .await?)
}

async fn allowance(state: &AppState, room_id: &str) -> Result<u64, ApiError> {
    Ok(state.rooms.allowance(&state.pool, room_id).await?)
}

async fn record_mentions(
    state: &AppState,
    room_id: &str,
    people: &[(Uuid, String)],
    id: &str,
    message: &NewMessage,
) -> Result<(), ApiError> {
    let mentioned: Vec<Uuid> = people
        .iter()
        .filter(|(_, email)| message.mentions.contains(email))
        .map(|(id, _)| *id)
        .collect();
    let row = db::MentionRow {
        room_id: room_id.to_owned(),
        room_name: String::new(),
        event: message.event.clone(),
        message: id.to_owned(),
        author: message.author.clone(),
        text: message.text.clone(),
        at_ms: message.at,
    };
    Ok(db::add_mentions(&state.pool, &mentioned, &row).await?)
}

fn message_error(error: MessageError) -> ApiError {
    match error {
        MessageError::NoSuchEvent => ApiError::NotFound(error.to_string()),
        MessageError::Empty => ApiError::Unprocessable(error.to_string()),
    }
}
