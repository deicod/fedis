ALTER TABLE fedis.account_decisions DROP CONSTRAINT account_decisions_action_check,
    ADD CHECK (action IN ('none','sensitive','silence','suspend'));

-- Keep the existing live checks on accounts.suspended. Preserve pre-upgrade
-- restrictions independently of any new staff decision.
ALTER TABLE fedis.accounts ADD COLUMN origin_suspended boolean NOT NULL DEFAULT false;
UPDATE fedis.accounts SET origin_suspended=true WHERE suspended;

-- Only a validated actor fetch may change the remote origin's state.
-- Take the same account lock as account_action before reading decisions.
CREATE FUNCTION fedis.cache_origin_actor(actor text, username text, host text,
    kid text, pem text, individual text, shared text, withheld boolean)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    profile bigint;
    fresh boolean;
    hidden boolean;
BEGIN
    IF current_setting('transaction_isolation') <> 'read committed'
        OR host COLLATE "C" !~ '^[a-z0-9.-]+$' OR host LIKE '%.'
        OR NOT starts_with(actor,'https://'||host||'/')
        OR NOT EXISTS (SELECT FROM fedis.instance WHERE singleton AND domain<>host)
        THEN RAISE EXCEPTION 'invalid remote origin'; END IF;
    SELECT account_id, created INTO STRICT profile, fresh
    FROM fedis.reserve_account_id(actor, floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint);
    IF fresh THEN
        INSERT INTO fedis.accounts(id,kind,username) VALUES(profile,'remote',username);
    ELSE
        PERFORM FROM fedis.accounts WHERE id=profile AND kind='remote' FOR UPDATE;
        IF NOT FOUND THEN RETURN NULL; END IF;
    END IF;
    hidden := withheld OR fedis.restricted(profile,'suspend');
    UPDATE fedis.accounts SET origin_suspended=withheld,suspended=hidden WHERE id=profile;
    IF hidden THEN RETURN NULL; END IF;
    RETURN fedis.cache_actor(actor,username,host,kid,pem,individual,shared);
END
$$;
REVOKE ALL ON FUNCTION fedis.cache_origin_actor(text,text,text,text,text,text,text,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.cache_origin_actor(text,text,text,text,text,text,text,boolean) TO fedis_runtime;

CREATE TABLE fedis.actor_updates (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    account_id bigint NOT NULL REFERENCES fedis.accounts,
    suspended boolean NOT NULL,
    audience pg_snapshot NOT NULL,
    after_id bigint NOT NULL DEFAULT 0,
    last_id bigint NOT NULL
);
CREATE INDEX ON fedis.actor_updates(account_id,id DESC);
REVOKE ALL ON fedis.actor_updates FROM PUBLIC, fedis_runtime, fedis_operator;

-- account_action already locks the profile through authorization, decision
-- and audit. Only effective changes need a new federation revision.
CREATE FUNCTION fedis.apply_suspension() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    hidden boolean;
    work bigint;
BEGIN
    hidden := fedis.restricted(NEW.account_id,'suspend');
    UPDATE fedis.accounts SET suspended=origin_suspended OR hidden
        WHERE id=NEW.account_id AND suspended<>(origin_suspended OR hidden) AND kind='local';
    IF NOT FOUND THEN
        UPDATE fedis.accounts SET suspended=origin_suspended OR hidden
            WHERE id=NEW.account_id AND kind='remote';
        RETURN NULL;
    END IF;
    IF hidden THEN
        DELETE FROM fedis.authorization_codes c USING fedis.account_memberships m
            WHERE c.membership_id=m.id AND m.account_id=NEW.account_id;
        DELETE FROM fedis.user_tokens t USING fedis.account_memberships m
            WHERE t.membership_id=m.id AND m.account_id=NEW.account_id;
        DELETE FROM fedis.owner_proofs p USING fedis.account_memberships m
            WHERE p.membership_id=m.id AND m.account_id=NEW.account_id;
    END IF;
    INSERT INTO fedis.actor_updates(account_id,suspended,audience,last_id)
        SELECT NEW.account_id,hidden,pg_current_snapshot(),coalesce(max(follower),0)
        FROM fedis.local_follows WHERE followed=NEW.account_id AND active
        RETURNING id INTO work;
    PERFORM fedis.enqueue('actor_update',work);
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.apply_suspension() FROM PUBLIC;
CREATE TRIGGER apply_suspension AFTER INSERT OR UPDATE OF reversed_at ON fedis.account_decisions
    FOR EACH ROW WHEN (NEW.action='suspend') EXECUTE FUNCTION fedis.apply_suspension();

ALTER TABLE fedis.deliveries
    DROP CONSTRAINT deliveries_check,
    ADD COLUMN actor_update bigint REFERENCES fedis.actor_updates,
    ADD COLUMN follower bigint REFERENCES fedis.remote_actors,
    ADD COLUMN activation xid8,
    ADD CHECK (num_nonnulls(event,message,reply,retirement,like_message,quote_request,vote,flag,actor_update)=1),
    ADD CHECK (num_nonnulls(actor_update,follower,activation) IN (0,3));

-- Grant only the original follow, at the same personal inbox. Reuse this
-- predicate for expansion and for every attempt, including the TLS recheck.
CREATE FUNCTION fedis.actor_route(subject bigint, recipient bigint)
RETURNS TABLE(inbox text,activation xid8)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT r.inbox,f.activation FROM fedis.local_follows f
    JOIN fedis.remote_actors r ON r.account_id=f.follower
    JOIN fedis.accounts a ON a.id=r.account_id AND NOT a.suspended
    JOIN fedis.account_ids i ON i.id=a.id
    WHERE f.followed=subject AND f.follower=recipient AND f.active
      AND starts_with(r.inbox,'https://'||split_part(i.actor_uri,'/',3)||'/')
      AND NOT EXISTS (SELECT FROM fedis.local_blocks
          WHERE (blocker,blocked) IN ((subject,recipient),(recipient,subject)))
$$;
REVOKE ALL ON FUNCTION fedis.actor_route(bigint,bigint) FROM PUBLIC;

CREATE FUNCTION fedis.expand_actor_update(job bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    event fedis.actor_updates;
    page bigint[];
BEGIN
    IF NOT fedis.lock_job(job,token) THEN RAISE insufficient_privilege; END IF;
    SELECT u.* INTO STRICT event FROM fedis.actor_updates u JOIN fedis.jobs j ON j.work_id=u.id
        WHERE j.id=job AND j.kind='actor_update' FOR UPDATE OF u;
    IF EXISTS (SELECT FROM fedis.actor_updates WHERE account_id=event.account_id AND id>event.id)
        THEN RETURN false; END IF;
    page := ARRAY(SELECT follower FROM fedis.local_follows WHERE followed=event.account_id
        AND active AND follower>event.after_id AND follower<=event.last_id ORDER BY follower LIMIT 64);
    INSERT INTO fedis.deliveries(actor_update,follower,inbox,activation)
        SELECT event.id,peer,r.inbox,r.activation FROM unnest(page) peer
        CROSS JOIN LATERAL fedis.actor_route(event.account_id,peer) r
        WHERE pg_visible_in_snapshot(r.activation,event.audience);
    IF cardinality(page)<64 THEN RETURN false; END IF;
    UPDATE fedis.actor_updates SET after_id=page[64] WHERE id=event.id;
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION fedis.expand_actor_update(bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.expand_actor_update(bigint,bigint) TO fedis_runtime;

ALTER FUNCTION fedis.delivery_target(bigint,bigint,bigint) RENAME TO ordinary_target;
REVOKE ALL ON FUNCTION fedis.ordinary_target(bigint,bigint,bigint) FROM fedis_runtime;
CREATE FUNCTION fedis.delivery_target(job bigint, token bigint, item bigint)
RETURNS TABLE(author text, actor text, inbox text, activity text, payload text, remaining bigint)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT t.* FROM fedis.ordinary_target(job,token,item) t
    WHERE NOT EXISTS (SELECT FROM fedis.account_ids i JOIN fedis.accounts a USING(id)
        WHERE i.actor_uri IN (t.author,t.actor) AND a.suspended)
    UNION ALL
    SELECT sender.actor_uri,recipient.actor_uri,d.inbox,uri,
        jsonb_build_object('@context',jsonb_build_array('https://www.w3.org/ns/activitystreams',
            'https://w3id.org/security/v1','{"suspended":"http://joinmastodon.org/ns#suspended"}'::jsonb),
            'type','Update','id',uri,'actor',sender.actor_uri,'to',sender.actor_uri||'/followers',
            'object',jsonb_build_object('type','Person','id',sender.actor_uri,
                'preferredUsername',a.username,'suspended',a.suspended,'manuallyApprovesFollowers',a.locked,
                'inbox',sender.actor_uri||'/inbox','outbox',sender.actor_uri||'/outbox',
                'followers',sender.actor_uri||'/followers','following',sender.actor_uri||'/following',
                'endpoints',jsonb_build_object('sharedInbox','https://'||doma.domain||'/inbox')))::text,
        floor(extract(epoch FROM j.lease_until-statement_timestamp())*1000)::bigint
    FROM fedis.jobs j
    JOIN fedis.delivery_origins o ON o.id=j.work_id
    JOIN fedis.deliveries d ON d.id=o.current_delivery AND d.origin=o.authority
    JOIN fedis.actor_updates u ON u.id=d.actor_update
    JOIN fedis.accounts a ON a.id=u.account_id AND a.kind='local' AND a.suspended=u.suspended
    JOIN fedis.account_ids sender ON sender.id=a.id
    JOIN fedis.account_ids recipient ON recipient.id=d.follower
    JOIN LATERAL fedis.actor_route(a.id,d.follower) r ON r.inbox=d.inbox AND r.activation=d.activation
    CROSS JOIN fedis.instance doma
    CROSS JOIN LATERAL (SELECT sender.actor_uri||'#updates/'||u.id AS uri) activity_id
    WHERE j.id=job AND j.kind='deliver' AND j.generation=token AND j.lease_until>statement_timestamp()
      AND d.id=item AND d.outcome='pending' AND doma.singleton
      AND NOT EXISTS (SELECT FROM fedis.actor_updates WHERE account_id=a.id AND id>u.id)
$$;
REVOKE ALL ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) FROM PUBLIC, fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) TO fedis_runtime;

-- A hidden actor cannot be fetched or used for ordinary signing. Allow
-- only a current actor Update delivery to obtain its sealed signing key.
CREATE FUNCTION fedis.update_signer(sender_uri text, candidate bytea, job bigint, token bigint, item bigint)
RETURNS TABLE(domain text, handle text, application boolean, sealed bytea)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
BEGIN
    SELECT i.domain,a.username,false INTO domain,handle,application
    FROM fedis.delivery_target(job,token,item) t
    JOIN fedis.deliveries d ON d.id=item
    JOIN fedis.actor_updates u ON u.id=d.actor_update
    JOIN fedis.accounts a ON a.id=u.account_id
    CROSS JOIN fedis.instance i WHERE i.singleton AND t.author=$1;
    IF NOT FOUND THEN RETURN; END IF;
    IF candidate IS NOT NULL THEN
        INSERT INTO fedis.actor_keys AS k VALUES ($1,candidate)
        ON CONFLICT (actor_uri) DO SELECT RETURNING k.sealed INTO sealed;
    ELSE
        SELECT k.sealed INTO sealed FROM fedis.actor_keys k WHERE k.actor_uri=$1;
    END IF;
    RETURN NEXT;
END
$$;
REVOKE ALL ON FUNCTION fedis.update_signer(text,bytea,bigint,bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.update_signer(text,bytea,bigint,bigint,bigint) TO fedis_runtime;
