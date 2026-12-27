-- What a repository holds, in words of whoever may push to it. The empty
-- text is no description.

ALTER TABLE repos ADD COLUMN description TEXT NOT NULL DEFAULT '';
