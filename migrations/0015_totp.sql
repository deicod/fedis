ALTER TABLE fedis.users
    ADD COLUMN staged_session bytea,
    ADD COLUMN staged_totp bytea,
    ADD COLUMN totp bytea,
    ADD COLUMN totp_step bigint,
    ADD CHECK ((totp IS NULL) = (totp_step IS NULL));

-- Never promote another browser's staged password, or a seed issued before restaging.
CREATE OR REPLACE FUNCTION fedis.stage_password(identifier bytea, encoded text DEFAULT NULL)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    login text;
    person bigint;
BEGIN
    SELECT user_id INTO person FROM fedis.browser_sessions WHERE digest = identifier;
    SELECT email INTO login FROM fedis.users WHERE id = person AND state = 'active' FOR UPDATE;
    IF NOT FOUND THEN RETURN NULL; END IF;
    PERFORM 1 FROM fedis.browser_sessions WHERE digest = identifier AND user_id = person
        AND method = 'passkey' FOR UPDATE;
    IF NOT FOUND OR (SELECT fresh FROM fedis.use_session(identifier)) IS NOT TRUE THEN
        RETURN NULL;
    END IF;
    IF encoded IS NOT NULL THEN
        UPDATE fedis.users SET staged_password = encoded, staged_session = identifier, staged_totp = NULL WHERE id = person;
    END IF;
    RETURN login;
END
$$;

-- Serialize enrollment and login across browsers and instances. Recheck
-- session deadlines after acquiring both locks, in user-then-session order.
CREATE FUNCTION fedis.totp_context(identifier bytea, enrolling boolean)
RETURNS TABLE(person bigint, sealed bytea, tick bigint)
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
        sealed := u.staged_totp;
    ELSE
        IF s.pending_user IS DISTINCT FROM person OR checked >= s.pending_until
            OR u.active_password IS NULL OR u.totp IS NULL THEN RETURN; END IF;
        sealed := u.totp;
    END IF;
    tick := floor(extract(epoch FROM checked) / 30);
    RETURN NEXT;
END
$$;

CREATE FUNCTION fedis.start_totp(identifier bytea, owner_id bigint, ciphertext bytea)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    PERFORM 1 FROM fedis.totp_context(identifier,true) WHERE person = owner_id;
    IF NOT FOUND THEN RETURN false; END IF;
    UPDATE fedis.users SET staged_totp = ciphertext WHERE id = owner_id;
    RETURN FOUND;
END
$$;

CREATE FUNCTION fedis.consume_totp(identifier bytea, enrolling boolean, owner_id bigint,
    ciphertext bytea, verified bigint)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    PERFORM 1 FROM fedis.totp_context(identifier,enrolling)
        WHERE person = owner_id AND sealed = ciphertext AND tick = verified;
    IF NOT FOUND THEN RETURN false; END IF;
    IF enrolling THEN
        UPDATE fedis.users SET totp = staged_totp, totp_step = verified,
            active_password = staged_password, staged_password = NULL,
            staged_session = NULL, staged_totp = NULL WHERE id = owner_id;
    ELSE
        UPDATE fedis.users SET totp_step = verified WHERE id = owner_id AND totp_step < verified;
    END IF;
    RETURN FOUND;
END
$$;

REVOKE ALL ON FUNCTION fedis.totp_context(bytea,boolean), fedis.start_totp(bytea,bigint,bytea),
    fedis.consume_totp(bytea,boolean,bigint,bytea,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.totp_context(bytea,boolean), fedis.start_totp(bytea,bigint,bytea),
    fedis.consume_totp(bytea,boolean,bigint,bytea,bigint) TO fedis_runtime;
