# Comment threads and mentions (review items C1, C2)

## Goal

People discuss an event in a thread under it, and can mention a colleague, who then
finds the mention on their Home page.

## The constraint

Released clients (cocat-rs 0.13.x, used by SciQLop and cocat-py) must keep working
against the new server and on documents that hold threads.

What the released code does with a document, and what that rules out:

- Its undo manager calls `get_or_insert_map` on **every root** of the document.
  → A new root must be a Y.Map. An Array or Text root would be misread.
- It reads `comments` as a map from event uuid to one string, and edits it.
  → `comments` keeps its meaning. It becomes the event's *note*; threads are separate.
- It purges an event without knowing about threads.
  → New code ignores messages of an event that no longer exists.
- It does not check `meta.layout`, and nothing else in the format changes.
  → `LAYOUT` stays 2. The socket protocol does not change.

Precedent: the `links` root was added the same way in November 2026, after releases had
shipped, and those releases kept working.

## Data

A new root map, `threads`. One entry per message, flat, keyed by a fresh uuid:

```
threads: {
  "<message uuid>": { event, author, at, text, mentions: [email], reply_to?, deleted? }
}
```

Flat on purpose: a map per event would be created concurrently by two first
posters, and Yrs keeps only one of two concurrent nested types under the same key,
losing the other's message. Unique keys in one map never collide.

- `author` is an email, `at` milliseconds since the epoch, as in `links`.
- A thread is the messages whose `event` is the event, ordered by `at` then uuid.
- Deleting a message sets `deleted` and empties `text`, so replies keep their place.

## Writing

Messages are written by the server, never by the client's socket:

- `POST /api/rooms/{room}/events/{event}/messages` `{text, reply_to?}`
- `DELETE /api/rooms/{room}/messages/{message}`: the author, or an owner.
- `POST /api/rooms/{room}/events/{event}/mentions/seen`: the caller opened the event.

The server fills `author` and `at` from the session, finds the mentions in the text
(`@` followed by a member's email), and writes through `write_as`, like review rounds.
So:

- authorship is the server's word, not the client's;
- **viewers can take part in a thread**, without gaining write access to anything else;
- public projects refuse messages: every signed-in account is a viewer there.

A raw socket write to `threads` by an editor is still possible, as for any field today;
the history's stamps show who really wrote it.

## Mentions

When a message mentions members, the server records one row per mentioned member in a
new `mention` table (user, room, event, message, at, seen). Home lists unseen mentions
with a link to the event; opening the event marks them seen.

→ skipped: email on mention, add when users ask (the mailer exists).

## Web UI

- The event panel shows the note (today's comment field, renamed "Note") and, below,
  the thread with a box to post. `@` completes members' emails.
- The table's comment mark also shows for an event with a thread, with the count.
- Home gets a "Mentions" section.

## Compatibility test

A test in a worktree at the latest release tag (v0.13.21) opens a document saved by the
new code (events, a note and a thread). It runs the released client's load, edit and
undo paths, and checks two things:

- no error;
- the `threads` entries survive the released client's edits.

## Out of scope

- A `comment:` term in the shared rule language: it would change rules that SciQLop
  and cocat-py evaluate.
- Reactions and editing a posted message.
