CREATE FUNCTION fedis.media_input(job bigint, token bigint)
RETURNS TABLE(version bigint, input_key text, bytes bigint, thumbnail text)
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT m.version,f.object_key,f.byte_count,t.object_key
    FROM fedis.jobs j JOIN fedis.media m ON m.id=j.work_id
    JOIN fedis.media_files f ON f.media_id=m.id AND f.version=m.version AND f.rendition='input'
    LEFT JOIN fedis.media_files t ON t.media_id=m.id AND t.version=m.version AND t.rendition='thumbnail_input'
    WHERE j.kind='media' AND j.id=job AND j.generation=token AND j.lease_until>clock_timestamp()
      AND m.state='processing' AND m.uploader IS NOT NULL;
END;

-- Called within Lease::finish. A changed input needs a new attempt on this same job.
CREATE FUNCTION fedis.publish_image(job bigint, token bigint, expected bigint, source text,
    full_key text, full_bytes bigint, w integer, h integer,
    preview_key text, preview_bytes bigint, pw integer, ph integer)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE draft fedis.media; fits boolean;
BEGIN
    IF NOT fedis.lock_job(job,token) THEN RAISE insufficient_privilege; END IF;
    SELECT m.* INTO draft FROM fedis.jobs j JOIN fedis.media m ON m.id=j.work_id
        WHERE j.id=job AND j.kind='media' FOR UPDATE OF m;
    IF NOT FOUND OR draft.state<>'processing' OR draft.uploader IS NULL THEN RETURN 'obsolete'; END IF;
    IF draft.version IS DISTINCT FROM expected OR NOT EXISTS (
        SELECT FROM fedis.media_files WHERE media_id=draft.id AND version=expected
        AND rendition='input' AND object_key=source
    ) THEN RETURN 'changed'; END IF;

    -- Serialize growth against other publications and reservations.
    PERFORM pg_advisory_xact_lock(67001,1);
    DELETE FROM fedis.media_files WHERE media_id=draft.id AND version=expected
        AND rendition IN ('input','thumbnail_input');
    IF full_key IS NOT NULL THEN
        SELECT sum(bytes)<=1073741824 AND sum(bytes) FILTER (WHERE account_id=draft.account_id)<=67108864
        INTO fits FROM (
            SELECT draft.account_id, full_bytes+preview_bytes AS bytes
            UNION ALL SELECT account_id,8388608 FROM fedis.media_reservations WHERE expires_at>clock_timestamp()
            UNION ALL SELECT m.account_id,f.byte_count FROM fedis.media_files f JOIN fedis.media m ON m.id=f.media_id
        ) usage;
    END IF;
    IF fits IS TRUE THEN
        INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type,width,height)
        VALUES(full_key,draft.id,expected,'full',full_bytes,'image/png',w,h),
              (preview_key,draft.id,expected,'preview',preview_bytes,'image/png',pw,ph);
        UPDATE fedis.media SET state='ready',kind='image' WHERE id=draft.id;
        RETURN 'ready';
    END IF;
    UPDATE fedis.media SET state='failed' WHERE id=draft.id;
    RETURN 'failed';
END
$$;

CREATE FUNCTION fedis.poll_media(digest bytea, draft bigint)
RETURNS TABLE(state text, version bigint, description text, x float8, y float8,
    width integer,height integer,small_width integer,small_height integer)
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s'
BEGIN ATOMIC
    SELECT m.state,m.version,m.description,m.focus_x,m.focus_y,f.width,f.height,p.width,p.height
    FROM fedis.media_actor(digest) a JOIN fedis.media m ON m.account_id=a.actor AND m.uploader=a.member
    LEFT JOIN fedis.media_files f ON f.media_id=m.id AND f.version=m.version AND f.rendition='full'
    LEFT JOIN fedis.media_files p ON p.media_id=m.id AND p.version=m.version AND p.rendition='preview'
    WHERE m.id=draft AND m.state<>'retired';
END;
REVOKE ALL ON FUNCTION fedis.media_input(bigint,bigint),fedis.poll_media(bytea,bigint),
    fedis.publish_image(bigint,bigint,bigint,text,text,bigint,integer,integer,text,bigint,integer,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.media_input(bigint,bigint),fedis.poll_media(bytea,bigint),
    fedis.publish_image(bigint,bigint,bigint,text,text,bigint,integer,integer,text,bigint,integer,integer) TO fedis_runtime;
