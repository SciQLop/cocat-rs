//! Selection rounds: who proposes, votes and decides, and what each of them may see.
//!
//! Proposals are documents of the project; this module stores the round around them.

use std::time::Duration;

use sqlx::sqlite::SqliteRow;
use sqlx::{Row, SqlitePool};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::db::{self, DbError};
use crate::{AppState, ws};

const DEADLINES_EVERY: Duration = Duration::from_secs(60);

macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident),+ }) => {
        $(#[$meta])*
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, sqlx::Type,
            serde::Serialize, serde::Deserialize, utoipa::ToSchema,
        )]
        #[sqlx(type_name = "TEXT", rename_all = "lowercase")]
        #[serde(rename_all = "lowercase")]
        #[schema(rename_all = "lowercase")]
        pub enum $name { $($variant),+ }
    };
}

text_enum!(
    /// Declared in the order a round goes through them.
    RoundState {
        Proposing,
        Voting,
        Decided
    }
);
text_enum!(Visibility { Open, Blind });
text_enum!(Kind {
    Review,
    Downlink,
    Labelling
});
text_enum!(Verdict {
    Accept,
    Reject,
    Unsure
});
text_enum!(RoundRole {
    Proposer,
    Voter,
    Decider
});

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
pub struct RoundRow {
    pub id: Uuid,
    pub room_id: String,
    pub name: String,
    pub kind: Kind,
    pub state: RoundState,
    pub revision: i64,
    pub visibility: Visibility,
    pub deadline: Option<String>,
    pub budget: Option<String>,
    pub final_catalogue: Option<String>,
    pub created_by: Option<Uuid>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
pub struct LogLine {
    pub at: String,
    pub actor: Option<Uuid>,
    pub what: String,
    pub note: Option<String>,
}

/// Who may make a move; `Deadline` is the server's ticker, not a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mover {
    Decider,
    Owner,
    Proposer,
    Deadline,
}

type Move = (RoundState, RoundState, Mover);

use RoundState::{Decided, Proposing, Voting};

const STANDARD_MOVES: &[Move] = &[
    (Proposing, Voting, Mover::Decider),
    (Proposing, Voting, Mover::Deadline),
    (Proposing, Decided, Mover::Decider),
    (Voting, Decided, Mover::Decider),
    (Voting, Proposing, Mover::Owner),
    (Decided, Proposing, Mover::Owner),
    (Decided, Voting, Mover::Owner),
];

/// The only place that knows the order of a round's states: what each kind allows.
pub fn moves(kind: Kind) -> &'static [Move] {
    match kind {
        Kind::Review | Kind::Downlink | Kind::Labelling => STANDARD_MOVES,
    }
}

/// Where the ticker takes a round of `kind` sitting in `from` once its deadline has passed.
fn deadline_move(kind: Kind, from: RoundState) -> Option<RoundState> {
    deadline_target(moves(kind), from)
}

fn deadline_target(table: &[Move], from: RoundState) -> Option<RoundState> {
    table
        .iter()
        .find(|(start, _, mover)| *start == from && *mover == Mover::Deadline)
        .map(|(_, to, _)| *to)
}

/// A change to a round's settings; `None` leaves a field alone, `Some(None)` clears it.
#[derive(Debug, Default, Clone)]
pub struct RoundPatch {
    pub name: Option<String>,
    pub kind: Option<Kind>,
    pub visibility: Option<Visibility>,
    pub deadline: Option<Option<String>>,
    pub budget: Option<Option<String>>,
}

pub mod rules {
    use cocat_core::role::Role;
    use uuid::Uuid;

    use super::{Mover, Proposing, RoundRole, RoundRow, RoundState, Visibility, moves};

    /// A user's place in a round: their role in the project and their roles in the round.
    pub struct Seat {
        pub project_role: Role,
        pub roles: Vec<RoundRole>,
    }

    impl Seat {
        fn holds(&self, role: RoundRole) -> bool {
            self.roles.contains(&role)
        }

        fn owns_project(&self) -> bool {
            self.project_role == Role::Owner
        }

        fn can_move_as(&self, mover: Mover) -> bool {
            match mover {
                Mover::Decider => self.is_decider(),
                Mover::Owner => self.owns_project(),
                Mover::Proposer => self.holds(RoundRole::Proposer) && self.project_role.can_write(),
                Mover::Deadline => false,
            }
        }

        /// A decider only while their project role can still write: a demotion ends it.
        fn is_decider(&self) -> bool {
            self.holds(RoundRole::Decider) && self.project_role.can_write()
        }
    }

    /// Whose proposal document a user looks at.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Whose {
        Own,
        Another,
        /// The round's candidates, which the server wrote and nobody edits.
        Candidates,
    }

    impl Whose {
        pub fn of(author: Uuid, candidates: bool, viewer: Uuid) -> Self {
            match (candidates, author == viewer) {
                (true, _) => Self::Candidates,
                (false, true) => Self::Own,
                (false, false) => Self::Another,
            }
        }
    }

    /// The role a user holds on a proposal document right now, if any.
    pub fn proposal_role(round: &RoundRow, seat: &Seat, whose: Whose) -> Option<Role> {
        match whose {
            Whose::Candidates => may_read_candidates(round, seat).then_some(Role::Viewer),
            Whose::Own if seat.holds(RoundRole::Proposer) && round.state == Proposing => {
                Some(Role::Editor)
            }
            Whose::Own => may_read_proposal(round, seat, true).then_some(Role::Viewer),
            Whose::Another => may_read_proposal(round, seat, false).then_some(Role::Viewer),
        }
    }

    /// Nobody's private work, so the visibility does not matter; members read them once
    /// proposing ends, so they do not steer what is proposed.
    fn may_read_candidates(round: &RoundRow, seat: &Seat) -> bool {
        round.state != Proposing || seat.is_decider() || seat.owns_project()
    }

    fn may_read_proposal(round: &RoundRow, seat: &Seat, is_author: bool) -> bool {
        match round.visibility {
            Visibility::Open => true,
            Visibility::Blind => {
                round.state != RoundState::Proposing
                    || is_author
                    || seat.is_decider()
                    || seat.owns_project()
            }
        }
    }

    pub fn may_read_verdicts(round: &RoundRow, seat: &Seat, is_voter_self: bool) -> bool {
        match round.visibility {
            Visibility::Open => true,
            Visibility::Blind => {
                round.state == RoundState::Decided
                    || is_voter_self
                    || seat.is_decider()
                    || seat.owns_project()
            }
        }
    }

    /// Who may change a round's settings and members.
    pub fn may_administer(seat: &Seat) -> bool {
        seat.owns_project() || seat.is_decider()
    }

    /// Whether the round's kind lets someone in this seat make the move.
    pub fn may_move(round: &RoundRow, seat: &Seat, to: RoundState) -> bool {
        moves(round.kind)
            .iter()
            .filter(|(from, target, _)| *from == round.state && *target == to)
            .any(|(_, _, mover)| seat.can_move_as(*mover))
    }
}

fn parse_uuid(text: &str) -> Result<Uuid, sqlx::Error> {
    Uuid::parse_str(text).map_err(|error| sqlx::Error::Decode(Box::new(error)))
}

fn parse_opt_uuid(text: Option<String>) -> Result<Option<Uuid>, sqlx::Error> {
    text.as_deref().map(parse_uuid).transpose()
}

fn round_from_row(row: &SqliteRow) -> Result<RoundRow, sqlx::Error> {
    Ok(RoundRow {
        id: parse_uuid(&row.try_get::<String, _>("id")?)?,
        room_id: row.try_get("room_id")?,
        name: row.try_get("name")?,
        kind: row.try_get("kind")?,
        state: row.try_get("state")?,
        revision: row.try_get("revision")?,
        visibility: row.try_get("visibility")?,
        deadline: row.try_get("deadline")?,
        budget: row.try_get("budget")?,
        final_catalogue: row.try_get("final_catalogue")?,
        created_by: parse_opt_uuid(row.try_get("created_by")?)?,
        created_at: row.try_get("created_at")?,
    })
}

macro_rules! select_round {
    ($tail:literal) => {
        concat!(
            "SELECT id, room_id, name, kind, state, revision, visibility, deadline, budget, final_catalogue, ",
            "created_by, CAST(created_at AS TEXT) AS created_at FROM round ",
            $tail
        )
    };
}

/// Everyone who may edit the project: direct members and members of groups it is shared with.
async fn project_writers(pool: &SqlitePool, room_id: &str) -> Result<Vec<Uuid>, DbError> {
    let candidates: Vec<String> = sqlx::query_scalar(
        r#"SELECT user_id FROM membership WHERE room_id = ?1
           UNION
           SELECT group_member.user_id FROM room_group
             JOIN group_member ON group_member.group_id = room_group.group_id
           WHERE room_group.room_id = ?1"#,
    )
    .bind(room_id)
    .fetch_all(pool)
    .await?;
    let mut writers = Vec::new();
    for candidate in candidates {
        let user = parse_uuid(&candidate)?;
        if db::role_in(pool, room_id, user)
            .await?
            .is_some_and(|role| role.can_write())
        {
            writers.push(user);
        }
    }
    Ok(writers)
}

async fn insert_member(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    round_id: Uuid,
    user: Uuid,
    role: RoundRole,
) -> Result<(), DbError> {
    sqlx::query("INSERT OR IGNORE INTO round_member (round_id, user_id, role) VALUES (?, ?, ?)")
        .bind(round_id.to_string())
        .bind(user.to_string())
        .bind(role)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// What a new round is made of.
#[derive(Debug, Clone)]
pub struct RoundSpec {
    pub name: String,
    pub kind: Kind,
    pub visibility: Visibility,
    pub deadline: Option<String>,
    pub budget: Option<String>,
}

/// Where a round's candidates were copied from.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct CandidateSource {
    pub project: String,
    /// The catalogue's uuid.
    pub catalogue: String,
}

/// A round's candidates: the proposal document the server wrote them in, where they came
/// from and how many there are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidates {
    pub doc: Uuid,
    pub source: CandidateSource,
    pub count: i64,
}

/// Whether the project's owners and editors propose by default in a round of `kind`; in a
/// review the candidates are the proposal.
fn writers_propose(kind: Kind) -> bool {
    match kind {
        Kind::Review => false,
        Kind::Downlink | Kind::Labelling => true,
    }
}

/// Creates a round in `proposing`; every project owner and editor votes and, unless it is
/// a review, proposes; `by` decides.
pub async fn create_round(
    pool: &SqlitePool,
    room_id: &str,
    spec: RoundSpec,
    by: Uuid,
) -> Result<Uuid, DbError> {
    create_round_with(pool, room_id, spec, by, None).await
}

/// Creates a round as `create_round` does, with its candidates authored by `by`.
pub async fn create_round_with(
    pool: &SqlitePool,
    room_id: &str,
    spec: RoundSpec,
    by: Uuid,
    candidates: Option<&Candidates>,
) -> Result<Uuid, DbError> {
    let writers = project_writers(pool, room_id).await?;
    let propose = writers_propose(spec.kind);
    let id = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO round (id, room_id, name, kind, visibility, deadline, budget, created_by)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(id.to_string())
    .bind(room_id)
    .bind(spec.name)
    .bind(spec.kind)
    .bind(spec.visibility)
    .bind(spec.deadline)
    .bind(spec.budget)
    .bind(by.to_string())
    .execute(&mut *tx)
    .await?;
    for writer in writers {
        if propose {
            insert_member(&mut tx, id, writer, RoundRole::Proposer).await?;
        }
        insert_member(&mut tx, id, writer, RoundRole::Voter).await?;
    }
    insert_member(&mut tx, id, by, RoundRole::Decider).await?;
    if let Some(candidates) = candidates {
        insert_candidates(&mut tx, id, by, candidates).await?;
    }
    tx.commit().await?;
    Ok(id)
}

/// Removes a round with its seats, proposals and log, as when its creation failed half way.
// simplify: leaves a half-written candidates document in its room, which the quota still
// counts; upgrade = delete the document with the round.
pub async fn delete_round(pool: &SqlitePool, id: Uuid) -> Result<(), DbError> {
    sqlx::query("DELETE FROM round WHERE id = ?")
        .bind(id.to_string())
        .execute(pool)
        .await?;
    Ok(())
}

async fn insert_candidates(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    round_id: Uuid,
    author: Uuid,
    candidates: &Candidates,
) -> Result<(), DbError> {
    sqlx::query(
        "INSERT INTO round_proposal
           (round_id, author, doc_id, candidates, source_project, source_catalogue, candidate_count)
         VALUES (?, ?, ?, 1, ?, ?, ?)",
    )
    .bind(round_id.to_string())
    .bind(author.to_string())
    .bind(candidates.doc.to_string())
    .bind(&candidates.source.project)
    .bind(&candidates.source.catalogue)
    .bind(candidates.count)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The round's candidates, when it has any.
pub async fn candidates(pool: &SqlitePool, id: Uuid) -> Result<Option<Candidates>, DbError> {
    let row: Option<(String, String, String, i64)> = sqlx::query_as(
        "SELECT doc_id, source_project, source_catalogue, candidate_count FROM round_proposal
         WHERE round_id = ? AND candidates = 1",
    )
    .bind(id.to_string())
    .fetch_optional(pool)
    .await?;
    let Some((doc, project, catalogue, count)) = row else {
        return Ok(None);
    };
    Ok(Some(Candidates {
        doc: parse_uuid(&doc)?,
        source: CandidateSource { project, catalogue },
        count,
    }))
}

/// A round nobody proposes in has nothing to wait for: it starts reviewing at once, logged
/// as its creator's move, whatever the moves table lets the creator do.
pub async fn start_without_proposers(pool: &SqlitePool, id: Uuid, by: Uuid) -> Result<(), DbError> {
    let members = members(pool, id).await?;
    if members.iter().all(|(_, role)| *role != RoundRole::Proposer) {
        set_state(pool, id, Proposing, Voting, None, Some(by), None).await?;
    }
    Ok(())
}

pub async fn round(pool: &SqlitePool, id: Uuid) -> Result<Option<RoundRow>, DbError> {
    let row = sqlx::query(select_round!("WHERE id = ?"))
        .bind(id.to_string())
        .fetch_optional(pool)
        .await?;
    Ok(row.as_ref().map(round_from_row).transpose()?)
}

pub async fn rounds_of(pool: &SqlitePool, room_id: &str) -> Result<Vec<RoundRow>, DbError> {
    let rows = sqlx::query(select_round!("WHERE room_id = ? ORDER BY created_at, id"))
        .bind(room_id)
        .fetch_all(pool)
        .await?;
    Ok(rows.iter().map(round_from_row).collect::<Result<_, _>>()?)
}

pub async fn update_round(pool: &SqlitePool, id: Uuid, patch: RoundPatch) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE round SET
           name = COALESCE(?2, name),
           visibility = COALESCE(?3, visibility),
           deadline = CASE WHEN ?4 THEN ?5 ELSE deadline END,
           budget = CASE WHEN ?6 THEN ?7 ELSE budget END,
           kind = COALESCE(?8, kind)
         WHERE id = ?1",
    )
    .bind(id.to_string())
    .bind(patch.name)
    .bind(patch.visibility)
    .bind(patch.deadline.is_some())
    .bind(patch.deadline.flatten())
    .bind(patch.budget.is_some())
    .bind(patch.budget.flatten())
    .bind(patch.kind)
    .execute(pool)
    .await?;
    Ok(())
}

fn state_name(state: RoundState) -> &'static str {
    match state {
        RoundState::Proposing => "proposing",
        RoundState::Voting => "voting",
        RoundState::Decided => "decided",
    }
}

/// Moves the round from `from` and writes the move, with its note, in its history. A move
/// into proposing from another state starts a new revision. `false`, and nothing written,
/// when the round is no longer in `from`.
pub async fn set_state(
    pool: &SqlitePool,
    id: Uuid,
    from: RoundState,
    state: RoundState,
    final_catalogue: Option<&str>,
    actor: Option<Uuid>,
    note: Option<&str>,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let moved = sqlx::query(
        "UPDATE round SET state = ?2,
           revision = revision + (?2 = 'proposing' AND ?4 != 'proposing'),
           final_catalogue = CASE WHEN ?2 = 'decided'
             THEN COALESCE(?3, final_catalogue) ELSE NULL END
         WHERE id = ?1 AND state = ?4",
    )
    .bind(id.to_string())
    .bind(state)
    .bind(final_catalogue)
    .bind(from)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;
    if moved {
        let what = format!("state: {}", state_name(state));
        log_line(&mut tx, id, actor, &what, note).await?;
        if state == RoundState::Proposing {
            clear_passed_deadline(&mut tx, id, actor).await?;
        }
    }
    tx.commit().await?;
    Ok(moved)
}

/// Takes back a decision whose catalogue could not be marked: the round is as it was in
/// `state`, and its log says why.
pub async fn undo_decision(pool: &SqlitePool, id: Uuid, state: RoundState) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE round SET state = ?, final_catalogue = NULL WHERE id = ? AND state = 'decided'",
    )
    .bind(state)
    .bind(id.to_string())
    .execute(&mut *tx)
    .await?;
    let what = format!("state: {}", state_name(state));
    let note = "The decision could not be written to the final catalogue";
    log_line(&mut tx, id, None, &what, Some(note)).await?;
    tx.commit().await?;
    Ok(())
}

async fn log_line(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    id: Uuid,
    actor: Option<Uuid>,
    what: &str,
    note: Option<&str>,
) -> Result<(), DbError> {
    sqlx::query("INSERT INTO round_log (round_id, actor, what, note) VALUES (?, ?, ?, ?)")
        .bind(id.to_string())
        .bind(actor.map(|actor| actor.to_string()))
        .bind(what)
        .bind(note)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// A round back in proposing with a deadline already behind it would be closed again by the
/// next tick, undoing the move.
async fn clear_passed_deadline(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    id: Uuid,
    actor: Option<Uuid>,
) -> Result<(), DbError> {
    let cleared = sqlx::query(
        "UPDATE round SET deadline = NULL
         WHERE id = ? AND deadline IS NOT NULL AND julianday(deadline) <= julianday('now')",
    )
    .bind(id.to_string())
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if cleared > 0 {
        log_line(tx, id, actor, "deadline cleared", None).await?;
    }
    Ok(())
}

pub async fn members(pool: &SqlitePool, id: Uuid) -> Result<Vec<(Uuid, RoundRole)>, DbError> {
    let rows = sqlx::query("SELECT user_id, role FROM round_member WHERE round_id = ?")
        .bind(id.to_string())
        .fetch_all(pool)
        .await?;
    Ok(rows
        .iter()
        .map(|row| {
            Ok((
                parse_uuid(&row.try_get::<String, _>("user_id")?)?,
                row.try_get("role")?,
            ))
        })
        .collect::<Result<_, sqlx::Error>>()?)
}

/// The round roles `user` holds among the round's members.
pub fn roles_of(members: &[(Uuid, RoundRole)], user: Uuid) -> Vec<RoundRole> {
    members
        .iter()
        .filter(|(member, _)| *member == user)
        .map(|(_, role)| *role)
        .collect()
}

pub async fn set_members(
    pool: &SqlitePool,
    id: Uuid,
    members: &[(Uuid, RoundRole)],
) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM round_member WHERE round_id = ?")
        .bind(id.to_string())
        .execute(&mut *tx)
        .await?;
    for (user, role) in members {
        insert_member(&mut tx, id, *user, *role).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn proposal_of(
    pool: &SqlitePool,
    id: Uuid,
    author: Uuid,
) -> Result<Option<Uuid>, DbError> {
    let doc: Option<String> = sqlx::query_scalar(
        "SELECT doc_id FROM round_proposal WHERE round_id = ? AND author = ? AND candidates = 0",
    )
    .bind(id.to_string())
    .bind(author.to_string())
    .fetch_optional(pool)
    .await?;
    Ok(parse_opt_uuid(doc)?)
}

/// Gives `author` their proposal document in the round, or returns the one they have.
pub async fn add_proposal(pool: &SqlitePool, id: Uuid, author: Uuid) -> Result<Uuid, DbError> {
    sqlx::query("INSERT OR IGNORE INTO round_proposal (round_id, author, doc_id) VALUES (?, ?, ?)")
        .bind(id.to_string())
        .bind(author.to_string())
        .bind(Uuid::new_v4().to_string())
        .execute(pool)
        .await?;
    proposal_of(pool, id, author)
        .await?
        .ok_or(DbError::Sqlx(sqlx::Error::RowNotFound))
}

pub async fn proposals(pool: &SqlitePool, id: Uuid) -> Result<Vec<(Uuid, Uuid)>, DbError> {
    let rows = sqlx::query(
        "SELECT author, doc_id FROM round_proposal WHERE round_id = ? AND candidates = 0
         ORDER BY created_at, author",
    )
    .bind(id.to_string())
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            Ok((
                parse_uuid(&row.try_get::<String, _>("author")?)?,
                parse_uuid(&row.try_get::<String, _>("doc_id")?)?,
            ))
        })
        .collect::<Result<_, sqlx::Error>>()?)
}

/// A proposal document of a project, as the document list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectProposal {
    pub doc: Uuid,
    pub candidates: bool,
    pub author: Uuid,
    pub created_at: String,
}

/// Every proposal of every round of the project, oldest first.
pub async fn project_proposals(
    pool: &SqlitePool,
    room_id: &str,
) -> Result<Vec<ProjectProposal>, DbError> {
    let rows = sqlx::query(
        "SELECT round_proposal.doc_id, round_proposal.author, round_proposal.candidates,
                CAST(round_proposal.created_at AS TEXT) AS created_at
         FROM round_proposal JOIN round ON round.id = round_proposal.round_id
         WHERE round.room_id = ? ORDER BY round_proposal.created_at, round_proposal.doc_id",
    )
    .bind(room_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            Ok(ProjectProposal {
                doc: parse_uuid(&row.try_get::<String, _>("doc_id")?)?,
                candidates: row.try_get("candidates")?,
                author: parse_uuid(&row.try_get::<String, _>("author")?)?,
                created_at: row.try_get("created_at")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?)
}

/// The document ids of every proposal of the project's rounds; they share its storage.
pub async fn proposal_docs(
    executor: impl sqlx::Executor<'_, Database = sqlx::Sqlite>,
    room_id: &str,
) -> Result<Vec<Uuid>, DbError> {
    let docs: Vec<String> = sqlx::query_scalar(
        "SELECT round_proposal.doc_id FROM round_proposal
         JOIN round ON round.id = round_proposal.round_id WHERE round.room_id = ?",
    )
    .bind(room_id)
    .fetch_all(executor)
    .await?;
    Ok(docs
        .iter()
        .map(|doc| parse_uuid(doc))
        .collect::<Result<_, _>>()?)
}

/// A proposal document: its round, its author, and whether it holds the round's candidates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalDoc {
    pub round: RoundRow,
    pub author: Uuid,
    pub candidates: bool,
}

/// The proposal a project's document is.
pub async fn proposal_by_doc(
    pool: &SqlitePool,
    room_id: &str,
    doc: Uuid,
) -> Result<Option<ProposalDoc>, DbError> {
    let found: Option<(String, String, bool)> = sqlx::query_as(
        "SELECT round_proposal.round_id, round_proposal.author, round_proposal.candidates
         FROM round_proposal
         JOIN round ON round.id = round_proposal.round_id
         WHERE round.room_id = ? AND round_proposal.doc_id = ?",
    )
    .bind(room_id)
    .bind(doc.to_string())
    .fetch_optional(pool)
    .await?;
    let Some((round_id, author, candidates)) = found else {
        return Ok(None);
    };
    let row = round(pool, parse_uuid(&round_id)?).await?;
    Ok(row
        .map(|round| {
            Ok::<_, sqlx::Error>(ProposalDoc {
                round,
                author: parse_uuid(&author)?,
                candidates,
            })
        })
        .transpose()?)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerdictRow {
    pub reviewer: Uuid,
    pub event: String,
    pub verdict: Verdict,
    pub revision: i64,
}

/// Sets (`Some`) or clears (`None`) the reviewer's verdicts, each tagged with `revision`.
/// `false`, and nothing written, when the round is no longer voting in that revision.
pub async fn set_verdicts(
    pool: &SqlitePool,
    id: Uuid,
    reviewer: Uuid,
    revision: i64,
    changes: &[(String, Option<Verdict>)],
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    if !is_voting_in(&mut tx, id, revision).await? {
        return Ok(false);
    }
    for (event, verdict) in changes {
        match verdict {
            Some(verdict) => {
                upsert_verdict(&mut tx, id, reviewer, revision, event, *verdict).await?
            }
            None => clear_verdict(&mut tx, id, reviewer, event).await?,
        }
    }
    tx.commit().await?;
    Ok(true)
}

async fn is_voting_in(
    tx: &mut sqlx::SqliteConnection,
    id: Uuid,
    revision: i64,
) -> Result<bool, sqlx::Error> {
    let found: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM round WHERE id = ? AND state = 'voting' AND revision = ?",
    )
    .bind(id.to_string())
    .bind(revision)
    .fetch_optional(tx)
    .await?;
    Ok(found.is_some())
}

async fn upsert_verdict(
    tx: &mut sqlx::SqliteConnection,
    id: Uuid,
    reviewer: Uuid,
    revision: i64,
    event: &str,
    verdict: Verdict,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO round_verdict (round_id, reviewer, event, verdict, revision) \
         VALUES (?, ?, ?, ?, ?) \
         ON CONFLICT (round_id, reviewer, event) DO UPDATE SET \
           verdict = excluded.verdict, revision = excluded.revision, at = CURRENT_TIMESTAMP",
    )
    .bind(id.to_string())
    .bind(reviewer.to_string())
    .bind(event)
    .bind(verdict)
    .bind(revision)
    .execute(tx)
    .await?;
    Ok(())
}

async fn clear_verdict(
    tx: &mut sqlx::SqliteConnection,
    id: Uuid,
    reviewer: Uuid,
    event: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM round_verdict WHERE round_id = ? AND reviewer = ? AND event = ?")
        .bind(id.to_string())
        .bind(reviewer.to_string())
        .bind(event)
        .execute(tx)
        .await?;
    Ok(())
}

/// The old vote call: accepts exactly `events`, and leaves rejects and unsures alone.
pub async fn set_accepts(
    pool: &SqlitePool,
    round: &RoundRow,
    reviewer: Uuid,
    events: &[String],
) -> Result<bool, DbError> {
    let dropped = verdicts(pool, round.id)
        .await?
        .into_iter()
        .filter(|row| row.reviewer == reviewer && row.verdict == Verdict::Accept)
        .filter(|row| !events.contains(&row.event))
        .map(|row| (row.event, None));
    let accepted = events
        .iter()
        .map(|event| (event.clone(), Some(Verdict::Accept)));
    let changes: Vec<_> = dropped.chain(accepted).collect();
    set_verdicts(pool, round.id, reviewer, round.revision, &changes).await
}

pub async fn verdicts(pool: &SqlitePool, id: Uuid) -> Result<Vec<VerdictRow>, DbError> {
    let rows = sqlx::query(
        "SELECT reviewer, event, verdict, revision FROM round_verdict \
         WHERE round_id = ? ORDER BY event, reviewer",
    )
    .bind(id.to_string())
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            Ok(VerdictRow {
                reviewer: parse_uuid(&row.try_get::<String, _>("reviewer")?)?,
                event: row.try_get("event")?,
                verdict: row.try_get("verdict")?,
                revision: row.try_get("revision")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?)
}

pub async fn log(pool: &SqlitePool, id: Uuid) -> Result<Vec<LogLine>, DbError> {
    let rows = sqlx::query(
        "SELECT CAST(at AS TEXT) AS at, actor, what, note FROM round_log WHERE round_id = ? ORDER BY rowid",
    )
    .bind(id.to_string())
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            Ok(LogLine {
                at: row.try_get("at")?,
                actor: parse_opt_uuid(row.try_get("actor")?)?,
                what: row.try_get("what")?,
                note: row.try_get("note")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?)
}

/// Rounds whose deadline has passed while in a state their kind's deadline moves out of.
/// Compared as instants, not as text: as text "...:00.5Z" sorts before "...:00Z".
pub async fn due_rounds(pool: &SqlitePool, now: &str) -> Result<Vec<Uuid>, DbError> {
    let rows = sqlx::query(select_round!(
        "WHERE deadline IS NOT NULL AND julianday(deadline) <= julianday(?)"
    ))
    .bind(now)
    .fetch_all(pool)
    .await?;
    let mut due = Vec::new();
    for row in &rows {
        let round = round_from_row(row)?;
        if deadline_move(round.kind, round.state).is_some() {
            due.push(round.id);
        }
    }
    Ok(due)
}

/// Moves every round whose deadline has passed to voting, as the server and not a person.
/// Returns how many it moved.
pub async fn close_due(state: &AppState, now: OffsetDateTime) -> Result<usize, DbError> {
    let now = now
        .format(&Rfc3339)
        .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
    let mut moved = 0;
    for id in due_rounds(&state.pool, &now).await? {
        if close_if_proposing(&state.pool, id).await? {
            moved += 1;
            if let Some(row) = round(&state.pool, id).await? {
                ws::check_room_roles(state, &row.room_id).await;
            }
        }
    }
    Ok(moved)
}

/// Takes a round still proposing to where its kind sends it at the deadline, logged as the
/// server. `false` when nothing changed: a decider may have moved it since the deadline was
/// seen, or its kind has no deadline move.
pub async fn close_if_proposing(pool: &SqlitePool, id: Uuid) -> Result<bool, DbError> {
    let Some(row) = round(pool, id).await? else {
        return Ok(false);
    };
    match deadline_move(row.kind, row.state) {
        Some(to) => set_state(pool, id, row.state, to, None, None, None).await,
        None => Ok(false),
    }
}

/// Wakes every minute, like the relay scheduler.
pub fn spawn_deadlines(state: AppState) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(DEADLINES_EVERY);
        loop {
            ticker.tick().await;
            if let Err(error) = close_due(&state, OffsetDateTime::now_utc()).await {
                tracing::warn!(%error, "closing the rounds past their deadline failed");
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use cocat_core::role::Role;

    use super::rules::*;
    use super::*;

    fn round_in(state: RoundState, visibility: Visibility) -> RoundRow {
        RoundRow {
            id: Uuid::nil(),
            room_id: "lab".into(),
            name: "R".into(),
            kind: Kind::Labelling,
            state,
            revision: 1,
            visibility,
            deadline: None,
            budget: None,
            final_catalogue: None,
            created_by: None,
            created_at: String::new(),
        }
    }

    fn seat(project_role: Role, roles: &[RoundRole]) -> Seat {
        Seat {
            project_role,
            roles: roles.to_vec(),
        }
    }

    const PROPOSER: &[RoundRole] = &[RoundRole::Proposer, RoundRole::Voter];

    #[test]
    fn the_author_writes_only_while_proposing() {
        let author = seat(Role::Editor, PROPOSER);
        let proposing = round_in(RoundState::Proposing, Visibility::Open);
        let voting = round_in(RoundState::Voting, Visibility::Open);
        assert_eq!(
            proposal_role(&proposing, &author, Whose::Own),
            Some(Role::Editor)
        );
        assert_eq!(
            proposal_role(&voting, &author, Whose::Own),
            Some(Role::Viewer)
        );
        assert_eq!(
            proposal_role(&proposing, &author, Whose::Another),
            Some(Role::Viewer)
        );
    }

    #[test]
    fn a_removed_proposer_reads_but_no_longer_writes() {
        let removed = seat(Role::Editor, &[RoundRole::Voter]);
        let round = round_in(RoundState::Proposing, Visibility::Blind);
        assert_eq!(
            proposal_role(&round, &removed, Whose::Own),
            Some(Role::Viewer)
        );
    }

    #[test]
    fn a_blind_proposal_is_read_by_author_deciders_and_owners_only() {
        let round = round_in(RoundState::Proposing, Visibility::Blind);
        let editor = seat(Role::Editor, PROPOSER);
        let decider = seat(Role::Editor, &[RoundRole::Decider]);
        let owner = seat(Role::Owner, &[]);
        assert_eq!(proposal_role(&round, &editor, Whose::Another), None);
        assert_eq!(
            proposal_role(&round, &decider, Whose::Another),
            Some(Role::Viewer)
        );
        assert_eq!(
            proposal_role(&round, &owner, Whose::Another),
            Some(Role::Viewer)
        );
        assert_eq!(
            proposal_role(&round, &editor, Whose::Own),
            Some(Role::Editor)
        );
    }

    #[test]
    fn every_member_reads_a_blind_proposal_once_proposing_ends() {
        let editor = seat(Role::Editor, PROPOSER);
        for state in [RoundState::Voting, RoundState::Decided] {
            let round = round_in(state, Visibility::Blind);
            assert_eq!(
                proposal_role(&round, &editor, Whose::Another),
                Some(Role::Viewer)
            );
        }
    }

    #[test]
    fn an_open_proposal_is_read_by_every_member() {
        let round = round_in(RoundState::Proposing, Visibility::Open);
        let viewer = seat(Role::Viewer, &[]);
        assert_eq!(
            proposal_role(&round, &viewer, Whose::Another),
            Some(Role::Viewer)
        );
    }

    #[test]
    fn nobody_writes_the_candidates_in_any_state() {
        let creator = seat(Role::Owner, &[RoundRole::Proposer, RoundRole::Decider]);
        for state in [
            RoundState::Proposing,
            RoundState::Voting,
            RoundState::Decided,
        ] {
            let round = round_in(state, Visibility::Open);
            assert_eq!(
                proposal_role(&round, &creator, Whose::Candidates),
                Some(Role::Viewer)
            );
        }
    }

    #[test]
    fn candidates_are_read_by_deciders_and_owners_then_by_every_member() {
        let member = seat(Role::Viewer, &[RoundRole::Voter]);
        let decider = seat(Role::Editor, &[RoundRole::Decider]);
        let owner = seat(Role::Owner, &[]);
        for visibility in [Visibility::Open, Visibility::Blind] {
            let proposing = round_in(RoundState::Proposing, visibility);
            let voting = round_in(RoundState::Voting, visibility);
            assert_eq!(proposal_role(&proposing, &member, Whose::Candidates), None);
            assert_eq!(
                proposal_role(&proposing, &decider, Whose::Candidates),
                Some(Role::Viewer)
            );
            assert_eq!(
                proposal_role(&proposing, &owner, Whose::Candidates),
                Some(Role::Viewer)
            );
            assert_eq!(
                proposal_role(&voting, &member, Whose::Candidates),
                Some(Role::Viewer)
            );
        }
    }

    #[test]
    fn blind_verdicts_are_hidden_until_decided() {
        let voter = seat(Role::Editor, PROPOSER);
        let decider = seat(Role::Editor, &[RoundRole::Decider]);
        let voting = round_in(RoundState::Voting, Visibility::Blind);
        let decided = round_in(RoundState::Decided, Visibility::Blind);
        assert!(!may_read_verdicts(&voting, &voter, false));
        assert!(may_read_verdicts(&voting, &voter, true));
        assert!(may_read_verdicts(&voting, &decider, false));
        assert!(may_read_verdicts(&voting, &seat(Role::Owner, &[]), false));
        assert!(may_read_verdicts(&decided, &voter, false));
    }

    #[test]
    fn deciders_move_forward_and_owners_move_back() {
        let decider = seat(Role::Editor, &[RoundRole::Decider]);
        let owner = seat(Role::Owner, &[]);
        let proposing = round_in(RoundState::Proposing, Visibility::Open);
        let voting = round_in(RoundState::Voting, Visibility::Open);
        let decided = round_in(RoundState::Decided, Visibility::Open);
        assert!(may_move(&proposing, &decider, RoundState::Decided));
        assert!(!may_move(&voting, &decider, RoundState::Proposing));
        assert!(may_move(&decided, &owner, RoundState::Proposing));
        assert!(!may_move(&proposing, &owner, RoundState::Voting));
    }

    #[test]
    fn a_decider_who_cannot_edit_the_project_decides_nothing() {
        let demoted = seat(Role::Viewer, &[RoundRole::Decider]);
        let proposing = round_in(RoundState::Proposing, Visibility::Open);
        assert!(!may_move(&proposing, &demoted, RoundState::Voting));
        assert!(!may_administer(&demoted));
        assert!(may_administer(&seat(Role::Editor, &[RoundRole::Decider])));
        assert!(may_administer(&seat(Role::Owner, &[])));
    }

    #[test]
    fn the_moves_table_reproduces_todays_rules() {
        let states = [
            RoundState::Proposing,
            RoundState::Voting,
            RoundState::Decided,
        ];
        let seats = [
            seat(Role::Editor, &[RoundRole::Decider]),
            seat(Role::Owner, &[]),
            seat(Role::Editor, PROPOSER),
            seat(Role::Viewer, &[RoundRole::Decider]),
        ];
        for kind in [Kind::Review, Kind::Downlink, Kind::Labelling] {
            for (from, to) in states
                .iter()
                .flat_map(|f| states.iter().map(move |t| (f, t)))
            {
                for seat in &seats {
                    let mut round = round_in(*from, Visibility::Open);
                    round.kind = kind;
                    assert_eq!(
                        may_move(&round, seat, *to),
                        todays_rule(*from, *to, seat),
                        "{kind:?} {from:?} -> {to:?}"
                    );
                }
            }
        }
    }

    fn todays_rule(from: RoundState, to: RoundState, seat: &Seat) -> bool {
        match to.cmp(&from) {
            std::cmp::Ordering::Greater => {
                seat.roles.contains(&RoundRole::Decider) && seat.project_role.can_write()
            }
            std::cmp::Ordering::Less => seat.project_role == Role::Owner,
            std::cmp::Ordering::Equal => false,
        }
    }

    #[test]
    fn the_deadline_states_come_from_the_moves_table() {
        let table: &[Move] = &[
            (Proposing, Voting, Mover::Decider),
            (Voting, Decided, Mover::Deadline),
        ];

        assert_eq!(deadline_target(table, Voting), Some(Decided));
        assert_eq!(deadline_target(table, Proposing), None);
    }

    #[test]
    fn only_the_deadline_closes_proposing_by_itself() {
        for kind in [Kind::Review, Kind::Downlink, Kind::Labelling] {
            assert_eq!(
                deadline_move(kind, RoundState::Proposing),
                Some(RoundState::Voting)
            );
            assert_eq!(deadline_move(kind, RoundState::Voting), None);
        }
    }
}
