-- One pending local test notice per login. Delivery is post-commit.
ALTER TABLE fedis.users ADD COLUMN recovery_notice_pending boolean NOT NULL DEFAULT false;

CREATE FUNCTION fedis.recovery_target(identifier bytea)
RETURNS TABLE(person bigint, login text, handle text, exclusions bytea[])
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    target bigint := fedis.recovery_context(identifier);
BEGIN
    -- A new handle keeps a resident credential for the old handle intact
    -- even if the authenticator completes registration but the reset fails.
    RETURN QUERY SELECT u.id, u.email, gen_random_uuid()::text,
        ARRAY(SELECT credential_id FROM fedis.passkeys WHERE user_id = u.id)
        FROM fedis.users u WHERE u.id = target;
END
$$;

CREATE FUNCTION fedis.replace_passkey(identifier bytea, person bigint, handle text,
    credential bytea, material text) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    mailbox text;
    deadline timestamptz;
BEGIN
    -- As with disablement, cleanup must see issuance that committed during
    -- the wait for the user lock. Hold it until the outer transaction commits.
    IF current_setting('transaction_isolation') <> 'read committed'
        OR person IS NULL OR fedis.recovery_context(identifier) IS DISTINCT FROM person THEN
        RAISE EXCEPTION 'recovery denied';
    END IF;
    SELECT expires_at INTO STRICT deadline FROM fedis.recovery_interactions
        WHERE session_digest = identifier;

    -- Insert first so a collision with any existing key fails closed, even
    -- when the login is already at its normal enrollment limit.
    INSERT INTO fedis.passkeys(credential_id, user_id, passkey)
        VALUES (credential, person, material);
    DELETE FROM fedis.passkeys WHERE user_id = person AND credential_id <> credential;
    DELETE FROM fedis.browser_sessions WHERE user_id = person OR digest = identifier;
    DELETE FROM fedis.passkey_challenges WHERE user_id = person;
    DELETE FROM fedis.owner_proofs p USING fedis.account_memberships m
        WHERE p.membership_id = m.id AND m.user_id = person;
    DELETE FROM fedis.authorization_codes c USING fedis.account_memberships m
        WHERE c.membership_id = m.id AND m.user_id = person;
    DELETE FROM fedis.user_tokens t USING fedis.account_memberships m
        WHERE t.membership_id = m.id AND m.user_id = person;

    -- The active_password trigger cancels pending second-factor challenges.
    UPDATE fedis.users SET passkey_handle = handle::uuid,
        active_password = NULL, staged_password = NULL, staged_session = NULL,
        staged_totp = NULL, totp = NULL, totp_step = NULL,
        recovery_codes = '{}', recovery_link = NULL, recovery_deadline = NULL,
        recovery_notice_pending = true
    WHERE id = person AND state = 'active' RETURNING email INTO STRICT mailbox;
    IF clock_timestamp() >= deadline THEN RAISE EXCEPTION 'recovery expired'; END IF;
    RETURN mailbox;
END
$$;

CREATE FUNCTION fedis.ack_recovery_notice(handle text) RETURNS void
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s'
BEGIN ATOMIC
    UPDATE fedis.users SET recovery_notice_pending = false WHERE passkey_handle = handle::uuid;
END;

REVOKE ALL ON FUNCTION fedis.recovery_target(bytea),
    fedis.replace_passkey(bytea,bigint,text,bytea,text), fedis.ack_recovery_notice(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.recovery_target(bytea),
    fedis.replace_passkey(bytea,bigint,text,bytea,text), fedis.ack_recovery_notice(text) TO fedis_runtime;
