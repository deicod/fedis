-- Persist the original Follow independently of the live relationship.
CREATE TABLE fedis.follow_messages (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    follower bigint NOT NULL REFERENCES fedis.accounts,
    followed bigint NOT NULL REFERENCES fedis.remote_actors,
    generation bigint NOT NULL,
    undo boolean NOT NULL,
    payload jsonb NOT NULL,
    UNIQUE (follower,followed,generation,undo)
);
CREATE UNIQUE INDEX follow_uri ON fedis.follow_messages ((payload->>'id') COLLATE "C");
REVOKE ALL ON fedis.follow_messages FROM PUBLIC, fedis_runtime, fedis_operator;
ALTER TABLE fedis.deliveries
    ALTER COLUMN event DROP NOT NULL,
    ADD COLUMN message bigint UNIQUE REFERENCES fedis.follow_messages,
    ADD CHECK (num_nonnulls(event,message)=1);

CREATE FUNCTION fedis.queue_follow(src bigint, dst bigint, cancel boolean) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    version bigint;
    sender text;
    recipient text;
    endpoint text;
    original jsonb;
    activity jsonb;
    item bigint;
BEGIN
    SELECT v.generation, a.actor_uri, b.actor_uri, r.inbox
    INTO STRICT version, sender, recipient, endpoint
    FROM fedis.local_follow_versions v
    JOIN fedis.account_ids a ON a.id=v.follower
    JOIN fedis.account_ids b ON b.id=v.followed
    JOIN fedis.remote_actors r ON r.account_id=b.id
    WHERE v.follower=src AND v.followed=dst;

    IF cancel THEN
        SELECT payload INTO STRICT original FROM fedis.follow_messages
        WHERE follower=src AND followed=dst AND generation=version AND NOT undo;
        activity := jsonb_build_object('type','Undo','actor',sender,
            'id',(original->>'id') || '/undo','object',original - '@context');
    ELSE
        activity := jsonb_build_object('type','Follow','actor',sender,
            'id',sender || '#follows/' || gen_random_uuid(),'object',recipient);
    END IF;
    INSERT INTO fedis.follow_messages(follower,followed,generation,undo,payload)
        VALUES(src,dst,version,cancel,activity ||
            jsonb_build_object('@context','https://www.w3.org/ns/activitystreams'))
        RETURNING id INTO item;
    INSERT INTO fedis.deliveries(message,inbox) VALUES(item,endpoint);
END
$$;
REVOKE ALL ON FUNCTION fedis.queue_follow(bigint,bigint,boolean) FROM PUBLIC;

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
          AND (kind='local' OR (kind='remote' AND op IN ('follow','unfollow','block')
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

-- Reserve activity IDs across Creates and decisions alike.
ALTER TABLE fedis.incoming_activities ALTER COLUMN note DROP NOT NULL;

-- As with record_create, call inside Lease::finish using the verified receipt.
CREATE FUNCTION fedis.record_follow_decision(work bigint) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    receipt fedis.inbox;
    doc jsonb;
    ref jsonb;
    request fedis.follow_messages;
    origin text;
    base text;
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
       OR coalesce(doc->>'type','') NOT IN ('Accept','Reject')
       OR jsonb_typeof(doc->'id') IS DISTINCT FROM 'string'
       OR NOT starts_with(doc->>'id',origin || '/')
       OR octet_length(doc->>'id') > 2048 OR (doc->>'id') COLLATE "C" ~ '[[:space:][:cntrl:]]'
    THEN RETURN false; END IF;

    SELECT * INTO request FROM fedis.follow_messages
    WHERE NOT undo AND (payload->>'id') COLLATE "C" =
        CASE WHEN jsonb_typeof(ref)='string' THEN ref #>> '{}' ELSE ref->>'id' END;
    IF NOT FOUND OR request.payload->'object' IS DISTINCT FROM doc->'actor'
       OR (jsonb_typeof(ref)<>'string' AND NOT ref @> (request.payload - '@context'))
       OR split_part(receipt.target,'?',1) NOT IN
           (base || '/inbox',(request.payload->>'actor') || '/inbox')
    THEN RETURN false; END IF;

    PERFORM pg_advisory_xact_lock(hashtextextended(
        least(request.follower,request.followed)::text || ':' ||
        greatest(request.follower,request.followed)::text, 0));
    IF NOT EXISTS (
        SELECT FROM fedis.local_follows f JOIN fedis.local_follow_versions v USING(follower,followed)
        JOIN fedis.accounts a ON a.id=f.follower AND NOT a.suspended
        JOIN fedis.accounts b ON b.id=f.followed AND NOT b.suspended
        WHERE f.follower=request.follower AND f.followed=request.followed
          AND NOT f.active AND v.generation=request.generation
          AND NOT EXISTS (SELECT FROM fedis.local_blocks
              WHERE (blocker,blocked) IN ((a.id,b.id),(b.id,a.id)))
        FOR UPDATE OF f
    ) THEN RETURN false; END IF;
    INSERT INTO fedis.incoming_activities VALUES
        (doc->>'id',NULL,sha256(convert_to(doc::text,'UTF8'))) ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN false; END IF;
    IF doc->>'type'='Accept' THEN
        UPDATE fedis.local_follows SET active=true
        WHERE follower=request.follower AND followed=request.followed;
    ELSE
        DELETE FROM fedis.local_follows
        WHERE follower=request.follower AND followed=request.followed;
    END IF;
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION fedis.record_follow_decision(bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.record_follow_decision(bigint) TO fedis_runtime;

ALTER FUNCTION fedis.delivery_target(bigint,bigint,bigint) RENAME TO create_target;
REVOKE EXECUTE ON FUNCTION fedis.create_target(bigint,bigint,bigint) FROM fedis_runtime;
CREATE FUNCTION fedis.delivery_target(job bigint, token bigint, item bigint)
RETURNS TABLE(author text, actor text, inbox text, activity text, payload text, remaining bigint)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT * FROM fedis.create_target(job,token,item)
    UNION ALL
    SELECT m.payload->>'actor', b.actor_uri, d.inbox, m.payload->>'id', m.payload::text,
           floor(extract(epoch FROM j.lease_until-statement_timestamp())*1000)::bigint
    FROM fedis.jobs j
    JOIN fedis.delivery_origins o ON o.id=j.work_id
    JOIN fedis.deliveries d ON d.id=o.current_delivery AND d.origin=o.authority
    JOIN fedis.follow_messages m ON m.id=d.message
    JOIN fedis.remote_actors r ON r.account_id=m.followed AND r.inbox=d.inbox
    JOIN fedis.account_ids b ON b.id=m.followed
    JOIN fedis.accounts sender ON sender.id=m.follower AND NOT sender.suspended
    JOIN fedis.accounts recipient ON recipient.id=m.followed AND NOT recipient.suspended
    WHERE j.id=job AND j.kind='deliver' AND j.generation=token AND j.lease_until>statement_timestamp()
      AND d.id=item AND d.outcome='pending'
      AND CASE WHEN m.undo THEN
          -- Mastodon undoes by pair. Never retry after sending a newer Follow.
          NOT EXISTS (SELECT FROM fedis.follow_messages newer
                      JOIN fedis.deliveries sent ON sent.message=newer.id
                      WHERE newer.follower=m.follower AND newer.followed=m.followed
                        AND newer.generation>m.generation AND sent.attempts>0)
      ELSE EXISTS (
          SELECT FROM fedis.local_follows f JOIN fedis.local_follow_versions v USING(follower,followed)
          WHERE f.follower=m.follower AND f.followed=m.followed
            AND NOT f.active AND v.generation=m.generation
            AND NOT EXISTS (SELECT FROM fedis.local_blocks
                WHERE (blocker,blocked) IN ((m.follower,m.followed),(m.followed,m.follower)))
      ) END
$$;
REVOKE ALL ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) FROM PUBLIC, fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) TO fedis_runtime;
