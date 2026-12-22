CREATE TABLE fedis.disablement_history (
    login name NOT NULL,
    user_id bigint NOT NULL,
    previous_state text NOT NULL,
    disabled_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
REVOKE ALL ON fedis.disablement_history FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.disable_user(person bigint) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    previous text;
BEGIN
    -- Wait for any login, invitation, recovery or exchange holding this user.
    -- Cleanup must see commits made during that wait.
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'read committed required';
    END IF;
    SELECT state INTO STRICT previous FROM fedis.users
        WHERE id = person AND state <> 'disabled' FOR UPDATE;

    -- The state triggers also clear sessions, invitations, codes, bootstrap,
    -- password challenges and recovery proofs. Preserve roles and enrolled factors.
    UPDATE fedis.users SET state = 'disabled', handoff_digest = NULL,
        handoff_expires_at = NULL, staged_password = NULL,
        staged_session = NULL, staged_totp = NULL WHERE id = person;
    DELETE FROM fedis.owner_proofs p USING fedis.account_memberships m
        WHERE p.membership_id = m.id AND m.user_id = person;
    DELETE FROM fedis.user_tokens t USING fedis.account_memberships m
        WHERE t.membership_id = m.id AND m.user_id = person;
    INSERT INTO fedis.disablement_history(login, user_id, previous_state)
        VALUES (session_user, person, previous);
END
$$;
REVOKE ALL ON FUNCTION fedis.disable_user(bigint) FROM PUBLIC, fedis_runtime;
GRANT EXECUTE ON FUNCTION fedis.disable_user(bigint) TO fedis_operator;

-- Removal already cascades. Serialize override edits with consent and
-- exchange just like a role UPDATE, including both sides of a moved override.
CREATE FUNCTION fedis.revoke_membership_grants() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    affected bigint[];
BEGIN
    IF TG_TABLE_NAME = 'account_memberships' THEN
        affected := ARRAY[NEW.id];
    ELSE
        IF TG_OP = 'UPDATE' AND OLD IS NOT DISTINCT FROM NEW THEN RETURN NULL; END IF;
        affected := ARRAY[OLD.membership_id, NEW.membership_id];
        PERFORM 1 FROM fedis.account_memberships WHERE id = ANY(affected)
            ORDER BY id FOR UPDATE;
    END IF;
    DELETE FROM fedis.authorization_codes WHERE membership_id = ANY(affected);
    DELETE FROM fedis.user_tokens WHERE membership_id = ANY(affected);
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.revoke_membership_grants() FROM PUBLIC;
CREATE TRIGGER revoke_grants AFTER UPDATE OF role ON fedis.account_memberships
    FOR EACH ROW WHEN (OLD.role <> NEW.role) EXECUTE FUNCTION fedis.revoke_membership_grants();
CREATE TRIGGER revoke_grants AFTER INSERT OR UPDATE OR DELETE ON fedis.membership_permissions
    FOR EACH ROW EXECUTE FUNCTION fedis.revoke_membership_grants();

CREATE OR REPLACE FUNCTION fedis.revoke_app_token(target text, digest bytea)
RETURNS void LANGUAGE sql SECURITY DEFINER
SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s'
BEGIN ATOMIC
    DELETE FROM fedis.app_tokens t USING fedis.oauth_applications a
        WHERE a.client_id = target AND t.application_id = a.id AND t.token_digest = digest;
    DELETE FROM fedis.user_tokens t USING fedis.oauth_applications a
        WHERE a.client_id = target AND t.application_id = a.id AND t.token_digest = digest;
END;
