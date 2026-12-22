CREATE TABLE fedis.pending_authorizations (
    digest bytea PRIMARY KEY CHECK (octet_length(digest) = 32),
    session_digest bytea NOT NULL REFERENCES fedis.browser_sessions
        ON UPDATE CASCADE ON DELETE CASCADE,
    application_id bigint NOT NULL REFERENCES fedis.oauth_applications,
    grant_generation bigint NOT NULL,
    callback text COLLATE "C" NOT NULL,
    display_only boolean GENERATED ALWAYS AS (callback = 'urn:ietf:wg:oauth:2.0:oob') STORED,
    scopes text[] NOT NULL,
    state text,
    -- Only S256 is accepted. Store the decoded SHA-256 value.
    s256 bytea CHECK (octet_length(s256) = 32),
    require_login boolean NOT NULL,
    created_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL
);
CREATE INDEX pending_browser ON fedis.pending_authorizations(session_digest);
CREATE INDEX pending_expiration ON fedis.pending_authorizations(expires_at);
REVOKE ALL ON fedis.pending_authorizations FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.begin_authorization(handle bytea, browser bytea, new_session boolean, client text,
    uri text, requested text[], client_state text, challenge bytea, force_login boolean)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    app fedis.oauth_applications;
    deadline timestamptz;
    started timestamptz;
BEGIN
    SELECT * INTO app FROM fedis.oauth_applications WHERE client_id = client FOR SHARE;
    IF NOT FOUND OR NOT (uri COLLATE "C" = ANY(app.callbacks))
        OR (challenge IS NULL AND NOT app.confidential) THEN
        RETURN 'invalid_request';
    END IF;
    IF NOT requested <@ app.scopes THEN RETURN 'invalid_scope'; END IF;

    IF new_session THEN PERFORM fedis.start_session(browser); END IF;
    -- Serialize tabs without extending login lifetime on a cross-site GET.
    SELECT least(idle_until, ends_at) INTO deadline
        FROM fedis.browser_sessions WHERE digest = browser FOR UPDATE;
    started := clock_timestamp();
    IF NOT FOUND OR deadline <= started THEN RETURN 'expired'; END IF;
    DELETE FROM fedis.pending_authorizations WHERE digest IN (
        SELECT digest FROM fedis.pending_authorizations WHERE expires_at <= started
        LIMIT 32 FOR UPDATE SKIP LOCKED
    );
    IF (SELECT count(*) FROM fedis.pending_authorizations
        WHERE session_digest = browser AND expires_at > started) >= 16 THEN
        RETURN 'limit';
    END IF;
    INSERT INTO fedis.pending_authorizations
        (digest, session_digest, application_id, grant_generation, callback, scopes,
         state, s256, require_login, created_at, expires_at)
    VALUES (handle, browser, app.id, app.grant_generation, uri, requested,
        client_state, challenge, force_login, started, started + interval '5 minutes');
    RETURN 'ok';
END
$$;
REVOKE ALL ON FUNCTION fedis.begin_authorization(bytea,bytea,boolean,text,text,text[],text,bytea,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.begin_authorization(bytea,bytea,boolean,text,text,text[],text,bytea,boolean) TO fedis_runtime;
