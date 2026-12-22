ALTER TABLE fedis.users
    ADD COLUMN passkey_handle uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    ADD COLUMN mail_digest bytea CHECK (octet_length(mail_digest) = 32),
    ADD COLUMN mail_session bytea CHECK (octet_length(mail_session) = 32),
    ADD COLUMN mail_until timestamptz,
    ADD COLUMN mail_verified boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT mailbox_pair CHECK ((mail_digest IS NULL) = (mail_session IS NULL)
        AND (mail_digest IS NULL) = (mail_until IS NULL));

CREATE TABLE fedis.passkeys (
    credential_id bytea PRIMARY KEY CHECK (octet_length(credential_id) BETWEEN 1 AND 1023),
    user_id bigint NOT NULL REFERENCES fedis.users,
    passkey text NOT NULL
);
CREATE INDEX passkeys_by_user ON fedis.passkeys(user_id);

-- One server-side ceremony per cookie. A discoverable assertion has no
-- target user until the authenticator returns its handle and credential ID.
CREATE TABLE fedis.passkey_challenges (
    session_digest bytea PRIMARY KEY REFERENCES fedis.browser_sessions ON DELETE CASCADE,
    user_id bigint REFERENCES fedis.users,
    domain text NOT NULL,
    ceremony text NOT NULL,
    expires_at timestamptz NOT NULL
);
CREATE INDEX challenges_by_user ON fedis.passkey_challenges(user_id);
REVOKE ALL ON fedis.passkeys, fedis.passkey_challenges FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.start_ceremony(identifier bytea, person bigint, host text, payload text)
RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    deadline timestamptz := clock_timestamp() + interval '5 minutes';
BEGIN
    IF person IS NOT NULL THEN
        SELECT least(deadline, mail_until, handoff_expires_at) INTO STRICT deadline
        FROM fedis.users WHERE id = person;
    END IF;
    DELETE FROM fedis.passkey_challenges WHERE session_digest = identifier;
    INSERT INTO fedis.passkey_challenges VALUES (identifier, person, host, payload, deadline);
END
$$;
CREATE FUNCTION fedis.take_ceremony(identifier bytea, host text)
RETURNS TABLE(person bigint, payload text, deadline bigint)
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s'
BEGIN ATOMIC
    DELETE FROM fedis.passkey_challenges WHERE session_digest = identifier AND domain = host
        AND expires_at > clock_timestamp()
    RETURNING user_id, ceremony, (extract(epoch FROM expires_at)*1000000)::bigint;
END;

CREATE FUNCTION fedis.clear_bootstrap() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    DELETE FROM fedis.passkey_challenges WHERE user_id = OLD.id;
    NEW.mail_verified := false;
    IF NEW.state <> 'pending' OR NEW.handoff_digest IS DISTINCT FROM OLD.handoff_digest THEN
        NEW.mail_digest := NULL;
        NEW.mail_session := NULL;
        NEW.mail_until := NULL;
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER clear_bootstrap BEFORE UPDATE OF state, handoff_digest, mail_digest ON fedis.users
FOR EACH ROW EXECUTE FUNCTION fedis.clear_bootstrap();

-- Do not carry interactions across a session rotation.
CREATE FUNCTION fedis.clear_ceremony() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    DELETE FROM fedis.passkey_challenges WHERE session_digest = OLD.digest;
    RETURN NEW;
END
$$;
CREATE TRIGGER clear_ceremony BEFORE UPDATE OF digest ON fedis.browser_sessions
FOR EACH ROW WHEN (OLD.digest <> NEW.digest) EXECUTE FUNCTION fedis.clear_ceremony();

CREATE FUNCTION fedis.reissue_handoff(person bigint, proof bytea) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
BEGIN
    UPDATE fedis.users SET handoff_digest = proof, handoff_expires_at = clock_timestamp() + interval '15 minutes'
    WHERE id = person AND state = 'pending' AND proof IS DISTINCT FROM handoff_digest;
    IF NOT FOUND THEN RAISE EXCEPTION 'handoff unavailable'; END IF;
END
$$;

CREATE FUNCTION fedis.send_confirmation(identifier bytea, mailbox text, handoff bytea, proof bytea)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    UPDATE fedis.users SET mail_digest = proof, mail_session = identifier,
        mail_until = clock_timestamp() + interval '15 minutes'
    WHERE email = mailbox AND state = 'pending' AND handoff_digest = handoff
        AND handoff_expires_at > clock_timestamp();
    RETURN FOUND;
END
$$;

-- Check the bootstrap pair or the current fresh login under the user lock.
CREATE FUNCTION fedis.registration_target(identifier bytea, mailbox text, handoff bytea, confirmation bytea)
RETURNS TABLE(person bigint, handle text, exclusions bytea[])
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    u fedis.users;
BEGIN
    SELECT * INTO u FROM fedis.users WHERE email = mailbox FOR UPDATE;
    IF NOT FOUND THEN RETURN; END IF;
    IF u.state = 'pending' AND u.handoff_digest = handoff AND u.mail_digest = confirmation
        AND u.mail_session = identifier AND least(u.handoff_expires_at,u.mail_until) > clock_timestamp()
        AND EXISTS (SELECT FROM fedis.use_session(identifier) WHERE owner_id IS NULL) THEN
        UPDATE fedis.users SET mail_verified = true WHERE id = u.id;
    ELSIF u.state <> 'active' OR handoff IS NOT NULL OR confirmation IS NOT NULL
        OR NOT EXISTS (SELECT FROM fedis.use_session(identifier) WHERE owner_id = u.id AND fresh) THEN
        RETURN;
    END IF;
    RETURN QUERY SELECT u.id, u.passkey_handle::text,
        ARRAY(SELECT credential_id FROM fedis.passkeys WHERE user_id = u.id);
END
$$;

CREATE FUNCTION fedis.store_passkey(identifier bytea, person bigint, credential bytea, material text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    u fedis.users;
BEGIN
    SELECT * INTO STRICT u FROM fedis.users WHERE id = person FOR UPDATE;
    IF (SELECT count(*) FROM fedis.passkeys WHERE user_id = person) >= 10 THEN RETURN false; END IF;
    INSERT INTO fedis.passkeys VALUES (credential, person, material) ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN false; END IF;
    IF u.state = 'pending' AND u.mail_verified AND u.mail_session = identifier AND u.handoff_digest IS NOT NULL
        AND least(u.mail_until,u.handoff_expires_at) > clock_timestamp()
        AND EXISTS (SELECT FROM fedis.use_session(identifier) WHERE owner_id IS NULL) THEN
        UPDATE fedis.users SET state = 'active', handoff_digest = NULL, handoff_expires_at = NULL
            WHERE id = person;
        PERFORM fedis.logout(identifier);
    ELSIF u.state <> 'active' OR NOT EXISTS (
        SELECT FROM fedis.use_session(identifier) WHERE owner_id = person AND fresh
    ) THEN
        RAISE EXCEPTION 'registration denied';
    END IF;
    RETURN true;
END
$$;

CREATE FUNCTION fedis.login_key(handle text, credential bytea)
RETURNS TABLE(person bigint, material text)
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s'
BEGIN ATOMIC
    SELECT u.id, k.passkey FROM fedis.users u JOIN fedis.passkeys k ON k.user_id = u.id
    WHERE u.passkey_handle = handle::uuid AND k.credential_id = credential AND u.state = 'active'
    FOR SHARE OF u FOR UPDATE OF k;
END;
CREATE FUNCTION fedis.update_passkey(person bigint, credential bytea, material text)
RETURNS void LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    UPDATE fedis.passkeys SET passkey = material WHERE user_id = person AND credential_id = credential;
END;

-- Mint the owner proof only within the transaction performing the change.
CREATE FUNCTION fedis.team_change(identifier bytea, profile bigint, target bigint, operation text,
    invitation boolean) RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    proof bytea := sha256(uuid_send(gen_random_uuid()));
BEGIN
    PERFORM 1 FROM fedis.accounts WHERE id = profile AND NOT suspended FOR UPDATE;
    IF NOT FOUND THEN RAISE EXCEPTION 'account unavailable'; END IF;
    INSERT INTO fedis.owner_proofs
    SELECT proof, m.id, s.authenticated_at FROM fedis.use_session(identifier) auth
    JOIN fedis.browser_sessions s ON s.digest = identifier
    JOIN fedis.account_memberships m ON m.user_id = auth.owner_id
    WHERE auth.fresh AND m.account_id = profile AND m.role = 'owner';
    IF NOT FOUND THEN RAISE EXCEPTION 'owner proof required'; END IF;
    IF invitation THEN
        RETURN fedis.invite_member(proof, profile, target, operation);
    END IF;
    PERFORM fedis.change_membership(proof, profile, target, operation);
    RETURN target;
END
$$;

REVOKE ALL ON FUNCTION fedis.clear_bootstrap(), fedis.clear_ceremony(),
    fedis.reissue_handoff(bigint,bytea), fedis.send_confirmation(bytea,text,bytea,bytea),
    fedis.start_ceremony(bytea,bigint,text,text), fedis.take_ceremony(bytea,text),
    fedis.registration_target(bytea,text,bytea,bytea), fedis.store_passkey(bytea,bigint,bytea,text),
    fedis.login_key(text,bytea), fedis.update_passkey(bigint,bytea,text),
    fedis.team_change(bytea,bigint,bigint,text,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.reissue_handoff(bigint,bytea) TO fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.send_confirmation(bytea,text,bytea,bytea),
    fedis.start_ceremony(bytea,bigint,text,text), fedis.take_ceremony(bytea,text),
    fedis.registration_target(bytea,text,bytea,bytea), fedis.store_passkey(bytea,bigint,bytea,text),
    fedis.login_key(text,bytea), fedis.update_passkey(bigint,bytea,text),
    fedis.team_change(bytea,bigint,bigint,text,boolean) TO fedis_runtime;
