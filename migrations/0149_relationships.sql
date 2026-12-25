-- Lists of people page by this key, so that a removed entry leaves a usable
-- cursor behind. Existing blocks keep the order in which they are stored.
ALTER TABLE fedis.local_blocks ADD COLUMN page_id bigint GENERATED ALWAYS AS IDENTITY;
CREATE UNIQUE INDEX blocks_by_age ON fedis.local_blocks(blocker,page_id);
CREATE INDEX followers_by_age ON fedis.local_follows(followed,page_id) WHERE active;
CREATE INDEX following_by_age ON fedis.local_follows(follower,page_id) WHERE active;

-- A request that waited for a while still becomes the newest follower.
CREATE OR REPLACE FUNCTION fedis.mark_activation() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    NEW.activation := pg_current_xact_id();
    NEW.active_since := clock_timestamp();
    NEW.page_id := nextval(pg_get_serial_sequence('fedis.local_follows','page_id'));
    RETURN NEW;
END
$$;

-- An accepted follow already has an Accept in the queue or on its way. The
-- Reject that ends it later is a second delivery about the same follow.
ALTER TABLE fedis.deliveries ADD COLUMN removal boolean NOT NULL DEFAULT false,
    ADD CHECK (reply IS NOT NULL OR NOT removal),
    DROP CONSTRAINT deliveries_reply_key,
    ADD CONSTRAINT deliveries_reply_key UNIQUE (reply,removal);

-- The follow of a remote person has just been deleted. Their server learns it,
-- whether they were still waiting or had been accepted.
CREATE FUNCTION fedis.end_incoming_follow(src bigint, dst bigint, accepted boolean) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF accepted THEN
        INSERT INTO fedis.deliveries(reply,removal,inbox)
        SELECT f.id,true,r.inbox FROM fedis.incoming_follows f
        JOIN fedis.local_follow_versions v USING (follower,followed,generation)
        JOIN fedis.remote_actors r ON r.account_id=f.follower
        WHERE f.follower=src AND f.followed=dst AND f.response->>'type'='Accept';
    ELSE
        PERFORM fedis.answer_follow(src,dst,false);
    END IF;
END
$$;
REVOKE ALL ON FUNCTION fedis.end_incoming_follow(bigint,bigint,boolean) FROM PUBLIC;

-- An Accept needs the follow it speaks of. A Reject stays true after a block,
-- but a newer follow has its own answer.
DO $$
DECLARE
    definition text := pg_get_functiondef('fedis.live_target(bigint,bigint,bigint)'::regprocedure);
    edit record;
    changed text;
BEGIN
    FOR edit IN SELECT * FROM (VALUES
        ($a$SELECT f.response->>'actor', a.actor_uri, d.inbox, f.response->>'id', f.response::text,$a$,
         $a$SELECT answer->>'actor', a.actor_uri, d.inbox, answer->>'id', answer::text,$a$),
        ($a$    JOIN fedis.remote_actors r ON r.account_id=f.follower AND r.inbox=d.inbox$a$,
         $a$    CROSS JOIN LATERAL (SELECT CASE WHEN d.removal THEN f.response || jsonb_build_object(
        'type','Reject','id',(f.response->>'id') || '/removal') ELSE f.response END) reply(answer)
    JOIN fedis.remote_actors r ON r.account_id=f.follower AND r.inbox=d.inbox$a$),
        ($a$      AND NOT EXISTS (SELECT FROM fedis.local_blocks
          WHERE (blocker,blocked) IN ((f.follower,f.followed),(f.followed,f.follower)))
      AND (f.response->>'type'='Reject' OR EXISTS ($a$,
         $a$      AND (answer->>'type'='Reject' OR EXISTS ($a$),
        ($a$          AND live.followed=f.followed AND live.active))$a$,
         $a$          AND live.followed=f.followed AND live.active)
          AND NOT EXISTS (SELECT FROM fedis.local_blocks
              WHERE (blocker,blocked) IN ((f.follower,f.followed),(f.followed,f.follower))))$a$)
    ) e(old,new) LOOP
        changed := replace(definition,edit.old,edit.new);
        IF changed=definition THEN RAISE EXCEPTION 'unknown body of live_target'; END IF;
        definition := changed;
    END LOOP;
    EXECUTE definition;
END
$$;

-- What the acting profile and somebody else are to each other. Every read and
-- every command answers with it.
CREATE FUNCTION fedis.relationship(viewer bigint, peer bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT jsonb_build_object('id',peer::text,
        'following',o.active IS TRUE,'requested',o.active IS FALSE,
        'showing_reblogs',o.active IS NOT NULL,'notifying',coalesce(o.notify,false),
        'languages',NULL,
        'followed_by',i.active IS TRUE,'requested_by',i.active IS FALSE,
        'blocking',EXISTS (SELECT FROM fedis.local_blocks WHERE blocker=viewer AND blocked=peer),
        'blocked_by',EXISTS (SELECT FROM fedis.local_blocks WHERE blocker=peer AND blocked=viewer),
        'muting',false,'muting_notifications',false,'muting_expires_at',NULL,
        'domain_blocking',false,'endorsed',false,'note','')
    FROM (SELECT) pair
    LEFT JOIN fedis.local_follows o ON o.follower=viewer AND o.followed=peer
    LEFT JOIN fedis.local_follows i ON i.follower=peer AND i.followed=viewer;
END;
REVOKE ALL ON FUNCTION fedis.relationship(bigint,bigint) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.read_relationships(digest bytea, peers bigint[], with_suspended boolean)
RETURNS SETOF text LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT fedis.relationship(v.account_id,p.id)::text
    FROM fedis.verify_token(digest) v
    CROSS JOIN unnest(peers) WITH ORDINALITY p(id,n)
    JOIN fedis.effective_accounts a ON a.id=p.id AND (with_suspended OR NOT a.suspended)
    WHERE v.account_id IS NOT NULL AND v.scopes && ARRAY['read','read:follows','follow']
      AND cardinality(peers)<=80 AND a.kind IN ('local','remote')
    ORDER BY p.n;
END;

-- The body so far came from several migrations. This is all of it, with the two
-- commands that take something back and the choice of alerts.
DROP FUNCTION fedis.local_relationship(bytea,bigint,text,bigint);
CREATE FUNCTION fedis.local_relationship(digest bytea, peer bigint, op text, expected bigint,
    alerts boolean) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    person bigint;
    member bigint;
    needs_approval boolean;
    remote boolean;
    accepted boolean;
    blocks boolean := op IN ('block','unblock');
    withdraws boolean := op IN ('unfollow','unblock','remove_from_followers');
BEGIN
    PERFORM fedis.lock_profiles(digest,ARRAY[peer]);
    -- Lock the live grant and membership through the write. Override changes
    -- also lock the membership and invalidate the grant (migration 0022).
    SELECT m.account_id, m.user_id, m.id INTO actor, person, member
    FROM fedis.user_tokens t
    JOIN fedis.oauth_applications a ON a.id = t.application_id
    JOIN fedis.account_memberships m ON m.id = t.membership_id
    JOIN fedis.users u ON u.id = m.user_id
    JOIN fedis.effective_accounts p ON p.id = m.account_id
    WHERE t.token_digest = digest AND t.grant_generation = a.grant_generation
      AND u.state = 'active' AND NOT p.suspended AND t.scopes <@ a.scopes
      AND t.scopes && CASE WHEN blocks THEN ARRAY['write','write:blocks','follow']
                            ELSE ARRAY['write','write:follows','follow'] END
    FOR SHARE;
    IF NOT FOUND OR actor = peer OR NOT EXISTS (
        SELECT FROM fedis.permission_inputs(person, member, actor,
            CASE WHEN blocks THEN 'manage_blocks' ELSE 'manage_follows' END)
        WHERE coalesce(allowed, role IN ('manager','owner'))
    ) THEN
        RAISE insufficient_privilege;
    END IF;

    -- Nobody can start anything with a suspended profile. What the acting
    -- profile decided about it earlier can still be taken back, except for
    -- following a local one.
    SELECT p.locked OR p.kind='remote', p.kind='remote' INTO needs_approval, remote
    FROM fedis.effective_accounts p
    WHERE p.id = peer AND (p.kind='local' OR (p.kind='remote'
          AND EXISTS (SELECT FROM fedis.remote_actors WHERE account_id=peer)))
      AND (NOT p.suspended OR (withdraws AND (p.kind='remote' OR op<>'unfollow')))
    FOR SHARE;
    IF NOT FOUND THEN RETURN NULL; END IF;

    -- Both directions share a lock even when no relationship exists yet.
    -- The following queries need fresh snapshots after waiting for it.
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'relationship operations require read committed';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(
        least(actor,peer)::text || ':' || greatest(actor,peer)::text, 0));

    IF op = 'block' THEN
        INSERT INTO fedis.local_blocks VALUES (actor,peer) ON CONFLICT DO NOTHING;
    ELSIF op = 'unblock' THEN
        DELETE FROM fedis.local_blocks WHERE blocker = actor AND blocked = peer;
    ELSIF NOT withdraws AND EXISTS (SELECT FROM fedis.local_blocks
                  WHERE (blocker,blocked) IN ((actor,peer),(peer,actor))) THEN
        RETURN NULL;
    END IF;

    IF op IN ('unfollow','block') THEN
        DELETE FROM fedis.local_follows WHERE follower = actor AND followed = peer;
        IF FOUND AND remote THEN PERFORM fedis.queue_follow(actor,peer,true); END IF;
    END IF;
    IF op IN ('remove_from_followers','block') THEN
        -- Only a block ends a request as well. Otherwise it waits for an answer.
        DELETE FROM fedis.local_follows WHERE follower = peer AND followed = actor
            AND (active OR op = 'block') RETURNING active INTO accepted;
        IF FOUND AND remote THEN PERFORM fedis.end_incoming_follow(peer,actor,accepted); END IF;
    ELSIF op = 'follow' THEN
        needs_approval := needs_approval OR fedis.restricted(actor,'silence');
        INSERT INTO fedis.local_follows(follower,followed,active,notify)
            VALUES (actor, peer, NOT needs_approval, coalesce(alerts,false)) ON CONFLICT DO NOTHING;
        IF FOUND THEN
            INSERT INTO fedis.local_follow_versions AS v VALUES (actor,peer,1)
                ON CONFLICT (follower,followed) DO UPDATE SET generation = v.generation + 1;
            IF remote THEN PERFORM fedis.queue_follow(actor,peer,false); END IF;
        ELSE
            -- Without a choice the earlier one stays.
            UPDATE fedis.local_follows SET notify = alerts
                WHERE follower = actor AND followed = peer AND notify <> alerts;
        END IF;
    ELSIF op IN ('authorize','reject','pending') THEN
        IF NOT EXISTS (
            SELECT FROM fedis.local_follows JOIN fedis.local_follow_versions USING (follower,followed)
            WHERE follower = peer AND followed = actor AND NOT active
              AND (op = 'pending' OR generation = coalesce(expected,1))
        ) THEN RETURN NULL; END IF;
        IF op = 'authorize' THEN
            UPDATE fedis.local_follows SET active = true WHERE follower = peer AND followed = actor;
        ELSIF op = 'reject' THEN
            DELETE FROM fedis.local_follows WHERE follower = peer AND followed = actor;
        END IF;
        IF remote AND op <> 'pending' THEN
            PERFORM fedis.answer_follow(peer,actor,op='authorize');
        END IF;
    ELSIF op NOT IN ('unfollow','unblock') THEN
        RAISE insufficient_privilege;
    END IF;

    -- Both sides of a waiting request see which one it is.
    RETURN (fedis.relationship(actor,peer) || jsonb_build_object(
        'request_id',(SELECT generation::text FROM fedis.local_follow_versions
            JOIN fedis.local_follows USING (follower,followed)
            WHERE follower = actor AND followed = peer AND NOT active),
        'requested_by_id',(SELECT generation::text FROM fedis.local_follow_versions
            JOIN fedis.local_follows USING (follower,followed)
            WHERE follower = peer AND followed = actor AND NOT active)))::text;
END
$$;
REVOKE ALL ON FUNCTION fedis.local_relationship(bytea,bigint,text,bigint,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.local_relationship(bytea,bigint,text,bigint,boolean) TO fedis_runtime;

-- Only members who may change a list can read it, as with follow requests. The
-- public card leaves out suspended people. Their key still moves the cursor.
CREATE FUNCTION fedis.related_people(digest bytea, lo bigint, hi bigint, newer boolean,
    amount integer, list text) RETURNS TABLE(candidate bigint, payload text)
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan AS $$
DECLARE
    viewer bigint;
BEGIN
    SELECT v.account_id INTO viewer FROM fedis.verify_token(digest) v
    JOIN fedis.user_tokens t ON t.token_digest=digest
    JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=v.account_id
    CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,v.account_id,
        CASE list WHEN 'blocks' THEN 'manage_blocks' ELSE 'manage_follows' END) p
    WHERE v.scopes && CASE list WHEN 'blocks' THEN ARRAY['read','read:blocks','follow']
                                ELSE ARRAY['read','read:accounts'] END
      AND coalesce(p.allowed,p.role IN ('manager','owner'));
    IF NOT FOUND THEN RAISE insufficient_privilege; END IF;

    -- One query for all of them would read whole lists instead of an index.
    IF list='followers' THEN
        RETURN QUERY SELECT f.page_id, fedis.profile_card(f.follower,NULL,NULL)
        FROM fedis.local_follows f
        WHERE f.followed=viewer AND f.active AND amount BETWEEN 1 AND 40
          AND f.page_id>lo AND (hi IS NULL OR f.page_id<hi)
        ORDER BY CASE WHEN newer THEN f.page_id END, f.page_id DESC LIMIT amount;
    ELSIF list='following' THEN
        RETURN QUERY SELECT f.page_id, fedis.profile_card(f.followed,NULL,NULL)
        FROM fedis.local_follows f
        WHERE f.follower=viewer AND f.active AND amount BETWEEN 1 AND 40
          AND f.page_id>lo AND (hi IS NULL OR f.page_id<hi)
        ORDER BY CASE WHEN newer THEN f.page_id END, f.page_id DESC LIMIT amount;
    ELSIF list='blocks' THEN
        RETURN QUERY SELECT b.page_id, fedis.profile_card(b.blocked,NULL,NULL)
        FROM fedis.local_blocks b
        WHERE b.blocker=viewer AND amount BETWEEN 1 AND 40
          AND b.page_id>lo AND (hi IS NULL OR b.page_id<hi)
        ORDER BY CASE WHEN newer THEN b.page_id END, b.page_id DESC LIMIT amount;
    END IF;
END
$$;
REVOKE ALL ON FUNCTION fedis.related_people(bytea,bigint,bigint,boolean,integer,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.related_people(bytea,bigint,bigint,boolean,integer,text) TO fedis_runtime;
