ALTER TABLE fedis.accounts ADD COLUMN locked boolean NOT NULL DEFAULT false;

-- Pending and active are mutually exclusive. Readers must require active.
CREATE TABLE fedis.local_follows (
    follower bigint NOT NULL REFERENCES fedis.accounts,
    followed bigint NOT NULL REFERENCES fedis.accounts,
    active boolean NOT NULL,
    PRIMARY KEY (follower, followed),
    CHECK (follower <> followed)
);
CREATE INDEX followers_by_account ON fedis.local_follows(followed, active);
REVOKE ALL ON fedis.local_follows FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.local_follow(digest bytea, peer bigint, approve boolean)
RETURNS TABLE (outgoing boolean, incoming boolean)
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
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
      AND t.scopes && ARRAY['write','write:follows','follow']
    FOR SHARE;
    IF NOT FOUND OR actor = peer OR NOT EXISTS (
        SELECT FROM fedis.permission_inputs(person, member, actor, 'manage_follows')
        WHERE coalesce(allowed, role IN ('manager','owner'))
    ) THEN
        RAISE insufficient_privilege;
    END IF;

    SELECT locked INTO needs_approval FROM fedis.accounts
        WHERE id = peer AND kind = 'local' AND NOT suspended FOR SHARE;
    IF NOT FOUND THEN RETURN; END IF;
    IF approve THEN
        UPDATE fedis.local_follows SET active = true
            WHERE follower = peer AND followed = actor AND NOT active;
        IF NOT FOUND THEN RETURN; END IF;
    ELSE
        INSERT INTO fedis.local_follows VALUES (actor, peer, NOT needs_approval)
            ON CONFLICT DO NOTHING;
    END IF;
    RETURN QUERY SELECT
        (SELECT active FROM fedis.local_follows WHERE follower = actor AND followed = peer),
        (SELECT active FROM fedis.local_follows WHERE follower = peer AND followed = actor);
END
$$;
REVOKE ALL ON FUNCTION fedis.local_follow(bytea,bigint,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.local_follow(bytea,bigint,boolean) TO fedis_runtime;
