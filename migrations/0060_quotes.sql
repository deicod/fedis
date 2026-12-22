CREATE TABLE fedis.quote_policies (
    post_id bigint PRIMARY KEY REFERENCES fedis.posts,
    quote_policy text NOT NULL CHECK (quote_policy IN ('public','nobody'))
);
REVOKE ALL ON fedis.quote_policies FROM PUBLIC, fedis_runtime;

CREATE TABLE fedis.post_quotes (
    post_id bigint PRIMARY KEY REFERENCES fedis.posts,
    target_uri text NOT NULL,
    target_id bigint NOT NULL REFERENCES fedis.posts CHECK (target_id<>post_id),
    authorization_uri text,
    state text NOT NULL CHECK (state IN ('pending','accepted','denied','revoked')),
    CHECK ((state='accepted')=(authorization_uri IS NOT NULL))
);
REVOKE ALL ON fedis.post_quotes FROM PUBLIC, fedis_runtime;

DROP FUNCTION fedis.publish(bytea,text,text,text,boolean,text,text,bigint[],bigint);
CREATE FUNCTION fedis.publish(digest bytea, retry text, source text, warning text,
    sensitive_flag boolean, lang text, visibility text, recipients bigint[], parent bigint DEFAULT NULL,
    quoted bigint DEFAULT NULL, policy text DEFAULT 'manual')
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
        FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id AND a.kind='local'
        JOIN fedis.visible_posts(ARRAY[quoted],digest) v ON v.post_id=p.id
        LEFT JOIN fedis.quote_policies q ON q.post_id=p.id
        WHERE p.id=quoted AND p.boost_of_id IS NULL AND q.quote_policy IS DISTINCT FROM 'nobody'
          AND p.deleted_at IS NULL FOR SHARE OF p,a;
        IF NOT FOUND THEN RAISE invalid_parameter_value; END IF;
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
REVOKE ALL ON FUNCTION fedis.publish(bytea,text,text,text,boolean,text,text,bigint[],bigint,bigint,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.publish(bytea,text,text,text,boolean,text,text,bigint[],bigint,bigint,text) TO fedis_runtime;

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
        SELECT v.*, p.reply_to_uri FROM fedis.visible_posts(ARRAY(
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
            'quote',s.payload::json->'quote'
        ) ORDER BY version)::text
        FROM (
            SELECT version,started_at,content_html,spoiler_text,sensitive,language
            FROM fedis.post_revisions WHERE post_id=target
            UNION ALL
            SELECT version,coalesce(edited_at,published_at),content_html,spoiler_text,sensitive,language
            FROM fedis.posts WHERE id=target
        ) versions)
    FROM fedis.status_lookup(target,digest) s;
END;

CREATE FUNCTION fedis.decide_quote(digest bytea, quoting bigint, decision text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER STRICT
SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    person bigint;
    member bigint;
    audience_name text;
BEGIN
    SELECT m.account_id,m.user_id,m.id INTO actor,person,member
    FROM fedis.verify_token(digest) v JOIN fedis.user_tokens t ON t.token_digest=digest
    JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=v.account_id
    WHERE v.scopes && ARRAY['write','write:statuses'] AND v.scopes && ARRAY['read','read:statuses']
    FOR SHARE OF m,t;
    IF NOT FOUND THEN RETURN false; END IF;

    SELECT p.audience INTO audience_name FROM fedis.post_quotes q
    JOIN fedis.posts p ON p.id=q.target_id AND p.author_id=actor
    JOIN fedis.visible_posts(ARRAY[quoting],digest) c ON c.post_id=q.post_id
    JOIN fedis.visible_posts(ARRAY[p.id],digest) v ON v.post_id=p.id
    WHERE q.post_id=quoting AND p.deleted_at IS NULL
      AND ((q.state='pending' AND decision IN ('accepted','denied'))
           OR (q.state='accepted' AND decision='revoked'))
    FOR UPDATE OF q FOR SHARE OF p;
    IF NOT FOUND THEN RETURN false; END IF;

    IF NOT EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,
        CASE audience_name WHEN 'public' THEN 'edit_public' WHEN 'unlisted' THEN 'edit_unlisted'
            WHEN 'followers' THEN 'read_followers_only' ELSE 'send_direct' END)
        WHERE coalesce(allowed,role IN ('manager','owner') OR audience_name IN ('public','unlisted'))
          AND (audience_name<>'followers' OR role IN ('manager','owner')))
    THEN RETURN false; END IF;
    UPDATE fedis.post_quotes SET state=decision,
        authorization_uri=CASE WHEN decision='accepted' THEN target_uri || '/quotes/' || quoting END
    WHERE post_id=quoting;
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION fedis.decide_quote(bytea,bigint,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.decide_quote(bytea,bigint,text) TO fedis_runtime;
