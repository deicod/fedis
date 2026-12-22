ALTER TABLE fedis.users
    ADD COLUMN recovery_codes bytea[] NOT NULL DEFAULT '{}',
    ADD COLUMN recovery_link bytea,
    ADD COLUMN recovery_deadline timestamptz;

-- A reservation conveys no browser login. Logout, rotation and reissue
-- destroy it without ever returning a proof to the unused set.
CREATE TABLE fedis.recovery_interactions (
    person bigint PRIMARY KEY REFERENCES fedis.users,
    session_digest bytea UNIQUE NOT NULL REFERENCES fedis.browser_sessions ON DELETE CASCADE,
    expires_at timestamptz NOT NULL
);
REVOKE ALL ON fedis.recovery_interactions FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.cancel_recovery() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_TABLE_NAME = 'users' THEN
        NEW.recovery_codes := '{}';
        NEW.recovery_link := NULL;
        NEW.recovery_deadline := NULL;
        DELETE FROM fedis.recovery_interactions WHERE person = OLD.id;
    ELSE
        DELETE FROM fedis.recovery_interactions WHERE session_digest = OLD.digest;
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER cancel_user_recovery BEFORE UPDATE OF state, email ON fedis.users
FOR EACH ROW EXECUTE FUNCTION fedis.cancel_recovery();
CREATE TRIGGER cancel_session_recovery BEFORE UPDATE OF digest ON fedis.browser_sessions
FOR EACH ROW WHEN (OLD.digest <> NEW.digest) EXECUTE FUNCTION fedis.cancel_recovery();

CREATE FUNCTION fedis.issue_codes(identifier bytea, owner_id bigint, codes bytea[])
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    PERFORM 1 FROM fedis.users WHERE id = owner_id AND state = 'active' FOR UPDATE;
    IF NOT FOUND OR (SELECT count(DISTINCT value) FROM unnest(codes) value
        WHERE octet_length(value) = 32) <> 10 OR cardinality(codes) <> 10 THEN
        RETURN false;
    END IF;
    DELETE FROM fedis.recovery_interactions WHERE person = owner_id;
    PERFORM 1 FROM fedis.use_session(identifier) s WHERE s.owner_id = issue_codes.owner_id AND fresh;
    IF NOT FOUND THEN RAISE EXCEPTION 'fresh login required'; END IF;
    UPDATE fedis.users SET recovery_codes = codes, recovery_link = NULL,
        recovery_deadline = NULL WHERE id = owner_id;
    RETURN true;
END
$$;

CREATE FUNCTION fedis.send_recovery(identifier bytea, login text, link bytea)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    target bigint;
BEGIN
    SELECT id INTO target FROM fedis.users WHERE email = login AND state = 'active'
        AND cardinality(recovery_codes) > 0 FOR UPDATE;
    PERFORM 1 FROM fedis.use_session(identifier) WHERE owner_id IS NULL;
    IF NOT FOUND THEN RAISE EXCEPTION 'anonymous session required'; END IF;
    IF target IS NULL THEN RETURN false; END IF;
    DELETE FROM fedis.recovery_interactions WHERE person = target;
    UPDATE fedis.users SET recovery_link = link,
        recovery_deadline = clock_timestamp() + interval '15 minutes' WHERE id = target;
    RETURN true;
END
$$;

CREATE FUNCTION fedis.redeem_recovery(identifier bytea, replacement bytea,
    login text, link bytea, code bytea)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    u fedis.users;
    s fedis.browser_sessions;
    checked timestamptz;
BEGIN
    SELECT * INTO u FROM fedis.users WHERE email = login AND state = 'active' FOR UPDATE;
    IF NOT FOUND OR u.recovery_link IS DISTINCT FROM link OR u.recovery_deadline IS NULL
        OR (code = ANY(u.recovery_codes)) IS NOT TRUE THEN RETURN false; END IF;
    SELECT * INTO s FROM fedis.browser_sessions WHERE digest = identifier FOR UPDATE;
    IF NOT FOUND OR s.user_id IS NOT NULL OR identifier = replacement THEN RETURN false; END IF;
    checked := clock_timestamp();
    IF checked >= least(s.idle_until, s.ends_at, u.recovery_deadline) THEN RETURN false; END IF;

    DELETE FROM fedis.browser_sessions WHERE digest = identifier;
    INSERT INTO fedis.browser_sessions(digest, idle_until, ends_at)
        VALUES (replacement, s.idle_until, s.ends_at);
    UPDATE fedis.users SET recovery_codes = array_remove(recovery_codes, code),
        recovery_link = NULL, recovery_deadline = NULL WHERE id = u.id;
    INSERT INTO fedis.recovery_interactions VALUES (u.id, replacement,
        least(checked + interval '5 minutes', s.idle_until, s.ends_at, u.recovery_deadline));
    RETURN true;
END
$$;

REVOKE ALL ON FUNCTION fedis.cancel_recovery(), fedis.issue_codes(bytea,bigint,bytea[]),
    fedis.send_recovery(bytea,text,bytea), fedis.redeem_recovery(bytea,bytea,text,bytea,bytea)
    FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.issue_codes(bytea,bigint,bytea[]),
    fedis.send_recovery(bytea,text,bytea), fedis.redeem_recovery(bytea,bytea,text,bytea,bytea)
    TO fedis_runtime;

-- Future replacement ceremonies must check this inside their transaction.
CREATE FUNCTION fedis.recovery_context(identifier bytea)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    target bigint;
    deadline timestamptz;
BEGIN
    SELECT person INTO target FROM fedis.recovery_interactions WHERE session_digest = identifier;
    PERFORM 1 FROM fedis.users WHERE id = target AND state = 'active' FOR UPDATE;
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT least(s.idle_until, s.ends_at, r.expires_at) INTO deadline
        FROM fedis.browser_sessions s JOIN fedis.recovery_interactions r ON r.session_digest = s.digest
        WHERE s.digest = identifier AND s.user_id IS NULL AND r.person = target FOR UPDATE;
    IF NOT FOUND OR clock_timestamp() >= deadline THEN RETURN NULL; END IF;
    RETURN target;
END
$$;
REVOKE ALL ON FUNCTION fedis.recovery_context(bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.recovery_context(bytea) TO fedis_runtime;
