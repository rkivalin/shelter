-- The tags of a repository in the order they were pushed in, which the UI
-- lists them in, a page at a time.

CREATE INDEX ON tags (repo_id, pushed_at, name);
