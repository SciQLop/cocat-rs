//! Messages under events: a server feature, outside the projects' documents, signed
//! with the poster's account; and the mentions they make.

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use cocat_core::model::{self, EventRecord};
use cocat_core::role::Role;
use cocat_core::time::Timestamp;
use std::collections::HashMap;
use std::time::Duration;

use cocat_server::mail::Mailer;
use cocat_server::room::RoomManager;
use cocat_server::{AppState, auth, db, links::Links, ratelimit::LoginLimit, ws};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;
use yrs::{Doc, ReadTxn, Transact};

const ROOM: &str = "11111111-2222-4333-8444-555555555555";
const EVENT: &str = "e1";
const PUBLIC_URL: &str = "https://cocat.example.org";

struct Fixture {
    state: AppState,
    alice: Uuid,
    bob: Uuid,
    carol: Uuid,
    dan: Uuid,
    _dir: TempDir,
}

impl Fixture {
    /// Alice owns the room, Bob edits it, Carol views it; Dan is not in it. It holds one
    /// event.
    async fn start() -> Self {
        let dir = TempDir::new().unwrap();
        let update_dir = dir.path().join("rooms");
        std::fs::create_dir_all(&update_dir).unwrap();
        let mail_dir = dir.path().join("mail");
        std::fs::create_dir_all(&mail_dir).unwrap();
        let env: HashMap<&str, String> = HashMap::from([
            ("COCAT_MAIL_DIR", mail_dir.to_string_lossy().into_owned()),
            ("COCAT_MAIL_FROM", "cocat@example.org".to_owned()),
            ("COCAT_PUBLIC_URL", PUBLIC_URL.to_owned()),
        ]);
        let lookup = |name: &str| env.get(name).cloned();
        let pool = db::open(&dir.path().join("test.db")).await.unwrap();
        let state = AppState {
            pool,
            secret: "test-secret".to_owned(),
            rooms: RoomManager::new(update_dir, None),
            before_attach: None,
            login_limit: LoginLimit::default(),
            mailer: Mailer::from_env(&lookup).unwrap(),
            links: Links::from_env(&lookup).unwrap(),
            oidc: Vec::new(),
            web_dir: None,
            providers: Default::default(),
            http: Default::default(),
        };
        let user = |email: &'static str| {
            let pool = state.pool.clone();
            async move {
                db::create_user(&pool, email, "hunter2", false, true)
                    .await
                    .unwrap()
            }
        };
        let (alice, bob, carol, dan) = (
            user("alice@x.org").await,
            user("bob@x.org").await,
            user("carol@x.org").await,
            user("dan@x.org").await,
        );
        db::create_room(&state.pool, alice, ROOM, "Lab", db::ProjectKind::Catalogues)
            .await
            .unwrap();
        db::add_member(&state.pool, ROOM, bob, Role::Editor)
            .await
            .unwrap();
        db::add_member(&state.pool, ROOM, carol, Role::Viewer)
            .await
            .unwrap();
        let fixture = Self {
            state,
            alice,
            bob,
            carol,
            dan,
            _dir: dir,
        };
        fixture.add_event(ROOM, EVENT).await;
        fixture
    }

    async fn add_event(&self, room: &str, uuid: &str) {
        let doc = Doc::new();
        let at = Timestamp::parse("2025-01-31T10:00:00Z").unwrap();
        let mut txn = doc.transact_mut();
        model::create_event(&mut txn, &EventRecord::new(uuid, at, at)).unwrap();
        let update = txn.encode_update_v1();
        drop(txn);
        let allowance = self
            .state
            .rooms
            .allowance(&self.state.pool, room)
            .await
            .unwrap();
        self.state
            .rooms
            .write_as(room, allowance, cocat_server::room::Author::Server, update)
            .await
            .unwrap();
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        user: Uuid,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let token = auth::start_session(&self.state.pool, user).await.unwrap();
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::COOKIE, format!("fastapiusersauth={token}"));
        let body = match body {
            Some(body) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        let response = ws::router(self.state.clone())
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, body)
    }

    async fn post(&self, user: Uuid, event: &str, text: &str) -> (StatusCode, Value) {
        let path = format!("/api/rooms/{ROOM}/events/{event}/messages");
        self.call(Method::POST, &path, user, Some(json!({ "text": text })))
            .await
    }

    /// The event's thread, as `user` reads it.
    async fn thread(&self, user: Uuid) -> Vec<Value> {
        let path = format!("/api/rooms/{ROOM}/events/{EVENT}/messages");
        let (status, body) = self.call(Method::GET, &path, user, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["messages"].as_array().unwrap().clone()
    }

    /// The mails sent once `count` have arrived, flattened so a wrapped line reads whole;
    /// they go out in the background.
    async fn mails(&self, count: usize) -> Vec<String> {
        let dir = self._dir.path().join("mail");
        let read = || -> Vec<String> {
            std::fs::read_dir(&dir)
                .unwrap()
                .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
                .map(|mail| flattened(&mail))
                .collect()
        };
        for _ in 0..100 {
            if read().len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        read()
    }

    async fn mentions(&self, user: Uuid) -> Vec<Value> {
        let (status, home) = self.call(Method::GET, "/api/me/home", user, None).await;
        assert_eq!(status, StatusCode::OK, "{home}");
        home["mentions"].as_array().unwrap().clone()
    }
}

/// The mail's text with quoted-printable's soft line breaks and escaped `=` undone.
fn flattened(mail: &str) -> String {
    mail.replace("=\r\n", "")
        .replace("=\n", "")
        .replace("=3D", "=")
}

#[tokio::test]
async fn the_members_a_message_names_are_mailed_a_link_to_it() {
    let fixture = Fixture::start().await;

    let (status, body) = fixture
        .post(
            fixture.carol,
            EVENT,
            "@bob@x.org @alice@x.org @dan@x.org see this",
        )
        .await;

    assert_eq!(status, StatusCode::CREATED, "{body}");
    let mails = fixture.mails(2).await;
    assert_eq!(mails.len(), 2, "only the members named: {mails:?}");
    let to = |address: &str| {
        mails
            .iter()
            .find(|mail| mail.contains(&format!("To: {address}")))
    };
    let mail = to("bob@x.org").expect("Bob is mailed");
    assert!(to("alice@x.org").is_some(), "{mails:?}");
    assert!(mail.contains("carol@x.org mentioned you in Lab"), "{mail}");
    assert!(mail.contains("see this"), "{mail}");
    assert!(
        mail.contains(&format!(
            "{PUBLIC_URL}/ui/rooms/{ROOM}/browse#all&event={EVENT}"
        )),
        "{mail}"
    );
}

#[tokio::test]
async fn an_address_never_confirmed_is_not_mailed() {
    let fixture = Fixture::start().await;
    let eve = db::create_user(&fixture.state.pool, "eve@x.org", "hunter2", false, false)
        .await
        .unwrap();
    db::add_member(&fixture.state.pool, ROOM, eve, Role::Viewer)
        .await
        .unwrap();

    fixture
        .post(fixture.alice, EVENT, "@eve@x.org click here")
        .await;

    assert_eq!(
        fixture.mentions(eve).await.len(),
        1,
        "the mention still waits on Home"
    );
    assert_eq!(fixture.mails(1).await, Vec::<String>::new());
}

#[tokio::test]
async fn an_odd_event_id_is_escaped_in_the_mailed_link() {
    let fixture = Fixture::start().await;
    fixture.add_event(ROOM, "e 2").await;

    let path = format!("/api/rooms/{ROOM}/events/e%202/messages");
    let (status, body) = fixture
        .call(
            Method::POST,
            &path,
            fixture.alice,
            Some(json!({"text": "@bob@x.org"})),
        )
        .await;

    assert_eq!(status, StatusCode::CREATED, "{body}");
    let mails = fixture.mails(1).await;
    assert!(mails[0].contains("#all&event=e%202\r\n"), "{mails:?}");
}

#[tokio::test]
async fn a_message_naming_no_one_mails_no_one() {
    let fixture = Fixture::start().await;

    fixture
        .post(fixture.carol, EVENT, "Is this a bow shock?")
        .await;

    assert_eq!(fixture.mails(1).await, Vec::<String>::new());
}

#[tokio::test]
async fn a_viewer_posts_a_message_the_server_signs() {
    let fixture = Fixture::start().await;

    let (status, body) = fixture
        .post(
            fixture.carol,
            EVENT,
            "Is this a bow shock? @bob@x.org @dan@x.org",
        )
        .await;

    assert_eq!(status, StatusCode::CREATED, "{body}");
    let thread = fixture.thread(fixture.alice).await;
    assert_eq!(thread.len(), 1);
    assert_eq!(thread[0]["id"], body["id"]);
    assert_eq!(thread[0]["author"], "carol@x.org");
    assert_eq!(
        thread[0]["text"],
        "Is this a bow shock? @bob@x.org @dan@x.org"
    );
    assert_eq!(fixture.mentions(fixture.bob).await.len(), 1);
    assert!(
        fixture.mentions(fixture.dan).await.is_empty(),
        "Dan is not in the project"
    );
}

#[tokio::test]
async fn a_message_stays_out_of_the_projects_document() {
    let fixture = Fixture::start().await;
    fixture.post(fixture.bob, EVENT, "server side only").await;

    let roots: Vec<String> = fixture
        .state
        .rooms
        .read(ROOM, |doc: &Doc| {
            doc.transact()
                .root_refs()
                .map(|(name, _)| name.to_owned())
                .collect()
        })
        .await
        .unwrap();

    assert!(!roots.iter().any(|root| root == "threads"), "{roots:?}");
}

#[tokio::test]
async fn a_project_counts_each_events_messages_not_deleted() {
    let fixture = Fixture::start().await;
    fixture.add_event(ROOM, "e2").await;
    fixture.post(fixture.bob, EVENT, "one").await;
    let (_, two) = fixture.post(fixture.bob, EVENT, "two").await;
    fixture.post(fixture.carol, "e2", "three").await;
    let delete = format!("/api/rooms/{ROOM}/messages/{}", two["id"].as_str().unwrap());
    fixture
        .call(Method::DELETE, &delete, fixture.bob, None)
        .await;

    let (status, counts) = fixture
        .call(
            Method::GET,
            &format!("/api/rooms/{ROOM}/messages/counts"),
            fixture.carol,
            None,
        )
        .await;

    assert_eq!(status, StatusCode::OK, "{counts}");
    assert_eq!(counts["counts"], json!({ "e1": 1, "e2": 1 }));
}

#[tokio::test]
async fn a_mention_waits_on_home_until_the_event_is_opened() {
    let fixture = Fixture::start().await;
    fixture
        .post(fixture.carol, EVENT, "@bob@x.org have a look")
        .await;

    let mentions = fixture.mentions(fixture.bob).await;

    assert_eq!(mentions.len(), 1, "{mentions:?}");
    assert_eq!(mentions[0]["room"], ROOM);
    assert_eq!(mentions[0]["room_name"], "Lab");
    assert_eq!(mentions[0]["event"], EVENT);
    assert_eq!(mentions[0]["author"], "carol@x.org");
    assert_eq!(mentions[0]["text"], "@bob@x.org have a look");
    assert!(fixture.mentions(fixture.carol).await.is_empty());

    fixture.thread(fixture.bob).await;

    assert!(
        fixture.mentions(fixture.bob).await.is_empty(),
        "reading the thread saw it"
    );
}

#[tokio::test]
async fn a_message_needs_a_member_an_event_and_text() {
    let fixture = Fixture::start().await;

    assert_eq!(
        fixture.post(fixture.dan, EVENT, "hi").await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture.post(fixture.bob, "nope", "hi").await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture.post(fixture.bob, EVENT, " ").await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[tokio::test]
async fn nobody_posts_in_a_public_project() {
    let fixture = Fixture::start().await;
    sqlx::query("INSERT INTO room (id, name, public) VALUES ('public.lab', 'Lab', 1)")
        .execute(&fixture.state.pool)
        .await
        .unwrap();
    fixture.add_event("public.lab", EVENT).await;

    let path = format!("/api/rooms/public.lab/events/{EVENT}/messages");
    let (status, _) = fixture
        .call(
            Method::POST,
            &path,
            fixture.dan,
            Some(json!({ "text": "spam" })),
        )
        .await;

    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_author_or_an_owner_deletes_a_message() {
    let fixture = Fixture::start().await;
    let (_, first) = fixture.post(fixture.carol, EVENT, "one").await;
    let (_, second) = fixture.post(fixture.carol, EVENT, "two").await;
    let delete = |message: &Value| {
        format!(
            "/api/rooms/{ROOM}/messages/{}",
            message["id"].as_str().unwrap()
        )
    };

    let (by_bob, _) = fixture
        .call(Method::DELETE, &delete(&first), fixture.bob, None)
        .await;
    let (by_carol, _) = fixture
        .call(Method::DELETE, &delete(&first), fixture.carol, None)
        .await;
    let (by_alice, _) = fixture
        .call(Method::DELETE, &delete(&second), fixture.alice, None)
        .await;

    assert_eq!(by_bob, StatusCode::FORBIDDEN, "an editor is not the author");
    assert_eq!(by_carol, StatusCode::NO_CONTENT);
    assert_eq!(by_alice, StatusCode::NO_CONTENT);
    let thread = fixture.thread(fixture.alice).await;
    assert!(
        thread
            .iter()
            .all(|message| message["deleted"] == true && message["text"] == "")
    );
}

#[tokio::test]
async fn deleting_a_message_takes_its_mentions_off_home() {
    let fixture = Fixture::start().await;
    let (_, posted) = fixture
        .post(fixture.carol, EVENT, "@bob@x.org oops, not for you")
        .await;
    let path = format!(
        "/api/rooms/{ROOM}/messages/{}",
        posted["id"].as_str().unwrap()
    );

    let (status, _) = fixture
        .call(Method::DELETE, &path, fixture.carol, None)
        .await;

    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        fixture.mentions(fixture.bob).await.is_empty(),
        "its text stays nowhere"
    );
}

#[tokio::test]
async fn the_people_to_mention_include_those_in_through_a_group() {
    let fixture = Fixture::start().await;
    let pool = &fixture.state.pool;
    sqlx::query("INSERT INTO user_group (id, name, created_by) VALUES ('g1', 'Team', ?)")
        .bind(fixture.alice.to_string())
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO group_member (group_id, user_id, role) VALUES ('g1', ?, 'member')")
        .bind(fixture.dan.to_string())
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO room_group (room_id, group_id, role) VALUES (?, 'g1', 'viewer')")
        .bind(ROOM)
        .execute(pool)
        .await
        .unwrap();

    let (status, people) = fixture
        .call(
            Method::GET,
            &format!("/api/rooms/{ROOM}/people"),
            fixture.carol,
            None,
        )
        .await;

    assert_eq!(status, StatusCode::OK, "{people}");
    assert_eq!(
        people["emails"],
        json!(["alice@x.org", "bob@x.org", "carol@x.org", "dan@x.org"])
    );
}

#[tokio::test]
async fn nobody_lists_the_people_of_a_public_project() {
    let fixture = Fixture::start().await;
    sqlx::query("INSERT INTO room (id, name, public) VALUES ('public.lab', 'Lab', 1)")
        .execute(&fixture.state.pool)
        .await
        .unwrap();

    let (status, _) = fixture
        .call(
            Method::GET,
            "/api/rooms/public.lab/people",
            fixture.dan,
            None,
        )
        .await;

    assert_eq!(status, StatusCode::FORBIDDEN);
}
