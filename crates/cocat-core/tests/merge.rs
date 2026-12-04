//! Merging one project's document into another without losing either version of an object
//! both created on their own (one tscat database imported on two computers).

use cocat_core::model::{
    self, AttributeType, Choice, Conflicts, EventField, EventRecord, NewCatalogue,
    add_catalogue_events, catalogue, catalogue_events, comment, conflicts, create_catalogue,
    create_event, event, merge, register_attribute, rename_catalogue, set_attribute_info,
    set_comment, set_event_field,
};
use cocat_core::time::Timestamp;
use yrs::updates::decoder::Decode;
use yrs::{Doc, ReadTxn, StateVector, Transact, TransactionMut, Update};

const C: &str = "c-shocks";
const E: &str = "e-shock";

fn record(uuid: &str) -> EventRecord {
    let at = |nanos| Timestamp::from_unix_nanos(nanos).unwrap();
    EventRecord::new(uuid, at(0), at(1_000))
}

fn write(doc: &Doc, edit: impl FnOnce(&mut TransactionMut)) {
    edit(&mut doc.transact_mut());
}

fn add_event(txn: &mut TransactionMut, uuid: &str) {
    create_event(txn, &record(uuid)).unwrap();
}

fn add_catalogue(txn: &mut TransactionMut, uuid: &str, events: &[&str]) {
    let new = NewCatalogue {
        uuid: uuid.to_owned(),
        name: "Shocks".to_owned(),
        ..NewCatalogue::default()
    };
    create_catalogue(txn, &new).unwrap();
    let events: Vec<String> = events.iter().map(|e| e.to_string()).collect();
    assert!(add_catalogue_events(txn, uuid, &events));
}

/// A document that created catalogue C holding event E on its own.
fn imported() -> Doc {
    let doc = Doc::new();
    write(&doc, |txn| {
        add_event(txn, E);
        add_catalogue(txn, C, &[E]);
    });
    doc
}

fn copy_of(doc: &Doc) -> Doc {
    let copy = Doc::new();
    let state = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    copy.transact_mut()
        .apply_update(Update::decode_v1(&state).unwrap())
        .unwrap();
    copy
}

fn merged(target: &Doc, source: &Doc, choice: Choice) -> model::Merged {
    merge(&mut target.transact_mut(), source, |_| choice).unwrap()
}

fn listed(doc: &Doc, catalogue: &str) -> Vec<String> {
    let mut events: Vec<String> = catalogue_events(&doc.transact(), catalogue)
        .unwrap()
        .unwrap()
        .into_iter()
        .map(|record| record.uuid)
        .collect();
    events.sort();
    events
}

fn name(doc: &Doc, uuid: &str) -> String {
    catalogue(&doc.transact(), uuid).unwrap().name
}

fn confidence(doc: &Doc, uuid: &str) -> Option<f64> {
    event(&doc.transact(), uuid).unwrap().confidence
}

fn set_confidence(txn: &mut TransactionMut, uuid: &str, value: f64) {
    let field = EventField::Confidence(Some(value));
    assert!(set_event_field(txn, uuid, &field).unwrap());
}

/// The target renamed C, added a new event to it and changed E's confidence; the source
/// changed E's confidence its own way.
fn diverged() -> (Doc, Doc) {
    let (target, source) = (imported(), imported());
    write(&target, |txn| {
        assert!(rename_catalogue(txn, C, "Shocks, checked"));
        add_event(txn, "e-target");
        assert!(add_catalogue_events(txn, C, &["e-target".to_owned()]));
        set_confidence(txn, E, 0.9);
    });
    write(&source, |txn| set_confidence(txn, E, 0.1));
    (target, source)
}

#[test]
fn the_targets_version_of_a_twin_survives_every_merge() {
    for run in 0..20 {
        let (target, source) = diverged();

        let report = merged(&target, &source, Choice::Target);

        assert_eq!(name(&target, C), "Shocks, checked", "run {run}");
        assert_eq!(listed(&target, C), ["e-shock", "e-target"], "run {run}");
        assert_eq!(confidence(&target, E), Some(0.9), "run {run}");
        assert_eq!(report.conflicts, [C, E], "run {run}");
        assert_eq!(report.kept, 2, "run {run}");
    }
}

#[test]
fn every_replica_of_the_target_ends_with_the_same_version() {
    for run in 0..20 {
        let (target, source) = diverged();
        let server = copy_of(&target);
        let mut txn = target.transact_mut();
        merge(&mut txn, &source, |_| Choice::Target).unwrap();
        let update = txn.encode_update_v1();
        drop(txn);

        server
            .transact_mut()
            .apply_update(Update::decode_v1(&update).unwrap())
            .unwrap();

        assert_eq!(name(&server, C), "Shocks, checked", "run {run}");
        assert_eq!(confidence(&server, E), Some(0.9), "run {run}");
    }
}

#[test]
fn the_sources_new_events_join_a_kept_catalogue_and_those_the_target_left_out_stay_out() {
    let (target, source) = (imported(), imported());
    write(&target, |txn| {
        add_event(txn, "e-out");
        assert!(rename_catalogue(txn, C, "renamed"));
    });
    write(&source, |txn| {
        add_event(txn, "e-out");
        add_event(txn, "e-new");
        assert!(add_catalogue_events(
            txn,
            C,
            &["e-out".into(), "e-new".into()]
        ));
    });

    let report = merged(&target, &source, Choice::Target);

    assert_eq!(listed(&target, C), ["e-new", "e-shock"]);
    assert_eq!(name(&target, C), "renamed");
    assert_eq!((report.catalogues, report.events), (0, 1));
}

#[test]
fn edits_of_a_shared_history_merge_as_crdt_edits() {
    let target = imported();
    let source = copy_of(&target);
    write(&source, |txn| {
        assert!(rename_catalogue(txn, C, "renamed there"))
    });

    let report = merged(&target, &source, Choice::Target);

    assert_eq!(name(&target, C), "renamed there");
    assert!(report.conflicts.is_empty());
    assert_eq!(report.kept, 0);
}

#[test]
fn identical_twins_are_no_conflict() {
    let (target, source) = (imported(), imported());

    assert_eq!(
        conflicts(&target.transact(), &source.transact()),
        Conflicts::default()
    );
    let report = merged(&target, &source, Choice::Target);

    assert!(report.conflicts.is_empty());
    assert_eq!(listed(&target, C), [E]);
}

#[test]
fn conflicts_lists_the_twins_whose_versions_differ_and_changes_nothing() {
    let (target, source) = diverged();
    let before = target.transact().state_vector();

    let found = conflicts(&target.transact(), &source.transact());

    assert_eq!(found.catalogues, [C]);
    assert_eq!(found.events, [E]);
    assert_eq!(target.transact().state_vector(), before);
}

#[test]
fn choosing_the_source_takes_its_catalogue_and_its_version_of_the_member_events() {
    let (target, source) = diverged();

    let report = merged(&target, &source, Choice::Source);

    assert_eq!(name(&target, C), "Shocks");
    assert_eq!(listed(&target, C), [E]);
    assert_eq!(confidence(&target, E), Some(0.1));
    assert_eq!(report.kept, 0);
}

#[test]
fn an_event_also_in_a_catalogue_kept_as_the_targets_keeps_the_targets_version() {
    let (target, source) = diverged();
    for doc in [&target, &source] {
        write(doc, |txn| add_catalogue(txn, "c-other", &[E]));
    }
    write(&target, |txn| {
        assert!(rename_catalogue(txn, "c-other", "other here"))
    });

    merge(&mut target.transact_mut(), &source, |uuid| match uuid {
        C => Choice::Source,
        _ => Choice::Target,
    })
    .unwrap();

    assert_eq!(name(&target, C), "Shocks");
    assert_eq!(confidence(&target, E), Some(0.9));
}

#[test]
fn keeping_both_copies_the_sources_catalogue_and_its_differing_events() {
    let (target, source) = diverged();
    write(&target, |txn| add_event(txn, "e-same"));
    write(&source, |txn| {
        add_event(txn, "e-same");
        assert!(add_catalogue_events(txn, C, &["e-same".to_owned()]));
    });

    let report = merged(&target, &source, Choice::Both);

    assert_eq!(name(&target, C), "Shocks, checked");
    assert_eq!(confidence(&target, E), Some(0.9));
    let copy = &report.copies[C];
    let copied_event = &report.copies[E];
    assert_eq!(name(&target, copy), "Shocks");
    assert_eq!(confidence(&target, copied_event), Some(0.1));
    let mut expected = vec!["e-same".to_owned(), copied_event.clone()];
    expected.sort();
    assert_eq!(listed(&target, copy), expected);
    assert_eq!(report.copies.len(), 2);
}

#[test]
fn a_twin_events_comment_follows_its_version() {
    let (target, source) = (imported(), imported());
    write(&target, |txn| assert!(set_comment(txn, E, Some("here"))));
    write(&source, |txn| assert!(set_comment(txn, E, Some("there"))));

    merged(&target, &source, Choice::Target);
    assert_eq!(comment(&target.transact(), E).as_deref(), Some("here"));

    let (target, source) = (imported(), imported());
    write(&source, |txn| assert!(set_comment(txn, E, Some("there"))));
    merged(&target, &source, Choice::Source);
    assert_eq!(comment(&target.transact(), E).as_deref(), Some("there"));
}

#[test]
fn a_twin_registry_entry_keeps_the_targets_unit() {
    for run in 0..20 {
        let (target, source) = (Doc::new(), Doc::new());
        for (doc, unit) in [(&target, "T"), (&source, "nT")] {
            write(doc, |txn| {
                register_attribute(txn, "b", AttributeType::Number);
                assert!(set_attribute_info(txn, "b", Some(unit), None));
            });
        }

        merged(&target, &source, Choice::Target);

        let types = model::attribute_types(&target.transact());
        assert_eq!(types["b"].unit.as_deref(), Some("T"), "run {run}");
    }
}

#[test]
fn objects_the_target_lacks_come_whole_with_their_uuids() {
    let target = Doc::new();
    let source = imported();
    write(&source, |txn| assert!(set_comment(txn, E, Some("seen"))));

    let report = merged(&target, &source, Choice::Target);

    assert_eq!((report.catalogues, report.events), (1, 1));
    assert_eq!(listed(&target, C), [E]);
    assert_eq!(comment(&target.transact(), E).as_deref(), Some("seen"));
}

#[test]
fn a_document_merged_into_itself_is_refused() {
    let doc = imported();

    let refused = merge(&mut doc.transact_mut(), &doc, |_| Choice::Target);

    assert_eq!(refused, Err(model::MergeError));
}

/// Merging waits while another thread, such as a room's sync task, writes the source: the
/// merge used not to wait and failed instead.
#[test]
fn a_merge_waits_for_a_write_to_the_source() {
    let (source, target) = (imported(), Doc::new());
    let (held, release) = (std::sync::Barrier::new(2), std::sync::Barrier::new(2));
    let merged = std::thread::scope(|scope| {
        scope.spawn(|| {
            let _writing = source.transact_mut();
            held.wait();
            release.wait();
            std::thread::sleep(std::time::Duration::from_millis(50));
        });
        held.wait();
        release.wait();
        merge(&mut target.transact_mut(), &source, |_| Choice::Target)
    });

    assert!(merged.is_ok(), "the merge gave up: {merged:?}");
    assert_eq!(listed(&target, C), [E]);
}
