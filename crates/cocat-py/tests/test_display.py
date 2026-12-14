"""What a project, a catalogue and an event look like in a REPL and in Jupyter."""

import datetime

import pytest

import cocat_rs as cc

UTC = datetime.timezone.utc
START = datetime.datetime(2025, 1, 31, 10, 0, tzinfo=UTC)
STOP = datetime.datetime(2025, 1, 31, 10, 1, tzinfo=UTC)


@pytest.fixture
def offline(cache):
    project = cc.Project.open(str(cache), "aaaaaaaa-1111-4111-8111-111111111111")
    try:
        yield project
    finally:
        project.close()


def filled(project, name="alpha", count=1):
    catalogue = project.create_catalogue(name=name, author="a@x.org", tags=["t1"])
    events = [
        project.create_event(
            start=START + datetime.timedelta(hours=i),
            stop=STOP + datetime.timedelta(hours=i),
            author="a@x.org",
            tags=["t1"],
            attributes={"q": 1.5},
        )
        for i in range(count)
    ]
    catalogue.add_events(events)
    catalogue.columns = ["q"]
    return catalogue, events


def test_an_event_shows_its_times_and_short_uuid(offline):
    _, (event,) = filled(offline)
    text = repr(event)
    assert "2025-01-31 10:00:00" in text and "2025-01-31 10:01:00" in text
    assert event.uuid[:8] in text
    assert "t1" in text


def test_a_catalogue_shows_its_name_and_size(offline):
    catalogue, _ = filled(offline, count=3)
    assert repr(catalogue) == f"<Catalogue 'alpha' · 3 events · {catalogue.uuid[:8]}>"


def test_a_project_shows_its_catalogue_count_and_status(offline):
    filled(offline, "alpha")
    filled(offline, "beta")
    text = repr(offline)
    assert "2 catalogues" in text and "offline" in text


def test_a_project_info_reads_like_a_record():
    info = cc.ProjectInfo("id-1", "Shared", "editor")
    assert repr(info) == "ProjectInfo(name='Shared', role='editor', id='id-1')"


def test_the_project_html_lists_every_catalogue_escaped(offline):
    filled(offline, "alpha", count=2)
    filled(offline, "<b>beta</b>")
    html = offline._repr_html_()
    assert "<table" in html
    assert "alpha" in html and "&lt;b&gt;beta&lt;/b&gt;" in html
    assert "<b>beta" not in html


def test_the_catalogue_html_shows_events_and_columns(offline):
    catalogue, _ = filled(offline, count=2)
    html = catalogue._repr_html_()
    assert "2025-01-31 10:00:00" in html and "2025-01-31 11:00:00" in html
    assert ">q<" in html and "1.5" in html


def test_the_catalogue_html_cuts_long_catalogues(offline):
    catalogue, _ = filled(offline, count=25)
    html = catalogue._repr_html_()
    assert "2025-02-01 05:00:00" in html  # the 20th event, the last one shown
    assert "2025-02-01 06:00:00" not in html
    assert "5 more" in html


def test_the_event_html_shows_its_attributes(offline):
    _, (event,) = filled(offline)
    html = event._repr_html_()
    assert "2025-01-31 10:00:00" in html and "1.5" in html


def test_tab_completion_finds_the_native_methods(offline):
    names = dir(offline)
    assert {"catalogues", "catalogue", "create_catalogue", "search", "commit"} <= set(names)


def test_a_search_shows_its_query_not_a_count(offline):
    filled(offline)
    smart = offline.create_smart_catalogue("tagged", "tags:t1")
    assert "search: tags:t1" in repr(smart)


def test_the_catalogue_card_draws_each_event_on_a_time_axis(offline):
    catalogue, _ = filled(offline, count=3)
    html = catalogue._repr_html_()
    assert html.count("<rect") == 3
    assert "1 min" in html  # each event's duration


def test_a_big_catalogue_draws_a_histogram_instead(offline, monkeypatch):
    from cocat_rs import _html

    monkeypatch.setattr(_html, "SPANS", 2)
    catalogue, _ = filled(offline, count=3)
    assert catalogue._repr_html_().count("<rect") == _html.BINS


def test_an_empty_catalogue_says_so(offline):
    catalogue = offline.create_catalogue(name="empty", author="a@x.org")
    assert "No events." in catalogue._repr_html_()


def test_the_cards_follow_a_dark_notebook_theme(offline):
    assert '[data-jp-theme-light="false"]' in offline._repr_html_()
