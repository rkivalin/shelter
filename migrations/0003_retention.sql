-- The retention rules of a namespace go with it. A namespace without a row
-- keeps everything.

CREATE TABLE retention (
    namespace_id BIGINT PRIMARY KEY,
    rules        JSONB NOT NULL CHECK (jsonb_typeof(rules) = 'object'),
    CONSTRAINT retention_namespace_id_fkey
        FOREIGN KEY (namespace_id) REFERENCES namespaces (id) ON DELETE CASCADE
);
