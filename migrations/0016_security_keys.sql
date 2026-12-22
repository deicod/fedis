-- Share the credential ID namespace and per-user limit, never the login policy.
ALTER TABLE fedis.passkeys ADD COLUMN second_factor boolean NOT NULL DEFAULT false;

CREATE OR REPLACE FUNCTION fedis.login_key(handle text, credential bytea)
RETURNS TABLE(person bigint, material text)
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s'
BEGIN ATOMIC
    SELECT u.id, k.passkey FROM fedis.users u JOIN fedis.passkeys k ON k.user_id = u.id
    WHERE u.passkey_handle = handle::uuid AND k.credential_id = credential AND u.state = 'active'
        AND NOT k.second_factor
    FOR SHARE OF u FOR UPDATE OF k;
END;

-- Replacing even the same password proof requires a new assertion.
CREATE TRIGGER replace_pending BEFORE UPDATE OF pending_user ON fedis.browser_sessions
FOR EACH ROW EXECUTE FUNCTION fedis.clear_ceremony();

CREATE FUNCTION fedis.clear_staged_key() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    DELETE FROM fedis.passkey_challenges WHERE session_digest = OLD.staged_session AND ceremony LIKE 'key:%';
    RETURN NEW;
END
$$;
CREATE TRIGGER replace_staged BEFORE UPDATE OF staged_password ON fedis.users
FOR EACH ROW WHEN (OLD.staged_session IS NOT NULL) EXECUTE FUNCTION fedis.clear_staged_key();

CREATE FUNCTION fedis.security_context(identifier bytea, enrolling boolean)
RETURNS TABLE(person bigint, login text, handle text, exclusions bytea[], materials text[])
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    u fedis.users;
    s fedis.browser_sessions;
    checked timestamptz;
BEGIN
    SELECT CASE WHEN enrolling THEN user_id ELSE pending_user END INTO person
        FROM fedis.browser_sessions WHERE digest = identifier;
    SELECT * INTO u FROM fedis.users WHERE id = person AND state = 'active' FOR UPDATE;
    IF NOT FOUND THEN RETURN; END IF;
    SELECT * INTO s FROM fedis.browser_sessions WHERE digest = identifier FOR UPDATE;
    IF NOT FOUND THEN RETURN; END IF;
    checked := clock_timestamp();
    IF checked >= least(s.idle_until, s.ends_at) THEN RETURN; END IF;
    IF enrolling THEN
        IF s.user_id IS DISTINCT FROM person OR s.method <> 'passkey'
            OR checked >= s.authenticated_at + interval '5 minutes'
            OR u.staged_session IS DISTINCT FROM identifier OR u.staged_password IS NULL
            THEN RETURN; END IF;
    ELSE
        IF s.pending_user IS DISTINCT FROM person OR checked >= s.pending_until
            OR u.active_password IS NULL THEN RETURN; END IF;
    END IF;
    RETURN QUERY SELECT u.id, u.email::text, u.passkey_handle::text,
        ARRAY(SELECT credential_id FROM fedis.passkeys WHERE user_id = u.id),
        ARRAY(SELECT passkey FROM fedis.passkeys WHERE user_id = u.id AND second_factor);
END
$$;

CREATE FUNCTION fedis.store_security_key(identifier bytea, owner_id bigint, credential bytea, material text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    PERFORM 1 FROM fedis.security_context(identifier,true)
        WHERE person = owner_id AND cardinality(exclusions) < 10;
    IF NOT FOUND THEN RETURN false; END IF;
    INSERT INTO fedis.passkeys VALUES (credential, owner_id, material, true) ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN false; END IF;
    UPDATE fedis.users SET active_password = staged_password, staged_password = NULL,
        staged_session = NULL, staged_totp = NULL WHERE id = owner_id;
    RETURN FOUND;
END
$$;
REVOKE ALL ON FUNCTION fedis.clear_staged_key(), fedis.security_context(bytea,boolean),
    fedis.store_security_key(bytea,bigint,bytea,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.security_context(bytea,boolean),
    fedis.store_security_key(bytea,bigint,bytea,text) TO fedis_runtime;
