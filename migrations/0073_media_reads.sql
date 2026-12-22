-- Resolve a private key only after checking the live grant or verified signer.
CREATE FUNCTION fedis.media_read(target bigint, requested bigint, variant text,
    digest bytea, signer text)
RETURNS TABLE(object_key text, byte_count bigint, content_type text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    item fedis.media;
BEGIN
    SELECT * INTO item FROM fedis.media WHERE id=target AND state='ready';
    IF NOT FOUND OR variant NOT IN ('full','preview') THEN RETURN; END IF;
    IF item.post_id IS NULL THEN
        IF digest IS NULL OR requested<>item.version THEN RETURN; END IF;
        IF NOT EXISTS (SELECT FROM fedis.media_actor(digest) WHERE member=item.uploader)
            THEN RETURN; END IF;
    ELSE
        IF signer IS NULL THEN
            IF NOT EXISTS (SELECT FROM fedis.visible_posts(ARRAY[item.post_id],digest))
                THEN RETURN; END IF;
        ELSIF NOT EXISTS (SELECT FROM fedis.posts p WHERE p.id=item.post_id
                AND fedis.read_note(p.object_uri,signer) IS NOT NULL)
            THEN RETURN;
        END IF;
        IF NOT EXISTS (SELECT FROM fedis.post_media WHERE post_id=item.post_id
            AND media_id=target AND file_version=requested) THEN RETURN; END IF;
    END IF;
    RETURN QUERY SELECT f.object_key,f.byte_count,f.content_type FROM fedis.media_files f
        WHERE f.media_id=target AND f.version=requested AND f.rendition=variant;
EXCEPTION WHEN insufficient_privilege THEN RETURN;
END
$$;
REVOKE ALL ON FUNCTION fedis.media_read(bigint,bigint,text,bytea,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.media_read(bigint,bigint,text,bytea,text) TO fedis_runtime;
