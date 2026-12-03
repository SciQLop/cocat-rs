//! Mail about the submissions to the public catalogues: the curators hear of each new one,
//! its author of the curator's decision.
//!
//! Each mail goes out from a background task once the submission or the decision is stored,
//! so a relay that stalls or refuses never slows, fails or undoes either.

use crate::AppState;
use crate::api::ApiError;
use crate::db;
use crate::history::diff::Tally;
use crate::submissions::{self, ACCEPTED, Submission};
use crate::submissions_api::{REQUEST, UPDATE, what_changed};

/// What a submission brings, as its mail tells it.
pub enum Size {
    Events(usize),
    Changes(Tally),
    Nothing,
}

/// Mails every curator but the author about submission `id`, in the background.
pub fn tell_curators(state: &AppState, id: i64) {
    if state.mailer.is_none() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(error) = mail_curators(&state, id).await {
            tracing::warn!(?error, id, "could not mail the curators about a submission");
        }
    });
}

/// Mails the author of submission `id` the decision just taken, in the background.
pub fn tell_author(state: &AppState, id: i64) {
    if state.mailer.is_none() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(error) = mail_author(&state, id).await {
            tracing::warn!(?error, id, "could not mail a decision to its author");
        }
    });
}

async fn mail_curators(state: &AppState, id: i64) -> Result<(), ApiError> {
    let (Some(mailer), Some(submission)) =
        (&state.mailer, submissions::one(&state.pool, id).await?)
    else {
        return Ok(());
    };
    let size = size_of(state, &submission).await?;
    let (subject, body) = submitted_mail(&submission, &size, &link(state, id));
    for curator in db::curator_emails(&state.pool, submission.author.as_deref()).await? {
        if let Err(error) = mailer.send(&curator, &subject, &body).await {
            tracing::warn!(%error, id, "could not mail a curator about a submission");
        }
    }
    Ok(())
}

async fn mail_author(state: &AppState, id: i64) -> Result<(), ApiError> {
    let (Some(mailer), Some(submission)) =
        (&state.mailer, submissions::one(&state.pool, id).await?)
    else {
        return Ok(());
    };
    let Some(author) = &submission.author_email else {
        return Ok(());
    };
    let (subject, body) = decided_mail(&submission, &link(state, id));
    if let Err(error) = mailer.send(author, &subject, &body).await {
        tracing::warn!(%error, id, "could not mail a decision to its author");
    }
    Ok(())
}

async fn size_of(state: &AppState, submission: &Submission) -> Result<Size, ApiError> {
    if submission.kind == REQUEST {
        return Ok(Size::Nothing);
    }
    let snapshot = submissions::snapshot(&state.pool, submission.id).await?;
    let (changes, _) = what_changed(state, submission, snapshot).await?;
    let tally = changes.tally();
    Ok(if submission.kind == UPDATE {
        Size::Changes(tally)
    } else {
        Size::Events(tally.added)
    })
}

fn link(state: &AppState, id: i64) -> String {
    state.links.ui(&format!("/app#submission={id}"))
}

/// The curators' mail: who offers what, the fields they gave, and where to review it.
pub fn submitted_mail(submission: &Submission, size: &Size, link: &str) -> (String, String) {
    let author = submission
        .author_email
        .as_deref()
        .unwrap_or("A deleted account");
    let title = &submission.title;
    let what = match submission.kind.as_str() {
        REQUEST => format!("{author} asks the curators to add a list found elsewhere."),
        UPDATE => format!("{author} proposes a change to the public catalogue \"{title}\"."),
        _ => format!("{author} submits a new catalogue to the public catalogues."),
    };
    let source_label = if submission.kind == REQUEST {
        "Where"
    } else {
        "Description"
    };
    let fields = [
        Some(format!("Title: {title}")),
        submission
            .folder
            .as_ref()
            .map(|folder| format!("Folder: {folder}")),
        submission
            .description
            .as_ref()
            .map(|text| format!("{source_label}: {text}")),
        size_line(size),
    ];
    let fields: Vec<String> = fields.into_iter().flatten().collect();
    (
        format!("New submission: {title}"),
        format!(
            "{what}\n\n{}\n\n{}Review it:\n\n{link}\n",
            fields.join("\n"),
            note_section("The author's note", submission.note.as_deref()),
        ),
    )
}

/// The author's mail: the decision, the curator's note, and a link to the submission. Like
/// the web app, it names no curator.
pub fn decided_mail(submission: &Submission, link: &str) -> (String, String) {
    let decision = if submission.status == ACCEPTED {
        "accepted"
    } else {
        "declined"
    };
    let title = &submission.title;
    (
        format!("Your submission was {decision}: {title}"),
        format!(
            "A curator {decision} your submission \"{title}\" to the public catalogues.\n\n{}\
             See it:\n\n{link}\n",
            note_section("Their note", submission.review_note.as_deref()),
        ),
    )
}

fn size_line(size: &Size) -> Option<String> {
    match size {
        Size::Events(count) => Some(format!("Events: {count}")),
        Size::Changes(tally) => Some(format!(
            "Changes: {} added, {} changed, {} removed",
            tally.added, tally.changed, tally.removed
        )),
        Size::Nothing => None,
    }
}

fn note_section(heading: &str, note: Option<&str>) -> String {
    note.map(|note| format!("{heading}:\n\n{note}\n\n"))
        .unwrap_or_default()
}
