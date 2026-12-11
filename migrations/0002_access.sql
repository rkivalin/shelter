-- A repository keeps its namespace from being deleted. A namespace's grants
-- go with it, and a principal's tokens and grants with the principal.

CREATE TABLE namespaces (
    id         BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    prefix     TEXT COLLATE "C" NOT NULL UNIQUE,
    visibility TEXT NOT NULL DEFAULT 'private'
               CHECK (visibility IN ('private', 'public')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- The repositories that are older than namespaces go into the root
-- namespace, which exists from the start only where there are any.
INSERT INTO namespaces (prefix) SELECT '' WHERE EXISTS (SELECT FROM repos);

ALTER TABLE repos
    ADD COLUMN namespace_id BIGINT
    CONSTRAINT repos_namespace_id_fkey REFERENCES namespaces (id);

UPDATE repos SET namespace_id = (SELECT id FROM namespaces WHERE prefix = '');

ALTER TABLE repos ALTER COLUMN namespace_id SET NOT NULL;

CREATE INDEX ON repos (namespace_id, name);

-- A user is whoever the OIDC provider says it is, and a robot is nobody
-- there.
CREATE TABLE principals (
    id         BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind       TEXT NOT NULL CHECK (kind IN ('user', 'robot')),
    name       TEXT COLLATE "C" NOT NULL UNIQUE,
    oidc_sub   TEXT COLLATE "C" UNIQUE,
    admin      BOOLEAN NOT NULL DEFAULT false,
    disabled   BOOLEAN NOT NULL DEFAULT false,
    managed    BOOLEAN NOT NULL DEFAULT false,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT principals_oidc_sub_check
        CHECK ((kind = 'user') = (oidc_sub IS NOT NULL)),
    CONSTRAINT principals_managed_check
        CHECK (NOT managed OR kind = 'robot')
);

CREATE TABLE tokens (
    id           BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    principal_id BIGINT NOT NULL,
    name         TEXT NOT NULL,
    hash         BYTEA NOT NULL UNIQUE CHECK (octet_length(hash) = 32),
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at   TIMESTAMPTZ,
    last_used_at TIMESTAMPTZ,
    UNIQUE (principal_id, name),
    CONSTRAINT tokens_principal_id_fkey
        FOREIGN KEY (principal_id) REFERENCES principals (id) ON DELETE CASCADE
);

-- A grant holds what was granted: 'push' alone still lets its principal
-- pull, and 'admin' alone do everything.
CREATE TABLE grants (
    namespace_id BIGINT NOT NULL,
    principal_id BIGINT NOT NULL,
    perms        TEXT[] NOT NULL
                 CHECK (perms <> '{}'
                        AND perms <@ ARRAY['pull', 'push', 'delete', 'admin']),
    PRIMARY KEY (namespace_id, principal_id),
    CONSTRAINT grants_namespace_id_fkey
        FOREIGN KEY (namespace_id) REFERENCES namespaces (id) ON DELETE CASCADE,
    CONSTRAINT grants_principal_id_fkey
        FOREIGN KEY (principal_id) REFERENCES principals (id) ON DELETE CASCADE
);

CREATE INDEX ON grants (principal_id);
