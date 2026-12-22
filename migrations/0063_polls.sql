CREATE TABLE fedis.polls (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    post_id bigint NOT NULL UNIQUE REFERENCES fedis.posts,
    options text[] NOT NULL CHECK (cardinality(options) BETWEEN 2 AND 4),
    multiple boolean NOT NULL,
    hidden boolean NOT NULL,
    expires_at timestamptz NOT NULL,
    voters bigint NOT NULL DEFAULT 0,
    votes bigint NOT NULL DEFAULT 0,
    counts bigint[] NOT NULL
);
CREATE TABLE fedis.ballots (
    poll_id bigint REFERENCES fedis.polls ON DELETE CASCADE,
    voter bigint REFERENCES fedis.accounts,
    choices integer[] NOT NULL,
    PRIMARY KEY (poll_id,voter)
);
ALTER TABLE fedis.post_revisions ADD COLUMN poll jsonb;
REVOKE ALL ON fedis.polls, fedis.ballots FROM PUBLIC, fedis_runtime, fedis_operator;

-- Caller owns the parent lock. A new identity invalidates in-flight votes.
CREATE FUNCTION fedis.set_poll(target bigint, spec jsonb) RETURNS void
LANGUAGE plpgsql STRICT SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    titles text[] := ARRAY(SELECT jsonb_array_elements_text(spec->'options'));
    multi boolean := (spec->>'multiple')::boolean;
    seconds integer := (spec->>'expires_in')::integer;
BEGIN
    IF cardinality(titles) NOT BETWEEN 2 AND 4 OR seconds NOT BETWEEN 1 AND 2592000
       OR (SELECT count(DISTINCT btrim(title)) FROM unnest(titles) title
           WHERE btrim(title)<>'' AND length(title)<=100) <> cardinality(titles)
    THEN RAISE invalid_parameter_value; END IF;
    DELETE FROM fedis.polls WHERE post_id=target AND (options,multiple)<>(titles,multi);
    INSERT INTO fedis.polls(post_id,options,multiple,hidden,expires_at,counts)
    VALUES(target,titles,multi,(spec->>'hide_totals')::boolean,
        clock_timestamp()+make_interval(secs=>seconds),array_fill(0::bigint,ARRAY[cardinality(titles)]))
    ON CONFLICT (post_id) DO UPDATE SET hidden=excluded.hidden,expires_at=excluded.expires_at;
END
$$;
REVOKE ALL ON FUNCTION fedis.set_poll(bigint,jsonb) FROM PUBLIC;

-- Only called for visible posts. Never put personal votes in revision history.
CREATE FUNCTION fedis.poll_view(target bigint, actor bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT jsonb_build_object('id',p.id::text,'multiple',multiple,'expires_at',expires_at,
        'expired',expires_at<=statement_timestamp(),'votes_count',votes,
        'voters_count',CASE WHEN multiple THEN voters END,'emojis','[]'::jsonb,
        'options',(SELECT jsonb_agg(jsonb_build_object('title',options[i],
            'votes_count',CASE WHEN NOT hidden OR expires_at<=statement_timestamp()
                               THEN counts[i] END) ORDER BY i)
            FROM generate_subscripts(options,1) i))
        || CASE WHEN actor IS NULL THEN '{}'::jsonb ELSE
            jsonb_build_object('voted',b.voter IS NOT NULL,'own_votes',coalesce(b.choices,'{}')) END
    FROM fedis.polls p LEFT JOIN fedis.ballots b ON b.poll_id=p.id AND b.voter=actor
    WHERE p.post_id=target;
END;
REVOKE ALL ON FUNCTION fedis.poll_view(bigint,bigint) FROM PUBLIC;

CREATE FUNCTION fedis.vote(digest bytea, poll bigint, selected integer[]) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER STRICT
SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    target bigint;
    current_poll fedis.polls%ROWTYPE;
BEGIN
    SELECT m.account_id INTO actor FROM fedis.user_tokens t
    JOIN fedis.account_memberships m ON m.id=t.membership_id
    JOIN fedis.oauth_applications a ON a.id=t.application_id
    JOIN fedis.users u ON u.id=m.user_id
    JOIN fedis.accounts p ON p.id=m.account_id
    WHERE t.token_digest=digest AND 'write'=ANY(t.scopes)
      AND t.scopes && ARRAY['read','read:statuses'] FOR SHARE;
    IF actor IS NULL THEN RAISE insufficient_privilege; END IF;

    SELECT p.id INTO target FROM fedis.polls q JOIN fedis.posts p ON p.id=q.post_id
    WHERE q.id=poll FOR UPDATE OF p;
    IF actor IS DISTINCT FROM fedis.interaction_reader(digest) THEN RAISE insufficient_privilege; END IF;
    SELECT q.* INTO current_poll FROM fedis.polls q
    JOIN fedis.visible_posts(ARRAY[target],digest) v ON v.post_id=q.post_id
    WHERE q.id=poll AND v.viewer=actor FOR UPDATE OF q;
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF cardinality(selected) NOT BETWEEN 1 AND 4 OR array_ndims(selected)<>1
        OR (NOT current_poll.multiple AND cardinality(selected)<>1)
        OR (SELECT count(DISTINCT choice) FROM unnest(selected) choice
            WHERE choice BETWEEN 0 AND cardinality(current_poll.options)-1)<>cardinality(selected)
        OR current_poll.expires_at<=clock_timestamp()
    THEN RAISE invalid_parameter_value; END IF;
    INSERT INTO fedis.ballots VALUES(poll,actor,selected) ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RAISE invalid_parameter_value; END IF;
    UPDATE fedis.polls SET voters=voters+1,votes=votes+cardinality(selected),
        counts=ARRAY(SELECT counts[i]+((i-1)=ANY(selected))::integer
                     FROM generate_subscripts(counts,1) i ORDER BY i)
    WHERE id=poll;
    RETURN target;
END
$$;
REVOKE ALL ON FUNCTION fedis.vote(bytea,bigint,integer[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.vote(bytea,bigint,integer[]) TO fedis_runtime;

CREATE FUNCTION fedis.poll_post(poll bigint, digest bytea) RETURNS bigint
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT q.post_id FROM fedis.polls q
    CROSS JOIN LATERAL fedis.visible_posts(ARRAY[q.post_id],digest) v WHERE q.id=poll;
END;
REVOKE ALL ON FUNCTION fedis.poll_post(bigint,bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.poll_post(bigint,bytea) TO fedis_runtime;

DROP FUNCTION fedis.publish(bytea,text,text,text,boolean,text,text,bigint[],bigint,bigint,text);
CREATE OR REPLACE FUNCTION fedis.publish(digest bytea, retry text, source text, warning text,
    sensitive_flag boolean, lang text, visibility text, recipients bigint[], parent bigint DEFAULT NULL,
    quoted bigint DEFAULT NULL, policy text DEFAULT 'manual', spec jsonb DEFAULT NULL)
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
REVOKE ALL ON FUNCTION fedis.publish(bytea,text,text,text,boolean,text,text,bigint[],bigint,bigint,text,jsonb) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.publish(bytea,text,text,text,boolean,text,text,bigint[],bigint,bigint,text,jsonb) TO fedis_runtime;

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

DROP FUNCTION fedis.edit_status(bigint,bytea,text);
CREATE FUNCTION fedis.edit_status(target bigint, digest bytea, source text, spec jsonb DEFAULT NULL)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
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
    -- Only return reader-specific data to a token with current read access.
    IF EXISTS (SELECT FROM fedis.polls WHERE post_id=target) THEN
        RETURN coalesce((SELECT payload FROM fedis.status_lookup(target,digest)),result);
    END IF;
    RETURN result;
END
$$;
REVOKE ALL ON FUNCTION fedis.edit_status(bigint,bytea,text,jsonb) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.edit_status(bigint,bytea,text,jsonb) TO fedis_runtime;

-- Local deletion leaves only a tombstone. Remove choices and cascade to ballots.
CREATE FUNCTION fedis.clear_poll() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    DELETE FROM fedis.polls WHERE post_id=NEW.id;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.clear_poll() FROM PUBLIC;
CREATE TRIGGER clear_poll AFTER UPDATE OF deleted_at ON fedis.posts
    FOR EACH ROW WHEN (OLD.deleted_at IS NULL AND NEW.deleted_at IS NOT NULL)
    EXECUTE FUNCTION fedis.clear_poll();
