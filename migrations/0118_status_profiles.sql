-- Only visible status authors reach this function. Preserve local IDs,
-- handles and actor URIs. Never pass through a remote image URL.
CREATE FUNCTION fedis.status_profile(target bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT coalesce((
        SELECT CASE WHEN p.refreshed > now()-interval '1 day' THEN
            jsonb_strip_nulls(jsonb_build_object(
                'display_name',p.details->'display_name','note',p.details->'note',
                'created_at',p.details->'created_at','url',p.details->'url',
                'bot',p.details->'bot','locked',p.details->'locked',
                'followers_count',p.details->'followers_count',
                'following_count',p.details->'following_count',
                'statuses_count',p.details->'statuses_count'))
            ELSE '{}'::jsonb END
            -- A known picture can still be requested after expiry. The
            -- proxy requires a fresh, authorized source before downloading.
            || CASE WHEN fedis.restricted(target,'sensitive') THEN '{}'::jsonb
                ELSE coalesce((
                    SELECT jsonb_object_agg(name,'https://'||i.domain||'/api/v1/accounts/'||target||'/images/'||slot)
                    FROM unnest(ARRAY['avatar','header']) slot
                    CROSS JOIN LATERAL unnest(ARRAY[slot,slot||'_static']) name
                    WHERE jsonb_typeof(p.details->slot)='string'
                ),'{}'::jsonb) END
        FROM fedis.remote_profiles p
        JOIN fedis.remote_actors r ON r.account_id=p.subject AND r.handle=p.handle
        JOIN fedis.effective_accounts a ON a.id=p.subject AND NOT a.suspended
        CROSS JOIN fedis.instance i
        WHERE p.subject=target AND p.details IS NOT NULL
    ),'{}'::jsonb);
END;
REVOKE ALL ON FUNCTION fedis.status_profile(bigint) FROM PUBLIC;

CREATE INDEX accepted_quotes_by_target ON fedis.post_quotes(target_id) WHERE state='accepted';

-- Count only public, readable replies and accepted public quotes locally.
CREATE FUNCTION fedis.public_responses(target bigint, reader bigint, quotes boolean) RETURNS bigint
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT count(*) FROM (
        SELECT p.author_id FROM fedis.posts root JOIN fedis.posts p ON p.reply_to_uri=root.object_uri
        WHERE NOT quotes AND root.id=target AND p.audience='public' AND p.deleted_at IS NULL
        UNION ALL
        SELECT p.author_id FROM fedis.post_quotes q JOIN fedis.posts p ON p.id=q.post_id
        WHERE quotes AND q.target_id=target AND q.state='accepted'
            AND p.audience='public' AND p.deleted_at IS NULL
    ) c JOIN fedis.effective_accounts a ON a.id=c.author_id AND NOT a.suspended
    WHERE NOT EXISTS (SELECT FROM fedis.local_blocks
        WHERE (blocker,blocked) IN ((reader,c.author_id),(c.author_id,reader)));
END;
REVOKE ALL ON FUNCTION fedis.public_responses(bigint,bigint,boolean) FROM PUBLIC;

-- As in 0116, including boosted originals and shallow quotes.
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
                    || fedis.alert_account(i.author,false) || fedis.status_profile(i.author),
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
                'replies_count',fedis.public_responses(i.post_id,i.viewer,false),
                'quotes_count',fedis.public_responses(i.post_id,i.viewer,true),
                'reblogs_count',(SELECT count(*) FROM fedis.posts b
                    JOIN fedis.accounts a ON a.id=b.author_id AND NOT a.suspended
                    WHERE b.boost_of_id=i.post_id AND b.deleted_at IS NULL
                      AND NOT EXISTS (SELECT FROM fedis.local_blocks x WHERE (x.blocker,x.blocked)
                          IN ((i.viewer,a.id),(a.id,i.viewer)))),
                'in_reply_to_id',v.post_id::text,
                'in_reply_to_account_id',v.author::text,
                'favourites_count',(SELECT count(*) FROM fedis.interactions
                    WHERE post_id=i.post_id AND kind='favourite'))
             -- A present null card prohibits adding a cached link preview.
             || CASE WHEN fedis.restricted(i.author,'sensitive') THEN '{"card":null}'::jsonb ELSE '{}'::jsonb END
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

-- Like profile_create, but require an existing, readable public parent.
CREATE FUNCTION fedis.thread_create(target bigint, digest bytea, actor text, payload text)
RETURNS bigint LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='500ms' AS $$
DECLARE
    doc jsonb;
    note jsonb;
    work bigint;
    result bigint;
    everyone constant text := 'https://www.w3.org/ns/activitystreams#Public';
BEGIN
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
    IF octet_length(payload)>131072 OR NOT fedis.profile_visible(target,digest)
        OR NOT EXISTS (SELECT FROM fedis.remote_actors r JOIN fedis.account_ids i ON i.id=r.account_id
            WHERE i.id=target AND i.actor_uri=actor AND r.handle IS NOT NULL)
        THEN RETURN NULL; END IF;
    doc := payload::jsonb;
    note := doc->'object';
    PERFORM pg_advisory_xact_lock(hashtextextended(note->>'id',47));
    IF (doc->>'type'='Create' AND doc->>'actor'=actor AND note->>'type'='Note'
        AND note->>'attributedTo'=actor AND everyone=ANY(fedis.addresses(note->'to'))
        AND everyone=ANY(fedis.addresses(doc->'to'))) IS NOT TRUE
        OR doc ?| ARRAY['bto','bcc'] OR note ?| ARRAY['bto','bcc']
        OR jsonb_typeof(note->'inReplyTo') IS DISTINCT FROM 'string'
        OR NOT EXISTS (SELECT FROM fedis.posts parent
            JOIN fedis.visible_posts(ARRAY[parent.id],digest) v ON v.post_id=parent.id
            WHERE parent.object_uri=note->>'inReplyTo' AND parent.audience='public')
        OR EXISTS (SELECT FROM fedis.posts WHERE object_uri=note->>'id')
        OR EXISTS (SELECT FROM fedis.account_ids i JOIN fedis.accounts a USING(id)
            WHERE a.kind='local' AND i.actor_uri=ANY(fedis.addresses(note->'to') || fedis.addresses(note->'cc')))
        THEN RETURN NULL; END IF;
    INSERT INTO fedis.inbox(sender,key_id,target,body)
        SELECT actor,'thread','https://'||domain||'/inbox',convert_to(payload,'UTF8')
        FROM fedis.instance WHERE singleton RETURNING id INTO STRICT work;
    result := fedis.import_note(work);
    DELETE FROM fedis.inbox WHERE id=work;
    -- The object lock and existence check above ensure these are the
    -- insert triggers of this new historical Note, never another delivery.
    DELETE FROM fedis.jobs WHERE kind='remote_alert' AND work_id=result;
    DELETE FROM fedis.live_changes WHERE post_id=result AND event='create';
    RETURN result;
END
$$;

REVOKE ALL ON FUNCTION fedis.thread_create(bigint,bytea,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.thread_create(bigint,bytea,text,text) TO fedis_runtime;
