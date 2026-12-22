-- Parameterize the private status serializer by scope. Keep existing APIs unchanged.
CREATE OR REPLACE FUNCTION fedis.visible_posts(targets bigint[], digest bytea, required_scope text)
RETURNS TABLE(post_id bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean,
    payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH reader AS (
        SELECT m.account_id AS actor,
            coalesce(f.allowed,f.role IN ('manager','owner')) AS followers_ok,
            coalesce(d.allowed,d.role IN ('manager','owner')) AS direct_ok
        FROM fedis.verify_token(digest) v
        JOIN fedis.user_tokens t ON t.token_digest=digest
        JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=v.account_id
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_followers_only') f
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_direct') d
        WHERE v.scopes && ARRAY['read',required_scope]
        UNION ALL
        SELECT NULL::bigint,false,false WHERE digest IS NULL
    ), facts AS (
        SELECT p.*, a.username, r.*,
            EXISTS (SELECT FROM fedis.post_recipients
                    WHERE post_id=p.id AND account_id=r.actor) AS recipient,
            EXISTS (SELECT FROM fedis.local_follows
                    WHERE follower=r.actor AND followed=p.author_id AND active) AS follows,
            EXISTS (SELECT FROM fedis.local_blocks b
                    WHERE (b.blocker,b.blocked) IN ((r.actor,p.author_id),(p.author_id,r.actor))) AS denied
        FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
        CROSS JOIN reader r
        WHERE p.id=ANY(targets) AND p.deleted_at IS NULL AND NOT a.suspended
          AND (p.boost_of_id IS NULL OR EXISTS (
              SELECT FROM fedis.posts original JOIN fedis.accounts owner ON owner.id=original.author_id
              WHERE original.id=p.boost_of_id AND original.deleted_at IS NULL
                AND original.boost_of_id IS NULL AND NOT owner.suspended
                AND original.audience IN ('public','unlisted')
                AND NOT EXISTS (SELECT FROM fedis.local_blocks b WHERE (b.blocker,b.blocked)
                    IN ((r.actor,owner.id),(owner.id,r.actor)))))
    )
    SELECT id,author_id,audience,actor,recipient,follows,denied,followers_ok,direct_ok,
        json_build_object('id',id::text,'uri',object_uri,'url',url,
            'account',json_build_object('id',author_id::text,'username',username),
            'created_at',published_at,'edited_at',edited_at,'content',content_html,
            'spoiler_text',spoiler_text,'sensitive',sensitive,'language',language)::text
    FROM facts
    WHERE NOT denied AND CASE audience
        WHEN 'public' THEN true
        WHEN 'unlisted' THEN true
        WHEN 'followers' THEN followers_ok AND (actor=author_id OR recipient OR follows)
        WHEN 'direct' THEN direct_ok AND (actor=author_id OR recipient)
        WHEN 'limited' THEN direct_ok AND (actor=author_id OR recipient)
        ELSE false END;
END;
REVOKE ALL ON FUNCTION fedis.visible_posts(bigint[],bytea,text) FROM PUBLIC;
CREATE OR REPLACE FUNCTION fedis.visible_posts(targets bigint[], digest bytea, searching boolean)
RETURNS TABLE(post_id bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean,
    payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT * FROM fedis.visible_posts(targets,digest,
        CASE WHEN searching THEN 'read:search' ELSE 'read:statuses' END);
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
CREATE OR REPLACE FUNCTION fedis.status_batch(targets bigint[], digest bytea, searching boolean)
RETURNS TABLE(post_id bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean,
    payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT * FROM fedis.status_batch(targets,digest,
        CASE WHEN searching THEN 'read:search' ELSE 'read:statuses' END);
END;

CREATE TABLE fedis.notification_markers (
    membership_id bigint PRIMARY KEY REFERENCES fedis.account_memberships ON DELETE CASCADE,
    cleared bigint NOT NULL DEFAULT 0,
    last_read bigint CHECK (last_read >= 0),
    version bigint NOT NULL DEFAULT 0,
    updated_at timestamptz
);
CREATE TABLE fedis.notification_dismissals (
    membership_id bigint REFERENCES fedis.account_memberships ON DELETE CASCADE,
    notification_id bigint REFERENCES fedis.notifications ON DELETE CASCADE,
    PRIMARY KEY (membership_id,notification_id)
);
CREATE INDEX dismissed_alert ON fedis.notification_dismissals(notification_id);

-- Only baseline types produced by the inbox worker. Staff events need
-- additional grants before they can enter this set.
CREATE FUNCTION fedis.member_alerts(member_id bigint)
RETURNS SETOF fedis.notifications LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT n.* FROM fedis.account_memberships m
    CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_followers_only') f
    CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_direct') d
    JOIN fedis.notifications n ON n.recipient_id=m.account_id
    WHERE m.id=member_id AND n.kind IN ('follow','follow_request','mention','status','quote','reblog','favourite')
      AND n.id>coalesce((SELECT cleared FROM fedis.notification_markers WHERE membership_id=m.id),0)
      AND NOT EXISTS (SELECT FROM fedis.notification_dismissals
          WHERE membership_id=m.id AND notification_id=n.id)
      AND (NOT n.filtered OR coalesce((SELECT c.accepted FROM fedis.notification_decisions c
          WHERE c.recipient_id=m.account_id AND c.sender_id=n.sender_id AND c.cutoff>=n.id
          ORDER BY c.cutoff LIMIT 1),true))
      AND fedis.alert_visible(m.account_id,n.sender_id,n.kind,n.source_event_id,n.post_id,
          coalesce(f.allowed,f.role IN ('manager','owner')),coalesce(d.allowed,d.role IN ('manager','owner')))
      AND (n.post_id IS NULL OR EXISTS (SELECT FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
          WHERE p.id=n.post_id AND NOT a.suspended AND NOT EXISTS (SELECT FROM fedis.local_blocks b
              WHERE (b.blocker,b.blocked) IN ((m.account_id,a.id),(a.id,m.account_id)))
          AND (p.boost_of_id IS NULL OR EXISTS (SELECT FROM fedis.posts o JOIN fedis.accounts oa ON oa.id=o.author_id
              WHERE o.id=p.boost_of_id AND o.deleted_at IS NULL AND NOT oa.suspended AND o.boost_of_id IS NULL
              AND o.audience IN ('public','unlisted') AND NOT EXISTS (SELECT FROM fedis.local_blocks b
                  WHERE (b.blocker,b.blocked) IN ((m.account_id,oa.id),(oa.id,m.account_id)))))));
END;
REVOKE ALL ON FUNCTION fedis.member_alerts(bigint) FROM PUBLIC;

CREATE FUNCTION fedis.individual_notifications(digest bytea, op text, opts jsonb)
RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout='1s' AS $$
DECLARE
    member_id bigint;
    granted text[];
    wanted bigint := (opts->>'id')::bigint;
    amount integer := (opts->>'limit')::integer;
    ascending_page boolean := opts ? 'min_id';
    marker fedis.notification_markers;
    result jsonb;
    expected_version bigint := (opts->>'version')::bigint;
BEGIN
    IF op='mark' AND expected_version IS NULL THEN
        -- Detect concurrent updates even from clients that omit version.
        SELECT coalesce(m.version,0) INTO expected_version FROM fedis.user_tokens t
        LEFT JOIN fedis.notification_markers m USING(membership_id)
        WHERE t.token_digest=digest;
    END IF;
    IF op IN ('clear','dismiss','mark') THEN
        PERFORM FROM fedis.user_tokens t
        JOIN fedis.account_memberships m ON m.id=t.membership_id
        JOIN fedis.oauth_applications a ON a.id=t.application_id
        JOIN fedis.users u ON u.id=m.user_id
        JOIN fedis.accounts p ON p.id=m.account_id
        WHERE t.token_digest=digest FOR SHARE OF t,m,a,u FOR NO KEY UPDATE OF p;
    END IF;
    SELECT t.membership_id,v.scopes INTO member_id,granted
    FROM fedis.verify_token(digest) v JOIN fedis.user_tokens t ON t.token_digest=digest
    WHERE v.account_id IS NOT NULL;
    IF NOT FOUND THEN RETURN QUERY SELECT 401,NULL::text; RETURN; END IF;
    IF (granted && CASE
        WHEN op='marker' THEN ARRAY['read','read:statuses']
        WHEN op='mark' THEN ARRAY['write','write:statuses']
        WHEN op IN ('dismiss','clear') THEN ARRAY['write','write:notifications']
        WHEN op IN ('list','show','count') THEN ARRAY['read','read:notifications']
        END) IS NOT TRUE THEN RETURN QUERY SELECT 403,NULL::text; RETURN; END IF;

    IF op='clear' THEN
        INSERT INTO fedis.notification_markers(membership_id,cleared)
        SELECT member_id,coalesce(max(n.id),0) FROM fedis.notifications n
        JOIN fedis.account_memberships m ON m.account_id=n.recipient_id WHERE m.id=member_id
        ON CONFLICT (membership_id) DO UPDATE SET cleared=greatest(notification_markers.cleared,excluded.cleared);
        result := '{}';
    ELSIF op='dismiss' THEN
        INSERT INTO fedis.notification_dismissals SELECT member_id,id FROM fedis.member_alerts(member_id) WHERE id=wanted;
        IF NOT FOUND THEN RETURN QUERY SELECT 404,NULL::text; RETURN; END IF;
        result := '{}';
    ELSIF op IN ('marker','mark') THEN
        IF op='mark' THEN
            INSERT INTO fedis.notification_markers(membership_id,last_read,version,updated_at)
            SELECT member_id,wanted,1,clock_timestamp() WHERE expected_version=0
                OR EXISTS (SELECT FROM fedis.notification_markers WHERE membership_id=member_id)
            ON CONFLICT (membership_id) DO UPDATE SET last_read=wanted,
                version=notification_markers.version+1,updated_at=clock_timestamp()
            WHERE notification_markers.version=expected_version
            RETURNING * INTO marker;
            IF NOT FOUND THEN RETURN QUERY SELECT 409,NULL::text; RETURN; END IF;
        ELSE
            SELECT * INTO marker FROM fedis.notification_markers WHERE membership_id=member_id;
        END IF;
        result := CASE WHEN marker.last_read IS NULL OR (op='marker' AND NOT opts ? 'notifications')
            THEN '{}'::jsonb ELSE jsonb_build_object('notifications',jsonb_build_object(
                'last_read_id',marker.last_read::text,'version',marker.version,'updated_at',marker.updated_at)) END;
    ELSE
        WITH page AS MATERIALIZED (
            SELECT n.*,CASE WHEN n.kind='quote' THEN n.source_event_id ELSE n.post_id END AS target
            FROM fedis.member_alerts(member_id) n
            WHERE CASE WHEN op='show' THEN n.id=wanted ELSE
                (NOT n.filtered OR (opts->>'include_filtered')::boolean)
                AND (NOT opts ? 'account_id' OR n.sender_id=(opts->>'account_id')::bigint)
                AND (NOT opts ? 'types' OR opts->'types' ? n.kind)
                AND NOT coalesce(opts->'exclude_types' ? n.kind,false)
                AND CASE WHEN op='count' THEN n.id>coalesce((SELECT last_read FROM fedis.notification_markers
                    WHERE membership_id=member_id),0) ELSE
                    n.id>greatest(0,(opts->>'min_id')::bigint,(opts->>'since_id')::bigint)
                    AND (NOT opts ? 'max_id' OR n.id<(opts->>'max_id')::bigint) END END
            ORDER BY CASE WHEN ascending_page THEN n.id END ASC,n.id DESC
            LIMIT least(amount,CASE WHEN op='count' THEN 1000 ELSE 40 END)
        ), statuses AS (
            SELECT * FROM fedis.status_batch(ARRAY(SELECT target FROM page WHERE target IS NOT NULL),
                digest,'read:notifications'::text)
        )
        SELECT CASE WHEN op='count' THEN jsonb_build_object('count',(SELECT count(*) FROM page))
            ELSE (SELECT jsonb_agg(jsonb_build_object('id',p.id::text,'type',p.kind,
                'group_key','ungrouped-'||p.id,'created_at',p.created_at,
                'account',jsonb_build_object('id',a.id::text,'username',a.username,'acct',coalesce(r.handle,a.username),
                    'display_name',a.display_name,'locked',a.locked,'uri',i.actor_uri,
                    'url',CASE WHEN a.kind='local' THEN 'https://'||(SELECT domain FROM fedis.instance)||'/@'||a.username ELSE i.actor_uri END))
                || CASE WHEN p.filtered THEN '{"filtered":true}'::jsonb ELSE '{}'::jsonb END
                || CASE WHEN p.target IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('status',s.payload::jsonb) END
                ORDER BY p.id DESC)
                FROM page p JOIN fedis.accounts a ON a.id=p.sender_id JOIN fedis.account_ids i ON i.id=a.id
                LEFT JOIN fedis.remote_actors r ON r.account_id=a.id LEFT JOIN statuses s ON s.post_id=p.target
                WHERE p.target IS NULL OR s.post_id IS NOT NULL) END INTO result;
        IF op='show' THEN
            IF result IS NULL THEN RETURN QUERY SELECT 404,NULL::text; RETURN; END IF;
            result := result->0;
        END IF;
    END IF;
    RETURN QUERY SELECT 200,coalesce(result::text,'[]');
END
$$;
REVOKE ALL ON FUNCTION fedis.individual_notifications(bytea,text,jsonb) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.individual_notifications(bytea,text,jsonb) TO fedis_runtime;
