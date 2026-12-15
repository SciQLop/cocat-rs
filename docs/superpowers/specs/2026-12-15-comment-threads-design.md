# Comment threads and mentions (review items C1, C2)

## Goal

People discuss an event in a thread under it, and can mention a colleague, who then
finds the mention on their Home page.

## Decision: a server feature, outside the project document

Messages live in the server's database. Clients opt in through HTTP routes; the shared
Yrs document of a project does not change.

A first version stored messages in a `threads` root of the document. It was dropped the
same day, because:

- the document only grows, and every client (SciQLop, cocat-py) downloaded every
  discussion it never shows;
- an editor's socket could write a message with any `author`;
- restoring an old version reset the discussions with the rest of the document;
- only the server writes messages, so the CRDT merges nothing.

Released clients (cocat-rs 0.13.x) are untouched: nothing they sync or read changes. The
event's single comment stays in the document's `comments` map; the web calls it the *note*.

## Data

```
message(id, room_id, event, author_id, author, at_ms, text, deleted)
mention(user_id, room_id, event, message, author, text, at_ms, seen_ms)
```

- `author` is the poster's email, from the session; `author_id` goes null if the account
  is deleted, the email stays.
- Deleting a message empties it and keeps its place; its mentions are deleted.
- A project deleted takes its messages and mentions with it (foreign keys).

## Routes

All refuse public projects (403), where every signed-in account is a reader.

- `GET /api/rooms/{room}/events/{event}/messages`: the thread, oldest first. Reading it
  marks the caller's mentions under that event seen.
- `POST` same path, `{text}`: posts, signed with the session. Viewers post too.
- `DELETE /api/rooms/{room}/messages/{message}`: the author, or an owner.
- `GET /api/rooms/{room}/messages/counts`: messages not deleted, per event.
- `GET /api/rooms/{room}/people`: who can be mentioned, group members included.

A mention is `@` followed by a member's email. Home lists unseen mentions.

→ skipped: email on mention, add when users ask (the mailer exists).

## Web UI

- The event panel shows the note, then the discussion with a box to post; `@` completes
  the project's people. The thread reloads every 30 s while the panel is open, and after
  posting or deleting.
- The table shows a count badge beside the time of an event with messages.
- Home's "Waiting for you" lists mentions, linking to `#all&event=<uuid>`.

## Out of scope

- Live push of new messages (30 s polling is enough for a discussion).
- A `comment:` term in the shared rule language.
- Reactions, editing a posted message, threads in SciQLop and cocat-py.
