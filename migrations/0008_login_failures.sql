-- The credential checks that failed lately, which every instance counts
-- towards the limits on failed logins: by the source address that they
-- came from, its `/64` for IPv6, and by the name that a password was sent
-- for, as the SHA-256 of the name. A count runs for a minute from `since`.

CREATE TABLE login_failures (
    kind  TEXT NOT NULL CHECK (kind IN ('source', 'name')),
    key   BYTEA NOT NULL,
    since TIMESTAMPTZ NOT NULL,
    count INTEGER NOT NULL CHECK (count > 0),
    PRIMARY KEY (kind, key),
    CHECK (CASE kind WHEN 'source' THEN octet_length(key) IN (4, 16)
                     ELSE octet_length(key) = 32 END)
);
