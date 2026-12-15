-- What else the public index says of a catalogue, read with its count: the first start and
-- the last stop of its events, and the tags set on its catalogues, as JSON
-- {"first": ..., "last": ..., "tags": [...]}. NULL until the next count.
ALTER TABLE room ADD COLUMN public_summary TEXT;
