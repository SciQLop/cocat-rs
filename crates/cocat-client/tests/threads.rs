mod support;

use cocat_client::{
    LoginError, Room, delete_message, event_messages, mentions, message_counts, post_message,
    room_people,
};
use cocat_core::role::Role;
use support::*;

const ROOM: &str = "aaaaaaaa-2222-4222-8222-222222222222";

/// A room holding event `e1`, its owner's cookie and an editor's.
async fn discussed() -> (Server, String, String) {
    let server = Server::start().await;
    let owner = seeded(&server, ROOM, "owner@x.org").await;
    let editor = user(&server, "editor@x.org").await;
    member(&server, ROOM, editor, Role::Editor).await;
    let dir = cache();
    let room = Room::open(dir.path(), ROOM).unwrap();
    room.connect(&server.url(), &owner).unwrap();
    room.wait_synced(WAIT).unwrap();
    create_event(&room, "e1", "2020-01-01T00:00:00Z", "2020-01-01T00:01:00Z");
    room.save(WAIT).unwrap();
    room.close();
    let editor = token(&server, editor).await;
    (server, owner, editor)
}

#[tokio::test]
async fn a_message_is_counted_read_and_mentions_who_it_names() {
    let (server, owner, editor) = discussed().await;
    let url = server.url();

    let id = post_message(&url, &owner, ROOM, "e1", "look @editor@x.org")
        .await
        .unwrap();
    let counts = message_counts(&url, &editor, ROOM).await.unwrap();
    assert_eq!(counts.get("e1"), Some(&1));
    let waiting = mentions(&url, &editor).await.unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0]["author"], "owner@x.org");
    assert_eq!(waiting[0]["event"], "e1");
    assert_eq!(waiting[0]["room"], ROOM);

    let thread = event_messages(&url, &editor, ROOM, "e1").await.unwrap();
    assert_eq!(thread.len(), 1);
    assert_eq!(thread[0]["id"], id.as_str());
    assert_eq!(thread[0]["author"], "owner@x.org");
    assert_eq!(thread[0]["text"], "look @editor@x.org");
    assert!(
        mentions(&url, &editor).await.unwrap().is_empty(),
        "reading the thread sees the mention"
    );
    let mut people = room_people(&url, &editor, ROOM).await.unwrap();
    people.sort();
    assert_eq!(people, ["editor@x.org", "owner@x.org"]);

    delete_message(&url, &owner, ROOM, &id).await.unwrap();
    assert!(message_counts(&url, &owner, ROOM).await.unwrap().is_empty());
    let thread = event_messages(&url, &owner, ROOM, "e1").await.unwrap();
    assert_eq!(thread[0]["deleted"], true);
}

#[tokio::test]
async fn a_message_needs_an_event_and_some_text() {
    let (server, owner, _) = discussed().await;
    let url = server.url();
    let refused = |result: Result<String, LoginError>| match result {
        Err(LoginError::Refused { status, .. }) => status,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        refused(post_message(&url, &owner, ROOM, "nope", "hi").await),
        404
    );
    assert_eq!(
        refused(post_message(&url, &owner, ROOM, "e1", "  ").await),
        422
    );
}
