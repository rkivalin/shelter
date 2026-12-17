-- A grant holds the fewest permissions that give what it allows: 'push'
-- includes 'pull', and 'admin' all the others. Every grant is one of six.

UPDATE grants SET perms = CASE
    WHEN 'admin' = ANY(perms) THEN ARRAY['admin']
    WHEN 'push' = ANY(perms) AND 'delete' = ANY(perms) THEN ARRAY['push', 'delete']
    WHEN 'push' = ANY(perms) THEN ARRAY['push']
    WHEN 'pull' = ANY(perms) AND 'delete' = ANY(perms) THEN ARRAY['pull', 'delete']
    WHEN 'pull' = ANY(perms) THEN ARRAY['pull']
    ELSE ARRAY['delete']
END;

ALTER TABLE grants
    DROP CONSTRAINT grants_perms_check,
    ADD CONSTRAINT grants_perms_check
        CHECK (perms IN (ARRAY['pull'], ARRAY['push'], ARRAY['delete'],
                         ARRAY['pull', 'delete'], ARRAY['push', 'delete'],
                         ARRAY['admin']));
