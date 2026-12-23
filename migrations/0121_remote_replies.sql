-- Only a verified parent determines the route. Text can make the recipient
-- visible, but cannot select another inbox or extend a protected audience.
CREATE FUNCTION fedis.address_reply(target bigint) RETURNS void
LANGUAGE sql SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    INSERT INTO fedis.post_recipients(post_id,account_id,mentioned)
    SELECT p.id,r.account_id,r.handle IS NOT NULL AND EXISTS (
        SELECT FROM regexp_split_to_table(p.source_text,'[[:space:],!?:;()]+') word
        WHERE lower(word COLLATE "C") IN ('@'||r.handle,'@'||r.handle||'.'))
    FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id AND a.kind='local'
    JOIN fedis.posts parent ON parent.object_uri=p.reply_to_uri
    JOIN fedis.remote_actors r ON r.account_id=parent.author_id
    JOIN fedis.effective_accounts b ON b.id=r.account_id AND NOT b.suspended
    WHERE p.id=target AND p.version=1 AND p.deleted_at IS NULL
      AND p.audience IN ('public','unlisted') AND parent.audience IN ('public','unlisted')
      AND parent.deleted_at IS NULL AND parent.boost_of_id IS NULL
      AND NOT EXISTS (SELECT FROM fedis.local_blocks
                      WHERE (blocker,blocked) IN ((a.id,b.id),(b.id,a.id)));
END;
REVOKE ALL ON FUNCTION fedis.address_reply(bigint) FROM PUBLIC;

-- Run before capture_create snapshots the recipient list and the wire Note.
-- An Update inherits that list. Never replay historical events on upgrade.
CREATE FUNCTION fedis.capture_reply() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    PERFORM fedis.address_reply(NEW.post_id);
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION fedis.capture_reply() FROM PUBLIC;
CREATE TRIGGER capture_reply BEFORE INSERT ON fedis.post_events
FOR EACH ROW WHEN (NEW.version=1) EXECUTE FUNCTION fedis.capture_reply();

CREATE OR REPLACE FUNCTION fedis.local_note(p fedis.posts, actor text) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp SET timezone = 'UTC'
BEGIN ATOMIC
    SELECT jsonb_strip_nulls(jsonb_build_object(
        '@context','https://www.w3.org/ns/activitystreams',
        'type','Note','id',p.object_uri,'url',p.url,'attributedTo',actor,
        -- Never send a protected parent's identifier to a wider audience.
        'inReplyTo',parent.object_uri,
        'attachment',fedis.local_documents(p),
        'published',p.published_at,'updated',p.edited_at,'content',p.content_html,
        'summary',p.spoiler_text,'sensitive',p.sensitive OR fedis.media_sensitive(p.author_id,p.id,p.version),
        'contentMap',CASE WHEN p.language IS NOT NULL THEN jsonb_build_object(p.language,p.content_html) END,
        'to',CASE p.audience
            WHEN 'public' THEN ARRAY['https://www.w3.org/ns/activitystreams#Public']
            WHEN 'unlisted' THEN ARRAY[actor || '/followers']
            WHEN 'followers' THEN ARRAY[actor || '/followers']
            ELSE ARRAY[]::text[] END,
        'tag',CASE WHEN m.actor_uri IS NOT NULL THEN jsonb_build_array(
            jsonb_build_object('type','Mention','href',m.actor_uri,'name','@'||m.handle)) END,
        'cc',CASE p.audience
            WHEN 'public' THEN ARRAY[actor || '/followers']
            WHEN 'unlisted' THEN ARRAY['https://www.w3.org/ns/activitystreams#Public']
            ELSE ARRAY[]::text[] END || array_remove(ARRAY[m.actor_uri],NULL)))
        || coalesce(fedis.question(p.id),'{}'::jsonb)
    FROM (SELECT p.reply_to_uri AS uri) link
    LEFT JOIN fedis.posts parent ON parent.object_uri=link.uri AND parent.deleted_at IS NULL
        AND parent.audience IN ('public','unlisted')
    LEFT JOIN (
        SELECT x.account_id,i.actor_uri,r.handle
        FROM fedis.post_recipients x JOIN fedis.account_ids i ON i.id=x.account_id
        JOIN fedis.remote_actors r ON r.account_id=i.id AND r.handle IS NOT NULL
        WHERE x.post_id=p.id AND x.mentioned AND p.audience IN ('public','unlisted')
    ) m ON m.account_id=parent.author_id;
END;

-- Keep 0118 visibility checks. Only expose a mention for a readable parent.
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
                'mentions',coalesce((
                    SELECT jsonb_build_array(jsonb_build_object(
                        'id',v.author::text,'username',a.username,'acct',r.handle,'url',account.actor_uri))
                    FROM fedis.post_recipients x JOIN fedis.remote_actors r USING(account_id)
                    JOIN fedis.accounts a ON a.id=r.account_id
                    JOIN fedis.account_ids account ON account.id=a.id
                    WHERE x.post_id=i.post_id AND x.account_id=v.author AND x.mentioned
                      AND r.handle IS NOT NULL
                ),'[]'::jsonb),'emojis','[]'::jsonb,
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
