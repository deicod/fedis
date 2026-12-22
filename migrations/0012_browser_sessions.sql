CREATE TABLE fedis.browser_sessions (
    digest bytea PRIMARY KEY CHECK (octet_length(digest) = 32),
    user_id bigint REFERENCES fedis.users,
    method text CHECK (method IN ('passkey', 'password_totp', 'password_key')),
    authenticated_at timestamptz,
    idle_until timestamptz NOT NULL,
    ends_at timestamptz NOT NULL,
    CHECK ((user_id IS NULL) = (method IS NULL)),
    CHECK ((user_id IS NULL) = (authenticated_at IS NULL))
);
CREATE INDEX session_owner ON fedis.browser_sessions(user_id);
CREATE INDEX session_expiry ON fedis.browser_sessions(least(idle_until, ends_at));
REVOKE ALL ON fedis.browser_sessions FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.end_user_sessions() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    DELETE FROM fedis.browser_sessions WHERE user_id = NEW.id;
    RETURN NEW;
END
$$;
CREATE TRIGGER end_sessions AFTER UPDATE OF state ON fedis.users
FOR EACH ROW WHEN (NEW.state <> 'active') EXECUTE FUNCTION fedis.end_user_sessions();

CREATE FUNCTION fedis.start_session(identifier bytea) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    issued timestamptz := clock_timestamp();
BEGIN
    DELETE FROM fedis.browser_sessions WHERE digest IN (
        SELECT digest FROM fedis.browser_sessions WHERE least(idle_until, ends_at) <= issued
        LIMIT 32 FOR UPDATE SKIP LOCKED
    );
    INSERT INTO fedis.browser_sessions(digest, idle_until, ends_at)
    VALUES (identifier, issued + interval '30 minutes', issued + interval '12 hours');
END
$$;

-- Caller supplies a completed authentication only for rotation. Lock the user
-- first, in the same order as disablement, then check time after lock waits.
CREATE FUNCTION fedis.use_session(identifier bytea, replacement bytea DEFAULT NULL,
    person bigint DEFAULT NULL, proof text DEFAULT NULL)
RETURNS TABLE (owner_id bigint, fresh boolean)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    s fedis.browser_sessions;
    checked timestamptz;
BEGIN
    IF (replacement IS NULL) <> (person IS NULL) OR (person IS NULL) <> (proof IS NULL) THEN
        RETURN;
    END IF;
    SELECT user_id INTO owner_id FROM fedis.browser_sessions WHERE digest = identifier;
    IF person IS NOT NULL AND owner_id IS NOT NULL AND person <> owner_id THEN
        RETURN;
    END IF;
    owner_id := coalesce(person, owner_id);
    IF owner_id IS NOT NULL THEN
        PERFORM 1 FROM fedis.users WHERE id = owner_id AND state = 'active' FOR SHARE;
        IF NOT FOUND THEN RETURN; END IF;
    END IF;
    SELECT * INTO s FROM fedis.browser_sessions WHERE digest = identifier FOR UPDATE;
    IF NOT FOUND THEN RETURN; END IF;
    checked := clock_timestamp();
    IF checked >= least(s.idle_until, s.ends_at) THEN
        DELETE FROM fedis.browser_sessions WHERE digest = identifier;
        RETURN;
    END IF;
    IF replacement IS NOT NULL THEN
        IF replacement = identifier THEN RETURN; END IF;
        IF s.user_id IS NULL THEN
            s.ends_at := checked + interval '12 hours';
        END IF;
        s.authenticated_at := checked;
        s.method := proof;
    END IF;
    UPDATE fedis.browser_sessions SET digest = coalesce(replacement, identifier),
        user_id = owner_id, method = s.method, authenticated_at = s.authenticated_at,
        idle_until = checked + interval '30 minutes', ends_at = s.ends_at
    WHERE digest = identifier;
    fresh := coalesce(checked < s.authenticated_at + interval '5 minutes', false);
    RETURN NEXT;
END
$$;

CREATE FUNCTION fedis.logout(identifier bytea) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    deadline timestamptz;
BEGIN
    DELETE FROM fedis.browser_sessions WHERE digest = identifier
        RETURNING least(idle_until, ends_at) INTO deadline;
    RETURN FOUND AND clock_timestamp() < deadline;
END
$$;

REVOKE ALL ON FUNCTION fedis.end_user_sessions(), fedis.start_session(bytea),
    fedis.use_session(bytea,bytea,bigint,text), fedis.logout(bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.start_session(bytea),
    fedis.use_session(bytea,bytea,bigint,text), fedis.logout(bytea) TO fedis_runtime;
