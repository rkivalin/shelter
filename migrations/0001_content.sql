-- Names, digests and object keys are compared as bytes: every column that
-- holds one has the "C" collation.
--
-- A foreign key with no ON DELETE action refuses the delete of a row that is
-- still referenced. Only a manifest's reference rows and an upload's parts
-- go with their owner.

CREATE TABLE blobs (
    digest      TEXT COLLATE "C" PRIMARY KEY
                CHECK (digest ~ '^(sha256:[0-9a-f]{64}|sha512:[0-9a-f]{128})$'),
    size        BIGINT NOT NULL CHECK (size >= 0),
    storage_key TEXT COLLATE "C" NOT NULL UNIQUE,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE repos (
    id           BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name         TEXT COLLATE "C" NOT NULL UNIQUE,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_push_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE repo_blobs (
    repo_id     BIGINT NOT NULL,
    digest      TEXT COLLATE "C" NOT NULL,
    linked_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    orphaned_at TIMESTAMPTZ,
    PRIMARY KEY (repo_id, digest),
    CONSTRAINT repo_blobs_repo_id_fkey
        FOREIGN KEY (repo_id) REFERENCES repos (id),
    CONSTRAINT repo_blobs_digest_fkey
        FOREIGN KEY (digest) REFERENCES blobs (digest)
);

CREATE INDEX ON repo_blobs (digest);

-- A subject may be a manifest that the repository doesn't have, so it is not
-- a foreign key.
CREATE TABLE manifests (
    repo_id       BIGINT NOT NULL,
    digest        TEXT COLLATE "C" NOT NULL
                  CHECK (digest ~ '^(sha256:[0-9a-f]{64}|sha512:[0-9a-f]{128})$'),
    media_type    TEXT NOT NULL,
    artifact_type TEXT,
    subject       TEXT COLLATE "C"
                  CHECK (subject ~ '^(sha256:[0-9a-f]{64}|sha512:[0-9a-f]{128})$'),
    size          BIGINT NOT NULL GENERATED ALWAYS AS (octet_length(raw)) STORED,
    raw           BYTEA NOT NULL,
    pushed_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, digest),
    CONSTRAINT manifests_repo_id_fkey
        FOREIGN KEY (repo_id) REFERENCES repos (id)
);

CREATE INDEX ON manifests (repo_id, subject) WHERE subject IS NOT NULL;

CREATE TABLE manifest_blobs (
    repo_id  BIGINT NOT NULL,
    manifest TEXT COLLATE "C" NOT NULL,
    blob     TEXT COLLATE "C" NOT NULL,
    PRIMARY KEY (repo_id, manifest, blob),
    CONSTRAINT manifest_blobs_repo_id_manifest_fkey
        FOREIGN KEY (repo_id, manifest) REFERENCES manifests (repo_id, digest)
        ON DELETE CASCADE,
    CONSTRAINT manifest_blobs_repo_id_blob_fkey
        FOREIGN KEY (repo_id, blob) REFERENCES repo_blobs (repo_id, digest)
);

CREATE INDEX ON manifest_blobs (repo_id, blob);

CREATE TABLE manifest_children (
    repo_id BIGINT NOT NULL,
    parent  TEXT COLLATE "C" NOT NULL,
    child   TEXT COLLATE "C" NOT NULL,
    PRIMARY KEY (repo_id, parent, child),
    CONSTRAINT manifest_children_repo_id_parent_fkey
        FOREIGN KEY (repo_id, parent) REFERENCES manifests (repo_id, digest)
        ON DELETE CASCADE,
    CONSTRAINT manifest_children_repo_id_child_fkey
        FOREIGN KEY (repo_id, child) REFERENCES manifests (repo_id, digest)
);

CREATE INDEX ON manifest_children (repo_id, child);

CREATE TABLE tags (
    repo_id   BIGINT NOT NULL,
    name      TEXT COLLATE "C" NOT NULL,
    manifest  TEXT COLLATE "C" NOT NULL,
    pushed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, name),
    CONSTRAINT tags_repo_id_manifest_fkey
        FOREIGN KEY (repo_id, manifest) REFERENCES manifests (repo_id, digest)
);

CREATE INDEX ON tags (repo_id, manifest);

CREATE TABLE uploads (
    id            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    repo_id       BIGINT NOT NULL,
    algorithm     TEXT NOT NULL CHECK (algorithm IN ('sha256', 'sha512')),
    size          BIGINT NOT NULL DEFAULT 0 CHECK (size >= 0),
    hash_state    BYTEA NOT NULL,
    multipart_key TEXT COLLATE "C",
    multipart_id  TEXT,
    rest_key      TEXT COLLATE "C",
    claim         UUID,
    claimed_until TIMESTAMPTZ,
    started_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT uploads_repo_id_fkey
        FOREIGN KEY (repo_id) REFERENCES repos (id),
    CONSTRAINT uploads_multipart_check
        CHECK ((multipart_key IS NULL) = (multipart_id IS NULL)),
    CONSTRAINT uploads_claim_check
        CHECK ((claim IS NULL) = (claimed_until IS NULL))
);

CREATE INDEX ON uploads (repo_id);

CREATE TABLE upload_parts (
    upload_id UUID NOT NULL,
    number    INTEGER NOT NULL CHECK (number >= 1),
    part_id   TEXT NOT NULL,
    size      BIGINT NOT NULL CHECK (size > 0),
    PRIMARY KEY (upload_id, number),
    CONSTRAINT upload_parts_upload_id_fkey
        FOREIGN KEY (upload_id) REFERENCES uploads (id) ON DELETE CASCADE
);

CREATE TABLE deletions (
    storage_key TEXT COLLATE "C" PRIMARY KEY,
    enqueued_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE events (
    id     BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    actor  TEXT,
    kind   TEXT NOT NULL,
    repo   TEXT COLLATE "C",
    tag    TEXT COLLATE "C",
    digest TEXT COLLATE "C",
    detail JSONB NOT NULL DEFAULT '{}'
);
