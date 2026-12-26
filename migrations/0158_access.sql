-- What a person sees and ends on one page: ways to sign in, browsers and apps.
-- No row holds a network address. Last use is kept to the hour.
ALTER TABLE fedis.passkeys
    ADD COLUMN id bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
    ADD COLUMN name text CHECK (char_length(name) BETWEEN 1 AND 50),
    ADD COLUMN created_at timestamptz;
-- Older keys keep an unknown date.
ALTER TABLE fedis.passkeys ALTER COLUMN created_at SET DEFAULT clock_timestamp();

ALTER TABLE fedis.browser_grants
    ADD COLUMN name text CHECK (char_length(name) BETWEEN 1 AND 50);
-- A session shares the ID sequence of grants, so one ID names either. The grant
-- of the same browser is no foreign key: a session outlives a grant that made
-- room, and no lock on a grant ever waits for a session.
ALTER TABLE fedis.browser_sessions
    ADD COLUMN id bigint UNIQUE NOT NULL
        DEFAULT nextval(pg_get_serial_sequence('fedis.browser_grants', 'id')),
    ADD COLUMN grant_id bigint,
    ADD COLUMN name text CHECK (char_length(name) BETWEEN 1 AND 50);

ALTER TABLE fedis.issued_tokens ADD COLUMN used_at timestamptz;
CREATE OR REPLACE VIEW fedis.user_tokens AS SELECT * FROM fedis.issued_tokens
    WHERE expires_at IS NULL OR expires_at > clock_timestamp();

-- The caller asks at most once an hour for each bearer. Browsers have their own
-- date. Never wait for a request that holds the token.
CREATE FUNCTION fedis.note_use(digest bytea) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    PERFORM 1 FROM fedis.user_tokens WHERE token_digest = digest AND application_id <> 0
        AND used_at IS DISTINCT FROM date_trunc('hour', clock_timestamp(), 'UTC')
        FOR NO KEY UPDATE NOWAIT;
    IF FOUND THEN
        UPDATE fedis.user_tokens SET used_at = date_trunc('hour', clock_timestamp(), 'UTC')
            WHERE token_digest = digest;
    END IF;
END
$$;

DROP FUNCTION fedis.start_session(bytea);
CREATE FUNCTION fedis.start_session(identifier bytea, label text DEFAULT NULL) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    issued timestamptz := clock_timestamp();
BEGIN
    DELETE FROM fedis.browser_sessions WHERE digest IN (
        SELECT digest FROM fedis.browser_sessions WHERE least(idle_until, ends_at) <= issued
        LIMIT 32 FOR UPDATE SKIP LOCKED
    );
    INSERT INTO fedis.browser_sessions(digest, idle_until, ends_at, name)
    VALUES (identifier, issued + interval '30 minutes', issued + interval '12 hours', label);
END
$$;

DROP FUNCTION fedis.remember_browser(bytea,bytea,bytea);
CREATE FUNCTION fedis.remember_browser(browser bytea, previous bytea, replacement bytea,
    label text DEFAULT NULL)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    person bigint;
    issued timestamptz;
    remembered bigint;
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
    INSERT INTO fedis.browser_grants(digest, user_id, idle_until, ends_at, name)
        VALUES (replacement, person, issued + interval '30 days', issued + interval '400 days', label)
        RETURNING id INTO remembered;
    UPDATE fedis.browser_sessions SET grant_id = remembered WHERE digest = browser;
    RETURN true;
END
$$;

-- Call after open_browser in the same transaction, which holds the grant.
-- Browsers signed in before this migration get their name here.
CREATE FUNCTION fedis.name_browser(web bytea, label text) RETURNS void
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    UPDATE fedis.browser_grants SET name = label
        WHERE digest = web AND label IS NOT NULL AND name IS DISTINCT FROM label;
END;

-- Call after use_session in the same transaction. The browser asking comes
-- first. Its grant counts even if this session began on an older page.
CREATE FUNCTION fedis.access_list(person bigint, browser bytea, web bytea) RETURNS text
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH remembered AS (
        SELECT g.id, g.name, g.idle_until - interval '30 days' AS used,
            coalesce(g.digest = web, false) AS here
        FROM fedis.browser_grants g
        WHERE g.user_id = person AND least(g.idle_until, g.ends_at) > clock_timestamp()
    ), entries AS (
        SELECT r.id, r.name, r.used, r.here, true AS lasting FROM remembered r
        UNION ALL
        SELECT coalesce((SELECT r.id FROM remembered r WHERE r.here AND s.digest = browser),
                (SELECT r.id FROM remembered r WHERE r.id = s.grant_id), s.id),
            s.name, s.idle_until - interval '30 minutes', s.digest = browser, false
        FROM fedis.browser_sessions s
        WHERE s.user_id = person AND least(s.idle_until, s.ends_at) > clock_timestamp()
    ), browsers AS (
        SELECT e.id, coalesce(max(e.name) FILTER (WHERE e.lasting), max(e.name)) AS name,
            max(e.used) AS used, bool_or(e.here) AS here
        FROM entries e GROUP BY e.id
    ), keys AS (
        SELECT k.second_factor, jsonb_agg(jsonb_build_object('id', k.id::text, 'name', k.name,
            'created_at', to_char(k.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"'))
            ORDER BY k.id) AS listed
        FROM fedis.passkeys k WHERE k.user_id = person GROUP BY k.second_factor
    ), connected AS (
        SELECT t.application_id, t.membership_id, a.name, p.username, max(t.used_at) AS used,
            array_agg(DISTINCT scope ORDER BY scope) AS scopes
        FROM fedis.account_memberships m
        JOIN fedis.user_tokens t ON t.membership_id = m.id
        JOIN fedis.oauth_applications a ON a.id = t.application_id
        JOIN fedis.accounts p ON p.id = m.account_id
        CROSS JOIN LATERAL unnest(t.scopes) scope
        WHERE m.user_id = person AND a.id <> 0 AND t.grant_generation = a.grant_generation
            AND t.scopes <@ a.scopes
        GROUP BY t.application_id, t.membership_id, a.name, p.username
    ), apps AS (
        SELECT * FROM connected c
        ORDER BY c.used DESC NULLS LAST, c.application_id DESC, c.membership_id LIMIT 500
    )
    SELECT jsonb_build_object(
        'browsers', (SELECT coalesce(jsonb_agg(jsonb_build_object('id', b.id::text, 'name', b.name,
                'used_at', to_char(b.used AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24":00:00Z"'),
                'current', b.here) ORDER BY b.here DESC, b.used DESC, b.id DESC), '[]') FROM browsers b),
        'passkeys', coalesce((SELECT k.listed FROM keys k WHERE NOT k.second_factor), '[]'),
        'security_keys', coalesce((SELECT k.listed FROM keys k WHERE k.second_factor), '[]'),
        'password', u.active_password IS NOT NULL,
        'authenticator', u.totp IS NOT NULL,
        'recovery_codes', cardinality(u.recovery_codes),
        'apps', (SELECT coalesce(jsonb_agg(jsonb_build_object('app', a.application_id::text,
                'membership', a.membership_id::text, 'name', a.name, 'username', a.username,
                'scopes', a.scopes,
                'used_at', to_char(a.used AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24":00:00Z"'))
                ORDER BY a.used DESC NULLS LAST, a.application_id DESC, a.membership_id), '[]')
            FROM apps a),
        'more_apps', (SELECT count(*) > 500 FROM connected)
    )::text FROM fedis.users u WHERE u.id = person;
END;

-- Return an HTTP status. Lock the user, then sessions, then grants. Logins and
-- code exchanges share the user row, so whichever comes first is complete.
CREATE FUNCTION fedis.change_access(browser bytea, web bytea, operation text,
    item bigint DEFAULT NULL, member bigint DEFAULT NULL, label text DEFAULT NULL)
RETURNS integer LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    person bigint;
    u fedis.users;
    own bigint[];
    passkeys bigint;
    factors bigint;
    changed bigint;
BEGIN
    -- As with disablement, cleanup must see a login that committed during the wait.
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'read committed required';
    END IF;
    SELECT user_id INTO person FROM fedis.browser_sessions WHERE digest = browser;
    PERFORM 1 FROM fedis.users WHERE id = person FOR UPDATE;
    PERFORM 1 FROM fedis.use_session(browser) WHERE owner_id = person AND fresh;
    IF NOT FOUND THEN RETURN 403; END IF;
    SELECT * INTO STRICT u FROM fedis.users WHERE id = person;

    IF operation = 'name_key' THEN
        UPDATE fedis.passkeys SET name = label WHERE id = item AND user_id = person;
        RETURN CASE WHEN FOUND THEN 204 ELSE 404 END;

    ELSIF operation IN ('remove_key', 'remove_authenticator', 'remove_password') THEN
        IF (CASE operation
            WHEN 'remove_key' THEN NOT EXISTS (
                SELECT FROM fedis.passkeys WHERE id = item AND user_id = person)
            WHEN 'remove_authenticator' THEN u.totp IS NULL
            ELSE u.active_password IS NULL END) THEN
            RETURN 404;
        END IF;
        -- Count what would be left. A password needs a second factor, and
        -- neither of them opens anything alone.
        SELECT count(*) FILTER (WHERE NOT second_factor), count(*) FILTER (WHERE second_factor)
            INTO passkeys, factors FROM fedis.passkeys
            WHERE user_id = person AND NOT (operation = 'remove_key' AND id = item);
        IF u.totp IS NOT NULL AND operation <> 'remove_authenticator' THEN
            factors := factors + 1;
        END IF;
        IF operation = 'remove_password' OR u.active_password IS NULL THEN factors := 0; END IF;
        IF passkeys = 0 AND factors = 0 THEN RETURN 409; END IF;

        IF operation = 'remove_key' THEN
            DELETE FROM fedis.passkeys WHERE id = item AND user_id = person;
        ELSIF operation = 'remove_authenticator' THEN
            UPDATE fedis.users SET totp = NULL, totp_step = NULL WHERE id = person;
        ELSE
            DELETE FROM fedis.passkeys WHERE user_id = person AND second_factor;
            UPDATE fedis.users SET totp = NULL, totp_step = NULL, staged_password = NULL,
                staged_session = NULL, staged_totp = NULL WHERE id = person;
        END IF;
        -- This also cancels every login that waits for its second factor.
        IF factors = 0 AND u.active_password IS NOT NULL THEN
            UPDATE fedis.users SET active_password = NULL WHERE id = person;
        END IF;

    ELSIF operation IN ('end_browser', 'end_browsers') THEN
        SELECT ARRAY[s.id, s.grant_id, (SELECT id FROM fedis.browser_grants
                WHERE digest = web AND user_id = person)]
            INTO STRICT own FROM fedis.browser_sessions s WHERE digest = browser;
        IF operation = 'end_browser' AND item = ANY(own) THEN RETURN 409; END IF;
        DELETE FROM fedis.browser_sessions WHERE user_id = person AND digest <> browser
            AND (operation = 'end_browsers' OR item IN (id, grant_id));
        GET DIAGNOSTICS changed = ROW_COUNT;
        DELETE FROM fedis.browser_grants WHERE user_id = person
            AND (id = ANY(own)) IS NOT TRUE AND (operation = 'end_browsers' OR id = item);
        IF operation = 'end_browser' AND changed = 0 AND NOT FOUND THEN RETURN 404; END IF;

    ELSIF operation IN ('revoke_app', 'revoke_apps') THEN
        -- A code on its way to the app would otherwise bring the access back.
        DELETE FROM fedis.authorization_codes c USING fedis.account_memberships m
            WHERE c.membership_id = m.id AND m.user_id = person
            AND (operation = 'revoke_apps' OR (c.application_id = item AND m.id = member));
        GET DIAGNOSTICS changed = ROW_COUNT;
        DELETE FROM fedis.user_tokens t USING fedis.account_memberships m
            WHERE t.membership_id = m.id AND m.user_id = person AND t.application_id <> 0
            AND (operation = 'revoke_apps' OR (t.application_id = item AND m.id = member));
        IF operation = 'revoke_app' AND changed = 0 AND NOT FOUND THEN RETURN 404; END IF;

    ELSE
        RAISE EXCEPTION 'unknown operation';
    END IF;
    RETURN 204;
END
$$;

REVOKE ALL ON FUNCTION fedis.note_use(bytea), fedis.name_browser(bytea,text),
    fedis.start_session(bytea,text),
    fedis.remember_browser(bytea,bytea,bytea,text), fedis.access_list(bigint,bytea,bytea),
    fedis.change_access(bytea,bytea,text,bigint,bigint,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.note_use(bytea), fedis.name_browser(bytea,text),
    fedis.start_session(bytea,text),
    fedis.remember_browser(bytea,bytea,bytea,text), fedis.access_list(bigint,bytea,bytea),
    fedis.change_access(bytea,bytea,text,bigint,bigint,text) TO fedis_runtime;
