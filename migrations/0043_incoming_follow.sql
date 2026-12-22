-- Keep request identity after withdrawal. Only the matching live generation
-- grants access or can be withdrawn by Undo.
CREATE TABLE fedis.incoming_follows (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    uri text COLLATE "C" UNIQUE NOT NULL REFERENCES fedis.incoming_activities,
    follower bigint NOT NULL REFERENCES fedis.remote_actors,
    followed bigint NOT NULL REFERENCES fedis.accounts,
    generation bigint NOT NULL,
    response jsonb,
    UNIQUE (follower,followed,generation)
);
REVOKE ALL ON fedis.incoming_follows FROM PUBLIC, fedis_runtime, fedis_operator;
-- A leased Undo can run before its Follow. Scope early cancellations to the
-- sender and, where known, the addressed account. Never reserve the Follow ID.
CREATE TABLE fedis.early_follow_undos (
    uri text COLLATE "C" NOT NULL,
    follower bigint NOT NULL REFERENCES fedis.remote_actors,
    followed bigint REFERENCES fedis.accounts,
    UNIQUE NULLS NOT DISTINCT (uri,follower,followed)
);
REVOKE ALL ON fedis.early_follow_undos FROM PUBLIC, fedis_runtime, fedis_operator;
ALTER TABLE fedis.deliveries
    DROP CONSTRAINT deliveries_check,
    ADD COLUMN reply bigint UNIQUE REFERENCES fedis.incoming_follows,
    ADD CHECK (num_nonnulls(event,message,reply)=1);

CREATE FUNCTION fedis.answer_follow(src bigint, dst bigint, accepted boolean) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    item bigint;
    endpoint text;
BEGIN
    UPDATE fedis.incoming_follows f SET response=jsonb_build_object(
        '@context','https://www.w3.org/ns/activitystreams',
        'id',b.actor_uri || '#decisions/' || gen_random_uuid(),
        'type',CASE WHEN accepted THEN 'Accept' ELSE 'Reject' END,
        'actor',b.actor_uri,
        'object',jsonb_build_object('type','Follow','id',f.uri,
                                    'actor',a.actor_uri,'object',b.actor_uri))
    FROM fedis.local_follow_versions v
    JOIN fedis.account_ids a ON a.id=v.follower
    JOIN fedis.account_ids b ON b.id=v.followed
    JOIN fedis.remote_actors r ON r.account_id=v.follower
    WHERE v.follower=src AND v.followed=dst AND f.follower=src AND f.followed=dst
      AND f.generation=v.generation AND f.response IS NULL
    RETURNING f.id,r.inbox INTO STRICT item,endpoint;
    INSERT INTO fedis.deliveries(reply,inbox) VALUES(item,endpoint);
END
$$;
REVOKE ALL ON FUNCTION fedis.answer_follow(bigint,bigint,boolean) FROM PUBLIC;

-- Run inside the inbox lease transaction.
CREATE FUNCTION fedis.record_follow(work bigint) RETURNS boolean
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
REVOKE ALL ON FUNCTION fedis.record_follow(bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.record_follow(bigint) TO fedis_runtime;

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

ALTER FUNCTION fedis.delivery_target(bigint,bigint,bigint) RENAME TO outbound_target;
REVOKE EXECUTE ON FUNCTION fedis.outbound_target(bigint,bigint,bigint) FROM fedis_runtime;
CREATE FUNCTION fedis.delivery_target(job bigint, token bigint, item bigint)
RETURNS TABLE(author text, actor text, inbox text, activity text, payload text, remaining bigint)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT * FROM fedis.outbound_target(job,token,item)
    UNION ALL
    SELECT f.response->>'actor', a.actor_uri, d.inbox, f.response->>'id', f.response::text,
           floor(extract(epoch FROM j.lease_until-statement_timestamp())*1000)::bigint
    FROM fedis.jobs j
    JOIN fedis.delivery_origins o ON o.id=j.work_id
    JOIN fedis.deliveries d ON d.id=o.current_delivery AND d.origin=o.authority
    JOIN fedis.incoming_follows f ON f.id=d.reply
    JOIN fedis.local_follow_versions v ON v.follower=f.follower AND v.followed=f.followed AND v.generation=f.generation
    JOIN fedis.remote_actors r ON r.account_id=f.follower AND r.inbox=d.inbox
    JOIN fedis.account_ids a ON a.id=f.follower
    JOIN fedis.accounts sender ON sender.id=f.followed AND NOT sender.suspended
    JOIN fedis.accounts recipient ON recipient.id=f.follower AND NOT recipient.suspended
    WHERE j.id=job AND j.kind='deliver' AND j.generation=token AND j.lease_until>statement_timestamp()
      AND d.id=item AND d.outcome='pending'
      AND NOT EXISTS (SELECT FROM fedis.local_blocks
          WHERE (blocker,blocked) IN ((f.follower,f.followed),(f.followed,f.follower)))
      AND (f.response->>'type'='Reject' OR EXISTS (
          SELECT FROM fedis.local_follows live WHERE live.follower=f.follower
          AND live.followed=f.followed AND live.active))
$$;
REVOKE ALL ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) FROM PUBLIC, fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) TO fedis_runtime;
