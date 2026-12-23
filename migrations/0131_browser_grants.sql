-- Application 0 stands for the instance's own pages. Without a callback or a
-- known secret nobody can request consent, exchange a code or revoke for it.
-- The runtime cannot choose an application ID and operators cannot enroll it.
ALTER TABLE fedis.oauth_applications
    DROP CONSTRAINT oauth_applications_callbacks_check,
    ADD CONSTRAINT oauth_applications_callbacks_check
        CHECK ((id = 0) = (cardinality(callbacks) = 0)),
    ADD CONSTRAINT own_pages_not_enrolled CHECK (id <> 0 OR NOT confidential);
INSERT INTO fedis.oauth_applications(id, client_id, secret_digest, name, callbacks, scopes)
    OVERRIDING SYSTEM VALUE
    VALUES (0, 'fedis-web', decode(repeat('00', 32), 'hex'), 'Fedis', '{}',
        ARRAY['read','write','follow','push']);

-- One signed-in browser. It only yields bearers and never counts as a login.
CREATE TABLE fedis.browser_grants (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    digest bytea UNIQUE NOT NULL CHECK (octet_length(digest) = 32),
    user_id bigint NOT NULL REFERENCES fedis.users,
    idle_until timestamptz NOT NULL,
    ends_at timestamptz NOT NULL
);
CREATE INDEX grant_owner ON fedis.browser_grants(user_id);
CREATE INDEX grant_expiry ON fedis.browser_grants(least(idle_until, ends_at));
REVOKE ALL ON fedis.browser_grants FROM PUBLIC, fedis_runtime, fedis_operator;

-- Enforce expiry in one place. Every function reads the view under the old
-- name. Only issuance and cleanup below use the table. Functions with a parsed
-- body keep following the renamed table, but all of them also call verify_token.
ALTER TABLE fedis.user_tokens RENAME TO issued_tokens;
ALTER TABLE fedis.issued_tokens
    ALTER COLUMN code_digest DROP NOT NULL,
    ALTER COLUMN callback DROP NOT NULL,
    ADD COLUMN grant_id bigint REFERENCES fedis.browser_grants ON DELETE CASCADE,
    ADD COLUMN expires_at timestamptz,
    -- Other clients keep their tokens until revocation. Ours always expire.
    ADD CONSTRAINT token_origin CHECK (CASE WHEN application_id = 0
        THEN num_nulls(grant_id, expires_at) = 0 AND num_nonnulls(code_digest, callback, s256) = 0
        ELSE num_nulls(code_digest, callback) = 0 AND num_nonnulls(grant_id, expires_at) = 0 END);
CREATE INDEX tokens_by_grant ON fedis.issued_tokens(grant_id, created_at);
CREATE VIEW fedis.user_tokens AS SELECT * FROM fedis.issued_tokens
    WHERE expires_at IS NULL OR expires_at > clock_timestamp();
REVOKE ALL ON fedis.user_tokens FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE OR REPLACE FUNCTION fedis.verify_token(digest bytea)
RETURNS TABLE (id bigint, name text, website text, account_id bigint,
               username text, actor_uri text, scopes text[])
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT a.id, a.name, a.website, NULL::bigint, NULL::text, NULL::text, NULL::text[]
    FROM fedis.verify_app_token(digest) a
    UNION ALL
    SELECT a.id, a.name, a.website, p.id, p.username, i.actor_uri, t.scopes
    FROM fedis.user_tokens t
    JOIN fedis.oauth_applications a ON a.id = t.application_id
    JOIN fedis.account_memberships m ON m.id = t.membership_id
    JOIN fedis.users u ON u.id = m.user_id
    JOIN fedis.accounts p ON p.id = m.account_id
    JOIN fedis.account_ids i ON i.id = p.id
    WHERE t.token_digest = digest AND t.grant_generation = a.grant_generation
      AND u.state = 'active' AND NOT p.suspended AND t.scopes <@ a.scopes;
END;

-- Disablement changes the state and account recovery replaces the handle.
-- Both hold the user row, so an open that already committed is visible here.
CREATE FUNCTION fedis.end_browser_grants() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    DELETE FROM fedis.browser_grants WHERE user_id = NEW.id;
    RETURN NULL;
END
$$;
CREATE TRIGGER end_grants AFTER UPDATE OF state, passkey_handle ON fedis.users
FOR EACH ROW WHEN (NEW.state <> 'active' OR NEW.passkey_handle <> OLD.passkey_handle)
EXECUTE FUNCTION fedis.end_browser_grants();

-- Lock the user, then the session, then grants, as every caller below does.
CREATE FUNCTION fedis.remember_browser(browser bytea, previous bytea, replacement bytea)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    person bigint;
    issued timestamptz;
BEGIN
    -- use_session only shares the user row. Take it exclusively beforehand, so
    -- parallel sign-ins of one person count each other's grants.
    PERFORM 1 FROM fedis.users u JOIN fedis.browser_sessions s ON s.user_id = u.id
        WHERE s.digest = browser FOR NO KEY UPDATE OF u;
    SELECT owner_id INTO person FROM fedis.use_session(browser);
    IF person IS NULL THEN RETURN false; END IF;
    issued := clock_timestamp();
    DELETE FROM fedis.browser_grants WHERE id IN (
        SELECT id FROM fedis.browser_grants WHERE least(idle_until, ends_at) <= issued
        LIMIT 32 FOR UPDATE SKIP LOCKED
    );
    -- The browser gives up its previous grant, even that of another person.
    DELETE FROM fedis.browser_grants WHERE digest = previous;
    DELETE FROM fedis.browser_grants WHERE id IN (
        SELECT id FROM fedis.browser_grants WHERE user_id = person
        ORDER BY idle_until DESC, id DESC OFFSET 31
    );
    INSERT INTO fedis.browser_grants(digest, user_id, idle_until, ends_at)
        VALUES (replacement, person, issued + interval '30 days', issued + interval '400 days');
    RETURN true;
END
$$;

-- No row means the grant ended. A null member means that no bearer was issued,
-- because the chosen profile is out of reach or the person has to choose one.
CREATE FUNCTION fedis.open_browser(web bytea, chosen bigint, bearer bytea)
RETURNS TABLE(person bigint, member bigint, seconds integer)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    g fedis.browser_grants;
    issued timestamptz;
BEGIN
    SELECT user_id INTO person FROM fedis.browser_grants WHERE digest = web;
    PERFORM 1 FROM fedis.users WHERE id = person AND state = 'active' FOR SHARE;
    IF NOT FOUND THEN RETURN; END IF;
    -- One grant opens one bearer at a time, so parallel tabs respect the limit.
    SELECT * INTO g FROM fedis.browser_grants WHERE digest = web FOR UPDATE;
    IF NOT FOUND THEN RETURN; END IF;
    IF clock_timestamp() >= least(g.idle_until, g.ends_at) THEN
        DELETE FROM fedis.browser_grants WHERE id = g.id;
        RETURN;
    END IF;
    IF chosen IS NULL THEN
        SELECT min(m.membership_id) INTO chosen
            FROM fedis.active_memberships(person) m HAVING count(*) = 1;
    END IF;
    -- Hold the membership and profile against removal, demotion and suspension.
    SELECT m.id INTO member FROM fedis.account_memberships m
        JOIN fedis.accounts a ON a.id = m.account_id
        WHERE m.id = chosen AND m.user_id = person AND NOT a.suspended FOR SHARE;
    issued := clock_timestamp();
    UPDATE fedis.browser_grants SET idle_until = issued + interval '30 days' WHERE id = g.id;
    IF member IS NOT NULL THEN
        DELETE FROM fedis.issued_tokens WHERE grant_id = g.id AND (expires_at <= issued
            OR token_digest IN (SELECT token_digest FROM fedis.issued_tokens
                WHERE grant_id = g.id ORDER BY created_at DESC, token_digest OFFSET 31));
        -- Spell out the scopes. The application may later hold more for staff.
        INSERT INTO fedis.issued_tokens(token_digest, membership_id, application_id,
                grant_generation, scopes, grant_id, expires_at)
            SELECT bearer, member, a.id, a.grant_generation,
                ARRAY['read','write','follow','push'], g.id,
                least(issued + interval '1 hour', g.ends_at)
            FROM fedis.oauth_applications a WHERE a.id = 0
            RETURNING floor(extract(epoch FROM expires_at - issued)) INTO seconds;
    END IF;
    RETURN NEXT;
END
$$;

-- Permissions need the role defaults that live in Rust. Put the acting profile
-- first, so the limit can never hide it.
CREATE FUNCTION fedis.member_profiles(person bigint, acting bigint)
RETURNS TABLE(membership_id bigint, account text, role text, exceptions text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT m.membership_id, fedis.alert_account(m.account_id, false)::text, m.role,
        (SELECT coalesce(jsonb_object_agg(p.permission, p.allowed), '{}')
            FROM fedis.membership_permissions p WHERE p.membership_id = m.membership_id)::text
    FROM fedis.active_memberships(person) m
    ORDER BY m.membership_id IS DISTINCT FROM acting, m.membership_id LIMIT 100;
END;

-- Signing out leaves neither credential behind, whichever page asks for it.
CREATE FUNCTION fedis.sign_out(browser bytea, web bytea) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    ended boolean := fedis.logout(browser);
BEGIN
    DELETE FROM fedis.browser_grants WHERE digest = web;
    RETURN ended;
END
$$;
REVOKE ALL ON FUNCTION fedis.end_browser_grants(), fedis.remember_browser(bytea,bytea,bytea),
    fedis.open_browser(bytea,bigint,bytea), fedis.member_profiles(bigint,bigint),
    fedis.sign_out(bytea,bytea) FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION fedis.logout(bytea) FROM fedis_runtime;
GRANT EXECUTE ON FUNCTION fedis.remember_browser(bytea,bytea,bytea),
    fedis.open_browser(bytea,bigint,bytea), fedis.member_profiles(bigint,bigint),
    fedis.sign_out(bytea,bytea) TO fedis_runtime;
