-- An author generation changes in the inserting transaction, even for
-- backdated imports. No post ID or worker cursor certifies completeness.
CREATE TABLE fedis.home_authors (
    author bigint PRIMARY KEY REFERENCES fedis.accounts,
    generation bigint NOT NULL,
    pull boolean NOT NULL DEFAULT false
);
REVOKE ALL ON fedis.home_authors FROM PUBLIC, fedis_runtime, fedis_operator;
INSERT INTO fedis.home_authors(author,generation) SELECT DISTINCT author_id,1 FROM fedis.posts;

CREATE FUNCTION fedis.home_publication() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    INSERT INTO fedis.home_authors AS a(author,generation) VALUES(NEW.author_id,1)
    ON CONFLICT(author) DO UPDATE SET generation=a.generation+1;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.home_publication() FROM PUBLIC;
CREATE TRIGGER home_publication AFTER INSERT ON fedis.posts
FOR EACH ROW EXECUTE FUNCTION fedis.home_publication();

ALTER TABLE fedis.local_follows ADD COLUMN home_generation bigint,
    ADD COLUMN missing_through bigint NOT NULL DEFAULT 0,
    ADD COLUMN rebuilt_at timestamptz, ADD COLUMN local_reader boolean;
UPDATE fedis.local_follows f SET local_reader=a.kind='local'
FROM fedis.accounts a WHERE a.id=f.follower;
CREATE FUNCTION fedis.home_reader() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    SELECT kind='local' INTO NEW.local_reader FROM fedis.accounts WHERE id=NEW.follower;
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION fedis.home_reader() FROM PUBLIC;
CREATE TRIGGER home_reader BEFORE INSERT ON fedis.local_follows
FOR EACH ROW EXECUTE FUNCTION fedis.home_reader();
CREATE INDEX home_reach ON fedis.local_follows(followed) WHERE active AND local_reader;
CREATE INDEX home_rate ON fedis.posts(author_id,received_at) WHERE audience<>'direct';

-- Keep the leased, resumable writer. Re-evaluate only on the first batch.
ALTER FUNCTION fedis.prepare_home(bigint,bigint) RENAME TO write_home;
REVOKE ALL ON FUNCTION fedis.write_home(bigint,bigint) FROM fedis_runtime;
CREATE FUNCTION fedis.prepare_home(task bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    source bigint;
    reach integer;
    rate integer;
    on_demand boolean;
BEGIN
    IF NOT fedis.lock_job(task,token) THEN RAISE insufficient_privilege; END IF;
    SELECT p.author_id INTO source FROM fedis.jobs j
    JOIN fedis.post_events e ON e.id=j.work_id
    JOIN fedis.posts p ON p.id=e.post_id AND p.version=e.version
    WHERE j.id=task AND j.kind='home' AND p.deleted_at IS NULL AND p.audience<>'direct'
      AND NOT EXISTS (SELECT FROM fedis.home_progress WHERE job_id=task);
    IF FOUND THEN
        SELECT count(*) INTO reach FROM (SELECT FROM fedis.local_follows
            WHERE followed=source AND active AND local_reader LIMIT 1024) f;
        SELECT count(*) INTO rate FROM (SELECT FROM fedis.posts
            WHERE author_id=source AND audience<>'direct'
            AND received_at>=statement_timestamp()-interval '1 minute' LIMIT 4096) p;
        UPDATE fedis.home_authors SET pull=CASE
            WHEN reach>=1024 OR reach*rate>=4096 THEN true
            WHEN reach<=512 AND reach*rate<=2048 THEN false
            ELSE pull END
        WHERE author=source RETURNING pull INTO on_demand;
        IF on_demand THEN RETURN false; END IF;
    END IF;
    RETURN fedis.write_home(task,token);
END
$$;
REVOKE ALL ON FUNCTION fedis.prepare_home(bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.prepare_home(bigint,bigint) TO fedis_runtime;

-- A trim, explicit eviction or tombstone can only shrink coverage.
CREATE FUNCTION fedis.home_eviction() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    UPDATE fedis.local_follows SET missing_through=OLD.post_id
    WHERE follower=OLD.account_id AND followed=(SELECT author_id FROM fedis.posts WHERE id=OLD.post_id)
      AND home_generation IS NOT NULL AND missing_through<OLD.post_id;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.home_eviction() FROM PUBLIC;
CREATE TRIGGER home_eviction AFTER DELETE ON fedis.home_entries
FOR EACH ROW EXECUTE FUNCTION fedis.home_eviction();

-- One stale follow per request. Completed follow generations double as
-- restart checkpoints. Oldest first to avoid starvation under steady writes.
CREATE FUNCTION fedis.rebuild_home(digest bytea) RETURNS boolean
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    target record;
    ids bigint[];
BEGIN
    SELECT account_id INTO actor FROM fedis.verify_token(digest)
    WHERE scopes && ARRAY['read','read:statuses'];
    IF NOT FOUND THEN RETURN false; END IF;
    SELECT f.followed,a.generation,count(*) OVER ()>1 AS partial INTO target
    FROM fedis.local_follows f JOIN fedis.home_authors a ON a.author=f.followed
    WHERE f.follower=actor AND f.active AND NOT a.pull
      AND f.home_generation IS DISTINCT FROM a.generation
    ORDER BY f.rebuilt_at NULLS FIRST,f.followed LIMIT 1;
    IF NOT FOUND THEN RETURN false; END IF;

    PERFORM FROM fedis.accounts WHERE id=actor FOR NO KEY UPDATE SKIP LOCKED;
    IF NOT FOUND THEN RETURN true; END IF;
    ids := ARRAY(SELECT id FROM fedis.posts WHERE author_id=target.followed
        AND deleted_at IS NULL ORDER BY id DESC LIMIT 257);
    INSERT INTO fedis.home_entries SELECT actor,p.id FROM fedis.posts p
    WHERE p.id=ANY(ids[1:256]) AND (p.audience NOT IN ('direct','limited') OR EXISTS (
        SELECT FROM fedis.post_recipients WHERE post_id=p.id AND account_id=actor))
    ON CONFLICT DO NOTHING;
    UPDATE fedis.local_follows SET home_generation=target.generation, rebuilt_at=clock_timestamp(),
        missing_through=coalesce(ids[257],0)
    WHERE follower=actor AND followed=target.followed;
    DELETE FROM fedis.home_entries WHERE account_id=actor AND post_id IN (
        SELECT post_id FROM fedis.home_entries WHERE account_id=actor
        ORDER BY post_id DESC OFFSET 256 LIMIT 256);
    RETURN target.partial;
END
$$;
REVOKE ALL ON FUNCTION fedis.rebuild_home(bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.rebuild_home(bytea) TO fedis_runtime;

CREATE OR REPLACE FUNCTION fedis.home_page(digest bytea, lo bigint, hi bigint, newer boolean, amount integer)
RETURNS TABLE(candidate bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT account_id FROM fedis.verify_token(digest)
        WHERE scopes && ARRAY['read','read:statuses'] AND amount BETWEEN 1 AND 40
    ), authors AS (
        SELECT account_id AS id, NULL::bigint AS through_id FROM reader
        UNION ALL
        SELECT followed, CASE WHEN NOT a.pull AND f.home_generation=a.generation
                              THEN f.missing_through END
        FROM reader r JOIN fedis.local_follows f ON f.follower=r.account_id
        LEFT JOIN fedis.home_authors a ON a.author=f.followed
        WHERE f.active
    ), candidates AS (
        SELECT h.post_id AS id FROM reader r JOIN fedis.home_entries h USING(account_id)
        WHERE h.post_id>lo AND (hi IS NULL OR h.post_id<hi)
        UNION
        SELECT recent.id FROM authors a CROSS JOIN LATERAL (
            SELECT p.id FROM fedis.posts p
            WHERE (a.through_id IS NULL OR a.through_id>lo)
              AND p.id<=coalesce(a.through_id,9223372036854775807)
              AND p.author_id=a.id AND p.deleted_at IS NULL
              AND p.id>lo AND (hi IS NULL OR p.id<hi)
            ORDER BY CASE WHEN newer THEN p.id END, p.id DESC LIMIT amount
        ) recent
    ), batch AS MATERIALIZED (
        SELECT id FROM candidates
        ORDER BY CASE WHEN newer THEN id END, id DESC LIMIT amount
    )
    SELECT b.id,s.author,s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
           s.followers_access,s.direct_access,s.payload
    FROM batch b LEFT JOIN fedis.status_batch(ARRAY(SELECT id FROM batch),digest) s
      ON s.post_id=b.id AND (s.author=s.viewer OR s.following)
    ORDER BY CASE WHEN newer THEN b.id END, b.id DESC;
END;
REVOKE ALL ON FUNCTION fedis.home_page(bytea,bigint,bigint,boolean,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.home_page(bytea,bigint,bigint,boolean,integer) TO fedis_runtime;
