-- A sign-in to the UI: the hash of the id that the browser's cookie has. A
-- session goes with its principal, and with the access token that signed
-- it in, if one did.

CREATE TABLE sessions (
    hash         BYTEA PRIMARY KEY CHECK (octet_length(hash) = 32),
    principal_id BIGINT NOT NULL,
    token_id     BIGINT,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at   TIMESTAMPTZ NOT NULL,
    CONSTRAINT sessions_principal_id_fkey
        FOREIGN KEY (principal_id) REFERENCES principals (id) ON DELETE CASCADE,
    CONSTRAINT sessions_token_id_fkey
        FOREIGN KEY (token_id) REFERENCES tokens (id) ON DELETE CASCADE
);

CREATE INDEX ON sessions (principal_id);

CREATE INDEX ON sessions (token_id);

CREATE INDEX ON sessions (expires_at);
