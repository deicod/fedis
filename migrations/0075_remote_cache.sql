CREATE FUNCTION fedis.local_attachments(target bigint, rev bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'id',m.id::text,'type',m.kind,'description',a.description,
        'url',base || '/full','preview_url',CASE WHEN p.width IS NOT NULL THEN base || '/preview' END,
        'remote_url',NULL,'preview_remote_url',NULL,'text_url',NULL,'blurhash',NULL,
        'meta',jsonb_strip_nulls(jsonb_build_object(
            'focus',CASE WHEN a.x IS NOT NULL THEN jsonb_build_object('x',a.x,'y',a.y) END,
            'original',jsonb_build_object('width',f.width,'height',f.height,'duration',f.duration_ms/1000.0),
            'small',CASE WHEN p.width IS NOT NULL THEN jsonb_build_object('width',p.width,'height',p.height) END))
    ) ORDER BY a.position),'[]'::jsonb)
    FROM fedis.post_media a JOIN fedis.media m ON m.id=a.media_id
    JOIN fedis.media_files f ON f.media_id=m.id AND f.version=a.file_version AND f.rendition='full'
    LEFT JOIN fedis.media_files p ON p.media_id=m.id AND p.version=a.file_version AND p.rendition='preview'
    CROSS JOIN LATERAL (SELECT 'https://' || domain || '/media/' || m.id || '/' || a.file_version AS base
        FROM fedis.instance WHERE singleton) url
    WHERE a.post_id=target AND a.revision=rev;
END;
REVOKE ALL ON FUNCTION fedis.local_attachments(bigint,bigint) FROM PUBLIC;

-- Keep remote identifiers disjoint from draft IDs. No peer URL goes into
-- client JSON, even for public Notes. Only the decoder can identify the type.
CREATE OR REPLACE FUNCTION fedis.attachment_view(target bigint, rev bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'id',attachment_id,'type','unknown','description',doc->>'name',
        'url',base || '/full','preview_url',base || '/preview',
        'remote_url',NULL,'preview_remote_url',NULL,'text_url',NULL,'blurhash',NULL,
        'meta',jsonb_strip_nulls(jsonb_build_object('focus',CASE WHEN doc ? 'focalPoint'
            THEN jsonb_build_object('x',doc->'focalPoint'->0,'y',doc->'focalPoint'->1) END))
    ) ORDER BY n),fedis.local_attachments(target,rev))
    FROM fedis.remote_documents d
    CROSS JOIN LATERAL jsonb_array_elements(d.documents) WITH ORDINALITY AS a(doc,n)
    CROSS JOIN LATERAL (SELECT 'r' || target || '-' || n AS attachment_id) ident
    CROSS JOIN LATERAL (SELECT 'https://' || domain || '/media/' || attachment_id || '/' || rev AS base
        FROM fedis.instance WHERE singleton) url
    WHERE d.post_id=target AND d.revision=rev;
END;
REVOKE ALL ON FUNCTION fedis.attachment_view(bigint,bigint) FROM PUBLIC;
-- A pending row is the fetch job. The requesting server does the work
-- under a single-use lease. No token, signing material or URL in this table.
CREATE TABLE fedis.remote_cache (
    source bytea PRIMARY KEY,
    ticket uuid UNIQUE,
    state text NOT NULL CHECK (state IN ('pending','ready','missing','busy')),
    expires timestamptz NOT NULL,
    bytes bigint NOT NULL CHECK (bytes BETWEEN 0 AND 17825792),
    full_key text COLLATE "C" CHECK (full_key ~ '^c[0-9a-f]{64}$'),
    full_type text CHECK (full_type IN ('image/png','image/gif','audio/wav','video/x-yuv4mpeg')),
    preview_key text COLLATE "C" CHECK (preview_key ~ '^c[0-9a-f]{64}$'),
    preview_size bigint NOT NULL DEFAULT 0 CHECK (preview_size BETWEEN 0 AND bytes),
    CHECK ((state='pending') = (ticket IS NOT NULL)),
    CHECK ((full_key IS NULL) = (full_type IS NULL)),
    CHECK ((preview_key IS NULL) = (preview_size=0)),
    CHECK (state <> 'ready' OR ((full_key IS NULL) = (bytes=preview_size) AND bytes>0))
);
REVOKE ALL ON fedis.remote_cache FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.remote_file(target bigint, rev bigint, pos integer, small boolean,
    digest bytea, claim boolean)
RETURNS TABLE(author text, destination text, reader text, icon boolean, sid bytea,
    result text, lease text, discarded text[], object_key text, byte_count bigint, mime text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    item fedis.remote_cache;
    victim fedis.remote_cache;
    used bigint;
    entries int;
    pending bigint;
    reserve CONSTANT bigint := 17825792; -- 17 MiB sandbox output ceiling
BEGIN
    IF pos NOT BETWEEN 1 AND 4 THEN RETURN; END IF;
    IF claim THEN
        -- Serialize reservations and eviction, never transfers or ordinary hits.
        PERFORM pg_advisory_xact_lock(1178944585,75);
    END IF;
    SELECT a.actor_uri, CASE WHEN use_icon THEN doc->>'icon' ELSE doc->>'url' END,
        CASE WHEN restricted THEN r.actor_uri END, use_icon
    INTO author,destination,reader,icon
    FROM fedis.visible_posts(ARRAY[target],digest) v
    JOIN fedis.remote_documents d ON d.post_id=v.post_id AND d.revision=rev
    JOIN fedis.account_ids a ON a.id=v.author
    LEFT JOIN fedis.account_ids r ON r.id=v.viewer
    CROSS JOIN LATERAL (SELECT d.documents->(pos-1) AS doc,
        v.audience_name NOT IN ('public','unlisted') AS restricted) facts
    CROSS JOIN LATERAL (SELECT small AND doc ? 'icon' AND doc->>'icon' <> doc->>'url'
        AND (NOT restricted OR split_part(a.actor_uri,'/',3)=split_part(doc->>'icon','/',3))
        AS use_icon) choice
    WHERE doc IS NOT NULL AND (NOT restricted OR r.actor_uri IS NOT NULL);
    IF NOT FOUND THEN RETURN; END IF;
    sid := sha256(convert_to(jsonb_build_array(target,rev,pos,author,destination,reader,icon)::text,'UTF8'));
    SELECT * INTO item FROM fedis.remote_cache WHERE source=sid AND expires>clock_timestamp();
    IF FOUND THEN
        result := item.state;
        object_key := CASE WHEN small THEN item.preview_key ELSE item.full_key END;
        byte_count := CASE WHEN small THEN item.preview_size ELSE item.bytes-item.preview_size END;
        mime := CASE WHEN small THEN 'image/png' ELSE item.full_type END;
    ELSIF NOT claim THEN
        result := 'miss';
    ELSE
        discarded := ARRAY[]::text[];
        SELECT coalesce(sum(bytes),0),count(*),
            coalesce(sum(bytes) FILTER (WHERE state='pending' AND expires>clock_timestamp()),0)
        INTO used,entries,pending FROM fedis.remote_cache;
        IF pending+reserve>134217728 THEN
            result := 'busy';
            RETURN NEXT;
            RETURN;
        END IF;
        FOR victim IN SELECT * FROM fedis.remote_cache
            WHERE state<>'pending' OR expires<=clock_timestamp() ORDER BY expires
        LOOP
            EXIT WHEN victim.expires>clock_timestamp() AND used+reserve<=134217728 AND entries<1024;
            DELETE FROM fedis.remote_cache WHERE source=victim.source;
            used := used-victim.bytes;
            entries := entries-1;
            discarded := discarded || array_remove(ARRAY[victim.full_key,victim.preview_key],NULL);
        END LOOP;
        IF used+reserve>134217728 OR entries>=1024 THEN
            result := 'busy';
        ELSE
            INSERT INTO fedis.remote_cache(source,ticket,state,expires,bytes)
                VALUES(sid,gen_random_uuid(),'pending',clock_timestamp()+interval '45 seconds',reserve)
                RETURNING ticket::text INTO lease;
            result := 'fetch';
        END IF;
    END IF;
    RETURN NEXT;
END
$$;
REVOKE ALL ON FUNCTION fedis.remote_file(bigint,bigint,integer,boolean,bytea,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.remote_file(bigint,bigint,integer,boolean,bytea,boolean) TO fedis_runtime;

CREATE FUNCTION fedis.finish_remote_file(target bigint, rev bigint, pos integer, small boolean,
    digest bytea, lease text, outcome text, original text, original_size bigint,
    content_type text, preview text, preview_bytes bigint)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    PERFORM pg_advisory_xact_lock(1178944585,75);
    UPDATE fedis.remote_cache SET ticket=NULL,state=outcome,
        expires=clock_timestamp()+CASE WHEN outcome='ready' THEN interval '1 day'
            WHEN outcome='missing' THEN interval '30 seconds' ELSE interval '2 seconds' END,
        full_key=original,full_type=content_type,preview_key=preview,
        bytes=original_size+preview_bytes,preview_size=preview_bytes
    WHERE ticket=lease::uuid AND expires>clock_timestamp()
      AND source=(SELECT sid FROM fedis.remote_file(target,rev,pos,small,digest,false));
    RETURN FOUND;
END
$$;
REVOKE ALL ON FUNCTION fedis.finish_remote_file(bigint,bigint,integer,boolean,bytea,text,text,text,bigint,text,text,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.finish_remote_file(bigint,bigint,integer,boolean,bytea,text,text,text,bigint,text,text,bigint) TO fedis_runtime;
