CREATE TABLE fedis.authorization_codes (
    digest bytea PRIMARY KEY CHECK (octet_length(digest) = 32),
    membership_id bigint NOT NULL REFERENCES fedis.account_memberships ON DELETE CASCADE,
    application_id bigint NOT NULL REFERENCES fedis.oauth_applications,
    grant_generation bigint NOT NULL,
    callback text COLLATE "C" NOT NULL,
    scopes text[] NOT NULL,
    s256 bytea CHECK (octet_length(s256) = 32),
    expires_at timestamptz NOT NULL
);
CREATE INDEX codes_by_member ON fedis.authorization_codes(membership_id);
CREATE INDEX codes_by_expiry ON fedis.authorization_codes(expires_at);
REVOKE ALL ON fedis.authorization_codes FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.cancel_codes() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    DELETE FROM fedis.authorization_codes c USING fedis.account_memberships m
    WHERE m.user_id = NEW.id AND c.membership_id = m.id;
    RETURN NEW;
END
$$;
CREATE TRIGGER cancel_codes AFTER UPDATE OF state ON fedis.users
FOR EACH ROW WHEN (NEW.state <> 'active') EXECUTE FUNCTION fedis.cancel_codes();

-- NULL decision previews an interaction. The caller holds use_session's
-- user and browser locks for the entire transaction.
CREATE FUNCTION fedis.consent(browser bytea, handle bytea, approve boolean,
    chosen bigint, code_digest bytea)
RETURNS TABLE(app_name text, uri text, requested text[], client_state text, login_needed boolean)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    s fedis.browser_sessions;
    p fedis.pending_authorizations;
    issued timestamptz;
BEGIN
    SELECT * INTO s FROM fedis.browser_sessions WHERE digest = browser FOR UPDATE;
    IF NOT FOUND THEN RETURN; END IF;
    SELECT * INTO p FROM fedis.pending_authorizations
        WHERE digest = handle AND session_digest = browser FOR UPDATE;
    IF NOT FOUND THEN RETURN; END IF;
    SELECT name INTO app_name FROM fedis.oauth_applications
        WHERE id = p.application_id AND grant_generation = p.grant_generation
        AND p.callback = ANY(callbacks) AND p.scopes <@ scopes
        AND (confidential OR p.s256 IS NOT NULL) FOR SHARE;
    IF NOT FOUND THEN RETURN; END IF;
    login_needed := s.user_id IS NULL OR (p.require_login AND s.authenticated_at <= p.created_at);
    IF approve IS NOT NULL AND login_needed THEN RETURN; END IF;
    IF approve THEN
        PERFORM 1 FROM fedis.account_memberships m JOIN fedis.accounts a ON a.id = m.account_id
            WHERE m.id = chosen AND m.user_id = s.user_id AND NOT a.suspended FOR SHARE;
        IF NOT FOUND THEN RETURN; END IF;
    END IF;
    issued := clock_timestamp();
    IF issued >= least(s.idle_until, s.ends_at, p.expires_at) THEN RETURN; END IF;
    IF approve IS NOT NULL THEN
        DELETE FROM fedis.pending_authorizations WHERE digest = handle;
        IF approve THEN
            DELETE FROM fedis.authorization_codes WHERE digest IN (
                SELECT digest FROM fedis.authorization_codes WHERE expires_at <= issued
                LIMIT 32 FOR UPDATE SKIP LOCKED
            );
            INSERT INTO fedis.authorization_codes VALUES (code_digest, chosen, p.application_id,
                p.grant_generation, p.callback, p.scopes, p.s256, issued + interval '1 minute');
        END IF;
    END IF;
    uri := p.callback;
    requested := p.scopes;
    client_state := p.state;
    RETURN NEXT;
END
$$;
REVOKE ALL ON FUNCTION fedis.cancel_codes(), fedis.consent(bytea,bytea,boolean,bigint,bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.consent(bytea,bytea,boolean,bigint,bytea) TO fedis_runtime;
