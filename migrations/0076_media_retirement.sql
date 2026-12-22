-- Only the maintenance owner can set pins. Serialize them with attachment,
-- retirement and the final handoff of keys to the filesystem worker.
ALTER TABLE fedis.media
    ADD COLUMN evidence_hold boolean NOT NULL DEFAULT false,
    ADD COLUMN backup_hold boolean NOT NULL DEFAULT false;
CREATE INDEX media_expiry ON fedis.media(created_at,id)
    WHERE post_id IS NULL AND state <> 'retired';
CREATE INDEX media_parent ON fedis.media(post_id);
CREATE INDEX media_history ON fedis.post_media(media_id,file_version);

-- A deleted post has no retained revisions. Like a retired draft, its
-- media rows themselves form the durable queue, even across a crash.
CREATE FUNCTION fedis.retire_post_media() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    DELETE FROM fedis.post_media WHERE post_id=NEW.id;
    UPDATE fedis.media SET state='retired' WHERE post_id=NEW.id;
    RETURN NEW;
END
$$;
CREATE TRIGGER retire_post_media AFTER UPDATE OF deleted_at ON fedis.posts
    FOR EACH ROW WHEN (NEW.deleted_at IS NOT NULL AND OLD.deleted_at IS NULL)
    EXECUTE FUNCTION fedis.retire_post_media();
DELETE FROM fedis.post_media a USING fedis.posts p WHERE p.id=a.post_id AND p.deleted_at IS NOT NULL;
UPDATE fedis.media m SET state='retired' FROM fedis.posts p WHERE p.id=m.post_id AND p.deleted_at IS NOT NULL;

-- Thumbnail replacement also detaches a durable key. Keep it associated
-- with its owner until both pins clear. Private raw inputs are transient.
CREATE TABLE fedis.detached_media (
    object_key text COLLATE "C" PRIMARY KEY,
    media_id bigint NOT NULL REFERENCES fedis.media,
    byte_count bigint NOT NULL
);
REVOKE ALL ON fedis.detached_media FROM PUBLIC, fedis_runtime, fedis_operator;
CREATE FUNCTION fedis.detach_media() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    INSERT INTO fedis.detached_media VALUES (OLD.object_key,OLD.media_id,OLD.byte_count);
    RETURN OLD;
END
$$;
CREATE TRIGGER detach_media AFTER DELETE ON fedis.media_files
    FOR EACH ROW WHEN (left(OLD.object_key,1)='d') EXECUTE FUNCTION fedis.detach_media();

CREATE FUNCTION fedis.retire_media() RETURNS SETOF text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    WITH expired AS (
        SELECT id FROM fedis.media
        WHERE post_id IS NULL AND state<>'retired'
            AND created_at<=statement_timestamp()-interval '24 hours'
            AND NOT EXISTS (SELECT FROM fedis.jobs WHERE kind='media' AND work_id=media.id)
        ORDER BY created_at,id LIMIT 32 FOR UPDATE SKIP LOCKED
    )
    UPDATE fedis.media SET state='retired' FROM expired WHERE media.id=expired.id;

    RETURN QUERY WITH unused AS (
        SELECT f.object_key FROM fedis.media_files f JOIN fedis.media m ON m.id=f.media_id
        WHERE (m.state='retired' OR f.version<>m.version)
            AND NOT m.evidence_hold AND NOT m.backup_hold
            AND NOT EXISTS (SELECT FROM fedis.jobs WHERE kind='media' AND work_id=m.id)
            AND NOT EXISTS (SELECT FROM fedis.post_media a
                WHERE a.media_id=m.id AND a.file_version=f.version)
        LIMIT 32 FOR UPDATE OF m,f SKIP LOCKED
    ), removed AS (
        DELETE FROM fedis.media_files f USING unused u WHERE f.object_key=u.object_key
        RETURNING f.object_key
    )
    SELECT object_key FROM removed WHERE left(object_key,1)='s';

    RETURN QUERY WITH available AS (
        SELECT d.object_key FROM fedis.detached_media d JOIN fedis.media m ON m.id=d.media_id
        WHERE NOT m.evidence_hold AND NOT m.backup_hold
            AND NOT EXISTS (SELECT FROM fedis.jobs WHERE kind='media' AND work_id=m.id)
            AND NOT EXISTS (SELECT FROM fedis.media_files f WHERE f.object_key=d.object_key)
        LIMIT 64 FOR UPDATE OF m,d SKIP LOCKED
    )
    DELETE FROM fedis.detached_media d USING available a
        WHERE d.object_key=a.object_key RETURNING d.object_key;
END
$$;

-- An uncommitted publication still has its reservation, lease or pending
-- cache row in this snapshot. Include expired claims until reclaimed.
CREATE FUNCTION fedis.media_orphans(keys text[]) RETURNS SETOF text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    IF cardinality(keys)>64 THEN RAISE invalid_parameter_value; END IF;
    DELETE FROM fedis.media_reservations WHERE ticket IN (
        SELECT ticket FROM fedis.media_reservations WHERE expires_at<=clock_timestamp()
        LIMIT 64 FOR UPDATE SKIP LOCKED);
    IF pg_try_advisory_xact_lock(1178944585,75) THEN
        DELETE FROM fedis.remote_cache WHERE ticket IN (
            SELECT ticket FROM fedis.remote_cache WHERE state='pending' AND expires<=clock_timestamp()
            LIMIT 64);
    END IF;
    RETURN QUERY SELECT k FROM unnest(keys) k
    WHERE CASE left(k,1)
        WHEN 'c' THEN NOT EXISTS (SELECT FROM fedis.remote_cache
            WHERE state='pending' OR full_key=k OR preview_key=k)
        ELSE NOT EXISTS (SELECT FROM fedis.media_reservations)
            AND NOT EXISTS (SELECT FROM fedis.jobs WHERE kind='media' AND lease_until IS NOT NULL)
            AND NOT EXISTS (SELECT FROM fedis.media_files WHERE object_key=k)
            AND NOT EXISTS (SELECT FROM fedis.detached_media WHERE object_key=k)
        END;
END
$$;
REVOKE ALL ON FUNCTION fedis.retire_post_media(), fedis.detach_media(), fedis.retire_media(),
    fedis.media_orphans(text[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.retire_media(), fedis.media_orphans(text[]) TO fedis_runtime;
