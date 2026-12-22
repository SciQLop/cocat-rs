-- Set while an accepted submission is being written into its public catalogue: a server that
-- stops in between finishes the work when it starts again.
ALTER TABLE submission ADD COLUMN applying INTEGER NOT NULL DEFAULT 0;
