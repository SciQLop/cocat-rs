//! Submissions to the public catalogues as the page shows them, and what its forms send.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::history::{Diff, browse_href};
use crate::projects::Project;
use crate::public::PublicCatalogue;

/// A submission as `GET /api/public/submissions` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Submission {
    pub id: i64,
    pub kind: String,
    pub author: String,
    pub target: Option<String>,
    pub title: String,
    pub folder: Option<String>,
    pub description: Option<String>,
    pub note: Option<String>,
    pub status: String,
    pub reviewer: Option<String>,
    pub review_note: Option<String>,
    pub created: String,
    pub decided: Option<String>,
}

impl Submission {
    pub fn is_pending(&self) -> bool {
        self.status == "pending"
    }

    /// A list someone asks the curators to add: no catalogue comes with it.
    pub fn is_request(&self) -> bool {
        self.kind == "request"
    }

    /// What a curator presses to say yes: a request is done by hand, outside this page.
    pub fn accept_label(&self) -> &'static str {
        match self.is_request() {
            true => "Mark as added",
            false => "Accept",
        }
    }

    /// Who wrote the review note: a curator sees the reviewer's email, an author is only
    /// told it was a curator.
    pub fn said_by(&self) -> String {
        match self.reviewer.as_deref() {
            Some(email) if email.contains('@') => format!("{email} said"),
            _ => "The curator said".to_owned(),
        }
    }

    /// "New catalogue", or "Change to “Shocks”".
    pub fn kind_text(&self) -> String {
        match self.kind.as_str() {
            "update" => format!("Change to “{}”", self.title),
            "request" => "Catalogue request".to_owned(),
            _ => "New catalogue".to_owned(),
        }
    }

    pub fn status_text(&self) -> &'static str {
        match self.status.as_str() {
            "accepted" if self.is_request() => "Added",
            "accepted" => "Accepted",
            "declined" => "Declined",
            "withdrawn" => "Withdrawn",
            _ => "Waiting for review",
        }
    }

    /// The day it was submitted, `2026-11-08`.
    pub fn day(&self) -> &str {
        self.created.get(..10).unwrap_or(&self.created)
    }

    /// The public catalogue to open: the one an update changes, or the one an accepted new
    /// submission became.
    pub fn public(&self) -> Option<&str> {
        self.target
            .as_deref()
            .filter(|_| self.kind == "update" || self.status == "accepted")
    }
}

/// One submission with what accepting it changes.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Detail {
    #[serde(flatten)]
    pub submission: Submission,
    /// The public catalogue changed since the author copied it.
    pub stale: bool,
    pub changes: Diff,
}

/// A catalogue of the open project copied out of a public catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Proposal {
    pub catalogue: String,
    pub target: String,
    pub name: String,
}

/// What a public catalogue's header offers next to More.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicAction {
    /// A copy to use in a project of one's own.
    Copy,
    /// A copy to change, then submit back.
    Propose,
}

impl PublicAction {
    pub fn label(self) -> &'static str {
        match self {
            PublicAction::Copy => "Copy to a project…",
            PublicAction::Propose => "Propose a change…",
        }
    }
}

/// The public catalogue's header buttons, each with whether it is the main one. Everyone
/// copies; a reader also proposes a change. A curator edits the catalogue directly, finds
/// Propose in More, and has New event as the main button.
pub fn public_actions(
    public: bool,
    editor: bool,
    relayed: bool,
) -> &'static [(PublicAction, bool)] {
    match (public, editor, relayed) {
        (false, _, _) => &[],
        (true, _, true) => &[(PublicAction::Copy, true)],
        (true, false, false) => &[(PublicAction::Copy, true), (PublicAction::Propose, false)],
        (true, true, false) => &[(PublicAction::Copy, false)],
    }
}

/// The project a copy goes into unless the visitor picks another: the open one when they
/// can write to it, else their only writable one; `None` leaves "A new project".
pub fn copy_target(projects: &[Project], open: &str) -> Option<String> {
    let mut writable = projects.iter().filter(|project| {
        project.role.can_write() && !cocat_core::room_id::is_public_id(&project.id)
    });
    if let Some(open) = writable.clone().find(|project| project.id == open) {
        return Some(open.id.clone());
    }
    match (writable.next(), writable.next()) {
        (Some(only), None) => Some(only.id.clone()),
        _ => None,
    }
}

/// Whether More offers "Propose a change…": on a public catalogue, unless it follows a
/// provider, since a relayed catalogue changes only at its source.
pub fn menu_proposes(public: bool, relayed: bool) -> bool {
    public && !relayed
}

pub fn pending(all: &[Submission]) -> usize {
    all.iter()
        .filter(|submission| submission.is_pending())
        .count()
}

/// The status choices of the submission lists: the status it keeps (empty for all) and its
/// label. An accepted request reads "Added", hence "Accepted or added".
pub const STATUS_FILTERS: [(&str, &str); 5] = [
    ("", "All"),
    ("pending", "Waiting for review"),
    ("accepted", "Accepted or added"),
    ("declined", "Declined"),
    ("withdrawn", "Withdrawn"),
];

/// What a submission list keeps: a status, text in the title or a note, and a requester;
/// each empty keeps everything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    pub status: String,
    pub text: String,
    pub author: String,
}

impl Filter {
    fn keeps(&self, submission: &Submission) -> bool {
        let text = self.text.trim().to_lowercase();
        let says =
            |field: Option<&str>| field.is_some_and(|said| said.to_lowercase().contains(&text));
        (self.status.is_empty() || submission.status == self.status)
            && (self.author.is_empty() || submission.author == self.author)
            && (text.is_empty()
                || says(Some(&submission.title))
                || says(submission.note.as_deref())
                || says(submission.description.as_deref())
                || says(submission.review_note.as_deref()))
    }
}

/// The submissions `filter` keeps, the newest first.
pub fn shown(all: &[Submission], filter: &Filter) -> Vec<Submission> {
    let mut kept: Vec<_> = all
        .iter()
        .filter(|submission| filter.keeps(submission))
        .cloned()
        .collect();
    kept.sort_by_key(|submission| std::cmp::Reverse(submission.id));
    kept
}

/// Everyone who sent one of `all`, each once, sorted.
pub fn authors(all: &[Submission]) -> Vec<String> {
    let mut authors: Vec<_> = all
        .iter()
        .map(|submission| submission.author.clone())
        .collect();
    authors.sort();
    authors.dedup();
    authors
}

/// What "Submit to Public catalogues" sends; a blank field is left to the server's default.
pub fn submit_body(room: &str, catalogue: &str, fields: &SubmitFields) -> Value {
    json!({
        "room": room,
        "catalogue": catalogue,
        "title": given(&fields.title),
        "folder": given(&fields.folder),
        "description": given(&fields.description),
        "note": given(&fields.note),
    })
}

/// What the submit form holds, as typed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubmitFields {
    pub title: String,
    pub folder: String,
    pub description: String,
    pub note: String,
}

/// What "Request a catalogue" sends.
pub fn request_body(fields: &RequestFields) -> Value {
    json!({
        "title": fields.title.trim(),
        "source": fields.source.trim(),
        "note": given(&fields.note),
    })
}

/// What the request form holds, as typed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestFields {
    pub title: String,
    pub source: String,
    pub note: String,
}

pub fn update_body(room: &str, catalogue: &str, note: &str) -> Value {
    json!({ "room": room, "catalogue": catalogue, "note": given(note) })
}

/// The review; `catalogue`, the public catalogue a request became, goes only with a yes.
pub fn review_body(accept: bool, note: &str, catalogue: &str) -> Value {
    let mut body = json!({ "accept": accept, "note": given(note) });
    if let (true, Some(catalogue)) = (accept, given(catalogue)) {
        body["catalogue"] = json!(catalogue);
    }
    body
}

/// The public catalogues a request can be linked to, as id and "folder / name" label, sorted
/// by label.
pub fn linkable(index: &[PublicCatalogue]) -> Vec<(String, String)> {
    let mut choices: Vec<(String, String)> = index
        .iter()
        .map(|catalogue| {
            let label = match &catalogue.folder {
                Some(folder) => format!("{folder} / {}", catalogue.name),
                None => catalogue.name.clone(),
            };
            (catalogue.id.clone(), label)
        })
        .collect();
    choices.sort_by(|a, b| a.1.cmp(&b.1));
    choices
}

/// Copies into `project`, or a new project when it is `None`.
pub fn copy_body(project: Option<&str>) -> Value {
    json!({ "room": project })
}

/// The folders the index uses, to suggest one.
pub fn folders(index: &[PublicCatalogue]) -> Vec<String> {
    let mut folders: Vec<String> = index
        .iter()
        .filter_map(|catalogue| catalogue.folder.clone())
        .collect();
    folders.sort();
    folders.dedup();
    folders
}

/// The copied catalogue in its project.
pub fn copy_href(room: &str, catalogue: &str) -> String {
    format!("{}#c={catalogue}", browse_href(room))
}

pub fn proposal_for<'a>(proposals: &'a [Proposal], catalogue: &str) -> Option<&'a Proposal> {
    proposals
        .iter()
        .find(|proposal| proposal.catalogue == catalogue)
}

fn given(text: &str) -> Option<&str> {
    Some(text.trim()).filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cocat_core::role::Role;

    fn submission(kind: &str, status: &str) -> Submission {
        Submission {
            id: 3,
            kind: kind.into(),
            author: "ada@example.org".into(),
            target: Some("public.shocks".into()),
            title: "Shocks".into(),
            folder: None,
            description: None,
            note: None,
            status: status.into(),
            reviewer: None,
            review_note: None,
            created: "2026-11-08T10:00:00Z".into(),
            decided: None,
        }
    }

    #[test]
    fn everyone_copies_a_public_catalogue_and_its_readers_also_propose_a_change() {
        use PublicAction::{Copy, Propose};
        assert_eq!(
            public_actions(true, false, false),
            [(Copy, true), (Propose, false)]
        );
        assert_eq!(
            public_actions(true, true, false),
            [(Copy, false)],
            "a curator edits it directly, New event is their main button"
        );
        assert_eq!(public_actions(false, true, false), []);
        assert_eq!(
            public_actions(true, false, true),
            [(Copy, true)],
            "a relayed catalogue changes only at its source: nothing to propose"
        );
        assert_eq!(Copy.label(), "Copy to a project…");
        assert_eq!(Propose.label(), "Propose a change…");
    }

    #[test]
    fn more_offers_to_propose_a_change_only_on_a_public_catalogue_the_relay_does_not_hold() {
        assert!(menu_proposes(true, false));
        assert!(
            !menu_proposes(true, true),
            "a relayed catalogue changes only at its source"
        );
        assert!(!menu_proposes(false, false));
    }

    #[test]
    fn the_review_note_names_its_curator_only_by_email() {
        let mut decided = submission("new", "declined");
        assert_eq!(decided.said_by(), "The curator said");
        decided.reviewer = Some("a curator".into());
        assert_eq!(decided.said_by(), "The curator said");
        decided.reviewer = Some("alice@example.org".into());
        assert_eq!(decided.said_by(), "alice@example.org said");
    }

    #[test]
    fn a_request_reads_as_a_list_to_add() {
        let request = submission("request", "pending");
        assert!(request.is_request());
        assert_eq!(request.kind_text(), "Catalogue request");
        assert_eq!(request.accept_label(), "Mark as added");
        assert_eq!(submission("request", "accepted").status_text(), "Added");
        assert_eq!(submission("new", "pending").accept_label(), "Accept");
        assert_eq!(submission("new", "accepted").status_text(), "Accepted");
    }

    #[test]
    fn a_request_sends_what_was_typed_and_leaves_a_blank_note_out() {
        let fields = RequestFields {
            title: " Fear et al. (2012) FTEs ".into(),
            source: "https://doi.org/10.1029/2011JA017235".into(),
            note: "  ".into(),
        };
        assert_eq!(
            request_body(&fields),
            json!({"title": "Fear et al. (2012) FTEs",
                   "source": "https://doi.org/10.1029/2011JA017235", "note": null})
        );
    }

    #[test]
    fn a_submission_reads_in_plain_words() {
        let update = submission("update", "pending");
        assert_eq!(update.kind_text(), "Change to “Shocks”");
        assert_eq!(update.status_text(), "Waiting for review");
        assert_eq!(update.day(), "2026-11-08");
        assert_eq!(update.public(), Some("public.shocks"));
        let new = submission("new", "declined");
        assert_eq!(new.kind_text(), "New catalogue");
        assert_eq!(new.status_text(), "Declined");
        assert_eq!(new.public(), None, "a declined new one became nothing");
        assert_eq!(
            submission("new", "accepted").public(),
            Some("public.shocks")
        );
        assert_eq!(
            pending(&[update, new, submission("new", "withdrawn")]),
            1,
            "only those waiting count"
        );
    }

    #[test]
    fn a_detail_reads_the_server_answer() {
        let detail: Detail = serde_json::from_str(
            r#"{"id":1,"kind":"update","author":"a@b","target":"public.x","title":"X",
                "folder":null,"description":null,"note":"fixed","status":"pending",
                "reviewer":null,"review_note":null,"created":"2026-11-08T10:00:00Z",
                "decided":null,"stale":true,
                "changes":{"events":[{"uuid":"e","change":"added","fields":[],
                           "before":null,"after":{"uuid":"e"}}],"catalogues":[]}}"#,
        )
        .unwrap();
        assert!(detail.stale);
        assert_eq!(detail.submission.note.as_deref(), Some("fixed"));
        assert_eq!(detail.changes.events.len(), 1);
    }

    #[test]
    fn blank_fields_are_left_to_the_server() {
        let fields = SubmitFields {
            title: "  ".into(),
            folder: "Lab ".into(),
            description: String::new(),
            note: "please".into(),
        };
        assert_eq!(
            submit_body("r", "c", &fields),
            json!({"room": "r", "catalogue": "c", "title": null, "folder": "Lab",
                   "description": null, "note": "please"})
        );
        assert_eq!(
            update_body("r", "c", " "),
            json!({"room": "r", "catalogue": "c", "note": null})
        );
        assert_eq!(
            review_body(false, "needs sources", "public.x"),
            json!({"accept": false, "note": "needs sources"})
        );
        assert_eq!(
            review_body(true, " ", "public.x"),
            json!({"accept": true, "note": null, "catalogue": "public.x"})
        );
        assert_eq!(
            review_body(true, "done", ""),
            json!({"accept": true, "note": "done"})
        );
        assert_eq!(copy_body(None), json!({"room": null}));
        assert_eq!(copy_body(Some("lab")), json!({"room": "lab"}));
    }

    #[test]
    fn folders_are_suggested_once_each_in_order() {
        let entry = |folder: Option<&str>| PublicCatalogue {
            id: "public.x".into(),
            name: "x".into(),
            folder: folder.map(str::to_owned),
            source: None,
            description: None,
            role: Role::Viewer,
            changed: None,
            count: None,
            attributes: None,
            attribute_values: None,
            first: None,
            last: None,
            tags: Vec::new(),
            relay: None,
        };
        let index = [
            entry(Some("B")),
            entry(None),
            entry(Some("A")),
            entry(Some("B")),
        ];
        assert_eq!(folders(&index), ["A", "B"]);
    }

    #[test]
    fn a_request_is_linked_to_a_public_catalogue_picked_by_folder_and_name() {
        let entry = |id: &str, name: &str, folder: Option<&str>| PublicCatalogue {
            id: id.into(),
            name: name.into(),
            folder: folder.map(str::to_owned),
            source: None,
            description: None,
            role: Role::Viewer,
            changed: None,
            count: None,
            attributes: None,
            attribute_values: None,
            first: None,
            last: None,
            tags: Vec::new(),
            relay: None,
        };
        let index = [
            entry("public.b", "Bubbles", Some("Literature/Earth")),
            entry("public.s", "Shocks", None),
            entry("public.a", "AKR", Some("Literature/Earth")),
        ];
        assert_eq!(
            linkable(&index),
            [
                ("public.a".to_owned(), "Literature/Earth / AKR".to_owned()),
                (
                    "public.b".to_owned(),
                    "Literature/Earth / Bubbles".to_owned()
                ),
                ("public.s".to_owned(), "Shocks".to_owned()),
            ]
        );
    }

    #[test]
    fn a_copy_opens_on_its_catalogue_and_a_link_is_found_by_catalogue() {
        assert_eq!(copy_href("lab", "c1"), "../rooms/lab/browse#c=c1");
        let proposals = [Proposal {
            catalogue: "c1".into(),
            target: "public.x".into(),
            name: "X".into(),
        }];
        assert_eq!(
            proposal_for(&proposals, "c1").map(|p| p.name.as_str()),
            Some("X")
        );
        assert_eq!(proposal_for(&proposals, "c2"), None);
    }

    fn project(id: &str, role: Role) -> Project {
        Project {
            id: id.into(),
            name: id.into(),
            role,
            editors_can_share: true,
            personal: false,
            files: false,
        }
    }

    #[test]
    fn a_copy_goes_by_default_into_the_open_project_or_the_only_one() {
        let mine = project("mine", Role::Owner);
        let team = project("team", Role::Editor);
        let read = project("read", Role::Viewer);
        let all = [mine.clone(), team.clone(), read.clone()];
        assert_eq!(
            copy_target(&all, "team").as_deref(),
            Some("team"),
            "the project they came from"
        );
        assert_eq!(copy_target(&all, "read"), None, "one they cannot write to");
        assert_eq!(
            copy_target(&all, "public.shocks"),
            None,
            "two to choose from"
        );
        assert_eq!(
            copy_target(&[mine.clone(), read], "public.shocks").as_deref(),
            Some("mine"),
            "the only one they can write to"
        );
        assert_eq!(copy_target(&[], "public.shocks"), None);
    }

    fn sent(id: i64, author: &str, status: &str, title: &str, said: Option<&str>) -> Submission {
        Submission {
            id,
            author: author.into(),
            title: title.into(),
            review_note: said.map(Into::into),
            ..submission("request", status)
        }
    }

    fn ids(shown: &[Submission]) -> Vec<i64> {
        shown.iter().map(|submission| submission.id).collect()
    }

    #[test]
    fn the_list_shows_the_newest_first_and_narrows_by_status_text_and_requester() {
        let all = [
            sent(
                1,
                "ada@example.org",
                "accepted",
                "Turner bubbles",
                Some("Added as Turner"),
            ),
            sent(3, "bob@example.org", "pending", "Geotail BBFs", None),
            sent(
                2,
                "ada@example.org",
                "declined",
                "SuperMAG substorms",
                Some("Cannot be redistributed"),
            ),
        ];
        let everything = Filter::default();
        assert_eq!(ids(&shown(&all, &everything)), [3, 2, 1]);

        let declined = Filter {
            status: "declined".into(),
            ..Filter::default()
        };
        assert_eq!(ids(&shown(&all, &declined)), [2]);

        let text = |text: &str| Filter {
            text: text.into(),
            ..Filter::default()
        };
        assert_eq!(
            ids(&shown(&all, &text("bbf"))),
            [3],
            "in the title, any case"
        );
        assert_eq!(
            ids(&shown(&all, &text("redistributed"))),
            [2],
            "in the curator's note"
        );
        assert_eq!(
            ids(&shown(&all, &text("  "))),
            [3, 2, 1],
            "blank is no filter"
        );

        let ada = Filter {
            author: "ada@example.org".into(),
            ..Filter::default()
        };
        assert_eq!(ids(&shown(&all, &ada)), [2, 1]);
        assert_eq!(authors(&all), ["ada@example.org", "bob@example.org"]);
    }

    #[test]
    fn a_status_filter_names_what_the_list_shows() {
        let labels: Vec<_> = STATUS_FILTERS.iter().map(|(_, label)| *label).collect();
        assert_eq!(
            labels,
            [
                "All",
                "Waiting for review",
                "Accepted or added",
                "Declined",
                "Withdrawn"
            ]
        );
        assert_eq!(STATUS_FILTERS[0].0, "", "All filters nothing");
    }
}
