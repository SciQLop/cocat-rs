"""The submission lists: a requester sees all their own, a curator everyone's, both with
filters, newest first; the home page links to them."""

import json
import urllib.request

import pytest


def call(server, cookie, method, path, body=None):
    request = urllib.request.Request(f"{server['url']}{path}", method=method,
                                     data=None if body is None else json.dumps(body).encode())
    request.add_header("cookie", f"fastapiusersauth={cookie}")
    request.add_header("content-type", "application/json")
    with urllib.request.urlopen(request) as answer:
        return json.load(answer)


def ask(server, cookie, title, note=None):
    body = {"title": title, "source": "https://doi.org/10.0/example", "note": note}
    return call(server, cookie, "POST", "/api/public/submissions/requests", body)["id"]


@pytest.fixture(scope="module")
def requests(server):
    """The reader's three requests (one added, one declined, one waiting) and another
    requester's one, sent in this order."""
    added = ask(server, server["cookie"], "Turner foreshock bubbles")
    declined = ask(server, server["cookie"], "SuperMAG substorms")
    ask(server, server["cookie"], "Geotail bursty bulk flows", note="the newest")
    ask(server, server["other"], "Someone else's list")
    review = f"/api/public/submissions/{{}}/review"
    call(server, server["curator"], "POST", review.format(added),
         {"accept": True, "note": "Added as the Turner list", "catalogue": server["ids"]["a"]})
    call(server, server["curator"], "POST", review.format(declined),
         {"accept": False, "note": "Cannot be redistributed"})
    return {"added": added}


def open_list(page, server, route):
    page.goto(f"{server['url']}/ui/app#{route}")
    page.wait_for_selector(".submission-list li, .submission-list-empty")
    return page


def titles(page):
    return page.locator(".submission-row .name").all_inner_texts()


def test_a_requester_sees_all_their_own_newest_first_and_never_anyone_elses(page, server, requests):
    open_list(page, server, "my-submissions")
    assert titles(page) == ["Geotail bursty bulk flows", "SuperMAG substorms", "Turner foreshock bubbles"]
    assert page.get_by_label("Requester").count() == 0, "only curators pick a requester"
    added = page.locator(".submission-list li", has_text="Turner foreshock bubbles")
    assert "Curator's note: Added as the Turner list" in added.inner_text()
    assert "Source: https://doi.org/10.0/example" in added.inner_text(), "the request's own text"
    assert "decided" in added.locator(".meta").inner_text()
    link = added.get_by_role("link", name="Open the catalogue")
    assert server["ids"]["a"] in link.get_attribute("href")


def test_a_requester_narrows_their_list_by_status_and_text(page, server, requests):
    open_list(page, server, "my-submissions")
    page.get_by_label("Status").select_option(label="Declined")
    assert titles(page) == ["SuperMAG substorms"]
    page.get_by_label("Status").select_option(label="All")
    page.get_by_label("Search").fill("redistributed")
    assert titles(page) == ["SuperMAG substorms"], "the curator's note is searched too"
    page.get_by_label("Search").fill("nothing like this")
    assert titles(page) == []
    assert page.get_by_text("Nothing matches these filters.").is_visible()


@pytest.fixture
def curator_page(browser, server):
    context = browser.new_context()
    context.add_cookies([{"name": "fastapiusersauth", "value": server["curator"], "url": server["url"]}])
    opened = context.new_page()
    yield opened
    context.close()


def test_a_curator_starts_on_the_queue_and_sees_everyones_history(curator_page, server, requests):
    page = open_list(curator_page, server, "submissions")
    assert page.get_by_label("Status").input_value() == "pending"
    assert titles(page) == ["Someone else's list", "Geotail bursty bulk flows"]
    page.get_by_label("Status").select_option(label="All")
    assert titles(page) == ["Someone else's list", "Geotail bursty bulk flows",
                            "SuperMAG substorms", "Turner foreshock bubbles"]
    page.get_by_label("Requester").select_option(label="other@example.org")
    assert titles(page) == ["Someone else's list"]
    assert "other@example.org" in page.locator(".submission-row .meta").first.inner_text()


def test_home_links_to_the_lists(page, curator_page, server, requests):
    page.goto(f"{server['url']}/ui/app#home")
    mine = page.get_by_role("link", name="All my submissions")
    mine.wait_for()
    assert mine.get_attribute("href").endswith("#my-submissions")
    assert page.get_by_role("link", name="All submissions", exact=True).count() == 0
    curator_page.goto(f"{server['url']}/ui/app#home")
    everyone = curator_page.get_by_role("link", name="All submissions", exact=True)
    everyone.wait_for()
    assert everyone.get_attribute("href").endswith("#submissions")
