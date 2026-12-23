-- Say which files everyone may read. Only those can stay in a browser.
DROP FUNCTION fedis.media_read(bigint,bigint,text,bytea,text);
CREATE FUNCTION fedis.media_read(target bigint, requested bigint, variant text,
    digest bytea, signer text)
RETURNS TABLE(object_key text, byte_count bigint, content_type text, everyone boolean)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    item fedis.media;
    shared boolean := false;
BEGIN
    SELECT * INTO item FROM fedis.media WHERE id=target AND state='ready';
    IF NOT FOUND OR variant NOT IN ('full','preview') THEN RETURN; END IF;
    IF item.profile_slot IS NOT NULL THEN
        IF requested<>item.version OR variant<>'full'
            OR fedis.profile_card(item.account_id,digest,'read:accounts') IS NULL
            OR fedis.restricted(item.account_id,'sensitive') THEN RETURN; END IF;
        shared := true;
    ELSIF item.post_id IS NULL THEN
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
        shared := EXISTS (SELECT FROM fedis.posts
            WHERE id=item.post_id AND audience IN ('public','unlisted'));
    END IF;
    RETURN QUERY SELECT f.object_key,f.byte_count,f.content_type,shared FROM fedis.media_files f
        WHERE f.media_id=target AND f.version=requested AND f.rendition=variant;
EXCEPTION WHEN insufficient_privilege THEN RETURN;
END
$$;
REVOKE ALL ON FUNCTION fedis.media_read(bigint,bigint,text,bytea,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.media_read(bigint,bigint,text,bytea,text) TO fedis_runtime;

-- One bounded cache for remote attachments and pictures. The caller holds
-- the policy lock, and the cache lock for a claim, and has checked access.
-- A stored 'busy' is a failed fetch. 'full' only asks to wait for room.
CREATE FUNCTION fedis.cache_entry(sid bytea, author text, destination text, small boolean,
    reserve bigint, claim boolean)
RETURNS TABLE(result text, lease text, discarded text[], object_key text, byte_count bigint, mime text)
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    item fedis.remote_cache;
    victim fedis.remote_cache;
    used bigint;
    entries int;
    pending bigint;
    budget CONSTANT bigint := 134217728;
BEGIN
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
        IF pending+reserve>budget THEN
            result := 'full';
            RETURN NEXT;
            RETURN;
        END IF;
        FOR victim IN SELECT * FROM fedis.remote_cache
            WHERE state<>'pending' OR expires<=clock_timestamp() ORDER BY expires
        LOOP
            EXIT WHEN victim.expires>clock_timestamp() AND used+reserve<=budget AND entries<1024;
            DELETE FROM fedis.remote_cache WHERE source=victim.source;
            used := used-victim.bytes;
            entries := entries-1;
            discarded := discarded || array_remove(ARRAY[victim.full_key,victim.preview_key],NULL);
        END LOOP;
        IF used+reserve>budget OR entries>=1024 THEN
            result := 'full';
        ELSE
            INSERT INTO fedis.remote_cache(source,ticket,state,expires,bytes,actor_host,file_host)
                VALUES(sid,gen_random_uuid(),'pending',clock_timestamp()+interval '45 seconds',reserve,
                    fedis.origin_host(author),fedis.origin_host(destination))
                RETURNING ticket::text INTO lease;
            result := 'fetch';
        END IF;
    END IF;
    RETURN NEXT;
END
$$;
REVOKE ALL ON FUNCTION fedis.cache_entry(bytea,text,text,boolean,bigint,boolean) FROM PUBLIC;

-- An icon needs room for one 400 pixel preview, anything else for the
-- 17 MiB sandbox output ceiling.
CREATE OR REPLACE FUNCTION fedis.remote_file(target bigint, rev bigint, pos integer, small boolean,
    digest bytea, claim boolean)
RETURNS TABLE(author text, destination text, reader text, icon boolean, sid bytea,
    result text, lease text, discarded text[], object_key text, byte_count bigint, mime text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    IF pos NOT BETWEEN 1 AND 4 THEN RETURN; END IF;
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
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
    IF NOT FOUND OR NOT fedis.permit_origins(author,destination,'media') THEN RETURN; END IF;
    sid := sha256(convert_to(jsonb_build_array(target,rev,pos,author,destination,reader,icon)::text,'UTF8'));
    SELECT e.* INTO result,lease,discarded,object_key,byte_count,mime
    FROM fedis.cache_entry(sid,author,destination,small,
        CASE WHEN icon THEN 1048576 ELSE 17825792 END,claim) e;
    RETURN NEXT;
END
$$;

-- Avatars, headers and link pictures. The server checks who may see the
-- account or post. Everyone fetches the same public address, so authors
-- with the same picture share an entry.
CREATE FUNCTION fedis.picture_file(author text, destination text, claim boolean)
RETURNS TABLE(sid bytea, result text, lease text, discarded text[],
    object_key text, byte_count bigint, mime text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
    IF claim THEN PERFORM pg_advisory_xact_lock(1178944585,75); END IF;
    IF NOT coalesce(fedis.permit_origins(author,destination,'media'),false) THEN RETURN; END IF;
    sid := sha256(convert_to(jsonb_build_array('picture',destination)::text,'UTF8'));
    SELECT e.* INTO result,lease,discarded,object_key,byte_count,mime
    FROM fedis.cache_entry(sid,author,destination,true,1048576,claim) e;
    RETURN NEXT;
END
$$;
REVOKE ALL ON FUNCTION fedis.picture_file(text,text,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.picture_file(text,text,boolean) TO fedis_runtime;

-- A claimant that lost access gives up the lease. Otherwise readers who
-- may still see the file would wait until it expires.
CREATE FUNCTION fedis.finish_entry(sid bytea, lease text, outcome text, original text,
    original_size bigint, content_type text, preview text, preview_bytes bigint)
RETURNS boolean LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    UPDATE fedis.remote_cache SET ticket=NULL,state=outcome,
        expires=clock_timestamp()+CASE WHEN outcome='ready' THEN interval '1 day'
            WHEN outcome='missing' THEN interval '30 seconds' ELSE interval '2 seconds' END,
        full_key=original,full_type=content_type,preview_key=preview,
        bytes=original_size+preview_bytes,preview_size=preview_bytes
    WHERE ticket=lease::uuid AND expires>clock_timestamp() AND source=sid
        AND original_size+preview_bytes<=bytes;
    IF FOUND THEN RETURN true; END IF;
    DELETE FROM fedis.remote_cache WHERE ticket=lease::uuid;
    RETURN false;
END
$$;
REVOKE ALL ON FUNCTION fedis.finish_entry(bytea,text,text,text,bigint,text,text,bigint) FROM PUBLIC;

-- Maintain policy-before-cache lock order on both claim and completion.
CREATE OR REPLACE FUNCTION fedis.finish_remote_file(target bigint, rev bigint, pos integer, small boolean,
    digest bytea, lease text, outcome text, original text, original_size bigint,
    content_type text, preview text, preview_bytes bigint)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
    PERFORM pg_advisory_xact_lock(1178944585,75);
    RETURN fedis.finish_entry((SELECT f.sid FROM fedis.remote_file(target,rev,pos,small,digest,false) f),
        lease,outcome,original,original_size,content_type,preview,preview_bytes);
END
$$;

CREATE FUNCTION fedis.finish_picture(author text, destination text, lease text, outcome text,
    preview text, preview_bytes bigint)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
    PERFORM pg_advisory_xact_lock(1178944585,75);
    RETURN fedis.finish_entry((SELECT f.sid FROM fedis.picture_file(author,destination,false) f),
        lease,outcome,NULL,0,NULL,preview,preview_bytes);
END
$$;
REVOKE ALL ON FUNCTION fedis.finish_picture(text,text,text,text,text,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.finish_picture(text,text,text,text,text,bigint) TO fedis_runtime;
