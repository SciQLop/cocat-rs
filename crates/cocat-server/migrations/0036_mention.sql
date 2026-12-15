-- A member mentioned in a message under an event: the home page lists it until the member
-- opens the event. The text is the message's as posted, kept for the home page.
CREATE TABLE mention (
    id INTEGER PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES "user"(id) ON DELETE CASCADE,
    room_id TEXT NOT NULL REFERENCES room(id) ON DELETE CASCADE,
    event TEXT NOT NULL,
    message TEXT NOT NULL,
    author TEXT NOT NULL,
    text TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    seen_ms INTEGER
);
CREATE INDEX mention_unseen ON mention (user_id) WHERE seen_ms IS NULL;
