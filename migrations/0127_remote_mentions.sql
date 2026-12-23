-- Only fully qualified handles, separated from mail addresses and URLs.
-- Text is not an access grant. Keep restricted posts on their original
-- recipient path. Limit discovery work per version.
ALTER TABLE fedis.outbound_creates ADD COLUMN unresolved text[] NOT NULL DEFAULT '{}';
CREATE FUNCTION fedis.text_handles(body text) RETURNS SETOF text
LANGUAGE sql STABLE STRICT SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT lower(m[1] COLLATE "C")
    FROM regexp_matches(body COLLATE "C",
        $re$(?:^|[[:space:]([{<"'“‘,;:!?])@([a-zA-Z0-9_.-]{1,64}@[a-zA-Z0-9-]+(?:[.][a-zA-Z0-9-]+)+)(?=[.!?…]*($|[[:space:])\]}>"'”’,;:!?]))$re$,'g')
        WITH ORDINALITY AS t(m,n)
    WHERE length(m[1])<=318 AND lower(split_part(m[1] COLLATE "C",'@',2))<>(SELECT domain FROM fedis.instance)
    GROUP BY 1 ORDER BY min(n) LIMIT 16;
END;
REVOKE ALL ON FUNCTION fedis.text_handles(text) FROM PUBLIC;

-- Render all current mentions. A silent reply route still has no tag.
CREATE FUNCTION fedis.remote_mentions(target bigint, viewer bigint)
RETURNS TABLE(account_id bigint, actor_uri text, handle text, username text)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT r.account_id,i.actor_uri,r.handle,a.username
    FROM fedis.post_recipients x JOIN fedis.posts p ON p.id=x.post_id
    JOIN fedis.accounts owner ON owner.id=p.author_id AND owner.kind='local'
    JOIN fedis.remote_actors r USING(account_id)
    JOIN fedis.effective_accounts a ON a.id=r.account_id AND NOT a.suspended
    JOIN fedis.account_ids i ON i.id=a.id
    WHERE x.post_id=target AND x.mentioned AND r.handle IS NOT NULL
      AND p.audience IN ('public','unlisted') AND p.deleted_at IS NULL
      AND NOT EXISTS (SELECT FROM fedis.local_blocks WHERE (blocker,blocked) IN
          ((p.author_id,a.id),(a.id,p.author_id),(viewer,a.id),(a.id,viewer)));
END;
REVOKE ALL ON FUNCTION fedis.remote_mentions(bigint,bigint) FROM PUBLIC;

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
        'tag',m.tags,
        'cc',CASE p.audience
            WHEN 'public' THEN ARRAY[actor || '/followers']
            WHEN 'unlisted' THEN ARRAY['https://www.w3.org/ns/activitystreams#Public']
            ELSE ARRAY[]::text[] END || coalesce(m.uris,'{}')))
        || coalesce(fedis.question(p.id),'{}'::jsonb)
    FROM (SELECT p.reply_to_uri AS uri) link
    LEFT JOIN fedis.posts parent ON parent.object_uri=link.uri AND parent.deleted_at IS NULL
        AND parent.audience IN ('public','unlisted')
    CROSS JOIN LATERAL (
        SELECT array_agg(actor_uri ORDER BY account_id) AS uris,
            jsonb_agg(jsonb_build_object('type','Mention','href',actor_uri,'name','@'||handle)
                ORDER BY account_id) AS tags
        FROM fedis.remote_mentions(p.id,NULL)
    ) m;
END;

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
                    SELECT jsonb_agg(jsonb_build_object('id',m.account_id::text,'username',m.username,
                        'acct',m.handle,'url',m.actor_uri) ORDER BY m.account_id)
                    FROM fedis.remote_mentions(i.post_id,i.viewer) m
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

-- Freeze addressing before expansion. Retain prior recipients silently
-- on edits so that they can update their existing copies.
CREATE FUNCTION fedis.address_handles(event_id bigint) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    post fedis.posts;
    note jsonb;
BEGIN
    SELECT p.* INTO post FROM fedis.outbound_creates c JOIN fedis.post_events e ON e.id=c.event
    JOIN fedis.posts p ON p.id=e.post_id AND p.version=e.version
    JOIN fedis.accounts a ON a.id=p.author_id AND a.kind='local' AND NOT a.suspended
    WHERE c.event=event_id AND c.payload->>'type' IN ('Create','Update')
      AND p.audience IN ('public','unlisted') AND p.deleted_at IS NULL AND p.boost_of_id IS NULL;
    IF NOT FOUND THEN RETURN; END IF;
    UPDATE fedis.post_recipients x SET mentioned=false
        FROM fedis.remote_actors r WHERE x.post_id=post.id AND r.account_id=x.account_id AND x.mentioned;
    INSERT INTO fedis.post_recipients(post_id,account_id,mentioned)
    SELECT post.id,r.account_id,true FROM fedis.text_handles(post.source_text) h
    JOIN fedis.remote_actors r ON r.handle=h JOIN fedis.effective_accounts a ON a.id=r.account_id
    WHERE NOT a.suspended AND NOT EXISTS (SELECT FROM fedis.local_blocks
        WHERE (blocker,blocked) IN ((post.author_id,a.id),(a.id,post.author_id)))
      AND NOT EXISTS (SELECT FROM fedis.posts parent WHERE parent.object_uri=post.reply_to_uri
          AND parent.author_id=a.id AND (parent.deleted_at IS NOT NULL OR parent.audience NOT IN ('public','unlisted')))
    ON CONFLICT(post_id,account_id) DO UPDATE SET mentioned=true;
    SELECT fedis.local_note(post,i.actor_uri) INTO note FROM fedis.account_ids i WHERE i.id=post.author_id;
    UPDATE fedis.outbound_creates SET
        explicit_ids=ARRAY(SELECT x.account_id FROM fedis.post_recipients x
            JOIN fedis.remote_actors r USING(account_id) WHERE x.post_id=post.id ORDER BY x.account_id),
        payload=jsonb_set(jsonb_set(payload,'{object}',note),'{cc}',note->'cc')
    WHERE event=event_id;
    IF EXISTS (SELECT FROM fedis.outbound_creates WHERE event=event_id AND
        (cardinality(explicit_ids)>0 OR cardinality(unresolved)>0)) THEN
        UPDATE fedis.outbound_creates SET complete=false WHERE event=event_id;
        PERFORM fedis.enqueue('expand',event_id);
    END IF;
END
$$;
REVOKE ALL ON FUNCTION fedis.address_handles(bigint) FROM PUBLIC;

CREATE FUNCTION fedis.capture_text_mentions() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    UPDATE fedis.outbound_creates c SET unresolved=ARRAY(
        SELECT h FROM fedis.text_handles(p.source_text) h
        WHERE NOT EXISTS (SELECT FROM fedis.remote_actors r WHERE r.handle=h))
    FROM fedis.posts p WHERE c.event=NEW.id AND p.id=NEW.post_id AND c.payload IS NOT NULL
      AND c.audience IN ('public','unlisted') AND p.boost_of_id IS NULL
      AND (strpos(p.source_text,'@')>0 OR NEW.version>1);
    IF FOUND THEN PERFORM fedis.address_handles(NEW.id); END IF;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.capture_text_mentions() FROM PUBLIC;
CREATE TRIGGER capture_text_mentions AFTER INSERT ON fedis.post_events
FOR EACH ROW EXECUTE FUNCTION fedis.capture_text_mentions();

CREATE FUNCTION fedis.next_mention(job bigint, token bigint) RETURNS text
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT c.unresolved[1] FROM fedis.jobs j JOIN fedis.outbound_creates c ON c.event=j.work_id
    WHERE j.id=job AND j.generation=token AND j.lease_until>statement_timestamp() AND j.kind='expand'
      AND c.payload IS NOT NULL AND c.audience IN ('public','unlisted');
END;
CREATE FUNCTION fedis.finish_mention(job bigint, token bigint, address text) RETURNS void
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    event_id bigint;
BEGIN
    IF NOT fedis.lock_job(job,token) OR fedis.next_mention(job,token) IS DISTINCT FROM address
    THEN RAISE insufficient_privilege; END IF;
    UPDATE fedis.outbound_creates c SET unresolved=array_remove(unresolved,address)
    FROM fedis.jobs j WHERE j.id=job AND j.work_id=c.event RETURNING c.event INTO STRICT event_id;
    PERFORM fedis.address_handles(event_id);
END
$$;
REVOKE ALL ON FUNCTION fedis.next_mention(bigint,bigint),fedis.finish_mention(bigint,bigint,text) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.next_mention(bigint,bigint),fedis.finish_mention(bigint,bigint,text) TO fedis_runtime;

-- Discard unprocessed text fragments along with an obsolete payload.
CREATE FUNCTION fedis.clear_handles() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    NEW.unresolved := '{}';
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION fedis.clear_handles() FROM PUBLIC;
CREATE TRIGGER clear_handles BEFORE UPDATE OF payload ON fedis.outbound_creates
FOR EACH ROW WHEN (NEW.payload IS NULL) EXECUTE FUNCTION fedis.clear_handles();
