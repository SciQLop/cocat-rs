-- The visit before the current one: opening a project moves `seen_ms` here, so the page
-- can mark what others changed since, though the socket has just marked the project seen.
ALTER TABLE room_seen ADD COLUMN previous_seen_ms INTEGER;
