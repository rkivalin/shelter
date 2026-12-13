-- The events of a repository, the most recent first, which the activity
-- page lists a page at a time.

CREATE INDEX ON events (repo, id);
