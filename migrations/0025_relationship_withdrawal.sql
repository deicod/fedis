DROP FUNCTION fedis.local_follow(bytea,bigint,boolean);

CREATE TABLE fedis.local_blocks (
    blocker bigint NOT NULL REFERENCES fedis.accounts,
    blocked bigint NOT NULL REFERENCES fedis.accounts,
    PRIMARY KEY (blocker, blocked),
    CHECK (blocker <> blocked)
);

-- Retain just the last generation per directed pair after withdrawal.
CREATE TABLE fedis.local_follow_versions (
    follower bigint NOT NULL REFERENCES fedis.accounts,
    followed bigint NOT NULL REFERENCES fedis.accounts,
    generation bigint NOT NULL CHECK (generation > 0),
    PRIMARY KEY (follower, followed)
);
INSERT INTO fedis.local_follow_versions SELECT follower, followed, 1 FROM fedis.local_follows;
REVOKE ALL ON fedis.local_blocks, fedis.local_follow_versions
    FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.local_relationship(digest bytea, peer bigint, op text, expected bigint)
RETURNS TABLE (outgoing boolean, incoming boolean, blocking boolean, blocked_by boolean,
               outgoing_id bigint, incoming_id bigint)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    person bigint;
    member bigint;
    needs_approval boolean;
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

    SELECT locked INTO needs_approval FROM fedis.accounts
        WHERE id = peer AND kind = 'local' AND NOT suspended FOR SHARE;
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
        DELETE FROM fedis.local_follows
            WHERE (follower,followed) IN ((actor,peer),(peer,actor));
    ELSIF op = 'unfollow' THEN
        DELETE FROM fedis.local_follows WHERE follower = actor AND followed = peer;
    ELSIF EXISTS (SELECT FROM fedis.local_blocks
                  WHERE (blocker,blocked) IN ((actor,peer),(peer,actor))) THEN
        RETURN;
    ELSIF op = 'follow' THEN
        INSERT INTO fedis.local_follows VALUES (actor, peer, NOT needs_approval)
            ON CONFLICT DO NOTHING;
        IF FOUND THEN
            INSERT INTO fedis.local_follow_versions AS v VALUES (actor,peer,1)
                ON CONFLICT (follower,followed) DO UPDATE SET generation = v.generation + 1;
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
REVOKE ALL ON FUNCTION fedis.local_relationship(bytea,bigint,text,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.local_relationship(bytea,bigint,text,bigint) TO fedis_runtime;
