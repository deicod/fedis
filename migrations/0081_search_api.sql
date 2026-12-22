-- Keep the public status functions on their original scopes. Only search
-- entry points may call the private overloads with searching=true.
CREATE OR REPLACE FUNCTION fedis.visible_posts(targets bigint[], digest bytea, searching boolean)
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
        WHERE v.scopes && ARRAY['read',CASE WHEN searching THEN 'read:search' ELSE 'read:statuses' END]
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
REVOKE ALL ON FUNCTION fedis.visible_posts(bigint[],bytea,boolean) FROM PUBLIC;
CREATE OR REPLACE FUNCTION fedis.visible_posts(targets bigint[], digest bytea)
RETURNS TABLE(post_id bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean,
    payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT * FROM fedis.visible_posts(targets,digest,false);
END;

CREATE OR REPLACE FUNCTION fedis.status_batch(targets bigint[], digest bytea, searching boolean)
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
        ),digest,searching) v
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
            JOIN fedis.visible_posts(ARRAY(SELECT id FROM parents),digest,searching) s ON s.post_id=p.id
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
REVOKE ALL ON FUNCTION fedis.status_batch(bigint[],bytea,boolean) FROM PUBLIC;
CREATE OR REPLACE FUNCTION fedis.status_batch(targets bigint[], digest bytea)
RETURNS TABLE(post_id bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean,
    payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT * FROM fedis.status_batch(targets,digest,false);
END;

CREATE OR REPLACE FUNCTION fedis.resolved_search(digest bytea, target bigint, uri text, accounts_only boolean,
    followed_only boolean)
RETURNS text LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT v.account_id AS actor FROM fedis.verify_token(digest) v
        WHERE v.account_id IS NOT NULL AND v.scopes && ARRAY['read',
            CASE WHEN accounts_only THEN 'read:accounts' ELSE 'read:search' END]
    )
    SELECT json_build_object('account', (p.payload::json)->0)::text
    FROM reader CROSS JOIN fedis.remote_actors r
    JOIN fedis.account_ids i ON i.id=r.account_id
    CROSS JOIN LATERAL fedis.account_page(digest,r.handle,
        CASE WHEN accounts_only THEN 'search' ELSE 'combined' END,followed_only,1,0) p
    WHERE r.account_id=target AND (uri IS NULL OR i.actor_uri=uri)
      AND p.payload::json->0->>'id'=target::text
    UNION ALL
    SELECT json_build_object('status',s.payload::json)::text
    FROM reader r JOIN fedis.posts p ON p.object_uri=uri
    CROSS JOIN LATERAL fedis.status_batch(ARRAY[p.id],digest,true) s
    WHERE target IS NULL AND NOT accounts_only AND p.boost_of_id IS NULL
      AND s.viewer=r.actor AND s.post_id=p.id
      AND NOT EXISTS (SELECT FROM fedis.search_mutes m WHERE m.reader=r.actor AND m.subject=p.author_id)
      AND NOT EXISTS (SELECT FROM fedis.post_quotes q JOIN fedis.posts quoted ON quoted.id=q.target_id
          JOIN fedis.search_mutes m ON m.subject=quoted.author_id AND m.reader=r.actor
          WHERE q.post_id=p.id AND q.state='accepted');
END;

-- Domain rules include subdomains. Match DNS labels only.
CREATE FUNCTION fedis.search_allowed(uri text, denied text[]) RETURNS boolean
LANGUAGE sql IMMUTABLE STRICT SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT NOT EXISTS (SELECT FROM unnest(denied) d
        WHERE ('.' || lower(rtrim(substring(uri FROM '^https://([^/:?#]+)'),'.'))) LIKE '%.' || d);
END;
REVOKE ALL ON FUNCTION fedis.search_allowed(text,text[]) FROM PUBLIC;

CREATE FUNCTION fedis.account_page(digest bytea, raw text, mode text, followed_only boolean,
    amount integer, skipped integer, denied text[])
RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    viewer bigint;
    granted text[];
    needle text;
    host text;
BEGIN
    IF digest IS NOT NULL THEN
        SELECT v.account_id,coalesce(v.scopes,t.scopes) INTO viewer,granted
        FROM fedis.verify_token(digest) v
        LEFT JOIN fedis.app_tokens t ON t.token_digest=digest AND t.application_id=v.id;
        IF NOT FOUND THEN RETURN QUERY SELECT 401,NULL::text; RETURN; END IF;
        IF NOT coalesce(granted && ARRAY['read', CASE WHEN mode='combined'
            THEN 'read:search' ELSE 'read:accounts' END],false) THEN
            RETURN QUERY SELECT 403,NULL::text; RETURN;
        END IF;
    END IF;
    IF viewer IS NULL AND (mode='search' OR skipped<>0 OR followed_only) THEN
        RETURN QUERY SELECT CASE WHEN digest IS NULL THEN 401 ELSE 422 END,NULL::text;
        RETURN;
    END IF;
    IF (mode IN ('lookup','search','combined') AND amount BETWEEN 1 AND 40
        AND skipped BETWEEN 0 AND 1000 AND (raw IS NULL AND mode='combined' OR octet_length(raw) BETWEEN 1 AND 1024)) IS NOT TRUE THEN
        RETURN QUERY SELECT 400,NULL::text; RETURN;
    END IF;
    IF mode='combined' AND raw IS NULL THEN RETURN QUERY SELECT 200,'[]'::text; RETURN; END IF;
    SELECT domain INTO STRICT host FROM fedis.instance WHERE singleton;
    needle := regexp_replace(fedis.fold_tag(btrim(raw)), '^@', '');
    RETURN QUERY
    WITH candidates AS (
        SELECT a.*,i.actor_uri,coalesce(r.handle,a.username) AS acct,
            coalesce(r.handle,a.username || '@' || host) AS qualified
        FROM fedis.accounts a JOIN fedis.account_ids i ON i.id=a.id
        LEFT JOIN fedis.remote_actors r ON r.account_id=a.id
        WHERE fedis.search_allowed(i.actor_uri,denied) AND NOT a.suspended AND (a.kind='local' OR r.handle IS NOT NULL)
          AND NOT EXISTS (SELECT FROM fedis.local_blocks b
              WHERE (b.blocker,b.blocked) IN ((viewer,a.id),(a.id,viewer)))
          AND NOT EXISTS (SELECT FROM fedis.search_mutes m WHERE m.reader=viewer AND m.subject=a.id)
          AND (NOT followed_only OR EXISTS (SELECT FROM fedis.local_follows f
              WHERE f.follower=viewer AND f.followed=a.id AND f.active))
    ), ranked AS (
        SELECT c.*, CASE
            WHEN needle IN (acct,qualified) THEN 0
            WHEN mode='lookup' THEN NULL
            WHEN starts_with(qualified,needle) OR starts_with(fedis.fold_tag(display_name),needle) THEN 1
            WHEN discoverable AND strpos(fedis.fold_tag(bio),needle)>0 THEN 2
        END AS priority FROM candidates c WHERE needle<>''
    ), page AS (
        SELECT * FROM ranked WHERE priority IS NOT NULL
        ORDER BY priority,acct COLLATE "C",id LIMIT amount OFFSET skipped
    )
    SELECT 200,coalesce(json_agg(json_build_object('id',id::text,'username',username,
        'acct',acct,'display_name',display_name,'locked',locked,'uri',actor_uri,
        'url',CASE WHEN kind='local' THEN 'https://' || host || '/@' || username ELSE actor_uri END)
        ORDER BY priority,acct COLLATE "C",id)::text,'[]') FROM page;
END;
$$;
REVOKE ALL ON FUNCTION fedis.account_page(bytea,text,text,boolean,integer,integer,text[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.account_page(bytea,text,text,boolean,integer,integer,text[]) TO fedis_runtime;

CREATE FUNCTION fedis.tag_page(digest bytea, raw text, exclude_unreviewed boolean,
    amount integer, skipped integer, denied text[])
RETURNS TABLE(name text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT v.account_id FROM fedis.verify_token(digest) v
        WHERE v.account_id IS NOT NULL AND v.scopes && ARRAY['read','read:search']
        UNION ALL SELECT NULL::bigint WHERE digest IS NULL AND skipped=0
    ), input AS MATERIALIZED (
        SELECT regexp_replace(fedis.fold_tag(btrim(raw)), '^#', '') AS prefix
        WHERE octet_length(raw) BETWEEN 1 AND 1024 AND amount BETWEEN 1 AND 40
          AND skipped BETWEEN 0 AND 1000
    )
    SELECT DISTINCT t.tag FROM reader r CROSS JOIN input i CROSS JOIN fedis.post_tags t
    JOIN fedis.posts p ON p.id=t.post_id JOIN fedis.accounts a ON a.id=p.author_id
    LEFT JOIN fedis.tag_reviews review ON review.tag=t.tag
    WHERE i.prefix<>'' AND starts_with(t.tag,i.prefix)
      AND coalesce(review.approved,NOT exclude_unreviewed)
      AND p.audience='public' AND p.deleted_at IS NULL AND p.boost_of_id IS NULL
      AND fedis.search_allowed(p.object_uri,denied)
      AND fedis.search_allowed((SELECT ai.actor_uri FROM fedis.account_ids ai WHERE ai.id=a.id),denied)
      AND NOT EXISTS (SELECT FROM fedis.search_mutes m WHERE m.reader=r.account_id AND m.subject=a.id)
      AND NOT a.suspended AND a.kind<>'instance'
      AND NOT EXISTS (SELECT FROM fedis.local_blocks b
          WHERE (b.blocker,b.blocked) IN ((r.account_id,a.id),(a.id,r.account_id)))
    -- C ordering puts the exact prefix first and never depends on post counts.
    ORDER BY t.tag LIMIT greatest(0,least(amount,40)) OFFSET greatest(0,least(skipped,1000));
END;
REVOKE ALL ON FUNCTION fedis.tag_page(bytea,text,boolean,integer,integer,text[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.tag_page(bytea,text,boolean,integer,integer,text[]) TO fedis_runtime;

CREATE FUNCTION fedis.status_search(digest bytea, scope text, filters jsonb, amount integer,
    skipped integer, account bigint, minimum bigint, maximum bigint, denied text[])
RETURNS TABLE(payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT v.account_id AS actor, fedis.interaction_reader(digest) AS manager
        FROM fedis.verify_token(digest) v
        WHERE v.account_id IS NOT NULL AND v.scopes && ARRAY['read','read:search']
          AND amount BETWEEN 1 AND 40 AND skipped BETWEEN 0 AND 1000
          AND jsonb_array_length(filters)<=16
    ), library AS (
        SELECT p.id FROM fedis.posts p
        WHERE p.author_id=(SELECT actor FROM reader) AND p.deleted_at IS NULL AND p.boost_of_id IS NULL
        UNION ALL
        SELECT r.post_id FROM fedis.post_recipients r
        WHERE r.account_id=(SELECT actor FROM reader) AND r.mentioned
        UNION ALL
        SELECT i.post_id FROM fedis.interactions i WHERE i.account_id=(SELECT manager FROM reader)
        UNION ALL
        SELECT b.boost_of_id FROM fedis.posts b
        WHERE b.author_id=(SELECT manager FROM reader) AND b.deleted_at IS NULL AND b.boost_of_id IS NOT NULL
        UNION ALL
        SELECT q.post_id FROM fedis.ballots b JOIN fedis.polls q ON q.id=b.poll_id
        WHERE b.voter=(SELECT manager FROM reader)
    ), required AS MATERIALIZED (
        SELECT CASE WHEN f.op='term' THEN plainto_tsquery('simple',f.val)
                    ELSE phraseto_tsquery('simple',f.val) END AS query
        FROM jsonb_to_recordset(filters) f(op text,val text,neg boolean)
        WHERE NOT f.neg AND f.op IN ('term','phrase') LIMIT 1
    ), candidates AS (
        SELECT l.id FROM library l WHERE scope IN ('both','library')
        UNION
        -- Allow the partial GIN index to narrow the public set before deduplication.
        SELECT d.post_id FROM fedis.public_search d JOIN required r ON d.terms @@ r.query
        WHERE scope IN ('both','public')
        UNION
        SELECT d.post_id FROM fedis.public_search d
        WHERE scope IN ('both','public') AND NOT EXISTS (SELECT FROM required)
    ), page AS MATERIALIZED (
        SELECT p.id FROM candidates c JOIN fedis.posts p ON p.id=c.id
        JOIN fedis.post_search d ON d.post_id=p.id
        JOIN fedis.accounts a ON a.id=p.author_id
        JOIN fedis.account_ids i ON i.id=a.id
        LEFT JOIN fedis.remote_actors remote ON remote.account_id=a.id
        CROSS JOIN reader r CROSS JOIN fedis.instance host
        WHERE NOT d.oversized AND (account IS NULL OR account=p.author_id)
          AND (minimum IS NULL OR (p.id >> 16) > (minimum >> 16))
          AND (maximum IS NULL OR (p.id >> 16) < (maximum >> 16))
          AND fedis.search_allowed(p.object_uri,denied) AND fedis.search_allowed(i.actor_uri,denied)
          AND NOT EXISTS (SELECT FROM fedis.search_mutes m WHERE m.reader=r.actor AND m.subject=a.id)
          AND NOT EXISTS (SELECT FROM fedis.post_quotes q JOIN fedis.posts t ON t.id=q.target_id
              JOIN fedis.account_ids ai ON ai.id=t.author_id
              WHERE q.post_id=p.id AND q.state='accepted' AND (
                NOT fedis.search_allowed(t.object_uri,denied) OR NOT fedis.search_allowed(ai.actor_uri,denied)
                OR EXISTS (SELECT FROM fedis.search_mutes m WHERE m.reader=r.actor AND m.subject=t.author_id)))
          AND NOT EXISTS (
            SELECT FROM jsonb_to_recordset(filters) f(op text, val text, neg boolean, zone text)
            WHERE coalesce(CASE f.op
              WHEN 'term' THEN d.terms @@ plainto_tsquery('simple',f.val)
              WHEN 'phrase' THEN d.terms @@ phraseto_tsquery('simple',f.val)
              WHEN 'tag' THEN EXISTS (SELECT FROM fedis.post_tags t WHERE t.post_id=p.id AND t.tag=fedis.tag_name(f.val))
              WHEN 'author' THEN lower(coalesce(remote.handle,a.username || '@' || host.domain))=f.val
              WHEN 'language' THEN lower(p.language)=f.val
              WHEN 'before' THEN (p.published_at AT TIME ZONE f.zone)::date<f.val::date
              WHEN 'during' THEN (p.published_at AT TIME ZONE f.zone)::date=f.val::date
              WHEN 'after' THEN (p.published_at AT TIME ZONE f.zone)::date>f.val::date
              WHEN 'property' THEN CASE f.val
                WHEN 'reply' THEN p.reply_to_uri IS NOT NULL
                WHEN 'sensitive' THEN p.sensitive
                WHEN 'quote' THEN EXISTS (SELECT FROM fedis.post_quotes q WHERE q.post_id=p.id)
                WHEN 'poll' THEN EXISTS (SELECT FROM fedis.polls poll WHERE poll.post_id=p.id)
                WHEN 'link' THEN coalesce(p.source_text,p.content_html) ~* 'https?://'
                ELSE EXISTS (SELECT FROM fedis.post_media pm JOIN fedis.media m ON m.id=pm.media_id
                    WHERE pm.post_id=p.id AND pm.revision=p.version AND f.val IN ('media',m.kind))
              END
            END,false)=f.neg)
          AND EXISTS (SELECT FROM fedis.visible_posts(ARRAY[p.id],digest,true) v WHERE v.viewer=r.actor)
        ORDER BY p.id DESC LIMIT greatest(0,least(amount,40)) OFFSET greatest(0,least(skipped,1000))
    )
    SELECT s.payload FROM fedis.status_batch(ARRAY(SELECT id FROM page),digest,true) s
    ORDER BY s.post_id DESC;
END;
REVOKE ALL ON FUNCTION fedis.status_search(bytea,text,jsonb,integer,integer,bigint,bigint,bigint,text[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.status_search(bytea,text,jsonb,integer,integer,bigint,bigint,bigint,text[]) TO fedis_runtime;
