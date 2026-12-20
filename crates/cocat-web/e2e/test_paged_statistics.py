"""2026-12-21: the statistics panel stayed empty on a public catalogue too big to read in the
page (above 20,000 events it is read in pages). The panel now shows the server's count of all
its events."""

import json
import time
import urllib.request

import pytest

from conftest import catalogue

# One past the page's limit for reading a public catalogue whole (preview.rs, WHOLE_UP_TO).
EVENTS = 20_001


@pytest.fixture(scope="module")
def big(server, tmp_path_factory):
    """Deleted after: the SQL tests count every public event of the session's server."""
    public_id = catalogue(server["url"], server["curator"], tmp_path_factory.mktemp("big") / "project",
                          "Many onsets", "Literature/Earth", minutes(EVENTS))
    yield public_id
    call(server, server["curator"], "DELETE", f"/api/rooms/{public_id}")
    wait_for_snapshot_without(server, public_id)


def call(server, cookie, method, path):
    request = urllib.request.Request(f"{server['url']}{path}", method=method)
    request.add_header("cookie", f"fastapiusersauth={cookie}")
    with urllib.request.urlopen(request) as answer:
        return answer.read()


def wait_for_snapshot_without(server, public_id):
    for _ in range(300):
        files = json.loads(call(server, server["cookie"], "GET", "/api/public/snapshot"))["files"]
        if f"attributes/{public_id}.parquet" not in files:
            return
        time.sleep(0.1)
    raise AssertionError("the snapshot kept the deleted catalogue")


def minutes(count):
    """`count` instants a minute apart from 2021-01-01, half `even`, half `odd`."""
    from datetime import datetime, timedelta, timezone

    first = datetime(2021, 1, 1, tzinfo=timezone.utc)
    return [((first + timedelta(minutes=minute)).isoformat(),) * 2
            + ({"kind": "even" if minute % 2 == 0 else "odd"},) for minute in range(count)]


def test_a_paged_public_catalogue_shows_the_statistics_of_all_its_events(page, server, big):
    page.goto(f"{server['url']}/ui/rooms/{big}/browse")
    page.get_by_role("button", name="Load all events").wait_for()
    panel = page.get_by_role("complementary", name="Statistics")
    panel.get_by_text("Of all 20\u2009001 events of the catalogue").wait_for(timeout=30_000)
    assert "per day" in panel.inner_text(), "instants: the rate, counted on the server"
    panel.get_by_text("Event attributes").click()
    attributes = panel.locator(".stat-attributes").inner_text()
    assert "20001 events" in attributes and "2 values" in attributes
    assert panel.get_by_text("Load all events to filter them by a value.").is_visible()
    assert any(url.endswith("/stats") for url in page.requests)
