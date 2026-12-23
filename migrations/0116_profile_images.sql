-- A current profile image is account-owned, never an attachable draft.
ALTER TABLE fedis.media ADD COLUMN profile_slot text CHECK (profile_slot IN ('avatar','header')),
    ADD CHECK (profile_slot IS NULL OR (state='ready' AND kind='image' AND post_id IS NULL AND uploader IS NULL));
CREATE UNIQUE INDEX profile_slots ON fedis.media(account_id,profile_slot) WHERE profile_slot IS NOT NULL;

CREATE OR REPLACE FUNCTION fedis.retire_media() RETURNS SETOF text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    WITH expired AS (
        SELECT id FROM fedis.media
        WHERE profile_slot IS NULL AND post_id IS NULL AND state<>'retired'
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
            AND NOT EXISTS (SELECT FROM fedis.report_media h WHERE h.media_id=m.id
                AND h.file_version=f.version AND left(f.object_key,1)='d')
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

-- Resolve a private key only after checking the live grant or verified signer.
CREATE OR REPLACE FUNCTION fedis.media_read(target bigint, requested bigint, variant text,
    digest bytea, signer text)
RETURNS TABLE(object_key text, byte_count bigint, content_type text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    item fedis.media;
BEGIN
    SELECT * INTO item FROM fedis.media WHERE id=target AND state='ready';
    IF NOT FOUND OR variant NOT IN ('full','preview') THEN RETURN; END IF;
    IF item.profile_slot IS NOT NULL THEN
        IF requested<>item.version OR variant<>'full'
            OR fedis.profile_card(item.account_id,digest,'read:accounts') IS NULL
            OR fedis.restricted(item.account_id,'sensitive') THEN RETURN; END IF;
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
    END IF;
    RETURN QUERY SELECT f.object_key,f.byte_count,f.content_type FROM fedis.media_files f
        WHERE f.media_id=target AND f.version=requested AND f.rendition=variant;
EXCEPTION WHEN insufficient_privilege THEN RETURN;
END
$$;

CREATE FUNCTION fedis.profile_images(target bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT coalesce(jsonb_object_agg(name, 'https://'||i.domain||'/media/'||m.id||'/'||m.version||'/full'),'{}')
    FROM fedis.media m CROSS JOIN fedis.instance i
    CROSS JOIN LATERAL unnest(ARRAY[m.profile_slot,m.profile_slot||'_static']) name
    WHERE m.account_id=target AND m.profile_slot IS NOT NULL
      AND NOT fedis.restricted(target,'sensitive');
END;
REVOKE ALL ON FUNCTION fedis.profile_images(bigint) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.alert_account(sender bigint, abbreviated boolean)
RETURNS jsonb LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT jsonb_build_object('id',a.id::text,'acct',coalesce(r.handle,a.username),
        'locked',a.locked,'bot',a.bot,'avatar','','avatar_static','','avatar_description',NULL,
        'url',CASE WHEN a.kind='local' THEN 'https://'||(SELECT domain FROM fedis.instance)||'/@'||a.username ELSE i.actor_uri END)
        || CASE WHEN abbreviated THEN '{}'::jsonb ELSE jsonb_build_object(
            'username',a.username,'display_name',a.display_name,'uri',i.actor_uri) END
        || CASE WHEN abbreviated THEN fedis.profile_images(a.id)-'header'-'header_static' ELSE fedis.profile_images(a.id) END
    FROM fedis.accounts a JOIN fedis.account_ids i ON i.id=a.id
    LEFT JOIN fedis.remote_actors r ON r.account_id=a.id WHERE a.id=sender;
END;

CREATE OR REPLACE FUNCTION fedis.member_credentials(member bigint) RETURNS text
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT
        (jsonb_build_object('header', '', 'header_static', '') ||
         fedis.alert_account(a.id, false) || jsonb_build_object(
            'created_at', to_char(to_timestamp((a.id >> 16)/1000.0) AT TIME ZONE 'UTC',
                                  'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
            'note', replace(replace(replace(a.bio, '&', '&amp;'), '<', '&lt;'), '>', '&gt;'),
            'emojis', '[]'::jsonb, 'fields', fedis.account_fields(a.id,false),
            'discoverable', a.discoverable,
            'source', jsonb_build_object('note', a.bio, 'fields', fedis.account_fields(a.id,true),
                'indexable', a.indexable, 'sensitive', false,
                'privacy', coalesce(d.privacy, CASE WHEN a.locked THEN 'private' ELSE 'public' END),
                'language', d.language, 'quote_policy', d.quote_policy)
        ))::text
    FROM fedis.account_memberships m JOIN fedis.accounts a ON a.id=m.account_id
    LEFT JOIN fedis.posting_defaults d ON d.membership_id=m.id
    WHERE m.id=member;
END;
REVOKE ALL ON FUNCTION fedis.member_credentials(bigint) FROM PUBLIC;


-- Keep remote fetch sources separate from published local URLs.
CREATE FUNCTION fedis.directory_details(targets bigint[])
RETURNS TABLE(subject bigint,actor text,handle text,details text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT * FROM fedis.profile_details(targets)
    UNION ALL
    SELECT a.id,i.actor_uri,a.username,fedis.profile_images(a.id)::text
    FROM fedis.effective_accounts a JOIN fedis.account_ids i ON i.id=a.id
    WHERE a.kind='local' AND NOT a.suspended AND cardinality(targets)<=80 AND a.id=ANY(targets);
END;
REVOKE ALL ON FUNCTION fedis.directory_details(bigint[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.directory_details(bigint[]) TO fedis_runtime;

-- Check both permissions before starting the decoder. reserve_media also
-- checks the upload scope and permission and accounts for in-flight work.
CREATE FUNCTION fedis.reserve_profile_images(digest bytea) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
BEGIN
    IF NOT EXISTS (
        SELECT FROM fedis.verify_token(digest) v
        JOIN fedis.user_tokens t ON t.token_digest=digest
        JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=v.account_id
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'edit_profile') p
        WHERE v.scopes && ARRAY['write','write:accounts']
            AND coalesce(p.allowed,p.role IN ('manager','owner'))
    ) THEN RAISE insufficient_privilege; END IF;
    RETURN fedis.reserve_media(digest);
END
$$;

-- update_profile locks the account and membership and revalidates the
-- bearer. Keep those locks through publication and the credential read.
CREATE FUNCTION fedis.update_profile_images(digest bytea, new_name text, new_note text,
    names text[], vals text[], new_discoverable boolean, new_indexable boolean,
    reservation text, images jsonb)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    who record;
    file record;
    fresh bigint;
BEGIN
    IF fedis.update_profile(digest,new_name,new_note,names,vals,NULL,new_discoverable,
        new_indexable,NULL,NULL,NULL) IS NULL THEN RETURN NULL; END IF;
    SELECT * INTO who FROM fedis.media_actor(digest);
    IF NOT EXISTS (
        SELECT FROM fedis.account_memberships m
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'edit_profile') p
        WHERE m.id=who.member AND coalesce(p.allowed,p.role IN ('manager','owner'))
    ) THEN RAISE insufficient_privilege; END IF;

    PERFORM pg_advisory_xact_lock(67001,1);
    DELETE FROM fedis.media_reservations WHERE ticket=reservation::uuid
        AND account_id=who.actor AND uploader=who.member AND expires_at>clock_timestamp();
    IF NOT FOUND THEN RAISE insufficient_privilege; END IF;

    FOR file IN SELECT * FROM jsonb_to_recordset(images)
        AS f(slot text, object_key text, bytes bigint, width integer, height integer)
    LOOP
        IF file.slot IS NULL OR file.bytes>17825792 THEN RAISE invalid_parameter_value; END IF;
        UPDATE fedis.media SET state='retired',profile_slot=NULL
            WHERE account_id=who.actor AND profile_slot=file.slot;
        INSERT INTO fedis.media(account_id,uploader,kind,state)
            VALUES(who.actor,who.member,'image','ready') RETURNING id INTO fresh;
        UPDATE fedis.media SET uploader=NULL,profile_slot=file.slot WHERE id=fresh;
        INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type,width,height)
            VALUES(file.object_key,fresh,1,'full',file.bytes,'image/png',file.width,file.height);
    END LOOP;
    -- The normalized pair can exceed the initial 8 MiB reservation.
    IF (SELECT sum(bytes)>1073741824 OR sum(bytes) FILTER (WHERE account_id=who.actor)>67108864
        FROM (SELECT account_id,8388608 AS bytes FROM fedis.media_reservations WHERE expires_at>clock_timestamp()
              UNION ALL SELECT m.account_id,f.byte_count FROM fedis.media_files f
              JOIN fedis.media m ON m.id=f.media_id) usage)
    THEN RAISE disk_full; END IF;
    RETURN fedis.member_credentials(who.member);
END
$$;
REVOKE ALL ON FUNCTION fedis.reserve_profile_images(bytea),
    fedis.update_profile_images(bytea,text,text,text[],text[],boolean,boolean,text,jsonb) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.reserve_profile_images(bytea),
    fedis.update_profile_images(bytea,text,text,text[],text[],boolean,boolean,text,jsonb) TO fedis_runtime;

-- Apply status defaults before the account so timelines, quotes and boosts
-- retain both published header URLs.
CREATE OR REPLACE FUNCTION fedis.status_batch(targets bigint[], digest bytea, required_scope text)
RETURNS TABLE(post_id bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean,
    payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH requested AS MATERIALIZED (
        SELECT id,boost_of_id FROM fedis.posts WHERE id=ANY(targets)
    ), roots AS MATERIALIZED (
        SELECT id FROM requested UNION SELECT boost_of_id FROM requested WHERE boost_of_id IS NOT NULL
    ), quotes AS MATERIALIZED (
        SELECT q.* FROM roots r JOIN fedis.post_quotes q ON q.post_id=r.id
    ), items AS MATERIALIZED (
        SELECT v.*, p.reply_to_uri,p.version FROM fedis.visible_posts(ARRAY(
            SELECT id FROM roots UNION ALL SELECT target_id FROM quotes WHERE state='accepted'
        ),digest,required_scope) v
        JOIN fedis.posts p ON p.id=v.post_id
    ), parents AS MATERIALIZED (
        SELECT p.id,p.object_uri FROM items i JOIN fedis.posts p ON p.object_uri=i.reply_to_uri
    ), decorated AS MATERIALIZED (
        SELECT i.post_id,i.author,i.audience_name,i.viewer,i.addressed,i.following,
            i.blocked,i.followers_access,i.direct_access,
            (i.payload::jsonb || jsonb_build_object(
                'account',jsonb_build_object(
                    'created_at',to_char(to_timestamp((i.author >> 16)/1000.0) AT TIME ZONE 'UTC',
                                         'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
                    'note','','header','','header_static','','emojis','[]'::jsonb,'fields','[]'::jsonb)
                    || fedis.alert_account(i.author,false),
                'mentions','[]'::jsonb,'emojis','[]'::jsonb,
                -- Bound repeated URLs even for a status full of short tags.
                'tags',coalesce((SELECT jsonb_agg(jsonb_build_object(
                    'name',t.tag,'url','https://' || (SELECT domain FROM fedis.instance) || '/tags/' || t.tag
                ) ORDER BY t.tag) FROM (
                    SELECT tag FROM fedis.post_tags WHERE post_id=i.post_id ORDER BY tag LIMIT 40
                ) t),'[]'::jsonb),
                'reblog',NULL,
                'media_attachments',fedis.attachment_view(i.post_id,i.version),
                'poll',fedis.poll_view(i.post_id,CASE WHEN i.viewer=(SELECT fedis.interaction_reader(digest))
                    THEN i.viewer END),
                'visibility',CASE WHEN i.audience_name IN ('followers','limited') THEN 'private'
                                  ELSE i.audience_name END,
                'reblogs_count',(SELECT count(*) FROM fedis.posts b
                    JOIN fedis.accounts a ON a.id=b.author_id AND NOT a.suspended
                    WHERE b.boost_of_id=i.post_id AND b.deleted_at IS NULL
                      AND NOT EXISTS (SELECT FROM fedis.local_blocks x WHERE (x.blocker,x.blocked)
                          IN ((i.viewer,a.id),(a.id,i.viewer)))),
                'in_reply_to_id',v.post_id::text,
                'in_reply_to_account_id',v.author::text,
                'favourites_count',(SELECT count(*) FROM fedis.interactions
                    WHERE post_id=i.post_id AND kind='favourite'))
             || CASE WHEN i.viewer=(SELECT fedis.interaction_reader(digest)) THEN
                jsonb_build_object(
                    'reblogged',EXISTS (SELECT FROM fedis.posts b WHERE b.author_id=i.viewer
                        AND b.boost_of_id=i.post_id AND b.deleted_at IS NULL),
                    'favourited',EXISTS (SELECT FROM fedis.interactions
                        WHERE (account_id,post_id,kind)=(i.viewer,i.post_id,'favourite')),
                    'bookmarked',EXISTS (SELECT FROM fedis.interactions
                        WHERE (account_id,post_id,kind)=(i.viewer,i.post_id,'bookmark')))
                ELSE '{}'::jsonb END) AS body
        FROM items i LEFT JOIN (
            SELECT DISTINCT p.object_uri,s.post_id,s.author FROM parents p
            JOIN fedis.visible_posts(ARRAY(SELECT id FROM parents),digest,required_scope) s ON s.post_id=p.id
        ) v ON v.object_uri=i.reply_to_uri
    ), embedded AS (
        -- Join only shallow targets. Even a boost of a chain has bounded depth.
        SELECT d.*, d.body || CASE WHEN q.post_id IS NULL THEN '{}'::jsonb
            ELSE jsonb_build_object('quote',jsonb_build_object(
                'state',CASE WHEN q.state='accepted' AND t.post_id IS NULL
                             THEN 'unauthorized' ELSE q.state END,
                'quoted_status',t.body)) END AS status
        FROM decorated d LEFT JOIN quotes q ON q.post_id=d.post_id
        LEFT JOIN decorated t ON t.post_id=q.target_id AND q.state='accepted'
    )
    SELECT w.post_id,w.author,w.audience_name,w.viewer,w.addressed,w.following,
        w.blocked,w.followers_access,w.direct_access,
        (w.status || jsonb_build_object('reblog',o.status))::text
    FROM requested r JOIN embedded w ON w.post_id=r.id
    LEFT JOIN embedded o ON o.post_id=r.boost_of_id
    WHERE r.boost_of_id IS NULL OR o.post_id IS NOT NULL;
END;
REVOKE ALL ON FUNCTION fedis.status_batch(bigint[],bytea,text) FROM PUBLIC;
