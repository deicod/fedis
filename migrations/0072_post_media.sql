-- Keep immutable snapshots, including for files removed in a later edit.
CREATE TABLE fedis.post_media (
    post_id bigint REFERENCES fedis.posts,
    revision bigint NOT NULL,
    position smallint CHECK (position BETWEEN 1 AND 4),
    media_id bigint NOT NULL REFERENCES fedis.media,
    file_version bigint NOT NULL,
    description text CHECK (length(description)<=1500),
    x float8 CHECK (x BETWEEN -1 AND 1),
    y float8 CHECK (y BETWEEN -1 AND 1),
    CHECK ((x IS NULL)=(y IS NULL)),
    PRIMARY KEY (post_id,revision,position),
    UNIQUE (post_id,revision,media_id)
);
REVOKE ALL ON fedis.post_media FROM PUBLIC, fedis_runtime, fedis_operator;

-- Caller already authorized and inserted or locked the parent. NULL copies
-- the preceding revision. An explicit empty list removes all attachments.
CREATE FUNCTION fedis.attach_media(target bigint, digest bytea, attachments jsonb)
RETURNS void LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    rev bigint;
    actor bigint;
    member bigint;
    person bigint;
    ids bigint[];
    m fedis.media;
    item jsonb;
    previous fedis.post_media;
    pos integer;
BEGIN
    SELECT version,author_id INTO rev,actor FROM fedis.posts WHERE id=target;
    IF attachments IS NULL THEN
        INSERT INTO fedis.post_media
            SELECT target,rev,position,media_id,file_version,description,x,y
            FROM fedis.post_media WHERE post_id=target AND revision=rev-1;
        IF FOUND AND EXISTS (SELECT FROM fedis.polls WHERE post_id=target)
            THEN RAISE invalid_parameter_value; END IF;
        RETURN;
    END IF;
    IF jsonb_typeof(attachments)<>'array' OR jsonb_array_length(attachments)>4
        THEN RAISE invalid_parameter_value; END IF;
    IF attachments='[]' THEN RETURN; END IF;
    IF EXISTS (SELECT FROM fedis.polls WHERE post_id=target)
        THEN RAISE invalid_parameter_value; END IF;
    SELECT a.id,a.user_id INTO member,person FROM fedis.user_tokens t
        JOIN fedis.account_memberships a ON a.id=t.membership_id
        WHERE t.token_digest=digest AND a.account_id=actor;
    ids := ARRAY(SELECT (value->>'id')::bigint FROM jsonb_array_elements(attachments));
    IF (SELECT count(DISTINCT id) FROM unnest(ids) id)<>cardinality(ids)
        THEN RAISE invalid_parameter_value; END IF;
    FOR m IN SELECT * FROM fedis.media WHERE id=ANY(ids) AND account_id=actor
             ORDER BY id FOR UPDATE LOOP
        IF m.state<>'ready' OR (m.post_id IS NULL AND m.uploader IS DISTINCT FROM member)
           OR m.post_id<>target OR (cardinality(ids)>1 AND m.kind IN ('audio','video'))
            THEN RAISE invalid_parameter_value; END IF;
        pos := array_position(ids,m.id);
        item := attachments->(pos-1);
        SELECT * INTO previous FROM fedis.post_media
            WHERE post_id=target AND revision=rev-1 AND media_id=m.id;
        IF m.post_id IS NULL THEN
            IF NOT EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'upload_media')
                           WHERE coalesce(allowed,role IN ('editor','manager','owner')))
                THEN RAISE insufficient_privilege; END IF;
            UPDATE fedis.media SET post_id=target WHERE id=m.id;
        END IF;
        INSERT INTO fedis.post_media VALUES (target,rev,pos,m.id,m.version,
            coalesce(item->>'description',previous.description,m.description),
            coalesce((item->>'x')::float8,previous.x,m.focus_x),
            coalesce((item->>'y')::float8,previous.y,m.focus_y));
    END LOOP;
    IF (SELECT count(*) FROM fedis.post_media WHERE post_id=target AND revision=rev)<>cardinality(ids)
        THEN RAISE invalid_parameter_value; END IF;
END
$$;
REVOKE ALL ON FUNCTION fedis.attach_media(bigint,bytea,jsonb) FROM PUBLIC;

CREATE FUNCTION fedis.attachment_view(target bigint, rev bigint) RETURNS jsonb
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
REVOKE ALL ON FUNCTION fedis.attachment_view(bigint,bigint) FROM PUBLIC;

DROP FUNCTION fedis.publish(bytea,text,text,text,boolean,text,text,bigint[],bigint,bigint,text,jsonb);
CREATE OR REPLACE FUNCTION fedis.publish(digest bytea, retry text, source text, warning text,
    sensitive_flag boolean, lang text, visibility text, recipients bigint[], parent bigint DEFAULT NULL,
    quoted bigint DEFAULT NULL, policy text DEFAULT 'manual', spec jsonb DEFAULT NULL, attachments jsonb DEFAULT NULL)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    person bigint;
    member bigint;
    member_role text;
    target bigint;
    audience_name text;
    html text;
    event_id bigint;
    peer bigint;
BEGIN
    SELECT m.account_id, m.user_id, m.id, m.role INTO actor, person, member, member_role
    FROM fedis.user_tokens t
    JOIN fedis.oauth_applications a ON a.id = t.application_id
    JOIN fedis.account_memberships m ON m.id = t.membership_id
    JOIN fedis.users u ON u.id = m.user_id
    JOIN fedis.accounts p ON p.id = m.account_id
    WHERE t.token_digest = digest AND t.grant_generation = a.grant_generation
      AND u.state = 'active' AND NOT p.suspended AND t.scopes <@ a.scopes
      AND t.scopes && ARRAY['write','write:statuses']
    FOR SHARE;
    IF NOT FOUND THEN RAISE insufficient_privilege; END IF;

    -- Serialize only matching retries. Read committed refreshes the snapshot
    -- after waiting for the first publisher to commit.
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'publication requires read committed';
    END IF;
    IF retry IS NOT NULL THEN
        PERFORM pg_advisory_xact_lock(hashtextextended(actor::text || ':' || retry, 1));
        SELECT p.id, p.audience INTO target, audience_name
        FROM fedis.publish_keys k JOIN fedis.posts p ON p.id=k.post_id
        WHERE k.author=actor AND k.retry_key=retry AND k.expires_at > clock_timestamp()
        FOR SHARE OF p;
        IF FOUND AND NOT EXISTS (SELECT FROM fedis.posts WHERE id=target AND deleted_at IS NULL)
        THEN RAISE insufficient_privilege; END IF;
    END IF;

    -- Check the stored audience on retries, even when the new payload differs.
    audience_name := coalesce(audience_name, visibility);
    IF NOT (CASE audience_name
        WHEN 'public' THEN EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'publish_public')
                                   WHERE coalesce(allowed,true))
        WHEN 'unlisted' THEN EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'publish_unlisted')
                                     WHERE coalesce(allowed,true))
        WHEN 'followers' THEN member_role IN ('manager','owner') AND EXISTS (
            SELECT FROM fedis.permission_inputs(person,member,actor,'read_followers_only')
            WHERE coalesce(allowed,true))
        WHEN 'direct' THEN EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'send_direct')
                                  WHERE coalesce(allowed,role IN ('manager','owner')))
            AND EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'read_direct')
                        WHERE coalesce(allowed,role IN ('manager','owner')))
        ELSE false END) THEN
        RAISE insufficient_privilege;
    END IF;
    IF target IS NOT NULL THEN RETURN target; END IF;

    IF cardinality(recipients)>64 OR (visibility='direct' AND cardinality(recipients)=0)
       OR (visibility IN ('public','unlisted') AND cardinality(recipients)>0) THEN
        RAISE invalid_parameter_value;
    END IF;
    FOR peer IN SELECT unnest(recipients) ORDER BY 1 LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended(
            least(actor,peer)::text || ':' || greatest(actor,peer)::text, 0));
        IF peer = actor OR NOT EXISTS (
            SELECT FROM fedis.accounts WHERE id=peer AND kind='local' AND NOT suspended FOR SHARE
        ) OR EXISTS (SELECT FROM fedis.local_blocks
                     WHERE (blocker,blocked) IN ((actor,peer),(peer,actor))) THEN
            RAISE invalid_parameter_value;
        END IF;
    END LOOP;

    -- Never accept caller-rendered HTML through the runtime grant.
    html := replace(replace(replace(replace(replace(source,
        '&','&amp;'),'<','&lt;'),'>','&gt;'),'"','&quot;'),'''','&#39;');
    html := '<p>' || regexp_replace(html, E'\\r\\n?|\\n', '<br>', 'g') || '</p>';
    target := fedis.insert_text_post(actor, floor(extract(epoch FROM clock_timestamp())*1000)::bigint,
        source,html,warning,sensitive_flag,lang,visibility,recipients,
        array_fill(false, ARRAY[cardinality(recipients)]));
    IF target IS NULL THEN RAISE EXCEPTION 'status IDs exhausted'; END IF;
    IF parent IS NOT NULL THEN
        UPDATE fedis.posts SET reply_to_uri=(
            SELECT p.object_uri FROM fedis.posts p JOIN fedis.visible_posts(ARRAY[parent],digest) v
            ON v.post_id=p.id WHERE p.id=parent FOR SHARE OF p
        ) WHERE id=target;
        IF NOT EXISTS (SELECT FROM fedis.posts WHERE id=target AND reply_to_uri IS NOT NULL)
        THEN RAISE invalid_parameter_value; END IF;
    END IF;
    IF policy IS NULL OR policy NOT IN ('manual','public','nobody') THEN
        RAISE invalid_parameter_value;
    END IF;
    IF policy <> 'manual' THEN INSERT INTO fedis.quote_policies VALUES(target,policy); END IF;
    IF quoted IS NOT NULL THEN
        INSERT INTO fedis.post_quotes(post_id,target_uri,target_id,authorization_uri,state)
        SELECT target,p.object_uri,p.id,
            CASE WHEN q.quote_policy='public' THEN p.object_uri || '/quotes/' || target END,
            CASE WHEN q.quote_policy='public' THEN 'accepted' ELSE 'pending' END
        FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
        JOIN fedis.visible_posts(ARRAY[quoted],digest) v ON v.post_id=p.id
        LEFT JOIN fedis.quote_policies q ON q.post_id=p.id
        WHERE p.id=quoted AND (a.kind='local' OR
            (a.kind='remote' AND visibility='public' AND p.audience='public'
             AND q.quote_policy IS NULL AND EXISTS (
                 SELECT FROM fedis.remote_actors WHERE account_id=a.id)))
          AND p.boost_of_id IS NULL AND q.quote_policy IS DISTINCT FROM 'nobody'
          AND p.deleted_at IS NULL FOR SHARE OF p,a;
        IF NOT FOUND THEN RAISE invalid_parameter_value; END IF;
    END IF;
    PERFORM fedis.set_poll(target,spec);
    PERFORM fedis.attach_media(target,digest,attachments);
    event_id := fedis.record_post_event(target);
    PERFORM fedis.enqueue('home',event_id);
    PERFORM fedis.enqueue('notifications',event_id);
    IF retry IS NOT NULL THEN
        DELETE FROM fedis.publish_keys WHERE (author,retry_key) IN (
            SELECT author,retry_key FROM fedis.publish_keys WHERE expires_at <= statement_timestamp()
            ORDER BY expires_at LIMIT 16 FOR UPDATE SKIP LOCKED
        );
        INSERT INTO fedis.publish_keys VALUES (actor,retry,target,clock_timestamp()+interval '1 hour')
        ON CONFLICT (author,retry_key) DO UPDATE SET post_id=excluded.post_id,expires_at=excluded.expires_at;
    END IF;
    RETURN target;
END
$$;
REVOKE ALL ON FUNCTION fedis.publish(bytea,text,text,text,boolean,text,text,bigint[],bigint,bigint,text,jsonb,jsonb) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.publish(bytea,text,text,text,boolean,text,text,bigint[],bigint,bigint,text,jsonb,jsonb) TO fedis_runtime;

CREATE OR REPLACE FUNCTION fedis.status_batch(targets bigint[], digest bytea)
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
        ),digest) v
        JOIN fedis.posts p ON p.id=v.post_id
    ), parents AS MATERIALIZED (
        SELECT p.id,p.object_uri FROM items i JOIN fedis.posts p ON p.object_uri=i.reply_to_uri
    ), decorated AS MATERIALIZED (
        SELECT i.post_id,i.author,i.audience_name,i.viewer,i.addressed,i.following,
            i.blocked,i.followers_access,i.direct_access,
            (i.payload::jsonb || jsonb_build_object(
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
            JOIN fedis.visible_posts(ARRAY(SELECT id FROM parents),digest) s ON s.post_id=p.id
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

CREATE OR REPLACE FUNCTION fedis.status_history(target bigint, digest bytea)
RETURNS TABLE(author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean,
    payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT s.author,s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
        s.followers_access,s.direct_access,
        (SELECT json_agg(json_build_object(
            'created_at',started_at,'content',content_html,'spoiler_text',spoiler_text,
            'sensitive',sensitive,'language',language,'account',s.payload::json->'account',
            'media_attachments',fedis.attachment_view(target,version),
            'poll',poll,'quote',s.payload::json->'quote'
        ) ORDER BY version)::text
        FROM (
            SELECT version,started_at,content_html,spoiler_text,sensitive,language,poll
            FROM fedis.post_revisions WHERE post_id=target
            UNION ALL
            SELECT version,coalesce(edited_at,published_at),content_html,spoiler_text,sensitive,language,
                fedis.poll_view(target,NULL)
            FROM fedis.posts WHERE id=target
        ) versions)
    FROM fedis.status_lookup(target,digest) s;
END;

DROP FUNCTION fedis.edit_status(bigint,bytea,text,jsonb);
CREATE FUNCTION fedis.edit_status(target bigint, digest bytea, source text, spec jsonb DEFAULT NULL, attachments jsonb DEFAULT NULL)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    result text;
BEGIN
    IF EXISTS (SELECT FROM fedis.posts WHERE id=target AND boost_of_id IS NOT NULL)
    THEN RETURN NULL; END IF;
    result := fedis.edit_text_status(target,digest,source);
    IF result IS NULL THEN RETURN NULL; END IF;
    UPDATE fedis.post_revisions SET poll=fedis.poll_view(target,NULL)
    WHERE post_id=target AND version=(SELECT version-1 FROM fedis.posts WHERE id=target);
    PERFORM fedis.set_poll(target,spec);
    PERFORM fedis.attach_media(target,digest,attachments);
    -- edit_text_status captured the Update before the replacement was set.
    IF spec IS NOT NULL THEN
        UPDATE fedis.outbound_creates c SET payload=jsonb_set(c.payload,'{object}',
            fedis.local_note(p,i.actor_uri))
        FROM fedis.posts p JOIN fedis.account_ids i ON i.id=p.author_id
        JOIN fedis.post_events e ON e.post_id=p.id AND e.version=p.version
        WHERE p.id=target AND c.event=e.id AND c.payload IS NOT NULL;
    END IF;
    -- Only return reader-specific data to a token with current read access.
    IF attachments IS NOT NULL OR EXISTS (SELECT FROM fedis.post_media WHERE post_id=target)
        OR EXISTS (SELECT FROM fedis.polls WHERE post_id=target) THEN
        RETURN coalesce((SELECT payload FROM fedis.status_lookup(target,digest)),result);
    END IF;
    RETURN result;
END
$$;

REVOKE ALL ON FUNCTION fedis.edit_status(bigint,bytea,text,jsonb,jsonb) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.edit_status(bigint,bytea,text,jsonb,jsonb) TO fedis_runtime;
