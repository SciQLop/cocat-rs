import pytest

import cocat_rs as cc

from conftest import login

START = "2025-01-31T10:00:00Z"


def test_a_message_is_counted_read_and_mentions_who_it_names(server, project, colleague):
    import datetime

    at = datetime.datetime(2025, 1, 31, 10, 0, tzinfo=datetime.timezone.utc)
    event = project.create_event(start=at, stop=at)
    project.save(15)
    raw, url, room = cc.raw, server.url, server.project_id
    other = login(url, "colleague@example.org")

    message = raw.post_message(url, server.cookie, room, event.uuid, "look @colleague@example.org")

    assert raw.message_counts(url, other, room) == {event.uuid: 1}
    waiting = raw.mentions(url, other)
    assert [(m["author"], m["event"], m["room"]) for m in waiting] == [
        (server.email, event.uuid, room)
    ]
    thread = raw.event_messages(url, other, room, event.uuid)
    assert [(m["id"], m["author"], m["text"]) for m in thread] == [
        (message, server.email, "look @colleague@example.org")
    ]
    assert isinstance(thread[0]["at_ms"], int)
    assert raw.mentions(url, other) == [], "reading the thread sees the mention"
    assert sorted(raw.room_people(url, other, room)) == ["colleague@example.org", server.email]

    raw.delete_message(url, server.cookie, room, message)
    assert raw.message_counts(url, server.cookie, room) == {}
    assert raw.event_messages(url, server.cookie, room, event.uuid)[0]["deleted"] is True


def test_a_message_on_no_event_is_refused(server, project):
    with pytest.raises(cc.NotFound):
        cc.raw.post_message(server.url, server.cookie, server.project_id, "nope", "hi")
