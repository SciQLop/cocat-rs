//! Public catalogues: projects with a `public.` id that every signed-in account reads and
//! curators edit. Nobody owns, joins or shares them.

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use cocat_core::model::{self, EventRecord};
use cocat_core::role::Role;
use cocat_core::store::FileRoomStore;
use cocat_core::time::Timestamp;
use cocat_server::history::stamps::{StampFile, stamp_for};
use cocat_server::room::{Author, RoomManager};
use cocat_server::{
    AppState, auth, db, groups, links::Links, public_search, ratelimit::LoginLimit, ws,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::time::Duration;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt;
use uuid::Uuid;
use yrs::{Doc, ReadTxn, Transact};

/// A server with a reader (any signed-in account), a marked curator and an administrator.
struct World {
    state: AppState,
    update_dir: PathBuf,
    reader: Uuid,
    curator: Uuid,
    admin: Uuid,
    _dir: TempDir,
}

impl World {
    async fn start() -> Self {
        let dir = TempDir::new().unwrap();
        let update_dir = dir.path().join("rooms");
        fs::create_dir_all(&update_dir).unwrap();
        let pool = db::open(&dir.path().join("test.db")).await.unwrap();
        let state = AppState {
            pool,
            secret: "test-secret".to_owned(),
            rooms: RoomManager::new(update_dir.clone(), None),
            before_attach: None,
            login_limit: LoginLimit::default(),
            mailer: None,
            links: Links::default(),
            oidc: Vec::new(),
            web_dir: None,
            providers: Default::default(),
            http: Default::default(),
        };
        let reader = db::create_user(&state.pool, "reader@example.org", "pwd", false, true)
            .await
            .unwrap();
        let curator = db::create_user(&state.pool, "curator@example.org", "pwd", false, true)
            .await
            .unwrap();
        db::set_curator(&state.pool, curator, true).await.unwrap();
        let admin = db::create_user(&state.pool, "admin@example.org", "pwd", true, true)
            .await
            .unwrap();
        Self {
            state,
            update_dir,
            reader,
            curator,
            admin,
            _dir: dir,
        }
    }

    /// A public catalogue made by the curator through the API; its id.
    async fn public(&self, body: Value) -> String {
        let (status, created) = self
            .call(Some(self.curator), Method::POST, "/api/public", Some(body))
            .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        created["id"].as_str().unwrap().to_owned()
    }

    async fn call(
        &self,
        caller: Option<Uuid>,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(caller) = caller {
            let token = auth::start_session(&self.state.pool, caller).await.unwrap();
            request = request.header(header::COOKIE, format!("fastapiusersauth={token}"));
        }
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
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// One event and a catalogue holding it, as the curator's first version.
    fn seed(&self, room: &str) {
        let doc = Doc::new();
        let record = {
            let before = doc.transact().state_vector();
            let mut txn = doc.transact_mut();
            let at = Timestamp::parse("2020-01-01T00:00:00Z").unwrap();
            model::create_event(&mut txn, &EventRecord::new("e1", at, at)).unwrap();
            bytes::Bytes::from(txn.encode_diff_v1(&before))
        };
        let (mut store, _) = FileRoomStore::open(&self.update_dir, room).unwrap();
        store.append(record.clone()).unwrap();
        store.flush().unwrap();
        let mut stamps = StampFile::open(&self.update_dir, room).unwrap();
        stamps.append(stamp_for(0, Some(self.curator), 0, &record));
        stamps.write().unwrap();
    }
}

#[tokio::test]
async fn every_signed_in_account_reads_and_curators_edit() {
    let world = World::start().await;
    let id = world.public(json!({"name": "Shocks"})).await;
    let stranger = db::create_user(&world.state.pool, "x@example.org", "pwd", false, true)
        .await
        .unwrap();

    let role = |user| db::role_in(&world.state.pool, &id, user);
    assert_eq!(role(world.reader).await.unwrap(), Some(Role::Viewer));
    assert_eq!(role(stranger).await.unwrap(), Some(Role::Viewer));
    assert_eq!(role(world.curator).await.unwrap(), Some(Role::Editor));
    assert_eq!(role(world.admin).await.unwrap(), Some(Role::Editor));
    assert_eq!(role(Uuid::new_v4()).await.unwrap(), None);

    db::set_curator(&world.state.pool, world.curator, false)
        .await
        .unwrap();
    assert_eq!(role(world.curator).await.unwrap(), Some(Role::Viewer));
}

#[tokio::test]
async fn only_curators_create_and_the_id_is_reserved_for_them() {
    let world = World::start().await;
    let (status, body) = world
        .call(
            Some(world.reader),
            Method::POST,
            "/api/public",
            Some(json!({"name": "Mine"})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["detail"], "Only curators can create public catalogues");
    let (status, _) = world
        .call(
            None,
            Method::POST,
            "/api/public",
            Some(json!({"name": "x"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, created) = world
        .call(
            Some(world.admin),
            Method::POST,
            "/api/public",
            Some(json!({
                "name": " Solar wind lists ",
                "folder": "AMDA/Solar wind",
                "source": "AMDA",
                "description": "Shocks seen by ACE",
                "key": "amda.sharedcatalog_22"
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["id"], "public.amda.sharedcatalog_22");
    assert_eq!(created["name"], "Solar wind lists");
    assert_eq!(created["folder"], "AMDA/Solar wind");
    assert_eq!(created["role"], "editor");

    let generated = world.public(json!({"name": "Plain"})).await;
    assert!(generated.starts_with("public."), "{generated}");
    assert!(cocat_core::room_id::is_public_id(&generated));

    for (body, wanted) in [
        (
            json!({"name": "again", "key": "amda.sharedcatalog_22"}),
            StatusCode::CONFLICT,
        ),
        (
            json!({"name": "bad", "key": "../up"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"name": "bad", "key": ".lead"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"name": "bad", "key": "a..b"}),
            StatusCode::BAD_REQUEST,
        ),
        (json!({"name": "   "}), StatusCode::BAD_REQUEST),
        (
            json!({"name": "ok", "folder": "x".repeat(201)}),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (status, answer) = world
            .call(
                Some(world.curator),
                Method::POST,
                "/api/public",
                Some(body.clone()),
            )
            .await;
        assert_eq!(status, wanted, "{body}: {answer}");
    }
}

#[tokio::test]
async fn the_index_lists_them_for_everyone_signed_in_and_the_project_list_does_not() {
    let world = World::start().await;
    let id = world
        .public(json!({"name": "Shocks", "folder": "AMDA", "source": "AMDA", "description": "d"}))
        .await;
    world.seed(&id);

    let (status, index) = world
        .call(Some(world.reader), Method::GET, "/api/public", None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let entry = &index[0];
    assert_eq!(entry["id"], id.as_str());
    assert_eq!(entry["name"], "Shocks");
    assert_eq!(entry["folder"], "AMDA");
    assert_eq!(entry["source"], "AMDA");
    assert_eq!(entry["description"], "d");
    assert_eq!(entry["role"], "viewer");
    assert!(entry["changed"].as_str().is_some(), "{entry}");

    let (_, index) = world
        .call(Some(world.curator), Method::GET, "/api/public", None)
        .await;
    assert_eq!(index[0]["role"], "editor");
    let (status, _) = world.call(None, Method::GET, "/api/public", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    for caller in [world.reader, world.curator] {
        let (_, rooms) = world
            .call(Some(caller), Method::GET, "/api/rooms", None)
            .await;
        assert!(
            rooms
                .as_array()
                .unwrap()
                .iter()
                .all(|room| room["id"] != id.as_str()),
            "{rooms}"
        );
    }
}

/// What a reader, a curator and an administrator get on each route of a public project.
#[tokio::test]
async fn the_routes_answer_as_the_roles_say() {
    let world = World::start().await;
    let id = world.public(json!({"name": "Shocks"})).await;
    world.seed(&id);
    let group = groups::create(&world.state, world.curator, "team")
        .await
        .unwrap();
    let member = world.reader.to_string();
    let conflict = 409;
    // (method, path, body, [reader, curator, admin])
    let rows: Vec<(Method, String, Option<Value>, [u16; 3])> = vec![
        (Method::GET, "catalogues".into(), None, [200, 200, 200]),
        (Method::GET, "history".into(), None, [200, 200, 200]),
        (Method::GET, "history/0".into(), None, [200, 200, 200]),
        (Method::GET, "history/0/state".into(), None, [200, 200, 200]),
        (
            Method::POST,
            "history/commit".into(),
            Some(json!({"message": "m"})),
            [403, 200, 409],
        ),
        (
            Method::PUT,
            "history/0/name".into(),
            Some(json!({"name": "v1"})),
            [403, 204, 204],
        ),
        (Method::GET, "members".into(), None, [conflict; 3]),
        (
            Method::PATCH,
            format!("members/{member}"),
            Some(json!({"role": "editor"})),
            [conflict; 3],
        ),
        (
            Method::DELETE,
            format!("members/{member}"),
            None,
            [conflict; 3],
        ),
        (
            Method::POST,
            "owner".into(),
            Some(json!({"user_id": member})),
            [conflict; 3],
        ),
        (
            Method::PUT,
            "editors-can-share".into(),
            Some(json!({"allowed": false})),
            [conflict; 3],
        ),
        (Method::GET, "invitations".into(), None, [conflict; 3]),
        (
            Method::POST,
            "invitations".into(),
            Some(json!({"role": "viewer"})),
            [conflict; 3],
        ),
        (Method::DELETE, "invitations/1".into(), None, [conflict; 3]),
        (Method::GET, "suggestions".into(), None, [conflict; 3]),
        (Method::GET, "groups".into(), None, [conflict; 3]),
        (
            Method::PUT,
            format!("groups/{}", group.id),
            Some(json!({"role": "viewer"})),
            [conflict; 3],
        ),
        (
            Method::DELETE,
            format!("groups/{}", group.id),
            None,
            [conflict; 3],
        ),
        (
            Method::PATCH,
            String::new(),
            Some(json!({"name": "Bow shocks"})),
            [403, 200, 200],
        ),
    ];
    let mut wrong = Vec::new();
    for (method, tail, body, wanted) in &rows {
        let path = match tail.as_str() {
            "" => format!("/api/rooms/{id}"),
            tail => format!("/api/rooms/{id}/{tail}"),
        };
        let (status, _) = world.call(None, method.clone(), &path, body.clone()).await;
        if status != StatusCode::UNAUTHORIZED {
            wrong.push(format!("{method} {path} anonymous: {status}"));
        }
        for (caller, wanted) in [world.reader, world.curator, world.admin]
            .into_iter()
            .zip(wanted)
        {
            let (status, answer) = world
                .call(Some(caller), method.clone(), &path, body.clone())
                .await;
            if status.as_u16() != *wanted {
                wrong.push(format!(
                    "{method} {path} as {caller}: {status} {answer}, wanted {wanted}"
                ));
            }
        }
    }
    let (status, answer) = world
        .call(
            Some(world.reader),
            Method::GET,
            &format!("/room/{id}/users"),
            None,
        )
        .await;
    if status != StatusCode::CONFLICT {
        wrong.push(format!("legacy users: {status} {answer}"));
    }
    assert_eq!(wrong, Vec::<String>::new());

    let (_, refused) = world
        .call(
            Some(world.admin),
            Method::GET,
            &format!("/api/rooms/{id}/members"),
            None,
        )
        .await;
    assert_eq!(
        refused["detail"],
        "A public catalogue has no members: it cannot be shared, left or handed over"
    );
}

#[tokio::test]
async fn a_reader_copies_a_public_version_into_a_project_of_their_own() {
    let world = World::start().await;
    let id = world.public(json!({"name": "Shocks"})).await;
    world.seed(&id);

    let (status, copied) = world
        .call(
            Some(world.reader),
            Method::POST,
            &format!("/api/rooms/{id}/history/0/copy"),
            Some(json!({"name": "My shocks"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{copied}");
    let copy = copied["room"].as_str().unwrap();
    assert_eq!(
        db::role_in(&world.state.pool, copy, world.reader)
            .await
            .unwrap(),
        Some(Role::Owner)
    );
}

#[tokio::test]
async fn only_curators_delete_one() {
    let world = World::start().await;
    let id = world.public(json!({"name": "Shocks"})).await;
    let path = format!("/api/rooms/{id}");
    let (status, _) = world
        .call(Some(world.reader), Method::DELETE, &path, None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = world
        .call(Some(world.curator), Method::DELETE, &path, None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!db::room_exists(&world.state.pool, &id).await.unwrap());
}

#[tokio::test]
async fn a_public_project_can_never_get_members_invitations_or_groups() {
    let world = World::start().await;
    let id = world.public(json!({"name": "Shocks"})).await;
    let pool = &world.state.pool;
    assert!(
        db::add_member(pool, &id, world.reader, Role::Viewer)
            .await
            .is_err()
    );
    let group = groups::create(&world.state, world.curator, "team")
        .await
        .unwrap();
    let granted =
        sqlx::query("INSERT INTO room_group (room_id, group_id, role) VALUES (?, ?, 'viewer')")
            .bind(&id)
            .bind(&group.id)
            .execute(pool)
            .await;
    assert!(granted.is_err());
    let invited = sqlx::query(
        "INSERT INTO invitation (token_hash, room_id, role, expires_at) VALUES ('h', ?, 'viewer', '2999-01-01')",
    )
    .bind(&id)
    .execute(pool)
    .await;
    assert!(invited.is_err());
}

#[tokio::test]
async fn ids_with_the_reserved_prefix_that_are_not_public_stop_the_server() {
    let world = World::start().await;
    world.public(json!({"name": "Fine"})).await;
    db::refuse_reserved_ids(&world.state.pool).await.unwrap();

    sqlx::query("INSERT INTO room (id, name) VALUES ('public.lab', 'Lab')")
        .execute(&world.state.pool)
        .await
        .unwrap();
    let error = db::refuse_reserved_ids(&world.state.pool)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("public.lab"), "{error}");
    assert!(error.contains("public catalogues"), "{error}");
}

#[tokio::test]
async fn the_server_refuses_to_start_on_a_reserved_id() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("test.db");
    let pool = db::open(&db_path).await.unwrap();
    sqlx::query("INSERT INTO room (id, name) VALUES ('public.lab', 'Lab')")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_cocat-server"))
        .args([
            "serve",
            "--host",
            "127.0.0.1",
            "--port",
            "0",
            "--update_dir",
        ])
        .arg(dir.path().join("rooms"))
        .arg("--db_path")
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("public.lab"), "{stderr}");
}

#[tokio::test]
async fn the_socket_names_the_role_and_a_curator_unmarked_is_cut_off() {
    let world = World::start().await;
    let id = world.public(json!({"name": "Shocks"})).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = ws::router(world.state.clone());
    let _server = tokio::spawn(async move { axum::serve(listener, app).await });
    let request = |token: Option<String>| {
        let mut request = format!("ws://{address}/room/{id}")
            .into_client_request()
            .unwrap();
        request.headers_mut().insert(
            "sec-websocket-protocol",
            cocat_core::SUBPROTOCOL.parse().unwrap(),
        );
        if let Some(token) = token {
            request.headers_mut().insert(
                header::COOKIE,
                format!("fastapiusersauth={token}").parse().unwrap(),
            );
        }
        request
    };
    let token = |user| auth::start_session(&world.state.pool, user);

    let (_, answer) = connect_async(request(Some(token(world.reader).await.unwrap())))
        .await
        .unwrap();
    assert_eq!(answer.headers()[cocat_core::ROLE_HEADER], "viewer");
    match connect_async(request(None)).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            assert_eq!(response.status().as_u16(), 401)
        }
        other => panic!("an anonymous socket was not refused: {other:?}"),
    }

    let (mut socket, answer) = connect_async(request(Some(token(world.curator).await.unwrap())))
        .await
        .unwrap();
    assert_eq!(answer.headers()[cocat_core::ROLE_HEADER], "editor");
    socket.next().await;
    let admin = auth::start_session(&world.state.pool, world.admin)
        .await
        .unwrap();
    let response = ws::router(world.state.clone())
        .oneshot(
            Request::post(format!("/ui/admin/users/{}/flag", world.curator))
                .header(header::COOKIE, format!("fastapiusersauth={admin}"))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("flag=curator&value=false"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(response.status().is_redirection());
    assert!(
        !db::is_curator(&world.state.pool, world.curator)
            .await
            .unwrap()
    );
    let close = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), socket.next())
            .await
            .expect("the socket stayed open")
        {
            Some(Ok(WsMessage::Close(frame))) => break frame,
            Some(Ok(_)) => continue,
            other => panic!("expected a close, got {other:?}"),
        }
    };
    assert_eq!(close.map(|frame| u16::from(frame.code)), Some(4403));
}

#[tokio::test]
async fn a_curator_changes_what_the_index_says_and_nobody_else_can() {
    let world = World::start().await;
    let id = world
        .public(json!({"name": "Shocks", "folder": "AMDA", "source": "AMDA", "description": "d"}))
        .await;
    let path = format!("/api/public/{id}");

    let (status, changed) = world
        .call(
            Some(world.curator),
            Method::PATCH,
            &path,
            Some(json!({"name": " ACE shocks ", "folder": "AMDA/Solar wind", "description": ""})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{changed}");
    assert_eq!(changed["id"], id.as_str());
    assert_eq!(changed["name"], "ACE shocks");
    assert_eq!(changed["folder"], "AMDA/Solar wind");
    assert_eq!(changed["source"], "AMDA", "a field left out stays");
    assert_eq!(changed["description"], Value::Null, "a blank field clears");
    let (_, index) = world
        .call(Some(world.reader), Method::GET, "/api/public", None)
        .await;
    assert_eq!(index[0]["name"], "ACE shocks");
    assert_eq!(index[0]["folder"], "AMDA/Solar wind");

    let rename = Some(json!({"name": "mine"}));
    let (status, body) = world
        .call(Some(world.reader), Method::PATCH, &path, rename.clone())
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["detail"], "Only curators can change public catalogues");
    let (status, _) = world.call(None, Method::PATCH, &path, rename.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = world
        .call(Some(world.admin), Method::PATCH, &path, rename.clone())
        .await;
    assert_eq!(status, StatusCode::OK);

    db::create_room(
        &world.state.pool,
        world.curator,
        "lab",
        "Lab",
        db::ProjectKind::Catalogues,
    )
    .await
    .unwrap();
    for (target, body, wanted) in [
        (
            "/api/public/public.nope",
            rename.clone(),
            StatusCode::NOT_FOUND,
        ),
        ("/api/public/lab", rename.clone(), StatusCode::NOT_FOUND),
        (
            path.as_str(),
            Some(json!({"name": "  "})),
            StatusCode::BAD_REQUEST,
        ),
        (
            path.as_str(),
            Some(json!({"folder": "x".repeat(201)})),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (status, answer) = world
            .call(Some(world.curator), Method::PATCH, target, body.clone())
            .await;
        assert_eq!(status, wanted, "{target} {body:?}: {answer}");
    }
}

#[tokio::test]
async fn the_index_counts_the_events_and_follows_their_changes() {
    let world = World::start().await;
    let id = world.public(json!({"name": "Shocks"})).await;
    let count = || async {
        let (_, index) = world
            .call(Some(world.reader), Method::GET, "/api/public", None)
            .await;
        index[0]["count"].clone()
    };
    assert_eq!(count().await, json!(0), "an empty catalogue holds none");

    world.seed(&id);
    assert_eq!(count().await, json!(1));
    assert_eq!(count().await, json!(1), "the stored count answers again");

    let doc = Doc::new();
    let update = {
        let mut txn = doc.transact_mut();
        let at = Timestamp::parse("2021-01-01T00:00:00Z").unwrap();
        model::create_event(&mut txn, &EventRecord::new("e2", at, at)).unwrap();
        model::create_event(&mut txn, &EventRecord::new("e3", at, at)).unwrap();
        model::delete_event(&mut txn, "e3");
        txn.encode_update_v1()
    };
    let (mut store, _) = FileRoomStore::open(&world.update_dir, &id).unwrap();
    store.append(bytes::Bytes::from(update)).unwrap();
    store.flush().unwrap();
    assert_eq!(count().await, json!(2), "the trash does not count");
}

/// One event as an update `author` writes into `room`.
async fn write_event(world: &World, room: &str, author: Uuid, uuid: &str) {
    let doc = Doc::new();
    let at = Timestamp::parse("2020-01-01T00:00:00Z").unwrap();
    model::create_event(&mut doc.transact_mut(), &EventRecord::new(uuid, at, at)).unwrap();
    let update = doc
        .transact()
        .encode_state_as_update_v1(&Default::default());
    world
        .state
        .rooms
        .write_as(room, u64::MAX, Author::Client(author), update)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_readers_history_names_curators_and_contributors_never_their_emails() {
    let world = World::start().await;
    let id = world.public(json!({"name": "Shocks"})).await;
    write_event(&world, &id, world.curator, "by-curator").await;
    write_event(&world, &id, world.reader, "by-contributor").await;
    let path = format!("/api/rooms/{id}/history");

    let (status, read) = world
        .call(Some(world.reader), Method::GET, &path, None)
        .await;
    let (_, curated) = world
        .call(Some(world.curator), Method::GET, &path, None)
        .await;

    assert_eq!(status, StatusCode::OK, "{read}");
    assert!(!read.to_string().contains('@'), "{read}");
    let authors = |history: &Value| -> Vec<String> {
        history["versions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|version| version["author_email"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(authors(&read), ["a contributor", "a curator"]);
    assert_eq!(
        authors(&curated),
        ["reader@example.org", "curator@example.org"]
    );
    let author_ids = |history: &Value| -> Vec<Value> {
        history["versions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|version| version["author"].clone())
            .collect()
    };
    assert_eq!(author_ids(&read), [Value::Null, Value::Null]);
    assert_eq!(
        author_ids(&curated),
        [
            json!(world.reader.to_string()),
            json!(world.curator.to_string())
        ]
    );
}

/// What `set-curator --revoke` does from its own process: it can only reach the database, so
/// the server's periodic role check is what closes the demoted curator's socket.
#[tokio::test]
async fn a_curator_unmarked_from_the_command_line_is_cut_off_at_the_next_role_check() {
    let world = World::start().await;
    let id = world.public(json!({"name": "Shocks"})).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = ws::router(world.state.clone());
    let _server = tokio::spawn(async move { axum::serve(listener, app).await });
    let token = auth::start_session(&world.state.pool, world.curator)
        .await
        .unwrap();
    let mut request = format!("ws://{address}/room/{id}")
        .into_client_request()
        .unwrap();
    let headers = request.headers_mut();
    headers.insert(
        "sec-websocket-protocol",
        cocat_core::SUBPROTOCOL.parse().unwrap(),
    );
    headers.insert(
        header::COOKIE,
        format!("fastapiusersauth={token}").parse().unwrap(),
    );
    let (mut socket, _) = connect_async(request).await.unwrap();
    socket.next().await;

    ws::check_roles(&world.state).await;
    assert_eq!(world.state.rooms.clients_of(&id).await, 1, "a curator kept");
    db::set_curator(&world.state.pool, world.curator, false)
        .await
        .unwrap();
    ws::check_roles(&world.state).await;

    let close = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), socket.next())
            .await
            .expect("the socket stayed open")
        {
            Some(Ok(WsMessage::Close(frame))) => break frame,
            Some(Ok(_)) => continue,
            other => panic!("expected a close, got {other:?}"),
        }
    };
    assert_eq!(close.map(|frame| u16::from(frame.code)), Some(4403));
}

/// Events with `tags` written straight into `room`'s file, as the relay leaves them.
fn append_events(world: &World, room: &str, events: &[(&str, &str, &[&str])]) {
    let doc = Doc::new();
    let update = {
        let mut txn = doc.transact_mut();
        for (uuid, start, tags) in events {
            let at = Timestamp::parse(start).unwrap();
            let mut record = EventRecord::new(*uuid, at, at);
            record.tags = tags.iter().map(|tag| (*tag).to_owned()).collect();
            model::create_event(&mut txn, &record).unwrap();
        }
        txn.encode_update_v1()
    };
    let (mut store, _) = FileRoomStore::open(&world.update_dir, room).unwrap();
    store.append(bytes::Bytes::from(update)).unwrap();
    store.flush().unwrap();
}

#[tokio::test]
async fn one_search_finds_events_in_every_public_catalogue() {
    let world = World::start().await;
    let shocks = world.public(json!({"name": "Shocks"})).await;
    let cmes = world.public(json!({"name": "CMEs"})).await;
    append_events(
        &world,
        &shocks,
        &[
            ("s1", "2020-01-02T00:00:00Z", &["shock"]),
            ("s2", "2020-01-04T00:00:00Z", &["wave"]),
        ],
    );
    append_events(
        &world,
        &cmes,
        &[("c1", "2020-01-01T00:00:00Z", &["shock", "cme"])],
    );
    let search = |query: &str| {
        let encoded: String = form_urlencoded::byte_serialize(query.as_bytes()).collect();
        let path = format!("/api/public/events?q={encoded}");
        let world = &world;
        async move {
            world
                .call(Some(world.reader), Method::GET, &path, None)
                .await
        }
    };
    let uuids = |found: &Value| -> Vec<String> {
        found["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|found| found["event"]["uuid"].as_str().unwrap().to_owned())
            .collect()
    };

    let (status, found) = search("tag:shock").await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(
        uuids(&found),
        ["c1", "s1"],
        "in time order, across catalogues"
    );
    assert_eq!(found["total"], 2);
    assert_eq!(found["events"][0]["catalogue"], cmes.as_str());
    assert_eq!(found["events"][1]["event"]["tags"], json!(["shock"]));

    let (_, found) = search("shock catalogue:Shocks").await;
    assert_eq!(uuids(&found), ["s1"], "catalogue: names a public catalogue");

    append_events(&world, &cmes, &[("c2", "2020-01-03T00:00:00Z", &["shock"])]);
    let (_, found) = search("tag:shock").await;
    assert_eq!(
        uuids(&found),
        ["c1", "s1", "c2"],
        "a changed catalogue is read again"
    );

    let (_, found) = world
        .call(
            Some(world.reader),
            Method::GET,
            "/api/public/events?q=tag:shock&limit=1",
            None,
        )
        .await;
    assert_eq!((uuids(&found).len(), found["total"].clone()), (1, json!(3)));

    let where_ =
        form_urlencoded::byte_serialize(br#"{"contains": ["tags", "shock"]}"#).collect::<String>();
    let (status, found) = world
        .call(
            Some(world.reader),
            Method::GET,
            &format!("/api/public/events?where={where_}"),
            None,
        )
        .await;
    assert_eq!(
        (status, found["total"].clone()),
        (StatusCode::OK, json!(3)),
        "a stored predicate"
    );

    let (status, _) = search("tag:x OR").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, found) = search("auhtor:x").await;
    assert_eq!(
        (status, found["total"].clone()),
        (StatusCode::OK, json!(0)),
        "a name that is no field is an attribute, which nobody has"
    );
    let (status, _) = world
        .call(None, Method::GET, "/api/public/events?q=shock", None)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// A search as `caller` sends it, with the version tag it holds: the status, the tag, the body.
async fn search_held(
    world: &World,
    query: &str,
    held: Option<&str>,
) -> (StatusCode, String, Value) {
    let encoded: String = form_urlencoded::byte_serialize(query.as_bytes()).collect();
    let token = auth::start_session(&world.state.pool, world.reader)
        .await
        .unwrap();
    let mut request = Request::get(format!("/api/public/events?q={encoded}"))
        .header(header::COOKIE, format!("fastapiusersauth={token}"));
    if let Some(held) = held {
        request = request.header(header::IF_NONE_MATCH, held);
    }
    let response = ws::router(world.state.clone())
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let tag = response.headers()[header::ETAG]
        .to_str()
        .unwrap()
        .to_owned();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (
        status,
        tag,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn a_client_holding_the_answer_is_told_nothing_changed_until_a_catalogue_does() {
    let world = World::start().await;
    let shocks = world.public(json!({"name": "Shocks"})).await;
    append_events(
        &world,
        &shocks,
        &[("s1", "2020-01-02T00:00:00Z", &["shock"])],
    );
    let (status, tag, found) = search_held(&world, "tag:shock", None).await;
    assert_eq!((status, found["total"].clone()), (StatusCode::OK, json!(1)));

    let (status, again, _) = search_held(&world, "tag:shock", Some(&tag)).await;
    assert_eq!(
        (status, again.as_str()),
        (StatusCode::NOT_MODIFIED, tag.as_str())
    );
    let (status, _, _) = search_held(&world, "tag:wave", Some(&tag)).await;
    assert_eq!(status, StatusCode::OK, "another search is another answer");

    append_events(
        &world,
        &shocks,
        &[("s2", "2020-01-03T00:00:00Z", &["shock"])],
    );
    let (status, changed, found) = search_held(&world, "tag:shock", Some(&tag)).await;
    assert_eq!((status, found["total"].clone()), (StatusCode::OK, json!(2)));
    assert_ne!(changed, tag);
}

#[tokio::test]
async fn a_search_seen_before_scans_only_the_catalogues_that_changed() {
    let world = World::start().await;
    let shocks = world.public(json!({"name": "Shocks"})).await;
    let cmes = world.public(json!({"name": "CMEs"})).await;
    append_events(
        &world,
        &shocks,
        &[("s1", "2020-01-02T00:00:00Z", &["shock"])],
    );
    append_events(&world, &cmes, &[("c1", "2020-01-01T00:00:00Z", &["shock"])]);
    let (_, _, found) = search_held(&world, "tag:shock", None).await;
    assert_eq!(found["total"], 2);

    // Shocks' snapshot keeps its stamp but loses its events: only a kept answer still has s1.
    let snapshot = world
        .update_dir
        .join("public-index")
        .join(format!("{shocks}.jsonl"));
    let header = fs::read_to_string(&snapshot)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .to_owned();
    fs::write(&snapshot, header).unwrap();
    append_events(&world, &cmes, &[("c2", "2020-01-03T00:00:00Z", &["shock"])]);
    let (_, _, found) = search_held(&world, "tag:shock", None).await;
    assert_eq!(found["total"], 3, "Shocks as kept, CMEs scanned again");
    let (_, _, other) = search_held(&world, "tag:shock OR tag:none", None).await;
    assert_eq!(
        other["total"], 2,
        "a new search scans the snapshot as it is"
    );
    assert_eq!(other["indexing"], 0);
}

/// Vibe, 2026-11-26: `auhtor:alice` in a public search found nothing and said nothing. Once
/// the index has read the catalogues' attribute keys, a name that is neither a field nor one
/// of them is refused, with the closest; until then nothing is refused for it.
#[tokio::test]
async fn a_public_search_refuses_a_name_no_public_event_has() {
    let world = World::start().await;
    let shocks = world.public(json!({"name": "Shocks"})).await;
    let doc = Doc::new();
    let update = {
        let mut txn = doc.transact_mut();
        let at = Timestamp::parse("2020-01-02T00:00:00Z").unwrap();
        let mut record = EventRecord::new("s1", at, at);
        record.attributes = serde_json::from_value(json!({"speed": 900})).unwrap();
        model::create_event(&mut txn, &record).unwrap();
        txn.encode_update_v1()
    };
    let (mut store, _) = FileRoomStore::open(&world.update_dir, &shocks).unwrap();
    store.append(bytes::Bytes::from(update)).unwrap();
    store.flush().unwrap();
    let search = |query: &'static str| {
        let encoded: String = form_urlencoded::byte_serialize(query.as_bytes()).collect();
        let world = &world;
        async move {
            let path = format!("/api/public/events?q={encoded}");
            world
                .call(Some(world.reader), Method::GET, &path, None)
                .await
        }
    };

    let (status, _) = search("auhtor:x").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "not listed yet: nothing to check against"
    );

    let (status, listed) = world
        .call(Some(world.reader), Method::GET, "/api/public", None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed[0]["attributes"], json!(["speed"]));

    let (status, refused) = search("auhtor:x").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert!(
        refused["detail"].as_str().unwrap().contains("author"),
        "{refused}"
    );
    let (status, found) = search("speed:>800").await;
    assert_eq!((status, found["total"].clone()), (StatusCode::OK, json!(1)));
}

/// SciQLop, "Search in: Public catalogues", 2026-11-27: `region_name:Ma` offered nothing,
/// though the table showed "Magnetosheath". The index lists the values of each catalogue's
/// text attributes, the most frequent first, for the completions to offer; not those of a
/// free text, which would make the index several times bigger.
#[tokio::test]
async fn the_public_index_lists_the_values_of_text_attributes() {
    let world = World::start().await;
    let regions = world.public(json!({"name": "C1 regions"})).await;
    let doc = Doc::new();
    let update = {
        let mut txn = doc.transact_mut();
        let at = Timestamp::parse("2023-01-02T00:00:00Z").unwrap();
        for (id, name, code) in [
            ("r1", "Magnetosheath", 10),
            ("r2", "Magnetosheath", 10),
            ("r3", "Magnetopause Transition", 9),
        ] {
            let mut record = EventRecord::new(id, at, at);
            record.attributes =
                serde_json::from_value(json!({"region_name": name, "region_code": code})).unwrap();
            model::create_event(&mut txn, &record).unwrap();
        }
        for n in 0..51 {
            let mut record = EventRecord::new(format!("n{n}"), at, at);
            record.attributes =
                serde_json::from_value(json!({"note": format!("note {n}")})).unwrap();
            model::create_event(&mut txn, &record).unwrap();
        }
        txn.encode_update_v1()
    };
    let (mut store, _) = FileRoomStore::open(&world.update_dir, &regions).unwrap();
    store.append(bytes::Bytes::from(update)).unwrap();
    store.flush().unwrap();

    let (status, listed) = world
        .call(Some(world.reader), Method::GET, "/api/public", None)
        .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        listed[0]["attribute_values"],
        json!({"region_name": ["Magnetosheath", "Magnetopause Transition"]}),
        "text values only, the most frequent first; none of a free text (51 different notes)"
    );
}

/// The index says when a catalogue's events run and how it is tagged, so the list can show
/// the span and filter by phenomenon, observer, collection and the curators' own tags.
#[tokio::test]
async fn the_public_index_gives_each_catalogue_its_span_and_tags() {
    let world = World::start().await;
    let id = world
        .public(json!({"name": "Bow shock crossings, MESSENGER", "folder": "Literature/Mercury"}))
        .await;
    let doc = Doc::new();
    let update = {
        let mut txn = doc.transact_mut();
        let at = |text| Timestamp::parse(text).unwrap();
        for (uuid, start, stop) in [
            ("b1", "2011-04-01T00:00:00Z", "2011-04-01T00:10:00Z"),
            ("b2", "2014-02-03T00:00:00Z", "2014-02-03T00:05:00Z"),
        ] {
            model::create_event(&mut txn, &EventRecord::new(uuid, at(start), at(stop))).unwrap();
        }
        let catalogue = model::NewCatalogue {
            uuid: "c1".into(),
            name: "Bow shock crossings, MESSENGER".into(),
            tags: vec!["checked".into()],
            ..model::NewCatalogue::default()
        };
        model::create_catalogue(&mut txn, &catalogue).unwrap();
        txn.encode_update_v1()
    };
    let (mut store, _) = FileRoomStore::open(&world.update_dir, &id).unwrap();
    store.append(bytes::Bytes::from(update)).unwrap();
    store.flush().unwrap();

    let (status, listed) = world
        .call(Some(world.reader), Method::GET, "/api/public", None)
        .await;

    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed[0]["first"], json!("2011-04-01T00:00:00.000000Z"));
    assert_eq!(listed[0]["last"], json!("2014-02-03T00:05:00.000000Z"));
    assert_eq!(
        listed[0]["tags"],
        json!([
            {"kind": "collection", "name": "Literature"},
            {"kind": "phenomenon", "name": "Bow shocks"},
            {"kind": "observer", "name": "Mercury"},
            {"kind": "tag", "name": "checked"},
        ])
    );
}

/// Events and one catalogue holding them all, written straight into `room`'s file, as the
/// relay leaves a list.
fn append_listed(world: &World, room: &str, catalogue: &str, events: &[(&str, &str)]) {
    let doc = Doc::new();
    let update = {
        let mut txn = doc.transact_mut();
        for (uuid, start) in events {
            let at = Timestamp::parse(start).unwrap();
            model::create_event(&mut txn, &EventRecord::new(*uuid, at, at)).unwrap();
        }
        let new = model::NewCatalogue {
            uuid: catalogue.to_owned(),
            name: "The list".to_owned(),
            ..model::NewCatalogue::default()
        };
        model::create_catalogue(&mut txn, &new).unwrap();
        let uuids: Vec<String> = events.iter().map(|(uuid, _)| (*uuid).to_owned()).collect();
        model::add_catalogue_events(&mut txn, catalogue, &uuids);
        txn.encode_update_v1()
    };
    let (mut store, _) = FileRoomStore::open(&world.update_dir, room).unwrap();
    store.append(bytes::Bytes::from(update)).unwrap();
    store.flush().unwrap();
}

/// 2026-12-17: opening McPherron's 314,560 onsets loaded its 205 MB room for the catalogue
/// list and again for each page, 7 s apiece. A public catalogue's pages come from the index
/// the public search keeps on disk, which holds every live event of it.
#[tokio::test]
async fn a_public_catalogues_pages_come_from_its_index_without_loading_it() {
    let world = World::start().await;
    let id = world.public(json!({"name": "Onsets"})).await;
    append_listed(
        &world,
        &id,
        "c1",
        &[
            ("e3", "2020-01-03T00:00:00Z"),
            ("e1", "2020-01-01T00:00:00Z"),
            ("e2", "2020-01-02T00:00:00Z"),
        ],
    );
    let get = |path: String| {
        let world = &world;
        async move {
            world
                .call(Some(world.reader), Method::GET, &path, None)
                .await
        }
    };
    let uuids = |page: &Value| -> Vec<String> {
        page["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| event["uuid"].as_str().unwrap().to_owned())
            .collect()
    };

    let (status, _) = get("/api/public/events?q=".to_owned()).await;
    assert_eq!(status, StatusCode::OK, "the search writes the index");
    // The index keeps its stamp but loses e2: only pages read from it lack e2.
    let snapshot = world
        .update_dir
        .join("public-index")
        .join(format!("{id}.jsonl"));
    let kept: Vec<String> = fs::read_to_string(&snapshot)
        .unwrap()
        .lines()
        .filter(|line| !line.contains("\"e2\""))
        .map(str::to_owned)
        .collect();
    fs::write(&snapshot, kept.join("\n")).unwrap();

    let (status, listed) = get(format!("/api/rooms/{id}/catalogues")).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["catalogues"][0]["uuid"], "c1");
    assert_eq!(listed["catalogues"][0]["event_count"], 3);
    let (status, first) = get(format!("/api/rooms/{id}/catalogues/c1/events?limit=1")).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(uuids(&first), ["e1"], "in start order");
    let cursor = first["next"].as_str().unwrap().to_owned();
    let (_, second) = get(format!(
        "/api/rooms/{id}/catalogues/c1/events?limit=1&cursor={cursor}"
    ))
    .await;
    assert_eq!(
        (uuids(&second), second["next"].clone()),
        (vec!["e3".to_owned()], Value::Null),
        "read from the index, not the room"
    );
    let (_, windowed) = get(format!(
        "/api/rooms/{id}/catalogues/c1/events?start=2020-01-02T12:00:00Z&stop=2020-01-03T12:00:00Z"
    ))
    .await;
    assert_eq!(uuids(&windowed), ["e3"]);
    assert!(!world.state.rooms.is_open(&id));
}

/// 2026-12-21: the statistics panel stayed empty for a public catalogue too big to read in the
/// page (the SID lists, up to 134,372 events). The server counts it from the same index.
#[tokio::test]
async fn a_public_catalogues_statistics_come_from_its_index_without_loading_it() {
    let world = World::start().await;
    let id = world.public(json!({"name": "Onsets"})).await;
    append_listed(
        &world,
        &id,
        "c1",
        &[
            ("e1", "2020-01-01T00:00:00Z"),
            ("e2", "2020-01-02T00:00:00Z"),
            ("e3", "2020-01-04T00:00:00Z"),
        ],
    );
    let get = |path: String| {
        let world = &world;
        async move {
            world
                .call(Some(world.reader), Method::GET, &path, None)
                .await
        }
    };
    let (status, _) = get("/api/public/events?q=".to_owned()).await;
    assert_eq!(status, StatusCode::OK, "the search writes the index");
    let snapshot = world
        .update_dir
        .join("public-index")
        .join(format!("{id}.jsonl"));
    let kept: Vec<String> = fs::read_to_string(&snapshot)
        .unwrap()
        .lines()
        .filter(|line| !line.contains("\"e2\""))
        .map(str::to_owned)
        .collect();
    fs::write(&snapshot, kept.join("\n")).unwrap();

    let (status, stats) = get(format!("/api/rooms/{id}/catalogues/c1/stats")).await;
    assert_eq!(status, StatusCode::OK, "{stats}");
    assert_eq!(
        stats["summary"]["count"], 2,
        "read from the index, not the room"
    );
    let day = 86_400_i64 * 1_000_000_000;
    assert_eq!(
        stats["summary"]["span"],
        json!([
            1_577_836_800 * 1_000_000_000_i64,
            1_577_836_800 * 1_000_000_000_i64 + 3 * day
        ])
    );
    assert_eq!(stats["gaps"]["spread"]["min"], 3 * day);
    assert!(!world.state.rooms.is_open(&id));
}

/// A catalogue the index does not serve is counted from its room.
#[tokio::test]
async fn a_catalogues_statistics_come_from_its_room_otherwise() {
    let world = World::start().await;
    let id = world.public(json!({"name": "Onsets"})).await;
    append_listed(&world, &id, "c1", &[("e1", "2020-01-01T00:00:00Z")]);
    append_events(&world, &id, &[("e2", "2020-01-02T00:00:00Z", &[])]);
    let (status, stats) = world
        .call(
            Some(world.reader),
            Method::GET,
            &format!("/api/rooms/{id}/catalogues/c1/stats"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{stats}");
    assert_eq!(stats["summary"]["count"], 1);
    let (status, _) = world
        .call(
            Some(world.reader),
            Method::GET,
            &format!("/api/rooms/{id}/catalogues/nope/stats"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// The index holds every live event of the room: a catalogue holding fewer is read from the
/// room, as is any catalogue of a room someone has open.
#[tokio::test]
async fn a_public_catalogue_holding_only_some_events_is_read_from_its_room() {
    let world = World::start().await;
    let id = world.public(json!({"name": "Onsets"})).await;
    append_listed(&world, &id, "c1", &[("e1", "2020-01-01T00:00:00Z")]);
    append_events(&world, &id, &[("e2", "2020-01-02T00:00:00Z", &[])]);
    let (status, _) = world
        .call(
            Some(world.reader),
            Method::GET,
            "/api/public/events?q=",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, page) = world
        .call(
            Some(world.reader),
            Method::GET,
            &format!("/api/rooms/{id}/catalogues/c1/events"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let uuids: Vec<&str> = page["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["uuid"].as_str().unwrap())
        .collect();
    assert_eq!(uuids, ["e1"]);
}

/// The first look at the list after a provider's refresh must not load every catalogue.
#[tokio::test]
async fn the_indexer_counts_a_changed_catalogue_before_anybody_looks() {
    let world = World::start().await;
    let id = world.public(json!({"name": "Shocks"})).await;
    world.seed(&id);
    let pool = &world.state.pool;

    let rooms = db::public_rooms(pool).await.unwrap();
    public_search::index(&world.state, &rooms).await;

    let counted = db::public_rooms(pool).await.unwrap();
    assert_eq!(counted[0].public_count, Some(1));
}

/// Keeps every slot for loading a closed room taken, until the senders are dropped.
async fn hold_the_cold_reads(world: &World) -> Vec<std::sync::mpsc::Sender<()>> {
    let mut held = Vec::new();
    for _ in 0..2 {
        let (release, released) = std::sync::mpsc::channel::<()>();
        let (started, running) = tokio::sync::oneshot::channel();
        let rooms = world.state.rooms.clone();
        tokio::spawn(async move {
            rooms
                .read("elsewhere", move |_| {
                    let _ = started.send(());
                    let _ = released.recv();
                })
                .await
        });
        running.await.unwrap();
        held.push(release);
    }
    held
}

/// `uuid` with notes of `size` bytes, appended to the closed room's file.
fn append_event(world: &World, room: &str, uuid: &str, size: usize) {
    let doc = Doc::new();
    let at = Timestamp::parse("2021-01-01T00:00:00Z").unwrap();
    let mut event = EventRecord::new(uuid, at, at);
    event
        .attributes
        .insert("notes".to_owned(), json!(["x".repeat(size)]));
    let update = {
        let mut txn = doc.transact_mut();
        model::create_event(&mut txn, &event).unwrap();
        txn.encode_update_v1()
    };
    let (mut store, _) = FileRoomStore::open(&world.update_dir, room).unwrap();
    store.append(bytes::Bytes::from(update)).unwrap();
    store.flush().unwrap();
}

#[tokio::test]
async fn the_index_does_not_wait_for_a_big_catalogue_to_be_counted_again() {
    let world = World::start().await;
    let id = world.public(json!({"name": "Shocks"})).await;
    world.seed(&id);
    let count = || async {
        let index = world.call(Some(world.reader), Method::GET, "/api/public", None);
        let (_, index) = tokio::time::timeout(Duration::from_secs(3), index)
            .await
            .expect("the index waited for the count");
        index[0]["count"].clone()
    };
    assert_eq!(count().await, json!(1));

    append_event(&world, &id, "big", 11_000_000);
    let held = hold_the_cold_reads(&world).await;
    assert_eq!(count().await, json!(1), "the count as it was");

    drop(held);
    let rooms = db::public_rooms(&world.state.pool).await.unwrap();
    public_search::index(&world.state, &rooms).await;
    assert_eq!(count().await, json!(2), "the indexer counted it");
}

#[tokio::test]
async fn a_page_slow_to_bring_up_to_date_answers_as_it_was() {
    let world = World::start().await;
    let id = world.public(json!({"name": "Shocks"})).await;
    world.seed(&id);
    let path = format!("/api/rooms/{id}/catalogues");
    let (_, before) = world
        .call(Some(world.reader), Method::GET, &path, None)
        .await;

    append_event(&world, &id, "late", 1);
    let held = hold_the_cold_reads(&world).await;
    let page = world.call(Some(world.reader), Method::GET, &path, None);
    let answered = tokio::time::timeout(Duration::from_secs(8), page).await;
    drop(held);

    let (status, page) = answered.expect("the page waited for its snapshot");
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page, before);
}
