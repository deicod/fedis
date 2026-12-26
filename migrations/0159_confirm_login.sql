-- One browser, one person: repeat a login inside the web client.

-- A stale login can also be repeated with the password. The session stays with
-- its person until the second factor renews it.
ALTER TABLE fedis.browser_sessions DROP CONSTRAINT browser_sessions_check3,
    ADD CONSTRAINT pending_same_person CHECK (pending_user = user_id);

CREATE OR REPLACE FUNCTION fedis.begin_mfa(identifier bytea, login text, verified text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    person bigint;
BEGIN
    SELECT id INTO person FROM fedis.users
    WHERE email = login AND state = 'active' AND active_password = verified FOR SHARE;
    IF NOT FOUND THEN RETURN false; END IF;
    IF EXISTS (SELECT FROM fedis.browser_sessions WHERE digest = identifier AND user_id <> person) THEN
        RETURN false;
    END IF;
    PERFORM 1 FROM fedis.use_session(identifier);
    IF NOT FOUND THEN RETURN false; END IF;
    UPDATE fedis.browser_sessions SET pending_user = person,
        pending_until = least(clock_timestamp() + interval '5 minutes', idle_until, ends_at)
    WHERE digest = identifier;
    RETURN FOUND;
END
$$;

-- Call after use_session in the same transaction, which locks the session. The
-- web client acts for the person of its grant. A login of somebody else in the
-- same browser, for example to approve an app, ends here and gets null. Commit
-- in both cases.
CREATE FUNCTION fedis.own_access(person bigint, browser bytea, web bytea) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    remembered bigint;
    owner bigint;
    confirmed jsonb;
BEGIN
    SELECT id, user_id INTO remembered, owner FROM fedis.browser_grants
        WHERE digest = web AND least(idle_until, ends_at) > clock_timestamp();
    IF owner <> person THEN
        DELETE FROM fedis.browser_sessions WHERE digest = browser;
        RETURN NULL;
    END IF;
    -- A login repeated after the session had expired belongs to the same entry.
    UPDATE fedis.browser_sessions SET grant_id = remembered
        WHERE digest = browser AND grant_id IS DISTINCT FROM remembered AND remembered IS NOT NULL;
    -- How long the last complete login still permits changes
    SELECT jsonb_build_object('passkey', s.method = 'passkey', 'seconds', left_over) INTO confirmed
        FROM fedis.browser_sessions s, floor(extract(epoch FROM
            s.authenticated_at + interval '5 minutes' - clock_timestamp())) left_over
        WHERE s.digest = browser AND left_over > 0;
    RETURN (fedis.access_list(person, browser, web)::jsonb || jsonb_build_object(
        'email', (SELECT email FROM fedis.users WHERE id = person), 'confirmed', confirmed))::text;
END
$$;

REVOKE ALL ON FUNCTION fedis.own_access(bigint,bytea,bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.own_access(bigint,bytea,bytea) TO fedis_runtime;
