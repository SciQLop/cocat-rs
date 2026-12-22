//! The read-only catalogue routes under `/api`.
//!
//! They answer from a room's document without opening it as a live room, so a script
//! paging through a 100k-event catalogue never costs a client's worth of memory.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cocat_core::model::{self, CatalogueSummary, EventRecord, Span};
use cocat_core::stats::WholeStats;
use cocat_core::time::Timestamp;
use cocat_core::{STATE_BYTES_HEADER, votable};
use serde::{Deserialize, Serialize};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use yrs::Transact;

use crate::AppState;
use crate::api::{ApiError, ApiPath, CurrentUser, membership};
use crate::openapi::Detail;

const VOTABLE_SUFFIX: &str = ".votable";
const DEFAULT_LIMIT: usize = 1000;
const MAX_LIMIT: usize = 10_000;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list))
        .routes(routes!(one))
        .routes(routes!(events))
        .routes(routes!(stats))
        .routes(routes!(project_state))
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
struct CatalogueList {
    catalogues: Vec<CatalogueSummary>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
struct EventsPage {
    events: Vec<EventRecord>,
    next: Option<String>,
    /// The names of the origins this page's events name, by origin id.
    origins: BTreeMap<String, String>,
}

/// The query strings stay strings: a value that does not parse must be the 422 the plan
/// promises, not axum's own 400 rejection.
#[derive(Debug, Default, Deserialize)]
struct EventsQuery {
    start: Option<String>,
    stop: Option<String>,
    limit: Option<String>,
    cursor: Option<String>,
}

#[utoipa::path(
    get,
    path = "/api/rooms/{room_id}/catalogues",
    params(("room_id" = String, Path, description = "Project id (a room in the API)")),
    security(("cookie" = [])),
    responses(
        (status = 200, description = "The catalogues in the room", body = CatalogueList),
        (status = 401, description = "No valid session", body = Detail),
        (status = 404, description = "No such room, or the caller is not a member", body = Detail),
    )
)]
async fn list(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    ApiPath(room_id): ApiPath<String>,
) -> Result<Json<CatalogueList>, ApiError> {
    membership(&state, &room_id, user.id).await?;
    if let Some(catalogues) = crate::public_pages::catalogues(&state, &room_id).await {
        return Ok(Json(CatalogueList { catalogues }));
    }
    let catalogues = state
        .rooms
        .read(&room_id, |doc| {
            let txn = doc.transact();
            model::catalogues(&txn)
        })
        .await?;
    Ok(Json(CatalogueList { catalogues }))
}

#[utoipa::path(
    get,
    path = "/api/rooms/{room_id}/catalogues/{catalogue}",
    params(
        ("room_id" = String, Path, description = "Project id (a room in the API)"),
        ("catalogue" = String, Path, description = "Catalogue uuid; a .votable suffix answers VOTable XML"),
    ),
    security(("cookie" = [])),
    responses(
        (status = 200, description = "The catalogue, JSON or VOTable XML", body = CatalogueSummary),
        (status = 401, description = "No valid session", body = Detail),
        (status = 404, description = "No such room, catalogue or membership", body = Detail),
    )
)]
async fn one(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    ApiPath((room_id, catalogue)): ApiPath<(String, String)>,
) -> Result<Response, ApiError> {
    membership(&state, &room_id, user.id).await?;
    if let Some(uuid) = catalogue.strip_suffix(VOTABLE_SUFFIX) {
        return votable(&state, &room_id, uuid).await;
    }
    let id = catalogue.clone();
    let found = state
        .rooms
        .read(&room_id, move |doc| {
            let txn = doc.transact();
            model::catalogue(&txn, &id)
        })
        .await?;
    match found {
        Some(summary) => Ok(Json(summary).into_response()),
        None => Err(unknown(&catalogue)),
    }
}

#[utoipa::path(
    get,
    path = "/api/rooms/{room_id}/catalogues/{catalogue}/stats",
    params(
        ("room_id" = String, Path, description = "Project id (a room in the API)"),
        ("catalogue" = String, Path, description = "Catalogue uuid"),
    ),
    security(("cookie" = [])),
    responses(
        (status = 200, description = "What the catalogue's events add up to: span, coverage, durations, gaps, statuses, attributes, tags and authors", body = WholeStats),
        (status = 401, description = "No valid session", body = Detail),
        (status = 404, description = "No such room, catalogue or membership", body = Detail),
        (status = 422, description = "The catalogue's rule does not evaluate", body = Detail),
    )
)]
async fn stats(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    ApiPath((room_id, catalogue)): ApiPath<(String, String)>,
) -> Result<Response, ApiError> {
    membership(&state, &room_id, user.id).await?;
    if let Some(stats) = crate::public_pages::stats(&state, &room_id, &catalogue).await {
        let json = HeaderValue::from_static("application/json");
        return Ok(([(header::CONTENT_TYPE, json)], String::from(stats)).into_response());
    }
    let id = catalogue.clone();
    let stats = state
        .rooms
        .read(&room_id, move |doc| {
            let txn = doc.transact();
            let events = model::catalogue_events(&txn, &id)?;
            Some(events.map(|events| cocat_core::stats::whole(&events.iter().collect::<Vec<_>>())))
        })
        .await?
        .ok_or_else(|| unknown(&catalogue))?
        .map_err(|error| ApiError::Unprocessable(error.to_string()))?;
    Ok(Json(stats).into_response())
}

#[utoipa::path(
    get,
    path = "/api/rooms/{room_id}/catalogues/{catalogue}/events",
    params(
        ("room_id" = String, Path, description = "Project id (a room in the API)"),
        ("catalogue" = String, Path, description = "Catalogue uuid"),
        ("start" = Option<String>, Query, format = DateTime, description = "Only events that stop at or after this time"),
        ("stop" = Option<String>, Query, format = DateTime, description = "Only events that start at or before this time"),
        ("limit" = Option<u32>, Query, minimum = 1, maximum = 10000, description = "Page size, 1000 by default and 10000 at most"),
        ("cursor" = Option<String>, Query, min_length = 1, description = "The page cursor returned by the previous call"),
    ),
    security(("cookie" = [])),
    responses(
        (status = 200, description = "One page of events", body = EventsPage),
        (status = 401, description = "No valid session", body = Detail),
        (status = 404, description = "No such room, catalogue or membership", body = Detail),
        (status = 422, description = "A query value does not parse, or the catalogue's rule does not evaluate", body = Detail),
    )
)]
async fn events(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    ApiPath((room_id, catalogue)): ApiPath<(String, String)>,
    Query(query): Query<EventsQuery>,
) -> Result<Response, ApiError> {
    membership(&state, &room_id, user.id).await?;
    let range = Range::parse(&query)?;
    if let Some(page) = crate::public_pages::events(&state, &room_id, &catalogue, &range).await {
        let json = HeaderValue::from_static("application/json");
        return Ok(([(header::CONTENT_TYPE, json)], page).into_response());
    }
    let id = catalogue.clone();
    let page = state
        .rooms
        .read(&room_id, move |doc| {
            let txn = doc.transact();
            let members = model::catalogue_spans(&txn, &id)?;
            Some(members.map(|members| range.page(&txn, members)))
        })
        .await?
        .ok_or_else(|| unknown(&catalogue))?
        .map_err(|error| ApiError::Unprocessable(error.to_string()))?;
    Ok(Json(page).into_response())
}

async fn votable(state: &AppState, room_id: &str, uuid: &str) -> Result<Response, ApiError> {
    let id = uuid.to_owned();
    let exported = state
        .rooms
        .read(room_id, move |doc| {
            let txn = doc.transact();
            let summary = model::catalogue(&txn, &id)?;
            let events = model::catalogue_events(&txn, &id)?;
            Some(events.map(|events| votable::export(&summary, &events)))
        })
        .await?
        .ok_or_else(|| unknown(uuid))?
        .map_err(|error| ApiError::Unprocessable(error.to_string()))?
        .map_err(|error| ApiError::Unprocessable(error.to_string()))?;

    let mut response = exported.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-votable+xml"),
    );
    let disposition = HeaderValue::try_from(format!("attachment; filename=\"{uuid}.xml\""))
        .map_err(|_| ApiError::Internal)?;
    headers.insert(header::CONTENT_DISPOSITION, disposition);
    Ok(response)
}

fn unknown(uuid: &str) -> ApiError {
    ApiError::NotFound(format!("Catalogue {uuid} not found"))
}

fn invalid(detail: &str) -> ApiError {
    ApiError::Unprocessable(detail.to_owned())
}

/// The events of one page: the time window, the page size and where the last page stopped.
pub(crate) struct Range {
    start: Option<Timestamp>,
    stop: Option<Timestamp>,
    limit: usize,
    after: Option<(i128, String)>,
}

impl Range {
    fn parse(query: &EventsQuery) -> Result<Self, ApiError> {
        let start = query.start.as_deref().map(instant).transpose()?;
        let stop = query.stop.as_deref().map(instant).transpose()?;
        if let (Some(start), Some(stop)) = (start, stop)
            && start > stop
        {
            return Err(invalid("the start must not be after the stop"));
        }
        let limit = query
            .limit
            .as_deref()
            .map_or(Ok(DEFAULT_LIMIT), page_limit)?;
        let after = query.cursor.as_deref().map(cursor).transpose()?;
        Ok(Self {
            start,
            stop,
            limit,
            after,
        })
    }

    /// An event belongs to the window when the two intervals overlap, either bound open.
    fn covers(&self, start: Timestamp, stop: Timestamp) -> bool {
        self.start.is_none_or(|from| stop >= from) && self.stop.is_none_or(|to| start <= to)
    }

    fn page<T: yrs::ReadTxn>(self, txn: &T, mut members: Vec<Span>) -> EventsPage {
        // The cursor's order: a catalogue's own puts the stop before the uuid.
        members.sort_by(|a, b| {
            (a.start.unix_micros(), &a.uuid).cmp(&(b.start.unix_micros(), &b.uuid))
        });
        let (members, next) = self.pick(members, |member| {
            (member.start, member.stop, member.uuid.as_str())
        });
        let events: Vec<EventRecord> = members
            .iter()
            .filter_map(|member| model::event(txn, &member.uuid))
            .collect();
        EventsPage {
            origins: origin_names(txn, &events),
            events,
            next,
        }
    }

    /// The page of `items`, sorted by start (µs) then uuid, with the cursor of the next page when there is
    /// one; `key` gives an item's start, stop and uuid.
    // simplify: every page filters the whole catalogue, and a closed project's room is parsed
    // again per page; public catalogues read their pages from a kept snapshot instead.
    pub(crate) fn pick<T>(
        &self,
        items: impl IntoIterator<Item = T>,
        key: impl Fn(&T) -> (Timestamp, Timestamp, &str),
    ) -> (Vec<T>, Option<String>) {
        let mut selected: Vec<T> = items
            .into_iter()
            .filter(|item| {
                let (start, stop, uuid) = key(item);
                self.covers(start, stop)
                    && match &self.after {
                        None => true,
                        Some((micros, after)) => {
                            (start.unix_micros(), uuid) > (*micros, after.as_str())
                        }
                    }
            })
            .take(self.limit + 1)
            .collect();
        let more = selected.len() > self.limit;
        selected.truncate(self.limit);
        let next = selected.last().filter(|_| more).map(|item| {
            let (start, _, uuid) = key(item);
            position_of(start.unix_micros(), uuid)
        });
        (selected, next)
    }
}

/// A browser previewing the page shows an origin's name where an event has no author.
fn origin_names<T: yrs::ReadTxn>(txn: &T, events: &[EventRecord]) -> BTreeMap<String, String> {
    let ids: BTreeSet<&str> = events
        .iter()
        .filter_map(|event| event.origin.as_deref())
        .collect();
    ids.into_iter()
        .filter_map(|id| Some((id.to_owned(), model::origin(txn, id)?.name)))
        .collect()
}

fn instant(text: &str) -> Result<Timestamp, ApiError> {
    Timestamp::parse(text).ok_or_else(|| invalid("the times must be ISO 8601 instants"))
}

/// A page size is 1 to 10000.
pub(crate) fn page_limit(text: &str) -> Result<usize, ApiError> {
    match text.parse::<usize>() {
        Ok(limit) if (1..=MAX_LIMIT).contains(&limit) => Ok(limit),
        _ => Err(invalid("the limit must be between 1 and 10000")),
    }
}

/// A cursor names the last event of a page, so the next page starts strictly after it.
pub(crate) fn position_of(start_micros: i128, uuid: &str) -> String {
    URL_SAFE_NO_PAD.encode(format!("{start_micros}|{uuid}"))
}

pub(crate) fn cursor(text: &str) -> Result<(i128, String), ApiError> {
    let bytes = URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|_| invalid("the cursor is not valid"))?;
    let text = String::from_utf8(bytes).map_err(|_| invalid("the cursor is not valid"))?;
    let (micros, uuid) = text
        .split_once('|')
        .ok_or_else(|| invalid("the cursor is not valid"))?;
    let micros = micros
        .parse()
        .map_err(|_| invalid("the cursor is not valid"))?;
    Ok((micros, uuid.to_owned()))
}

#[utoipa::path(
    get,
    path = "/api/rooms/{room_id}/state",
    params(("room_id" = String, Path, description = "Project id (a room in the API)")),
    security(("cookie" = [])),
    responses(
        (status = 200, description = "The whole project as one Yjs update (v1), compressed when \
            the client accepts it; the cocat-state-bytes header gives its size before compression",
            content_type = "application/octet-stream"),
        (status = 401, description = "No valid session", body = Detail),
        (status = 404, description = "No such room, or the caller is not a member", body = Detail),
    )
)]
/// A page loads a project here before it opens the socket: HTTP compresses the state, which
/// a websocket here cannot, and the page can show the download's progress. The socket then
/// sends only what changed since.
///
/// simplify: encodes the whole room per request; share the socket's cached full state if
/// many cold opens of one big room arrive at once.
async fn project_state(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    ApiPath(room_id): ApiPath<String>,
) -> Result<Response, ApiError> {
    membership(&state, &room_id, user.id).await?;
    let update = state
        .rooms
        .read(&room_id, crate::history_api::encoded)
        .await?;
    let headers = [
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        ),
        (
            header::HeaderName::from_static(STATE_BYTES_HEADER),
            HeaderValue::from(update.len()),
        ),
    ];
    Ok((headers, update).into_response())
}
