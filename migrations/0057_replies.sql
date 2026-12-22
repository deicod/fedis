-- Resolve against the unique object URI at read time. Late arrivals need
-- no fan-out update, and cannot race an asynchronous resolver.
ALTER TABLE fedis.posts ADD COLUMN reply_to_uri text COLLATE "C"
    CHECK (octet_length(reply_to_uri) BETWEEN 1 AND 2048);
CREATE INDEX post_replies ON fedis.posts(reply_to_uri,id)
    WHERE reply_to_uri IS NOT NULL AND deleted_at IS NULL;

CREATE FUNCTION fedis.clear_reply() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    NEW.reply_to_uri := NULL;
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION fedis.clear_reply() FROM PUBLIC;
CREATE TRIGGER clear_reply BEFORE UPDATE OF deleted_at ON fedis.posts
    FOR EACH ROW WHEN (NEW.deleted_at IS NOT NULL) EXECUTE FUNCTION fedis.clear_reply();

CREATE FUNCTION fedis.visible_posts(targets bigint[], digest bytea)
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
        WHERE v.scopes && ARRAY['read','read:statuses']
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
REVOKE ALL ON FUNCTION fedis.visible_posts(bigint[],bytea) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.status_batch(targets bigint[], digest bytea)
RETURNS TABLE(post_id bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean,
    payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH items AS MATERIALIZED (
        SELECT v.*, p.reply_to_uri FROM fedis.visible_posts(targets,digest) v
        JOIN fedis.posts p ON p.id=v.post_id
    ), parents AS MATERIALIZED (
        SELECT p.id,p.object_uri FROM items i JOIN fedis.posts p ON p.object_uri=i.reply_to_uri
    )
    SELECT i.post_id,i.author,i.audience_name,i.viewer,i.addressed,i.following,
        i.blocked,i.followers_access,i.direct_access,
        (i.payload::jsonb || jsonb_build_object('in_reply_to_id',v.post_id::text,
            'in_reply_to_account_id',v.author::text))::text
    FROM items i LEFT JOIN (
        SELECT DISTINCT p.object_uri,s.post_id,s.author FROM parents p
        JOIN fedis.visible_posts(ARRAY(SELECT id FROM parents),digest) s ON s.post_id=p.id
    ) v ON v.object_uri=i.reply_to_uri;
END;

-- Only collection addresses go on the wire. Explicit recipients of local
-- posts are silent and already have individual routes in expansion.
CREATE OR REPLACE FUNCTION fedis.local_note(p fedis.posts, actor text) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp SET timezone = 'UTC'
BEGIN ATOMIC
    SELECT jsonb_strip_nulls(jsonb_build_object(
        '@context','https://www.w3.org/ns/activitystreams',
        'type','Note','id',p.object_uri,'url',p.url,'attributedTo',actor,
        -- Never send a protected parent's identifier to a wider audience.
        'inReplyTo',(SELECT object_uri FROM fedis.posts WHERE object_uri=p.reply_to_uri
                     AND audience IN ('public','unlisted') AND deleted_at IS NULL),
        'published',p.published_at,'updated',p.edited_at,'content',p.content_html,
        'summary',p.spoiler_text,'sensitive',p.sensitive,
        'contentMap',CASE WHEN p.language IS NOT NULL THEN jsonb_build_object(p.language,p.content_html) END,
        'to',CASE p.audience
            WHEN 'public' THEN ARRAY['https://www.w3.org/ns/activitystreams#Public']
            WHEN 'unlisted' THEN ARRAY[actor || '/followers']
            WHEN 'followers' THEN ARRAY[actor || '/followers']
            ELSE ARRAY[]::text[] END,
        'cc',CASE p.audience
            WHEN 'public' THEN ARRAY[actor || '/followers']
            WHEN 'unlisted' THEN ARRAY['https://www.w3.org/ns/activitystreams#Public']
            ELSE ARRAY[]::text[] END));
END;
REVOKE ALL ON FUNCTION fedis.local_note(fedis.posts,text) FROM PUBLIC;


-- Freeze the relationship before record_post_event captures the Note.
DROP FUNCTION fedis.publish(bytea,text,text,text,boolean,text,text,bigint[]);
CREATE FUNCTION fedis.publish(digest bytea, retry text, source text, warning text,
    sensitive_flag boolean, lang text, visibility text, recipients bigint[], parent bigint DEFAULT NULL)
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
REVOKE ALL ON FUNCTION fedis.publish(bytea,text,text,text,boolean,text,text,bigint[],bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.publish(bytea,text,text,text,boolean,text,text,bigint[],bigint) TO fedis_runtime;

CREATE OR REPLACE FUNCTION fedis.import_note(work bigint) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    target bigint := fedis.import_create(work);
    doc jsonb;
BEGIN
    IF target IS NULL THEN RETURN NULL; END IF;
    SELECT convert_from(body,'UTF8')::jsonb INTO STRICT doc FROM fedis.inbox WHERE id=work;
    UPDATE fedis.incoming_notes SET addressing=fedis.note_addresses(doc),
        latest=coalesce(fedis.note_time(doc->'object'->>'updated'),
                        fedis.note_time(doc->'object'->>'published'))
    WHERE uri=doc->'object'->>'id' AND addressing IS NULL;
    -- Only the first accepted Create can establish the link.
    IF FOUND AND jsonb_typeof(doc->'object'->'inReplyTo')='string'
       AND octet_length(doc->'object'->>'inReplyTo') BETWEEN 1 AND 2048
       AND doc->'object'->>'inReplyTo' ~ '^https://[^[:space:]]+$' THEN
        UPDATE fedis.posts SET reply_to_uri=doc->'object'->>'inReplyTo' WHERE id=target;
    END IF;
    RETURN target;
END
$$;

-- Traverse only visible edges. Limit inspected siblings as well as output
-- so even a private or cyclic subtree cannot cause unbounded work.
CREATE FUNCTION fedis.thread(target bigint,digest bytea)
RETURNS TABLE(direction text, author bigint,audience_name text,viewer bigint,addressed boolean,
    following boolean,blocked boolean,followers_access boolean,direct_access boolean,payload text)
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    above bigint[] := '{}';
    below bigint[] := '{}';
    frontier bigint[] := ARRAY[target];
    node bigint := target;
    candidates bigint[];
    budget integer := 64;
BEGIN
    IF NOT EXISTS (SELECT FROM fedis.visible_posts(frontier,digest)) THEN RETURN; END IF;
    FOR depth IN 1..16 LOOP
        SELECT p.id INTO node FROM fedis.posts c JOIN fedis.posts p ON p.object_uri=c.reply_to_uri
            WHERE c.id=node;
        EXIT WHEN node IS NULL OR node=target OR node=ANY(above)
            OR NOT EXISTS (SELECT FROM fedis.visible_posts(ARRAY[node],digest));
        above := node || above;
    END LOOP;
    FOR depth IN 1..16 LOOP
        candidates := ARRAY(
            SELECT child.id FROM unnest(frontier) WITH ORDINALITY f(id,ord)
            JOIN fedis.posts p ON p.id=f.id CROSS JOIN LATERAL (
                SELECT c.id FROM fedis.posts c WHERE c.reply_to_uri=p.object_uri
                    AND c.deleted_at IS NULL ORDER BY c.id LIMIT budget
            ) child WHERE child.id<>target AND child.id<>ALL(above)
            ORDER BY f.ord,child.id LIMIT budget);
        budget := budget-cardinality(candidates);
        frontier := ARRAY(SELECT s.post_id FROM fedis.visible_posts(candidates,digest) s
            ORDER BY array_position(candidates,s.post_id));
        below := below || frontier;
        EXIT WHEN budget=0 OR cardinality(frontier)=0;
    END LOOP;
    RETURN QUERY SELECT CASE WHEN s.post_id=target THEN 'root'
            WHEN s.post_id=ANY(above) THEN 'ancestors' ELSE 'descendants' END,
        s.author,s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
        s.followers_access,s.direct_access,s.payload
        FROM fedis.status_batch(above || target || below,digest) s
        ORDER BY array_position(above || target || below,s.post_id);
END
$$;
REVOKE ALL ON FUNCTION fedis.thread(bigint,bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.thread(bigint,bytea) TO fedis_runtime;

CREATE FUNCTION fedis.include_reply(p fedis.posts, reader bigint, wanted bigint, skip boolean, digest bytea)
RETURNS boolean LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT CASE
        WHEN p.reply_to_uri IS NULL THEN true
        WHEN skip THEN false
        WHEN wanted IS NULL AND (p.author_id=reader OR EXISTS (
            SELECT FROM fedis.post_recipients WHERE post_id=p.id AND account_id=reader)) THEN true
        ELSE EXISTS (
            SELECT FROM fedis.posts parent
            CROSS JOIN LATERAL fedis.visible_posts(ARRAY[parent.id],digest) v
            LEFT JOIN fedis.lists l ON l.id=wanted AND l.owner_id=reader
            WHERE parent.object_uri=p.reply_to_uri AND CASE
                WHEN wanted IS NULL THEN v.author=reader OR v.following
                WHEN l.replies_policy='list' THEN EXISTS (SELECT FROM fedis.list_members m
                    WHERE m.owner_id=reader AND m.list_id=wanted AND m.author_id=v.author)
                WHEN l.replies_policy='followed' THEN v.following
                ELSE false END)
        END;
END;
REVOKE ALL ON FUNCTION fedis.include_reply(fedis.posts,bigint,bigint,boolean,bytea) FROM PUBLIC;

DROP FUNCTION fedis.home_page(bytea,bigint,bigint,boolean,integer);
CREATE FUNCTION fedis.home_page(digest bytea, lo bigint, hi bigint, newer boolean, amount integer, skip boolean DEFAULT false)
RETURNS TABLE(candidate bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT account_id FROM fedis.verify_token(digest)
        WHERE scopes && ARRAY['read','read:statuses'] AND amount BETWEEN 1 AND 40
    ), hidden AS MATERIALIZED (
        SELECT DISTINCT m.author_id FROM reader r JOIN fedis.list_members m ON m.owner_id=r.account_id
        JOIN fedis.lists l ON l.id=m.list_id AND l.exclusive
    ), authors AS (
        SELECT account_id AS id, NULL::bigint AS through_id FROM reader
        UNION ALL
        SELECT followed, CASE WHEN NOT a.pull AND f.home_generation=a.generation
                              THEN f.missing_through END
        FROM reader r JOIN fedis.local_follows f ON f.follower=r.account_id
        LEFT JOIN fedis.home_authors a ON a.author=f.followed
        WHERE f.active AND NOT EXISTS (SELECT FROM hidden WHERE author_id=f.followed)
    ), tagged AS MATERIALIZED (
        SELECT recent.id FROM reader r JOIN fedis.tag_follows f USING(account_id)
        CROSS JOIN LATERAL (
            SELECT p.id FROM fedis.post_tags t JOIN fedis.posts p ON p.id=t.post_id
            WHERE t.tag=f.tag AND p.audience='public' AND p.deleted_at IS NULL
              AND t.post_id>lo AND (hi IS NULL OR t.post_id<hi)
              AND NOT EXISTS (SELECT FROM hidden WHERE author_id=p.author_id)
            ORDER BY CASE WHEN newer THEN t.post_id END, t.post_id DESC LIMIT amount
        ) recent
    ), candidates AS (
        SELECT id FROM tagged
        UNION
        SELECT h.post_id AS id FROM reader r JOIN fedis.home_entries h USING(account_id)
        JOIN fedis.posts cached ON cached.id=h.post_id
        WHERE NOT EXISTS (SELECT FROM hidden WHERE author_id=cached.author_id)
          AND h.post_id>lo AND (hi IS NULL OR h.post_id<hi)
        UNION
        SELECT recent.id FROM authors a CROSS JOIN LATERAL (
            SELECT p.id FROM fedis.posts p
            WHERE (a.through_id IS NULL OR a.through_id>lo)
              AND p.id<=coalesce(a.through_id,9223372036854775807)
              AND p.author_id=a.id AND p.deleted_at IS NULL
              AND p.id>lo AND (hi IS NULL OR p.id<hi)
            ORDER BY CASE WHEN newer THEN p.id END, p.id DESC LIMIT amount
        ) recent
    ), batch AS MATERIALIZED (
        SELECT id FROM candidates
        ORDER BY CASE WHEN newer THEN id END, id DESC LIMIT amount
    )
    SELECT b.id,s.author,s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
           s.followers_access,s.direct_access,s.payload
    FROM batch b LEFT JOIN fedis.status_batch(ARRAY(SELECT id FROM batch),digest) s
      ON s.post_id=b.id AND (SELECT fedis.include_reply(p,s.viewer,NULL,skip,digest) FROM fedis.posts p WHERE p.id=b.id)
      AND (s.author=s.viewer OR s.following OR b.id IN (SELECT id FROM tagged))
    ORDER BY CASE WHEN newer THEN b.id END, b.id DESC;
END;
REVOKE ALL ON FUNCTION fedis.home_page(bytea,bigint,bigint,boolean,integer,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.home_page(bytea,bigint,bigint,boolean,integer,boolean) TO fedis_runtime;

CREATE OR REPLACE FUNCTION fedis.list_page(digest bytea, lo bigint, hi bigint, newer boolean, amount integer, target bigint)
RETURNS TABLE(candidate bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH batch AS MATERIALIZED (
        SELECT recent.id FROM fedis.verify_token(digest) v
        JOIN fedis.list_members m ON m.owner_id=v.account_id AND m.list_id=target
        JOIN fedis.local_follows f ON f.follower=m.owner_id AND f.followed=m.author_id AND f.active
        CROSS JOIN LATERAL (
            SELECT p.id FROM fedis.posts p WHERE p.author_id=m.author_id AND p.deleted_at IS NULL
              AND p.audience IN ('public','unlisted','followers')
              AND p.id>lo AND (hi IS NULL OR p.id<hi)
            ORDER BY CASE WHEN newer THEN p.id END, p.id DESC LIMIT amount
        ) recent
        WHERE v.scopes && ARRAY['read','read:statuses'] AND amount BETWEEN 1 AND 40
        ORDER BY CASE WHEN newer THEN recent.id END, recent.id DESC LIMIT amount
    )
    SELECT b.id,s.author,s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
           s.followers_access,s.direct_access,s.payload
    FROM batch b LEFT JOIN fedis.status_batch(ARRAY(SELECT id FROM batch),digest) s
      ON s.post_id=b.id AND s.following
      AND (SELECT fedis.include_reply(p,s.viewer,target,false,digest) FROM fedis.posts p WHERE p.id=b.id)
    ORDER BY CASE WHEN newer THEN b.id END, b.id DESC;
END;

-- A missing row closes the subscription. A null author suppresses just this
-- event. A null target probes authorization without disclosing any post.
CREATE OR REPLACE FUNCTION fedis.live_view(digest bytea, wanted bigint, target bigint, revision bigint)
RETURNS TABLE(member bigint, removed boolean, author bigint, audience_name text,
    viewer bigint, addressed boolean, following boolean, blocked boolean,
    followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT v.account_id, t.membership_id
        FROM fedis.verify_token(digest) v
        JOIN fedis.user_tokens t ON t.token_digest=digest
        WHERE v.scopes && ARRAY['read','read:statuses']
          AND (wanted IS NULL OR fedis.owns_list(digest,wanted))
    ), eligible AS (
        SELECT p.id,p.author_id,p.deleted_at IS NOT NULL AS gone
        FROM reader r JOIN fedis.posts p ON p.id=target AND p.version=revision
        JOIN fedis.accounts a ON a.id=p.author_id AND NOT a.suspended
        WHERE NOT EXISTS (SELECT FROM fedis.local_blocks b
            WHERE (b.blocker,b.blocked) IN ((r.account_id,p.author_id),(p.author_id,r.account_id)))
        AND (p.deleted_at IS NOT NULL OR fedis.include_reply(p,r.account_id,wanted,false,digest))
        AND CASE WHEN wanted IS NULL THEN
            p.author_id=r.account_id OR (
                NOT EXISTS (SELECT FROM fedis.list_members m JOIN fedis.lists l ON l.id=m.list_id
                    WHERE m.owner_id=r.account_id AND m.author_id=p.author_id AND l.exclusive)
                AND (EXISTS (SELECT FROM fedis.local_follows f WHERE f.follower=r.account_id
                            AND f.followed=p.author_id AND f.active)
                    OR (p.audience='public' AND EXISTS (SELECT FROM fedis.post_tags t
                        JOIN fedis.tag_follows h USING(tag)
                        WHERE t.post_id=p.id AND h.account_id=r.account_id))
                    -- Tags are erased on deletion. Require proof of actual
                    -- delivery on this subscription in the writer.
                    OR p.deleted_at IS NOT NULL))
        ELSE (p.deleted_at IS NOT NULL OR p.audience IN ('public','unlisted','followers'))
            AND EXISTS (SELECT FROM fedis.list_members m JOIN fedis.local_follows f
                ON f.follower=m.owner_id AND f.followed=m.author_id AND f.active
                WHERE m.owner_id=r.account_id AND m.list_id=wanted AND m.author_id=p.author_id)
        END
    )
    SELECT r.membership_id, coalesce(e.gone,false),
        CASE WHEN e.gone THEN e.author_id ELSE s.author END,
        s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
        s.followers_access,s.direct_access,s.payload
    FROM reader r LEFT JOIN eligible e ON true
    LEFT JOIN LATERAL fedis.status_batch(ARRAY[e.id],digest) s ON e.id IS NOT NULL;
END;
