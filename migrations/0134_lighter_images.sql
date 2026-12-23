-- The sandbox now returns JPEG or PNG. Store and announce what it returned.
-- Existing files, cache entries and their addresses stay as they are.
ALTER TABLE fedis.media_files ADD CONSTRAINT media_files_type CHECK (CASE rendition
    WHEN 'full' THEN content_type IN ('image/png','image/jpeg','image/gif','audio/wav','video/x-yuv4mpeg')
    WHEN 'preview' THEN content_type IN ('image/png','image/jpeg')
    ELSE true END);

-- A preview of 800 pixels raises the sandbox output ceiling to 19 MiB.
ALTER TABLE fedis.remote_cache
    DROP CONSTRAINT remote_cache_bytes_check,
    ADD CONSTRAINT remote_cache_bytes_check CHECK (bytes BETWEEN 0 AND 19922944),
    DROP CONSTRAINT remote_cache_full_type_check,
    ADD CONSTRAINT remote_cache_full_type_check
        CHECK (full_type IN ('image/png','image/jpeg','image/gif','audio/wav','video/x-yuv4mpeg')),
    ADD COLUMN preview_type text CHECK (preview_type IN ('image/png','image/jpeg'));
UPDATE fedis.remote_cache SET preview_type='image/png' WHERE preview_key IS NOT NULL;
ALTER TABLE fedis.remote_cache ADD CHECK ((preview_key IS NULL) = (preview_type IS NULL));

-- Everything else in these functions stays. An anchor that is missing or
-- not unique stops the migration.
DO $$
DECLARE
    edit record;
    definition text;
BEGIN
    FOR edit IN SELECT * FROM (VALUES
        (1,'publish_media(bigint,bigint,bigint,text,text,bigint,integer,integer,text,bigint,integer,integer,text,bigint,text)',
            'video_kind text DEFAULT NULL::text)',
            'video_kind text DEFAULT NULL::text, full_type text DEFAULT NULL::text, preview_type text DEFAULT NULL::text)',
            $a$CASE WHEN video_kind='video' THEN 'video/x-yuv4mpeg'
                    WHEN video_kind='gifv' THEN 'image/gif'
                    WHEN millis IS NULL THEN 'image/png' ELSE 'audio/wav' END$a$,'full_type',
            $a$preview_bytes,'image/png',$a$,'preview_bytes,preview_type,'),
        (2,'edit_media(bytea,bigint,boolean,text,float8,float8,text,text,bigint,integer,integer,bigint)',
            'expected bigint DEFAULT NULL::bigint)',
            'expected bigint DEFAULT NULL::bigint, thumb_type text DEFAULT NULL::text)',
            $a$ELSE 'image/png' END$a$,'ELSE thumb_type END',NULL,NULL),
        (3,'update_profile_images(bytea,text,text,text[],text[],boolean,boolean,text,jsonb)',
            'bytes bigint, width integer, height integer)','bytes bigint, width integer, height integer, type text)',
            $a$file.bytes,'image/png',$a$,'file.bytes,file.type,',NULL,NULL),
        (4,'cache_entry(bytea,text,text,boolean,bigint,boolean)',
            $a$THEN 'image/png' ELSE item.full_type$a$,'THEN item.preview_type ELSE item.full_type',
            NULL,NULL,NULL,NULL),
        (5,'remote_file(bigint,bigint,integer,boolean,bytea,boolean)',
            'THEN 1048576 ELSE 17825792 END','THEN 3145728 ELSE 19922944 END',NULL,NULL,NULL,NULL),
        (6,'picture_file(text,text,boolean)','true,1048576,claim','true,3145728,claim',NULL,NULL,NULL,NULL)
    ) AS edits(n,target,old1,new1,old2,new2,old3,new3) ORDER BY n
    LOOP
        definition := pg_get_functiondef(('fedis.' || edit.target)::regprocedure);
        IF edit.n<3 THEN
            -- New parameters would leave the old signature behind.
            EXECUTE 'DROP FUNCTION fedis.' || edit.target;
        END IF;
        FOR i IN 1..3 LOOP
            DECLARE
                anchor text := (ARRAY[edit.old1,edit.old2,edit.old3])[i];
                body text := (ARRAY[edit.new1,edit.new2,edit.new3])[i];
            BEGIN
                CONTINUE WHEN anchor IS NULL;
                IF array_length(string_to_array(definition,anchor),1)<>2 THEN
                    RAISE EXCEPTION 'unexpected anchor % in %',i,edit.target;
                END IF;
                definition := replace(definition,anchor,body);
            END;
        END LOOP;
        EXECUTE definition;
    END LOOP;
END
$$;
REVOKE ALL ON FUNCTION
    fedis.publish_media(bigint,bigint,bigint,text,text,bigint,integer,integer,text,bigint,integer,integer,text,bigint,text,text,text),
    fedis.edit_media(bytea,bigint,boolean,text,float8,float8,text,text,bigint,integer,integer,bigint,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION
    fedis.publish_media(bigint,bigint,bigint,text,text,bigint,integer,integer,text,bigint,integer,integer,text,bigint,text,text,text),
    fedis.edit_media(bytea,bigint,boolean,text,float8,float8,text,text,bigint,integer,integer,bigint,text) TO fedis_runtime;

DROP FUNCTION fedis.finish_remote_file(bigint,bigint,integer,boolean,bytea,text,text,text,bigint,text,text,bigint);
DROP FUNCTION fedis.finish_picture(text,text,text,text,text,bigint);
DROP FUNCTION fedis.finish_entry(bytea,text,text,text,bigint,text,text,bigint);

-- A claimant that lost access gives up the lease. Otherwise readers who
-- may still see the file would wait until it expires.
CREATE FUNCTION fedis.finish_entry(sid bytea, lease text, outcome text, original text,
    original_size bigint, original_type text, preview text, preview_bytes bigint, small_type text)
RETURNS boolean LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    UPDATE fedis.remote_cache SET ticket=NULL,state=outcome,
        expires=clock_timestamp()+CASE WHEN outcome='ready' THEN interval '1 day'
            WHEN outcome='missing' THEN interval '30 seconds' ELSE interval '2 seconds' END,
        full_key=original,full_type=original_type,preview_key=preview,preview_type=small_type,
        bytes=original_size+preview_bytes,preview_size=preview_bytes
    WHERE ticket=lease::uuid AND expires>clock_timestamp() AND source=sid
        AND original_size+preview_bytes<=bytes;
    IF FOUND THEN RETURN true; END IF;
    DELETE FROM fedis.remote_cache WHERE ticket=lease::uuid;
    RETURN false;
END
$$;
REVOKE ALL ON FUNCTION fedis.finish_entry(bytea,text,text,text,bigint,text,text,bigint,text) FROM PUBLIC;

-- Maintain policy-before-cache lock order on both claim and completion.
CREATE FUNCTION fedis.finish_remote_file(target bigint, rev bigint, pos integer, small boolean,
    digest bytea, lease text, outcome text, original text, original_size bigint,
    original_type text, preview text, preview_bytes bigint, small_type text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
    PERFORM pg_advisory_xact_lock(1178944585,75);
    RETURN fedis.finish_entry((SELECT f.sid FROM fedis.remote_file(target,rev,pos,small,digest,false) f),
        lease,outcome,original,original_size,original_type,preview,preview_bytes,small_type);
END
$$;

CREATE FUNCTION fedis.finish_picture(author text, destination text, lease text, outcome text,
    preview text, preview_bytes bigint, small_type text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
    PERFORM pg_advisory_xact_lock(1178944585,75);
    RETURN fedis.finish_entry((SELECT f.sid FROM fedis.picture_file(author,destination,false) f),
        lease,outcome,NULL,0,NULL,preview,preview_bytes,small_type);
END
$$;
REVOKE ALL ON FUNCTION
    fedis.finish_remote_file(bigint,bigint,integer,boolean,bytea,text,text,text,bigint,text,text,bigint,text),
    fedis.finish_picture(text,text,text,text,text,bigint,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION
    fedis.finish_remote_file(bigint,bigint,integer,boolean,bytea,text,text,text,bigint,text,text,bigint,text),
    fedis.finish_picture(text,text,text,text,text,bigint,text) TO fedis_runtime;

-- As before, but with the stored type of both images.
CREATE OR REPLACE FUNCTION fedis.actor_profile(uri text) RETURNS text
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT jsonb_build_object(
        '@context',jsonb_build_array('https://www.w3.org/ns/activitystreams',
            'https://w3id.org/security/v1',
            '{"manuallyApprovesFollowers":"as:manuallyApprovesFollowers",
              "discoverable":"http://joinmastodon.org/ns#discoverable",
              "indexable":"http://joinmastodon.org/ns#indexable",
              "PropertyValue":"http://schema.org/PropertyValue","value":"http://schema.org/value"}'::jsonb),
        'name',a.display_name,'summary',replace(fedis.field_text(a.bio,false),E'\n','<br>'),
        'discoverable',a.discoverable,'indexable',a.indexable,'manuallyApprovesFollowers',a.locked,
        'attachment',coalesce((SELECT jsonb_agg(jsonb_build_object(
            'type','PropertyValue','name',f.name,'value',fedis.field_text(f.value,false)) ORDER BY f.position)
            FROM fedis.profile_fields f WHERE f.account_id=a.id),'[]'::jsonb),
        'icon',CASE WHEN images ? 'avatar' THEN jsonb_build_object(
            'type','Image','mediaType',types->'avatar','url',images->'avatar') END,
        'image',CASE WHEN images ? 'header' THEN jsonb_build_object(
            'type','Image','mediaType',types->'header','url',images->'header') END)::text
    FROM fedis.accounts a JOIN fedis.account_ids i USING(id)
    CROSS JOIN LATERAL fedis.profile_images(a.id) images
    CROSS JOIN LATERAL (SELECT jsonb_object_agg(m.profile_slot,f.content_type) AS types
        FROM fedis.media m JOIN fedis.media_files f
            ON f.media_id=m.id AND f.version=m.version AND f.rendition='full'
        WHERE m.account_id=a.id AND m.profile_slot IS NOT NULL) stored
    WHERE a.kind='local' AND NOT a.suspended AND i.actor_uri=uri;
END;
