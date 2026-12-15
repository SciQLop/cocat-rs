-- Messages under events: a server feature, kept out of the projects' documents. The server
-- signs each one with the poster's account; `author` keeps the email shown, should the
-- account go. A deleted message keeps its place, emptied.
CREATE TABLE message (
    id TEXT PRIMARY KEY,
    room_id TEXT NOT NULL REFERENCES room(id) ON DELETE CASCADE,
    event TEXT NOT NULL,
    author_id TEXT REFERENCES "user"(id) ON DELETE SET NULL,
    author TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    text TEXT NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX message_thread ON message (room_id, event, at_ms);
