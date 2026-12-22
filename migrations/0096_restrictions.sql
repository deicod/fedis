CREATE TABLE fedis.account_decisions (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    account_id bigint NOT NULL,
    actor_id bigint NOT NULL,
    report_id bigint,
    action text NOT NULL CHECK (action IN ('none','sensitive','silence')),
    reason text NOT NULL CHECK (length(reason)<=1000),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    reversed_by bigint,
    reversed_at timestamptz,
    CHECK ((reversed_at IS NULL) = (reversed_by IS NULL))
);
CREATE INDEX ON fedis.account_decisions(account_id, action) WHERE reversed_at IS NULL;
REVOKE ALL ON fedis.account_decisions FROM PUBLIC, fedis_runtime, fedis_operator;

ALTER TABLE fedis.audit_events
    DROP CONSTRAINT audit_events_action_check,
    DROP CONSTRAINT audit_events_reason_code_check,
    ADD CHECK (action IN ('set_staff','remove_staff','read_audit','read_report',
        'read_evidence','assign_to_self','unassign','resolve','reopen','account_action','reverse_action')),
    ADD CHECK (reason_code IN ('operator','membership_removed','inspection','case_review','moderation'));

CREATE FUNCTION fedis.account_action(bearer bytea, subject bigint, command text, report bigint,
    explanation text, reversal bigint)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    actor bigint;
    decision bigint;
    kind_name text;
BEGIN
    IF bearer IS NULL THEN RETURN NULL; END IF;
    PERFORM FROM fedis.accounts WHERE id=subject AND kind IN ('local','remote') FOR UPDATE;
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF reversal IS NOT NULL THEN
        SELECT action,report_id INTO kind_name,report FROM fedis.account_decisions
            WHERE account_id=subject AND id=reversal AND reversed_at IS NULL FOR UPDATE;
        IF NOT FOUND OR command IS DISTINCT FROM 'reverse' THEN RETURN NULL; END IF;
    ELSE
        kind_name := command;
    END IF;
    actor := fedis.authorize_staff(bearer,NULL,'moderate_account',subject::text);
    IF actor IS NULL OR (kind_name='none' AND
        fedis.authorize_staff(bearer,NULL,'warn',subject::text) IS NULL) THEN RETURN NULL; END IF;
    IF reversal IS NULL THEN
        IF report IS NOT NULL THEN
            PERFORM FROM fedis.reports WHERE id=report AND target=subject FOR SHARE;
            IF NOT FOUND THEN RETURN NULL; END IF;
        END IF;
        INSERT INTO fedis.account_decisions(account_id,actor_id,report_id,action,reason)
            VALUES(subject,actor,report,kind_name,explanation) RETURNING id INTO decision;
    ELSE
        decision := reversal;
        UPDATE fedis.account_decisions SET reversed_by=actor,reversed_at=clock_timestamp()
            WHERE id=decision;
    END IF;
    INSERT INTO fedis.audit_events(actor_user_id,target_user_id,case_id,action,reason_code,old_state,new_state)
        VALUES(actor,actor,report,CASE WHEN reversal IS NULL THEN 'account_action' ELSE 'reverse_action' END,
            'moderation',CASE WHEN reversal IS NOT NULL THEN jsonb_build_object(
                'target',subject,'decision',decision,'type',kind_name,'active',true) END,
            jsonb_build_object('target',subject,'decision',decision,'type',kind_name,
                'active',reversal IS NULL));
    RETURN decision;
END
$$;
REVOKE ALL ON FUNCTION fedis.account_action(bytea,bigint,text,bigint,text,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.account_action(bytea,bigint,text,bigint,text,bigint) TO fedis_runtime;

CREATE FUNCTION fedis.restricted(subject bigint, restriction text) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN EXISTS (SELECT FROM fedis.account_decisions
    WHERE account_id=subject AND action=restriction AND reversed_at IS NULL);

CREATE FUNCTION fedis.discoverable_by(subject bigint, reader bigint) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN NOT fedis.restricted(subject,'silence') OR subject IS NOT DISTINCT FROM reader
    OR EXISTS (SELECT FROM fedis.local_follows WHERE follower=reader AND followed=subject AND active);

CREATE FUNCTION fedis.media_sensitive(subject bigint, item bigint, rev bigint) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN fedis.restricted(subject,'sensitive') AND fedis.attachment_view(item,rev)<>'[]'::jsonb;
REVOKE ALL ON FUNCTION fedis.restricted(bigint,text),fedis.discoverable_by(bigint,bigint),
    fedis.media_sensitive(bigint,bigint,bigint) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.record_follow(work bigint) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    receipt fedis.inbox;
    doc jsonb;
    ref jsonb;
    origin text;
    base text;
    src bigint;
    dst bigint;
    target_uri text;
    locked_profile boolean;
    version bigint;
    cancel boolean;
    follow_uri text;
    route text;
BEGIN
    SELECT * INTO STRICT receipt FROM fedis.inbox WHERE id=work;
    BEGIN
        doc := convert_from(receipt.body,'UTF8')::jsonb;
    EXCEPTION WHEN data_exception THEN RETURN false;
    END;
    ref := doc->'object';
    SELECT 'https://' || domain INTO STRICT base FROM fedis.instance WHERE singleton;
    origin := substring(receipt.sender COLLATE "C" FROM '^(https://[a-z0-9.-]+)/');
    IF origin IS NULL OR origin=base OR doc->'actor' IS DISTINCT FROM to_jsonb(receipt.sender)
       OR coalesce(doc->>'type','') NOT IN ('Follow','Undo')
       OR jsonb_typeof(doc->'id') IS DISTINCT FROM 'string'
       OR NOT starts_with(doc->>'id',origin || '/')
       OR octet_length(doc->>'id') > 2048 OR (doc->>'id') COLLATE "C" ~ '[[:space:][:cntrl:]]'
    THEN RETURN false; END IF;

    SELECT a.id INTO src FROM fedis.account_ids a
    JOIN fedis.remote_actors r ON r.account_id=a.id
    WHERE a.actor_uri=receipt.sender;
    IF NOT FOUND THEN RETURN false; END IF;
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'relationship operations require read committed';
    END IF;
    route := split_part(receipt.target,'?',1);
    cancel := doc->>'type'='Undo';
    IF cancel THEN
        IF jsonb_typeof(ref)='string' THEN
            follow_uri := doc->>'object';
        ELSIF ref->>'type'='Follow' AND ref->'actor'=doc->'actor'
            AND jsonb_typeof(ref->'id')='string' AND jsonb_typeof(ref->'object')='string' THEN
            follow_uri := ref->>'id';
            target_uri := ref->>'object';
        ELSE RETURN false;
        END IF;
        IF NOT starts_with(follow_uri,origin || '/') OR follow_uri=doc->>'id'
           OR octet_length(follow_uri)>2048 OR follow_uri COLLATE "C" ~ '[[:space:][:cntrl:]]'
        THEN RETURN false; END IF;
    ELSE
        IF jsonb_typeof(ref) IS DISTINCT FROM 'string' THEN RETURN false; END IF;
        follow_uri := doc->>'id';
        target_uri := doc->>'object';
    END IF;

    PERFORM pg_advisory_xact_lock(hashtextextended(follow_uri, 1));
    IF cancel THEN
        SELECT f.generation,a.actor_uri INTO version,target_uri FROM fedis.incoming_follows f
        JOIN fedis.account_ids a ON a.id=f.followed
        WHERE f.follower=src AND f.uri=follow_uri
          AND (target_uri IS NULL OR a.actor_uri=target_uri);
        IF NOT FOUND THEN
            IF EXISTS (SELECT FROM fedis.incoming_activities WHERE uri=follow_uri)
            THEN RETURN false; END IF;
            target_uri := ref->>'object';
            IF target_uri IS NULL AND route<>base || '/inbox' THEN
                target_uri := left(route,-6);
            END IF;
        END IF;
    END IF;
    IF target_uri IS NOT NULL THEN
        SELECT a.id,b.locked INTO dst,locked_profile FROM fedis.account_ids a
        JOIN fedis.accounts b ON b.id=a.id AND b.kind='local'
        JOIN fedis.accounts s ON s.id=src
        WHERE a.actor_uri=target_uri AND (cancel OR NOT (s.suspended OR b.suspended))
        FOR SHARE OF b,s;
        IF NOT FOUND OR route NOT IN (base || '/inbox',target_uri || '/inbox')
        THEN RETURN false; END IF;
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(
        least(src,dst)::text || ':' || greatest(src,dst)::text, 0));
    INSERT INTO fedis.incoming_activities VALUES
        (doc->>'id',NULL,sha256(convert_to(doc::text,'UTF8'))) ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN false; END IF;
    IF cancel AND version IS NULL THEN
        INSERT INTO fedis.early_follow_undos VALUES(follow_uri,src,dst) ON CONFLICT DO NOTHING;
        RETURN FOUND;
    ELSIF cancel THEN
        DELETE FROM fedis.local_follows f USING fedis.local_follow_versions v
        WHERE f.follower=src AND f.followed=dst AND v.follower=src AND v.followed=dst
          AND v.generation=version;
        RETURN FOUND;
    END IF;
    IF EXISTS (SELECT FROM fedis.early_follow_undos
               WHERE uri=follow_uri AND follower=src AND (followed IS NULL OR followed=dst))
       OR EXISTS (SELECT FROM fedis.local_blocks
               WHERE (blocker,blocked) IN ((src,dst),(dst,src))) THEN RETURN false; END IF;
    locked_profile := locked_profile OR fedis.restricted(src,'silence');
    INSERT INTO fedis.local_follows VALUES(src,dst,NOT locked_profile) ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN false; END IF;
    INSERT INTO fedis.local_follow_versions AS v VALUES(src,dst,1)
        ON CONFLICT (follower,followed) DO UPDATE SET generation=v.generation+1
        RETURNING generation INTO version;
    INSERT INTO fedis.incoming_follows(uri,follower,followed,generation)
        VALUES(doc->>'id',src,dst,version);
    IF NOT locked_profile THEN PERFORM fedis.answer_follow(src,dst,true); END IF;
    RETURN true;
END
$$;

CREATE OR REPLACE FUNCTION fedis.local_relationship(digest bytea, peer bigint, op text, expected bigint)
RETURNS TABLE (outgoing boolean, incoming boolean, blocking boolean, blocked_by boolean,
               outgoing_id bigint, incoming_id bigint)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    person bigint;
    member bigint;
    needs_approval boolean;
    remote boolean;
BEGIN
    -- Lock the live grant and membership through the write. Override changes
    -- also lock the membership and invalidate the grant (migration 0022).
    SELECT m.account_id, m.user_id, m.id INTO actor, person, member
    FROM fedis.user_tokens t
    JOIN fedis.oauth_applications a ON a.id = t.application_id
    JOIN fedis.account_memberships m ON m.id = t.membership_id
    JOIN fedis.users u ON u.id = m.user_id
    JOIN fedis.accounts p ON p.id = m.account_id
    WHERE t.token_digest = digest AND t.grant_generation = a.grant_generation
      AND u.state = 'active' AND NOT p.suspended AND t.scopes <@ a.scopes
      AND t.scopes && CASE WHEN op = 'block' THEN ARRAY['write','write:blocks','follow']
                            ELSE ARRAY['write','write:follows','follow'] END
    FOR SHARE;
    IF NOT FOUND OR actor = peer OR NOT EXISTS (
        SELECT FROM fedis.permission_inputs(person, member, actor,
            CASE WHEN op = 'block' THEN 'manage_blocks' ELSE 'manage_follows' END)
        WHERE coalesce(allowed, role IN ('manager','owner'))
    ) THEN
        RAISE insufficient_privilege;
    END IF;

    SELECT locked OR kind='remote', kind='remote' INTO needs_approval, remote FROM fedis.accounts
        WHERE id = peer AND (NOT suspended OR (kind='remote' AND op='unfollow'))
          AND (kind='local' OR (kind='remote' AND op IN ('follow','unfollow','block','pending','authorize','reject')
               AND EXISTS (SELECT FROM fedis.remote_actors WHERE account_id=peer))) FOR SHARE;
    IF NOT FOUND THEN RETURN; END IF;

    -- Both directions share a lock even when no relationship exists yet.
    -- The following queries need fresh snapshots after waiting for it.
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'relationship operations require read committed';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(
        least(actor,peer)::text || ':' || greatest(actor,peer)::text, 0));

    IF op = 'block' THEN
        INSERT INTO fedis.local_blocks VALUES (actor,peer) ON CONFLICT DO NOTHING;
        DELETE FROM fedis.local_follows WHERE follower=peer AND followed=actor;
    END IF;
    IF op IN ('unfollow','block') THEN
        DELETE FROM fedis.local_follows WHERE follower = actor AND followed = peer;
        IF FOUND AND remote THEN PERFORM fedis.queue_follow(actor,peer,true); END IF;
    ELSIF EXISTS (SELECT FROM fedis.local_blocks
                  WHERE (blocker,blocked) IN ((actor,peer),(peer,actor))) THEN
        RETURN;
    ELSIF op = 'follow' THEN
        needs_approval := needs_approval OR fedis.restricted(actor,'silence');
        INSERT INTO fedis.local_follows VALUES (actor, peer, NOT needs_approval)
            ON CONFLICT DO NOTHING;
        IF FOUND THEN
            INSERT INTO fedis.local_follow_versions AS v VALUES (actor,peer,1)
                ON CONFLICT (follower,followed) DO UPDATE SET generation = v.generation + 1;
            IF remote THEN PERFORM fedis.queue_follow(actor,peer,false); END IF;
        END IF;
    ELSIF op IN ('authorize','reject','pending') THEN
        IF NOT EXISTS (
            SELECT FROM fedis.local_follows JOIN fedis.local_follow_versions USING (follower,followed)
            WHERE follower = peer AND followed = actor AND NOT active
              AND (op = 'pending' OR generation = coalesce(expected,1))
        ) THEN RETURN; END IF;
        IF op = 'authorize' THEN
            UPDATE fedis.local_follows SET active = true WHERE follower = peer AND followed = actor;
        ELSIF op = 'reject' THEN
            DELETE FROM fedis.local_follows WHERE follower = peer AND followed = actor;
        END IF;
        IF remote AND op <> 'pending' THEN
            PERFORM fedis.answer_follow(peer,actor,op='authorize');
        END IF;
    ELSE
        RAISE insufficient_privilege;
    END IF;

    RETURN QUERY SELECT
        (SELECT active FROM fedis.local_follows WHERE follower = actor AND followed = peer),
        (SELECT active FROM fedis.local_follows WHERE follower = peer AND followed = actor),
        EXISTS (SELECT FROM fedis.local_blocks WHERE blocker = actor AND blocked = peer),
        EXISTS (SELECT FROM fedis.local_blocks WHERE blocker = peer AND blocked = actor),
        (SELECT generation FROM fedis.local_follow_versions WHERE follower = actor AND followed = peer),
        (SELECT generation FROM fedis.local_follow_versions WHERE follower = peer AND followed = actor);
END
$$;

CREATE OR REPLACE FUNCTION fedis.alert_visible(dst bigint, src bigint, action text, event bigint, target bigint,
                                   followers_ok boolean, direct_ok boolean)
RETURNS boolean LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT EXISTS (SELECT FROM fedis.accounts WHERE id=dst AND NOT suspended)
        AND EXISTS (SELECT FROM fedis.accounts WHERE id=src AND NOT suspended)
        AND fedis.discoverable_by(src,dst)
        AND NOT EXISTS (SELECT FROM fedis.local_blocks WHERE (blocker,blocked) IN ((dst,src),(src,dst)))
        AND NOT EXISTS (SELECT FROM fedis.notification_mutes WHERE recipient_id=dst AND sender_id=src)
        AND NOT EXISTS (
            SELECT FROM unnest(ARRAY[target,CASE WHEN action IN ('quote','reblog') THEN event END]) item
            WHERE item IS NOT NULL AND NOT EXISTS (
                SELECT FROM fedis.posts p WHERE p.id=item AND p.deleted_at IS NULL
                AND (p.audience IN ('public','unlisted') OR
                    (CASE WHEN p.audience='followers' THEN followers_ok ELSE direct_ok END
                     AND (p.author_id=dst OR EXISTS (SELECT FROM fedis.post_recipients
                            WHERE post_id=item AND account_id=dst)
                        OR (p.audience='followers' AND EXISTS (SELECT FROM fedis.local_follows
                            WHERE follower=dst AND followed=p.author_id AND active)))))
                AND NOT EXISTS (SELECT FROM fedis.notification_mutes m
                    WHERE m.recipient_id=dst AND m.thread_post IS NOT NULL
                      AND m.thread_post IN (SELECT id FROM fedis.alert_thread(item)))
            )
        );
END;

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
          AND (required_scope<>'read:search' OR fedis.discoverable_by(a.id,r.actor))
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
            'spoiler_text',spoiler_text,'sensitive',sensitive OR fedis.media_sensitive(author_id,id,version),'language',language)::text
    FROM facts
    WHERE NOT denied AND CASE audience
        WHEN 'public' THEN true
        WHEN 'unlisted' THEN true
        WHEN 'followers' THEN followers_ok AND (actor=author_id OR recipient OR follows)
        WHEN 'direct' THEN direct_ok AND (actor=author_id OR recipient)
        WHEN 'limited' THEN direct_ok AND (actor=author_id OR recipient)
        ELSE false END;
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
            'sensitive',sensitive OR fedis.media_sensitive(s.author,target,version),'language',language,'account',s.payload::json->'account',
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

CREATE OR REPLACE FUNCTION fedis.local_note(p fedis.posts, actor text) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp SET timezone = 'UTC'
BEGIN ATOMIC
    SELECT jsonb_strip_nulls(jsonb_build_object(
        '@context','https://www.w3.org/ns/activitystreams',
        'type','Note','id',p.object_uri,'url',p.url,'attributedTo',actor,
        -- Never send a protected parent's identifier to a wider audience.
        'inReplyTo',(SELECT object_uri FROM fedis.posts WHERE object_uri=p.reply_to_uri
                     AND audience IN ('public','unlisted') AND deleted_at IS NULL),
        'attachment',fedis.local_documents(p),
        'published',p.published_at,'updated',p.edited_at,'content',p.content_html,
        'summary',p.spoiler_text,'sensitive',p.sensitive OR fedis.media_sensitive(p.author_id,p.id,p.version),
        'contentMap',CASE WHEN p.language IS NOT NULL THEN jsonb_build_object(p.language,p.content_html) END,
        'to',CASE p.audience
            WHEN 'public' THEN ARRAY['https://www.w3.org/ns/activitystreams#Public']
            WHEN 'unlisted' THEN ARRAY[actor || '/followers']
            WHEN 'followers' THEN ARRAY[actor || '/followers']
            ELSE ARRAY[]::text[] END,
        'cc',CASE p.audience
            WHEN 'public' THEN ARRAY[actor || '/followers']
            WHEN 'unlisted' THEN ARRAY['https://www.w3.org/ns/activitystreams#Public']
            ELSE ARRAY[]::text[] END)) || coalesce(fedis.question(p.id),'{}'::jsonb);
END;

CREATE OR REPLACE FUNCTION fedis.feed_page(digest bytea, lo bigint, hi bigint, newer boolean,
    amount integer, target bigint, origin text, hashtag text)
RETURNS TABLE(candidate bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT v.account_id AS actor, coalesce(f.allowed,f.role IN ('manager','owner')) AS followers_ok
        FROM fedis.verify_token(digest) v
        JOIN fedis.user_tokens t ON t.token_digest=digest
        JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=v.account_id
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_followers_only') f
        WHERE v.scopes && ARRAY['read','read:statuses']
        UNION ALL SELECT NULL::bigint,false WHERE digest IS NULL
    ), batch AS MATERIALIZED (
        SELECT p.id FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id CROSS JOIN reader r
        WHERE p.deleted_at IS NULL AND p.id>lo AND (hi IS NULL OR p.id<hi)
          AND (hashtag IS NULL OR (p.audience='public' AND EXISTS (
              SELECT FROM fedis.post_tags t WHERE t.post_id=p.id AND t.tag=fedis.tag_name(hashtag))))
          AND NOT a.suspended AND a.kind IN ('local','remote') AND (origin IS NULL OR a.kind=origin)
          AND NOT EXISTS (SELECT FROM fedis.local_blocks b
              WHERE (b.blocker,b.blocked) IN ((r.actor,a.id),(a.id,r.actor)))
          AND ((target IS NULL AND p.audience='public' AND fedis.discoverable_by(a.id,r.actor)
                 AND NOT EXISTS (SELECT FROM fedis.posts o WHERE o.id=p.boost_of_id
                    AND NOT fedis.discoverable_by(o.author_id,r.actor))) OR
               (p.author_id=target AND (p.audience IN ('public','unlisted') OR
                  (p.audience='followers' AND r.followers_ok AND
                     (r.actor=target OR EXISTS (SELECT FROM fedis.local_follows
                         WHERE follower=r.actor AND followed=target AND active)
                      OR EXISTS (SELECT FROM fedis.post_recipients
                         WHERE post_id=p.id AND account_id=r.actor))))))
        ORDER BY CASE WHEN newer THEN p.id END, p.id DESC
        LIMIT CASE WHEN amount BETWEEN 1 AND 40 THEN amount ELSE 0 END
    )
    SELECT b.id,s.author,s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
           s.followers_access,s.direct_access,s.payload
    FROM batch b LEFT JOIN fedis.status_batch(ARRAY(SELECT id FROM batch),digest) s
      ON b.id=s.post_id
    ORDER BY CASE WHEN newer THEN b.id END, b.id DESC;
END;

CREATE OR REPLACE FUNCTION fedis.home_page(digest bytea, lo bigint, hi bigint, newer boolean, amount integer, skip boolean DEFAULT false)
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
            WHERE fedis.discoverable_by(p.author_id,r.account_id) AND t.tag=f.tag AND p.audience='public' AND p.deleted_at IS NULL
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
        SELECT p.id,p.author_id,retired.gone
        FROM reader r JOIN fedis.posts p ON p.id=target AND p.version=revision
        LEFT JOIN fedis.posts original ON original.id=p.boost_of_id
        CROSS JOIN LATERAL (SELECT p.deleted_at IS NOT NULL OR original.deleted_at IS NOT NULL AS gone) retired
        JOIN fedis.accounts a ON a.id=p.author_id AND NOT a.suspended
        WHERE NOT EXISTS (SELECT FROM fedis.local_blocks b
            WHERE (b.blocker,b.blocked) IN ((r.account_id,p.author_id),(p.author_id,r.account_id)))
        AND (retired.gone OR fedis.include_reply(p,r.account_id,wanted,false,digest))
        AND CASE WHEN wanted IS NULL THEN
            p.author_id=r.account_id OR (
                NOT EXISTS (SELECT FROM fedis.list_members m JOIN fedis.lists l ON l.id=m.list_id
                    WHERE m.owner_id=r.account_id AND m.author_id=p.author_id AND l.exclusive)
                AND (EXISTS (SELECT FROM fedis.local_follows f WHERE f.follower=r.account_id
                            AND f.followed=p.author_id AND f.active)
                    OR (fedis.discoverable_by(p.author_id,r.account_id) AND p.audience='public' AND EXISTS (SELECT FROM fedis.post_tags t
                        JOIN fedis.tag_follows h USING(tag)
                        WHERE t.post_id=p.id AND h.account_id=r.account_id))
                    -- Tags are erased on deletion. Require proof of actual
                    -- delivery on this subscription in the writer.
                    OR retired.gone))
        ELSE (retired.gone OR p.audience IN ('public','unlisted','followers'))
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

CREATE OR REPLACE FUNCTION fedis.account_page(digest bytea, raw text, mode text, followed_only boolean,
    amount integer, skipped integer)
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
        AND skipped BETWEEN 0 AND 1000 AND octet_length(raw) BETWEEN 1 AND 1024) IS NOT TRUE THEN
        RETURN QUERY SELECT 400,NULL::text; RETURN;
    END IF;
    SELECT domain INTO STRICT host FROM fedis.instance WHERE singleton;
    needle := regexp_replace(fedis.fold_tag(btrim(raw)), '^@', '');
    RETURN QUERY
    WITH candidates AS (
        SELECT a.*,i.actor_uri,coalesce(r.handle,a.username) AS acct,
            coalesce(r.handle,a.username || '@' || host) AS qualified
        FROM fedis.accounts a JOIN fedis.account_ids i ON i.id=a.id
        LEFT JOIN fedis.remote_actors r ON r.account_id=a.id
        WHERE NOT a.suspended AND (a.kind='local' OR r.handle IS NOT NULL)
          AND NOT EXISTS (SELECT FROM fedis.local_blocks b
              WHERE (b.blocker,b.blocked) IN ((viewer,a.id),(a.id,viewer)))
          AND (mode='lookup' OR fedis.discoverable_by(a.id,viewer))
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

CREATE OR REPLACE FUNCTION fedis.account_page(digest bytea, raw text, mode text, followed_only boolean,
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
          AND (mode='lookup' OR fedis.discoverable_by(a.id,viewer))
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

CREATE OR REPLACE FUNCTION fedis.tag_page(digest bytea, raw text, exclude_unreviewed boolean,
    amount integer, skipped integer)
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
      AND fedis.discoverable_by(a.id,r.account_id) AND NOT a.suspended AND a.kind<>'instance'
      AND NOT EXISTS (SELECT FROM fedis.local_blocks b
          WHERE (b.blocker,b.blocked) IN ((r.account_id,a.id),(a.id,r.account_id)))
    -- C ordering puts the exact prefix first and never depends on post counts.
    ORDER BY t.tag LIMIT greatest(0,least(amount,40)) OFFSET greatest(0,least(skipped,1000));
END;

CREATE OR REPLACE FUNCTION fedis.tag_page(digest bytea, raw text, exclude_unreviewed boolean,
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
      AND fedis.discoverable_by(a.id,r.account_id) AND NOT a.suspended AND a.kind<>'instance'
      AND NOT EXISTS (SELECT FROM fedis.local_blocks b
          WHERE (b.blocker,b.blocked) IN ((r.account_id,a.id),(a.id,r.account_id)))
    -- C ordering puts the exact prefix first and never depends on post counts.
    ORDER BY t.tag LIMIT greatest(0,least(amount,40)) OFFSET greatest(0,least(skipped,1000));
END;

CREATE OR REPLACE FUNCTION fedis.search_page(digest bytea, scope text, words text, amount integer, skipped integer)
RETURNS TABLE(post_id bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT v.account_id AS actor, fedis.interaction_reader(digest) AS manager
        FROM fedis.verify_token(digest) v
        WHERE v.account_id IS NOT NULL AND 'read'=ANY(v.scopes)
          AND amount BETWEEN 1 AND 40 AND skipped BETWEEN 0 AND 1000
          AND octet_length(words)<=1024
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
    ), matches AS (
        SELECT l.id FROM library l JOIN fedis.post_search d ON d.post_id=l.id
        WHERE scope IN ('both','library') AND NOT d.oversized
          AND ((scope='library' AND words='') OR d.terms @@ plainto_tsquery('simple',words))
        UNION
        SELECT d.post_id FROM fedis.public_search d
        WHERE scope IN ('both','public') AND d.terms @@ plainto_tsquery('simple',words)
    ), page AS MATERIALIZED (
        SELECT m.id FROM reader r CROSS JOIN matches m
        WHERE EXISTS (SELECT FROM fedis.visible_posts(ARRAY[m.id],digest) v WHERE v.viewer=r.actor AND fedis.discoverable_by(v.author,r.actor))
        ORDER BY m.id DESC LIMIT greatest(0,least(amount,40)) OFFSET greatest(0,least(skipped,1000))
    )
    SELECT s.* FROM fedis.status_batch(ARRAY(SELECT id FROM page),digest) s
    ORDER BY s.post_id DESC;
END;

CREATE OR REPLACE FUNCTION fedis.status_search(digest bytea, scope text, filters jsonb, amount integer,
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
                WHEN 'sensitive' THEN p.sensitive OR fedis.media_sensitive(a.id,p.id,p.version)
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
