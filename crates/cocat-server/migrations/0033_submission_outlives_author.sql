-- A submission is a record shared by its author and the curators, so it outlives the
-- author's account: `author` becomes empty when the account is deleted, and a pending one
-- stays in the curators' queue. SQLite cannot change a foreign key in place, so the table is
-- rebuilt with every row kept, as in 0030.
CREATE TABLE submission_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    author TEXT REFERENCES "user"(id) ON DELETE SET NULL,
    kind TEXT NOT NULL CHECK (kind IN ('new', 'update', 'request')),
    target TEXT REFERENCES room(id) ON DELETE SET NULL,
    base INTEGER,
    catalogue TEXT NOT NULL,
    title TEXT NOT NULL,
    folder TEXT,
    description TEXT,
    note TEXT,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'accepted', 'declined', 'withdrawn')),
    reviewer TEXT REFERENCES "user"(id) ON DELETE SET NULL,
    review_note TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    decided_at TEXT,
    snapshot BLOB NOT NULL,
    room TEXT REFERENCES room(id) ON DELETE SET NULL
);
INSERT INTO submission_new
    (id, author, kind, target, base, catalogue, title, folder, description, note, status,
     reviewer, review_note, created_at, decided_at, snapshot, room)
SELECT id, author, kind, target, base, catalogue, title, folder, description, note, status,
       reviewer, review_note, created_at, decided_at, snapshot, room
FROM submission;
DROP TABLE submission;
ALTER TABLE submission_new RENAME TO submission;
CREATE INDEX submission_by_author ON submission(author);
CREATE INDEX submission_by_status ON submission(status);
