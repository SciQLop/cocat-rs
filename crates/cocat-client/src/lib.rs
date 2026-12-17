//! A client for cocat rooms.
//!
//! A [`Room`] owns one yrs document and its local cache, so it works offline: every local
//! transaction is written to the cache file at once, and [`Room::connect`] starts a background
//! task that exchanges the document with the server and reconnects on its own. Remote
//! transactions are reported as batches of [`Change`] values through [`Room::changes`].

mod access;
pub mod changes;
mod history;
mod login;
mod projects;
mod public_search;
mod room;
mod rounds;
mod sign_in;
mod submissions;
mod sync;
mod threads;

pub use changes::Change;
pub use history::{
    commit, copy_version, history, name_version, restore, version_changes, version_state,
};
pub use login::{Account, Credentials, LoginError, RoomInfo, account, account_id, login, rooms};
pub use projects::{
    CreatedInvitation, INVITATION_DAYS, Invitation, Member, NewInvitation, NewPublicCatalogue,
    ProjectGroup, PublicCatalogue, PublicCatalogueChanges, create_project, create_public_catalogue,
    invitations, invite, members, project_groups, project_url, public_catalogues, remove_member,
    revoke_invitation, set_editors_can_share, set_role, update_public_catalogue,
};
pub use public_search::{
    PUBLIC_LIMIT, PublicEvent, PublicQuery, PublicSearch, kept_public, search_public,
};
pub use room::{PUBLIC_FRESH, PublicListing, Room, RoomError, Status};
pub use rounds::{
    create_round, move_round, my_proposal, round, rounds, set_round_members, set_verdict,
    set_verdicts, set_votes, update_round, verdicts, votes,
};
pub use sign_in::{SignInRequest, SignInStatus, poll_sign_in, sign_out, start_sign_in};
pub use submissions::{
    Copied, NewSubmission, Submission, copy_public_catalogue, propose_change, review_submission,
    submissions, submit_catalogue, submit_update, withdraw_submission,
};
pub use threads::{
    delete_message, event_messages, mentions, message_counts, post_message, room_people,
};
