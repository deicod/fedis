CREATE TABLE fedis.post_events (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    post_id bigint NOT NULL REFERENCES fedis.posts,
    version bigint NOT NULL CHECK (version > 0),
    UNIQUE (post_id, version)
);

-- Each feature owns its work IDs. Only the kind determines their target.
CREATE TABLE fedis.jobs (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind text COLLATE "C" NOT NULL CHECK (length(kind) BETWEEN 1 AND 64),
    work_id bigint NOT NULL CHECK (work_id > 0),
    run_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    lease_until timestamptz,
    generation bigint NOT NULL DEFAULT 0 CHECK (generation >= 0),
    UNIQUE (kind, work_id)
);
CREATE INDEX jobs_due ON fedis.jobs (kind, (coalesce(lease_until, run_at)), id);
REVOKE ALL ON fedis.post_events, fedis.jobs FROM PUBLIC, fedis_runtime, fedis_operator;

-- Private helpers for authorized mutations. Capture the version while the
-- writer owns the post row. A duplicate enqueue preserves any existing lease.
CREATE FUNCTION fedis.record_post_event(target bigint) RETURNS bigint
LANGUAGE sql SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    INSERT INTO fedis.post_events (post_id, version)
        VALUES (target, (SELECT version FROM fedis.posts WHERE id = target FOR UPDATE))
        RETURNING id;
END;

CREATE FUNCTION fedis.enqueue(queue_name text, work bigint) RETURNS void
LANGUAGE sql SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    INSERT INTO fedis.jobs (kind, work_id) VALUES (queue_name, work)
    ON CONFLICT (kind, work_id) DO NOTHING;
END;
REVOKE ALL ON FUNCTION fedis.record_post_event(bigint), fedis.enqueue(text,bigint)
    FROM PUBLIC, fedis_runtime, fedis_operator;
