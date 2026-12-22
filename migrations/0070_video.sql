DROP FUNCTION fedis.publish_media(bigint,bigint,bigint,text,text,bigint,integer,integer,text,bigint,integer,integer,text,bigint);

-- Called within Lease::finish. A changed input needs a new attempt on this same job.
CREATE FUNCTION fedis.publish_media(job bigint, token bigint, expected bigint, source text,
    full_key text, full_bytes bigint, w integer, h integer,
    preview_key text, preview_bytes bigint, pw integer, ph integer, thumb text, millis bigint,
    video_kind text DEFAULT NULL)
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
    ) OR thumb IS DISTINCT FROM (
        SELECT object_key FROM fedis.media_files WHERE media_id=draft.id AND version=expected
        AND rendition='thumbnail_input'
    ) THEN RETURN 'changed'; END IF;

    -- Serialize growth against other publications and reservations.
    PERFORM pg_advisory_xact_lock(67001,1);
    DELETE FROM fedis.media_files WHERE media_id=draft.id AND version=expected
        AND rendition IN ('input','thumbnail_input');
    IF full_key IS NOT NULL THEN
        SELECT sum(bytes)<=1073741824 AND sum(bytes) FILTER (WHERE account_id=draft.account_id)<=67108864
        INTO fits FROM (
            SELECT draft.account_id, full_bytes+coalesce(preview_bytes,0) AS bytes
            UNION ALL SELECT account_id,8388608 FROM fedis.media_reservations WHERE expires_at>clock_timestamp()
            UNION ALL SELECT m.account_id,f.byte_count FROM fedis.media_files f JOIN fedis.media m ON m.id=f.media_id
        ) usage;
    END IF;
    IF fits IS TRUE THEN
        IF video_kind IS NOT NULL AND (video_kind NOT IN ('video','gifv') OR millis IS NULL OR w IS NULL) THEN
            RAISE EXCEPTION 'invalid video';
        END IF;
        IF preview_key IS NULL AND (millis IS NULL OR thumb IS NOT NULL OR video_kind IS NOT NULL) THEN
            RAISE EXCEPTION 'missing preview';
        END IF;
        INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type,width,height,duration_ms)
        VALUES(full_key,draft.id,expected,'full',full_bytes,
               CASE WHEN video_kind='video' THEN 'video/x-yuv4mpeg'
                    WHEN video_kind='gifv' THEN 'image/gif'
                    WHEN millis IS NULL THEN 'image/png' ELSE 'audio/wav' END,w,h,millis);
        IF preview_key IS NOT NULL THEN
            INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type,width,height)
            VALUES(preview_key,draft.id,expected,'preview',preview_bytes,'image/png',pw,ph);
        END IF;
        UPDATE fedis.media SET state='ready',kind=CASE WHEN video_kind IS NOT NULL THEN video_kind WHEN millis IS NULL THEN 'image' ELSE 'audio' END
        WHERE id=draft.id;
        RETURN 'ready';
    END IF;
    UPDATE fedis.media SET state='failed' WHERE id=draft.id;
    RETURN 'failed';
END
$$;

REVOKE ALL ON FUNCTION fedis.publish_media(bigint,bigint,bigint,text,text,bigint,integer,integer,text,bigint,integer,integer,text,bigint,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.publish_media(bigint,bigint,bigint,text,text,bigint,integer,integer,text,bigint,integer,integer,text,bigint,text) TO fedis_runtime;
