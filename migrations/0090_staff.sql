-- A membership selects a profile. Its role never grants staff authority.
CREATE TABLE fedis.staff_profiles (
    user_id bigint PRIMARY KEY REFERENCES fedis.users,
    membership_id bigint UNIQUE NOT NULL REFERENCES fedis.account_memberships ON DELETE CASCADE,
    appointed_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE fedis.staff_permissions (
    user_id bigint REFERENCES fedis.staff_profiles ON DELETE CASCADE,
    action text COLLATE "C" CHECK (action IN
        ('read_report','assign_report','resolve_report','moderate_post','moderate_account',
         'warn','manage_domain','review_appeal','read_audit')),
    target text COLLATE "C" CHECK (length(target) BETWEEN 1 AND 253),
    PRIMARY KEY (user_id, action, target)
);
REVOKE ALL ON fedis.staff_profiles, fedis.staff_permissions FROM PUBLIC, fedis_runtime, fedis_operator;

-- Replace the whole appointment. Serialize with login, consent, exchange
-- and protected operations. Never promote a previously issued admin grant.
CREATE FUNCTION fedis.set_staff(person bigint, member bigint, actions text[], targets text[])
RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    previous_member bigint;
    active boolean;
BEGIN
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'read committed required';
    END IF;
    SELECT state = 'active' INTO STRICT active FROM fedis.users WHERE id = person FOR UPDATE;
    IF member IS NOT NULL THEN
        PERFORM 1 FROM fedis.account_memberships m JOIN fedis.accounts a ON a.id = m.account_id
            WHERE m.id = member AND m.user_id = person AND NOT a.suspended FOR SHARE;
        IF NOT FOUND OR NOT active OR coalesce(cardinality(actions),0) NOT BETWEEN 1 AND 1024
            OR cardinality(actions) IS DISTINCT FROM cardinality(targets) THEN
            RAISE EXCEPTION 'invalid appointment';
        END IF;
    END IF;
    DELETE FROM fedis.staff_profiles WHERE user_id = person RETURNING membership_id INTO previous_member;
    DELETE FROM fedis.authorization_codes c WHERE c.membership_id IN (previous_member, member)
        AND EXISTS (SELECT FROM unnest(c.scopes) s WHERE s LIKE 'admin:%');
    DELETE FROM fedis.user_tokens t WHERE t.membership_id IN (previous_member, member)
        AND EXISTS (SELECT FROM unnest(t.scopes) s WHERE s LIKE 'admin:%');
    IF member IS NOT NULL THEN
        INSERT INTO fedis.staff_profiles(user_id, membership_id) VALUES (person, member);
        INSERT INTO fedis.staff_permissions SELECT person, unnest(actions), unnest(targets);
    END IF;
END
$$;
REVOKE ALL ON FUNCTION fedis.set_staff(bigint,bigint,text[],text[]) FROM PUBLIC, fedis_runtime;
GRANT EXECUTE ON FUNCTION fedis.set_staff(bigint,bigint,text[],text[]) TO fedis_operator;

-- Require fresh verification after appointment for direct use and OAuth consent.
CREATE FUNCTION fedis.staff_session(browser bytea, member bigint)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    verified timestamptz;
    appointed timestamptz;
    deadline timestamptz;
    checked timestamptz;
BEGIN
    SELECT s.authenticated_at, p.appointed_at, least(s.idle_until, s.ends_at)
        INTO verified, appointed, deadline FROM fedis.browser_sessions s
        JOIN fedis.staff_profiles p USING (user_id)
        JOIN fedis.users u ON u.id = p.user_id
        JOIN fedis.account_memberships m ON m.id = p.membership_id AND m.user_id = p.user_id
        JOIN fedis.accounts a ON a.id = m.account_id
        WHERE s.digest = browser AND p.membership_id = member AND u.state = 'active'
            AND NOT a.suspended FOR SHARE;
    checked := clock_timestamp();
    RETURN FOUND AND verified > appointed AND verified <= checked
        AND checked < least(deadline, verified + interval '5 minutes');
END
$$;
REVOKE ALL ON FUNCTION fedis.staff_session(bytea,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.staff_session(bytea,bigint) TO fedis_runtime;

-- Called inside the protected transaction with a server-selected operation
-- and the target derived from the locked resource. Return the human actor.
CREATE FUNCTION fedis.authorize_staff(bearer bytea, browser bytea, op text, subject text)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    person bigint;
    profile fedis.staff_profiles;
    required text;

BEGIN
    IF (bearer IS NULL) = (browser IS NULL)
        OR current_setting('transaction_isolation') <> 'read committed' THEN RETURN NULL; END IF;
    IF browser IS NOT NULL THEN
        SELECT user_id INTO person FROM fedis.browser_sessions WHERE digest = browser;
    ELSE
        SELECT m.user_id INTO person FROM fedis.user_tokens t
            JOIN fedis.account_memberships m ON m.id = t.membership_id WHERE t.token_digest = bearer;
    END IF;
    PERFORM 1 FROM fedis.users WHERE id = person AND state = 'active' FOR SHARE;
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT p.* INTO profile FROM fedis.staff_profiles p
        JOIN fedis.staff_permissions g USING (user_id)
        JOIN fedis.account_memberships m ON m.id = p.membership_id AND m.user_id = p.user_id
        JOIN fedis.accounts a ON a.id = m.account_id
        WHERE p.user_id = person AND NOT a.suspended AND g.action = op AND g.target = subject
        FOR SHARE;
    IF NOT FOUND THEN RETURN NULL; END IF;

    IF browser IS NOT NULL THEN
        IF fedis.staff_session(browser, profile.membership_id) THEN RETURN person; END IF;
        RETURN NULL;
    END IF;

    required := CASE
        WHEN op = 'read_report' THEN 'admin:read:reports'
        WHEN op IN ('assign_report','resolve_report') THEN 'admin:write:reports'
        WHEN op IN ('moderate_post','moderate_account','warn') THEN 'admin:write:accounts'
        WHEN op = 'manage_domain' THEN 'admin:write:domain_blocks'
        WHEN op = 'review_appeal' THEN 'admin:write:appeals'
        WHEN op = 'read_audit' THEN 'admin:read:audit'
    END;
    PERFORM 1 FROM fedis.user_tokens t JOIN fedis.oauth_applications a ON a.id = t.application_id
        WHERE t.token_digest = bearer AND t.membership_id = profile.membership_id
          AND t.grant_generation = a.grant_generation AND t.scopes <@ a.scopes
          AND t.scopes && ARRAY[required, split_part(required, ':', 1) || ':' || split_part(required, ':', 2)]
        FOR SHARE;
    IF FOUND THEN RETURN person; END IF;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.authorize_staff(bytea,bytea,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.authorize_staff(bytea,bytea,text,text) TO fedis_runtime;
