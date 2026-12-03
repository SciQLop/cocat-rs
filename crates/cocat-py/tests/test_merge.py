"""Merging a project that never connected into another, like local catalogues into the
personal project at the first sign-in."""

import datetime
import time
import uuid

import pytest
from test_read_only import READ_ONLY, connected, shared, viewer_cache, viewer_cookie

import cocat_rs as cc

UTC = datetime.timezone.utc
START = datetime.datetime(2025, 1, 31, 10, 0, tzinfo=UTC)
STOP = datetime.datetime(2025, 1, 31, 10, 1, tzinfo=UTC)
LOCAL_ID = "11111111-1111-4111-8111-111111111111"


@pytest.fixture
def local(tmp_path):
    directory = tmp_path / "local"
    directory.mkdir()
    project = cc.Project.open(str(directory), LOCAL_ID)
    try:
        yield project
    finally:
        project.close()


def fill(local):
    origin = local.create_origin("detector", "finder", version="1.0")
    kept = local.create_event(
        start=START, stop=STOP, attributes={"b": 2.5}, origin=origin, comment="seen"
    )
    trashed = local.create_event(start=START, stop=STOP)
    trashed.delete()
    catalogue = local.create_catalogue(name="waves", tags=["t"], events=[kept])
    catalogue.shape_axis = ("frequency", "kHz")
    local.set_attribute_info("b", unit="nT", description="field")
    smart = local.create_smart_catalogue("strong", "b > 2")
    return catalogue, kept, trashed, smart, origin


def counts(report):
    return report["catalogues"], report["events"]


def wait_until(predicate, timeout=15.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.02)
    raise AssertionError("the condition did not hold in time")


def test_a_merge_brings_everything_with_its_uuids(project, local):
    catalogue, kept, trashed, smart, origin = fill(local)

    assert counts(project.merge(local)) == (2, 2)

    merged = project.catalogue(catalogue.uuid)
    assert merged.name == "waves"
    assert merged.tags == {"t"}
    assert merged.shape_axis == ("frequency", "kHz")
    assert {event.uuid for event in merged.events} == {kept.uuid}
    assert project.catalogue(smart.uuid).query == "b > 2"
    assert [event.uuid for event in project.trash()] == [trashed.uuid]
    event = project.event(kept.uuid)
    assert event.comment == "seen"
    assert event.origin == origin
    assert project.origin(origin)["name"] == "finder"
    assert project.attribute_types()["b"] == {
        "type": "number",
        "unit": "nT",
        "description": "field",
    }


def test_the_source_is_left_as_it_is(project, local):
    fill(local)
    project.create_catalogue(name="already there")

    project.merge(local)

    assert {c.name for c in local.catalogues()} == {"waves", "strong"}
    assert local.status == "offline"


def test_merging_twice_adds_nothing_and_later_edits_come_alone(project, local):
    catalogue, *_ = fill(local)
    project.merge(local)

    assert counts(project.merge(local)) == (0, 0)

    local.create_event(start=START, stop=STOP)
    catalogue.name = "renamed"
    assert counts(project.merge(local)) == (0, 1)
    assert project.catalogue(catalogue.uuid).name == "renamed"
    assert len(project.catalogues()) == 2


def test_the_merge_reaches_the_server(project, other, local):
    catalogue, *_ = fill(local)

    project.merge(local)
    project.save(15)

    wait_until(lambda: {c.uuid for c in other.catalogues()} >= {catalogue.uuid})
    assert other.attribute_types()["b"]["unit"] == "nT"


def test_both_registries_stay_readable_and_the_targets_unit_wins(project, local):
    project.create_event(start=START, stop=STOP, attributes={"b": 1.0, "only_here": "x"})
    project.set_attribute_info("b", unit="T")
    fill(local)

    project.merge(local)

    types = project.attribute_types()
    assert types["b"]["type"] == "number"
    assert types["b"]["unit"] == "T"
    assert types["only_here"]["type"] == "text"
    assert len(project.catalogues()) == 2


def test_a_read_only_target_refuses_the_merge(server, shared, viewer_cache, local):
    viewer = connected(server, viewer_cache, viewer_cookie(server))
    wait_until(lambda: viewer.role == "viewer")
    fill(local)

    with pytest.raises(RuntimeError, match=READ_ONLY):
        viewer.merge(local)
    assert [c.name for c in viewer.catalogues()] == ["shared"]
    viewer.close()


CATALOGUE_ID = "22222222-2222-4222-8222-222222222222"
EVENT_ID = "33333333-3333-4333-8333-333333333333"


def offline(directory, project_id):
    directory.mkdir()
    return cc.Project.open(str(directory), project_id)


def imported_twice(tmp_path, run):
    """Two projects that each created catalogue C and event E under the same uuids, like one
    tscat database imported on two computers."""
    projects = []
    for side in ("target", "source"):
        project = offline(tmp_path / f"{side}{run}", str(uuid.uuid4()))
        event = project.create_event(start=START, stop=STOP, uuid=EVENT_ID, created=START)
        project.create_catalogue(name="Shocks", uuid=CATALOGUE_ID, events=[event])
        projects.append(project)
    return projects


def test_the_targets_version_of_an_object_both_created_survives_every_merge(tmp_path):
    for run in range(20):
        target, source = imported_twice(tmp_path, run)
        added = target.create_event(start=START, stop=STOP)
        catalogue = target.catalogue(CATALOGUE_ID)
        catalogue.name = "Shocks, checked"
        catalogue.add_events([added])

        target.merge(source)

        merged = target.catalogue(CATALOGUE_ID)
        assert merged.name == "Shocks, checked", f"run {run}"
        assert {event.uuid for event in merged.events} == {EVENT_ID, added.uuid}, f"run {run}"
        target.close()
        source.close()


def test_the_report_names_the_conflicts_and_choices_pick_the_version(tmp_path):
    target, source = imported_twice(tmp_path, "choice")
    target.catalogue(CATALOGUE_ID).name = "here"
    source.catalogue(CATALOGUE_ID).name = "there"
    assert target.merge_conflicts(source) == {"catalogues": [CATALOGUE_ID], "events": []}

    report = target.merge(source, choices={CATALOGUE_ID: "source"})

    assert target.catalogue(CATALOGUE_ID).name == "there"
    assert report == {
        "catalogues": 0,
        "events": 0,
        "kept": 0,
        "conflicts": [CATALOGUE_ID],
        "copies": {},
    }
    target.close()
    source.close()


def test_keeping_both_adds_the_sources_catalogue_under_a_new_uuid(tmp_path):
    target, source = imported_twice(tmp_path, "both")
    source.catalogue(CATALOGUE_ID).name = "there"

    report = target.merge(source, choices={CATALOGUE_ID: "both"})

    copy = target.catalogue(report["copies"][CATALOGUE_ID])
    assert copy.name == "there"
    assert [event.uuid for event in copy.events] == [EVENT_ID]
    assert target.catalogue(CATALOGUE_ID).name == "Shocks"
    target.close()
    source.close()


def test_an_unknown_choice_is_refused(tmp_path):
    target, source = imported_twice(tmp_path, "unknown")

    with pytest.raises(ValueError, match="not a merge choice"):
        target.merge(source, choices={CATALOGUE_ID: "mine"})
    target.close()
    source.close()


def test_a_project_merged_into_itself_is_refused(local):
    fill(local)

    with pytest.raises(RuntimeError):
        local.merge(local)
