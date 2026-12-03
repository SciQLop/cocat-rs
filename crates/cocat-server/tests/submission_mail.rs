//! Mail about submissions to the public catalogues: the curators hear of a new one, its
//! author of the decision. A missing or broken mailer changes nothing else.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use cocat_core::model::{self, EventRecord, NewCatalogue};
use cocat_core::time::Timestamp;
use cocat_server::mail::Mailer;
use cocat_server::room::{Author, RoomManager};
use cocat_server::{
    AppState, auth, db, lifecycle, links::Links, ratelimit::LoginLimit, submissions, ws,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;
use uuid::Uuid;
use yrs::{ReadTxn, StateVector, Transact};

const PUBLIC_URL: &str = "https://cocat.example.org";

#[derive(PartialEq)]
enum Mail {
    Off,
    Directory,
    /// A directory that does not exist: every send fails.
    Broken,
}

/// Two curators (one through the curator flag, one an administrator), an author with a
/// project, and an inactive curator who gets nothing.
struct World {
    state: AppState,
    curator: Uuid,
    admin: Uuid,
    author: Uuid,
    project: String,
    mail_dir: PathBuf,
    _dir: TempDir,
}

impl World {
    async fn start(mail: Mail) -> Self {
        let dir = TempDir::new().unwrap();
        let rooms = dir.path().join("rooms");
        fs::create_dir_all(&rooms).unwrap();
        let mail_dir = dir.path().join("mail");
        if mail == Mail::Directory {
            fs::create_dir_all(&mail_dir).unwrap();
        }
        let mut env: HashMap<&str, String> = HashMap::new();
        if mail != Mail::Off {
            env.insert("COCAT_MAIL_DIR", mail_dir.to_string_lossy().into_owned());
            env.insert("COCAT_MAIL_FROM", "cocat@example.org".to_owned());
            env.insert("COCAT_PUBLIC_URL", PUBLIC_URL.to_owned());
        }
        let lookup = |name: &str| env.get(name).cloned();
        let state = AppState {
            pool: db::open(&dir.path().join("test.db")).await.unwrap(),
            secret: "test-secret".to_owned(),
            rooms: RoomManager::new(rooms, None),
            before_attach: None,
            login_limit: LoginLimit::default(),
            mailer: Mailer::from_env(&lookup).unwrap(),
            links: Links::from_env(&lookup).unwrap(),
            oidc: Vec::new(),
            web_dir: None,
            providers: Default::default(),
            http: Default::default(),
        };
        let account = |email: &'static str, admin: bool| {
            db::create_user(&state.pool, email, "pwd", admin, true)
        };
        let curator = account("curator@example.org", false).await.unwrap();
        db::set_curator(&state.pool, curator, true).await.unwrap();
        let admin = account("admin@example.org", true).await.unwrap();
        let retired = account("retired@example.org", false).await.unwrap();
        db::set_curator(&state.pool, retired, true).await.unwrap();
        sqlx::query(r#"UPDATE "user" SET is_active = 0 WHERE id = ?"#)
            .bind(retired.to_string())
            .execute(&state.pool)
            .await
            .unwrap();
        let author = account("author@example.org", false).await.unwrap();
        let project = lifecycle::create_room(&state, author, "Lab")
            .await
            .unwrap()
            .id;
        Self {
            state,
            curator,
            admin,
            author,
            project,
            mail_dir,
            _dir: dir,
        }
    }

    async fn call(&self, caller: Uuid, path: &str, body: Value) -> (StatusCode, Value) {
        let token = auth::start_session(&self.state.pool, caller).await.unwrap();
        let request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::COOKIE, format!("fastapiusersauth={token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = ws::router(self.state.clone())
            .oneshot(request)
            .await
            .unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 22).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// The author's project gets catalogue "mine" with three events.
    async fn catalogue(&self) {
        let doc = yrs::Doc::new();
        {
            let mut txn = doc.transact_mut();
            let mut events = Vec::new();
            for (day, uuid) in ["a", "b", "c"].iter().enumerate() {
                let at = Timestamp::from_unix_nanos(
                    i64::try_from(day).unwrap() * 86_400 * 1_000_000_000,
                )
                .unwrap();
                model::create_event(&mut txn, &EventRecord::new(*uuid, at, at)).unwrap();
                events.push((*uuid).to_owned());
            }
            let new = NewCatalogue {
                uuid: "mine".to_owned(),
                name: "Waves".to_owned(),
                ..NewCatalogue::default()
            };
            model::create_catalogue(&mut txn, &new).unwrap();
            assert!(model::add_catalogue_events(&mut txn, "mine", &events));
        }
        let update = doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        self.state
            .rooms
            .write_as(&self.project, u64::MAX, Author::Client(self.author), update)
            .await
            .unwrap();
    }

    async fn submit(&self) -> i64 {
        self.catalogue().await;
        let body = json!({"room": self.project, "catalogue": "mine", "folder": "Lab/Waves",
                          "description": "Three waves", "note": "From the 2019 campaign"});
        let (status, made) = self
            .call(self.author, "/api/public/submissions", body)
            .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        made["id"].as_i64().unwrap()
    }

    async fn request(&self, by: Uuid) -> i64 {
        let body = json!({"title": "Flux transfer events of Fear et al. (2012)",
                          "source": "doi:10.1029/2012JA017763", "note": "Table 2"});
        let (status, made) = self
            .call(by, "/api/public/submissions/requests", body)
            .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        made["id"].as_i64().unwrap()
    }

    async fn review(&self, by: Uuid, id: i64, accept: bool, note: &str) -> StatusCode {
        let path = format!("/api/public/submissions/{id}/review");
        let (status, body) = self
            .call(by, &path, json!({"accept": accept, "note": note}))
            .await;
        assert!(status.is_success() || status.is_client_error(), "{body}");
        status
    }

    fn mails(&self) -> Vec<String> {
        if !self.mail_dir.is_dir() {
            return Vec::new();
        }
        fs::read_dir(&self.mail_dir)
            .unwrap()
            .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
            .map(|mail| quoted_printable(&mail))
            .collect()
    }

    /// The mails once `count` arrived, and a moment more to let a stray one show.
    async fn wait_for(&self, count: usize) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.mails().len() < count {
            assert!(Instant::now() < deadline, "{:?}", self.mails());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        self.mails()
    }
}

fn to<'a>(mails: &'a [String], address: &str) -> Vec<&'a String> {
    let marker = format!("To: {address}\r\n");
    mails.iter().filter(|mail| mail.contains(&marker)).collect()
}

/// Soft line breaks dropped and `=XX` decoded, as a mail client shows the body.
fn quoted_printable(encoded: &str) -> String {
    let joined = encoded.replace("=\r\n", "");
    let bytes = joined.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = bytes
            .get(index + 1..index + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match (bytes[index], hex) {
            (b'=', Some(byte)) => {
                decoded.push(byte);
                index += 3;
            }
            (byte, _) => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded).unwrap()
}

#[tokio::test]
async fn each_curator_gets_one_mail_with_the_submission_and_a_link() {
    let world = World::start(Mail::Directory).await;

    let id = world.submit().await;

    let mails = world.wait_for(2).await;
    assert_eq!(mails.len(), 2, "{mails:?}");
    for curator in ["curator@example.org", "admin@example.org"] {
        let theirs = to(&mails, curator);
        assert_eq!(theirs.len(), 1, "{mails:?}");
        let mail = theirs[0];
        assert!(mail.contains("Subject: New submission: Waves"), "{mail}");
        for expected in [
            "author@example.org submits a new catalogue",
            "Title: Waves",
            "Folder: Lab/Waves",
            "Description: Three waves",
            "Events: 3",
            "From the 2019 campaign",
            &format!("{PUBLIC_URL}/ui/app#submission={id}"),
        ] {
            assert!(mail.contains(expected), "{expected:?} missing: {mail}");
        }
    }
    assert!(to(&mails, "retired@example.org").is_empty());
    assert!(to(&mails, "author@example.org").is_empty());
}

#[tokio::test]
async fn a_request_mail_says_where_the_list_is() {
    let world = World::start(Mail::Directory).await;

    world.request(world.author).await;

    let mails = world.wait_for(2).await;
    let mail = to(&mails, "curator@example.org")[0];
    assert!(mail.contains("asks the curators to add a list"), "{mail}");
    assert!(mail.contains("Where: doi:10.1029/2012JA017763"), "{mail}");
    assert!(mail.contains("Table 2"), "{mail}");
}

#[tokio::test]
async fn the_author_gets_the_decision_and_the_note() {
    let world = World::start(Mail::Directory).await;
    let id = world.request(world.author).await;
    world.wait_for(2).await;

    assert_eq!(
        world
            .review(world.curator, id, false, "Already public as FTE-2012")
            .await,
        StatusCode::OK
    );

    let mails = world.wait_for(3).await;
    assert_eq!(mails.len(), 3, "{mails:?}");
    let theirs = to(&mails, "author@example.org");
    assert_eq!(theirs.len(), 1, "{mails:?}");
    let mail = theirs[0];
    assert!(
        mail.contains("Subject: Your submission was declined: Flux transfer events"),
        "{mail}"
    );
    assert!(mail.contains("A curator declined"), "{mail}");
    assert!(mail.contains("Already public as FTE-2012"), "{mail}");
    assert!(
        mail.contains(&format!("{PUBLIC_URL}/ui/app#submission={id}")),
        "{mail}"
    );
    assert!(
        !mail.contains("curator@example.org"),
        "the reviewer stays anonymous: {mail}"
    );
}

#[tokio::test]
async fn an_accepted_catalogue_is_mailed_once_it_is_public() {
    let world = World::start(Mail::Directory).await;
    let id = world.submit().await;
    world.wait_for(2).await;

    assert_eq!(
        world.review(world.admin, id, true, "").await,
        StatusCode::OK
    );

    let mails = world.wait_for(3).await;
    let theirs = to(&mails, "author@example.org");
    assert_eq!(theirs.len(), 1, "{mails:?}");
    assert!(
        theirs[0].contains("Subject: Your submission was accepted: Waves"),
        "{}",
        theirs[0]
    );
    assert!(
        !theirs[0].contains("Their note"),
        "no empty note: {}",
        theirs[0]
    );
}

#[tokio::test]
async fn a_curator_is_not_mailed_about_their_own_submission() {
    let world = World::start(Mail::Directory).await;

    let id = world.request(world.curator).await;
    let mails = world.wait_for(1).await;
    assert_eq!(mails.len(), 1, "{mails:?}");
    assert_eq!(to(&mails, "admin@example.org").len(), 1, "{mails:?}");

    assert_eq!(
        world.review(world.curator, id, true, "mine").await,
        StatusCode::OK
    );
    let mails = world.wait_for(1).await;
    assert_eq!(mails.len(), 1, "no mail to oneself: {mails:?}");
}

#[tokio::test]
async fn a_deleted_author_and_a_withdrawal_get_no_mail() {
    let world = World::start(Mail::Directory).await;
    let withdrawn = world.request(world.author).await;
    let orphan = world.request(world.author).await;
    world.wait_for(4).await;

    let path = format!("/api/public/submissions/{withdrawn}/withdraw");
    let (status, body) = world.call(world.author, &path, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    sqlx::query(r#"DELETE FROM "user" WHERE id = ?"#)
        .bind(world.author.to_string())
        .execute(&world.state.pool)
        .await
        .unwrap();
    assert_eq!(
        world.review(world.curator, orphan, true, "").await,
        StatusCode::OK
    );

    let mails = world.wait_for(4).await;
    assert_eq!(mails.len(), 4, "{mails:?}");
}

#[tokio::test]
async fn without_a_mailer_submissions_and_decisions_work_as_before() {
    let world = World::start(Mail::Off).await;

    let id = world.submit().await;
    assert_eq!(
        world.review(world.curator, id, true, "").await,
        StatusCode::OK
    );

    let stored = submissions::one(&world.state.pool, id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.status, submissions::ACCEPTED);
    assert!(world.mails().is_empty());
}

#[tokio::test]
async fn a_mail_failure_neither_fails_nor_undoes_anything() {
    let world = World::start(Mail::Broken).await;

    let id = world.submit().await;
    assert_eq!(
        world.review(world.curator, id, false, "no").await,
        StatusCode::OK
    );

    let stored = submissions::one(&world.state.pool, id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.status, submissions::DECLINED);
    assert_eq!(stored.review_note.as_deref(), Some("no"));
}
