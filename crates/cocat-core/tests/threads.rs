//! Discussion threads under events, kept in the `threads` root.

use cocat_core::model::{
    self, EventRecord, MessageError, NewMessage, delete_message, mentions, post_message, thread,
    thread_sizes,
};
use cocat_core::time::Timestamp;
use yrs::{Doc, Transact};

const EVENT: &str = "e1";

fn room() -> Doc {
    let doc = Doc::new();
    let at = Timestamp::parse("2025-01-31T10:00:00Z").unwrap();
    for uuid in [EVENT, "e2"] {
        model::create_event(&mut doc.transact_mut(), &EventRecord::new(uuid, at, at)).unwrap();
    }
    doc
}

fn post(doc: &Doc, event: &str, at: i64, text: &str) -> Result<String, MessageError> {
    post_message(
        &mut doc.transact_mut(),
        NewMessage {
            event: event.to_owned(),
            author: "a@x.org".to_owned(),
            at,
            text: text.to_owned(),
            mentions: vec!["b@x.org".to_owned()],
            reply_to: None,
        },
    )
}

#[test]
fn a_thread_lists_an_events_messages_oldest_first() {
    let doc = room();
    post(&doc, EVENT, 2_000, "second").unwrap();
    let first = post(&doc, EVENT, 1_000, "first").unwrap();
    post(&doc, "e2", 1_500, "elsewhere").unwrap();

    let messages = thread(&doc.transact(), EVENT);

    let texts: Vec<&str> = messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["first", "second"]);
    assert_eq!(messages[0].id, first);
    assert_eq!(messages[0].author, "a@x.org");
    assert_eq!(messages[0].mentions, ["b@x.org"]);
}

#[test]
fn a_message_needs_an_event_and_some_text() {
    let doc = room();
    assert_eq!(post(&doc, "nope", 1, "hi"), Err(MessageError::NoSuchEvent));
    assert_eq!(post(&doc, EVENT, 1, "  \n"), Err(MessageError::Empty));
}

#[test]
fn a_deleted_message_keeps_its_place_without_its_text() {
    let doc = room();
    let id = post(&doc, EVENT, 1_000, "oops").unwrap();

    assert!(delete_message(&mut doc.transact_mut(), &id));

    let messages = thread(&doc.transact(), EVENT);
    assert!(messages[0].deleted);
    assert_eq!(messages[0].text, "");
    assert!(!delete_message(&mut doc.transact_mut(), "unknown"));
}

#[test]
fn purging_an_event_takes_its_thread_and_an_orphan_thread_is_ignored() {
    let doc = room();
    post(&doc, EVENT, 1_000, "gone with it").unwrap();
    post(&doc, "e2", 1_000, "orphaned by an older client").unwrap();

    model::purge_event(&mut doc.transact_mut(), EVENT);
    // An older client purges the event but knows nothing of threads.
    {
        use yrs::{Map, WriteTxn};
        let mut txn = doc.transact_mut();
        txn.get_or_insert_map(model::EVENTS).remove(&mut txn, "e2");
    }

    let txn = doc.transact();
    assert!(thread(&txn, EVENT).is_empty());
    assert!(thread(&txn, "e2").is_empty(), "the orphan is not shown");
    assert!(thread_sizes(&txn).is_empty());
}

#[test]
fn thread_sizes_count_the_messages_not_deleted() {
    let doc = room();
    post(&doc, EVENT, 1, "one").unwrap();
    let two = post(&doc, EVENT, 2, "two").unwrap();
    post(&doc, "e2", 3, "three").unwrap();
    delete_message(&mut doc.transact_mut(), &two);

    let sizes = thread_sizes(&doc.transact());

    assert_eq!(sizes.get(EVENT), Some(&1));
    assert_eq!(sizes.get("e2"), Some(&1));
}

#[test]
fn mentions_are_members_emails_after_an_at_sign() {
    let members = [
        "bob@x.org".to_owned(),
        "Carol@X.org".to_owned(),
        "dan@x.org".to_owned(),
    ];

    let found = mentions(
        "@bob@x.org and @carol@x.org, see this; @bob@x.org again, mail dan@x.org, @eve@x.org",
        &members,
    );

    assert_eq!(found, ["bob@x.org", "Carol@X.org"]);
}
