-- M7-15 will set this under the same media row lock when attaching a draft.
ALTER TABLE fedis.media ADD COLUMN post_id bigint REFERENCES fedis.posts;

CREATE OR REPLACE FUNCTION fedis.poll_media(digest bytea, draft bigint)
RETURNS TABLE(state text, version bigint, description text, x float8, y float8,
    width integer,height integer,small_width integer,small_height integer,kind text,duration_ms bigint)
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s'
BEGIN ATOMIC
    SELECT m.state,m.version,m.description,m.focus_x,m.focus_y,f.width,f.height,p.width,p.height,m.kind,f.duration_ms
    FROM fedis.media_actor(digest) a JOIN fedis.media m ON m.account_id=a.actor AND m.uploader=a.member
    LEFT JOIN fedis.media_files f ON f.media_id=m.id AND f.version=m.version AND f.rendition='full'
    LEFT JOIN fedis.media_files p ON p.media_id=m.id AND p.version=m.version AND p.rendition='preview'
    WHERE m.id=draft AND m.state<>'retired' AND m.post_id IS NULL;
END;

CREATE FUNCTION fedis.edit_media(digest bytea, draft bigint, retire boolean,
    alt_text text DEFAULT NULL, x float8 DEFAULT NULL, y float8 DEFAULT NULL,
    reservation text DEFAULT NULL, thumb text DEFAULT NULL, bytes bigint DEFAULT NULL,
    w integer DEFAULT NULL, h integer DEFAULT NULL, expected bigint DEFAULT NULL)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE who record; m fedis.media; previous text;
BEGIN
    SELECT * INTO who FROM fedis.media_actor(digest);
    SELECT * INTO m FROM fedis.media WHERE id=draft AND account_id=who.actor
        AND uploader=who.member AND state<>'retired' FOR UPDATE;
    IF NOT FOUND THEN RAISE no_data_found; END IF;
    IF m.post_id IS NOT NULL THEN RAISE invalid_parameter_value; END IF;
    IF retire THEN
        UPDATE fedis.media SET state='retired' WHERE id=draft;
        RETURN NULL;
    END IF;
    IF m.state='failed' THEN RAISE invalid_parameter_value; END IF;
    IF reservation IS NOT NULL THEN
        DELETE FROM fedis.media_reservations WHERE ticket=reservation::uuid
            AND account_id=who.actor AND uploader=who.member AND expires_at>clock_timestamp();
        IF NOT FOUND THEN RAISE insufficient_privilege; END IF;
    END IF;
    IF thumb IS NOT NULL THEN
        IF reservation IS NULL OR bytes IS NULL OR bytes NOT BETWEEN 1 AND 8388608
            OR m.kind='image' THEN RAISE invalid_parameter_value; END IF;
        IF expected IS DISTINCT FROM m.version OR (w IS NULL)<>(m.state='processing')
            THEN RAISE EXCEPTION 'draft changed' USING ERRCODE='40001'; END IF;
        IF m.state='processing' AND NOT EXISTS (
            SELECT FROM fedis.media_files WHERE media_id=draft AND version=m.version
                AND rendition='input' AND byte_count<=8388608-bytes
        ) THEN RAISE invalid_parameter_value; END IF;
        DELETE FROM fedis.media_files WHERE media_id=draft AND version=m.version
            AND rendition IN ('thumbnail_input','preview') RETURNING object_key INTO previous;
        UPDATE fedis.media_files SET version=m.version+1 WHERE media_id=draft AND version=m.version;
        INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type,width,height)
        VALUES(thumb,draft,m.version+1,CASE WHEN w IS NULL THEN 'thumbnail_input' ELSE 'preview' END,
            bytes,CASE WHEN w IS NULL THEN 'application/octet-stream' ELSE 'image/png' END,w,h);
    END IF;
    UPDATE fedis.media SET description=coalesce(alt_text,description),
        focus_x=coalesce(x,focus_x),focus_y=coalesce(y,focus_y),
        version=version+(thumb IS NOT NULL)::integer WHERE id=draft;
    RETURN previous;
END
$$;
REVOKE ALL ON FUNCTION fedis.edit_media(bytea,bigint,boolean,text,float8,float8,text,text,bigint,integer,integer,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.edit_media(bytea,bigint,boolean,text,float8,float8,text,text,bigint,integer,integer,bigint) TO fedis_runtime;
