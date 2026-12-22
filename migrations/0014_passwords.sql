-- Only a future confirmed-factor enrollment can promote the staged hash.
ALTER TABLE fedis.users
    ADD COLUMN staged_password text,
    ADD COLUMN active_password text;

ALTER TABLE fedis.browser_sessions
    ADD COLUMN pending_user bigint REFERENCES fedis.users,
    ADD COLUMN pending_until timestamptz,
    ADD CHECK ((pending_user IS NULL) = (pending_until IS NULL)),
    ADD CHECK (pending_user IS NULL OR user_id IS NULL);
CREATE INDEX pending_passwords ON fedis.browser_sessions(pending_user)
    WHERE pending_user IS NOT NULL;

CREATE FUNCTION fedis.clear_password_proof() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_TABLE_NAME = 'users' THEN
        UPDATE fedis.browser_sessions SET pending_user = NULL, pending_until = NULL
        WHERE pending_user = NEW.id;
    ELSE
        NEW.pending_user := NULL;
        NEW.pending_until := NULL;
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER invalidate_password AFTER UPDATE OF state, active_password, email ON fedis.users
FOR EACH ROW EXECUTE FUNCTION fedis.clear_password_proof();
CREATE TRIGGER rotate_password BEFORE UPDATE OF digest ON fedis.browser_sessions
FOR EACH ROW WHEN (OLD.digest <> NEW.digest) EXECUTE FUNCTION fedis.clear_password_proof();

-- Check fresh passkey proof both before hashing and on the write.
CREATE FUNCTION fedis.stage_password(identifier bytea, encoded text DEFAULT NULL)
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
        UPDATE fedis.users SET staged_password = encoded WHERE id = person;
    END IF;
    RETURN login;
END
$$;

CREATE FUNCTION fedis.password_hash(login text)
RETURNS text LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT active_password FROM fedis.users WHERE email = login AND state = 'active'
$$;

CREATE FUNCTION fedis.begin_mfa(identifier bytea, login text, verified text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    person bigint;
BEGIN
    SELECT id INTO person FROM fedis.users
    WHERE email = login AND state = 'active' AND active_password = verified FOR SHARE;
    IF NOT FOUND THEN RETURN false; END IF;
    PERFORM 1 FROM fedis.use_session(identifier) WHERE owner_id IS NULL;
    IF NOT FOUND THEN RETURN false; END IF;
    UPDATE fedis.browser_sessions SET pending_user = person,
        pending_until = least(clock_timestamp() + interval '5 minutes', idle_until, ends_at)
    WHERE digest = identifier;
    RETURN FOUND;
END
$$;

REVOKE ALL ON FUNCTION fedis.clear_password_proof(), fedis.stage_password(bytea,text),
    fedis.password_hash(text), fedis.begin_mfa(bytea,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.stage_password(bytea,text),
    fedis.password_hash(text), fedis.begin_mfa(bytea,text,text) TO fedis_runtime;
