-- Retain the proof bindings for exactly as long as replay could revoke a grant.
CREATE TABLE fedis.user_tokens (
    token_digest bytea PRIMARY KEY CHECK (octet_length(token_digest) = 32),
    code_digest bytea UNIQUE NOT NULL CHECK (octet_length(code_digest) = 32),
    membership_id bigint NOT NULL REFERENCES fedis.account_memberships ON DELETE CASCADE,
    application_id bigint NOT NULL REFERENCES fedis.oauth_applications,
    grant_generation bigint NOT NULL,
    callback text COLLATE "C" NOT NULL,
    s256 bytea,
    scopes text[] NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX tokens_by_member ON fedis.user_tokens(membership_id);
REVOKE ALL ON fedis.user_tokens FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.exchange_code(client text, code_hash bytea, uri text, proof bytea, bearer bytea)
RETURNS TABLE(approved text[], issued bigint)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    app fedis.oauth_applications;
    member bigint;
    c fedis.authorization_codes;
BEGIN
    SELECT * INTO app FROM fedis.oauth_applications
        WHERE client_id = client AND uri = ANY(callbacks)
        AND (confidential OR proof IS NOT NULL) FOR SHARE;
    IF NOT FOUND THEN RETURN; END IF;

    SELECT membership_id INTO member FROM fedis.authorization_codes
        WHERE digest = code_hash AND application_id = app.id AND callback = uri
        AND s256 IS NOT DISTINCT FROM proof AND grant_generation = app.grant_generation;
    IF FOUND THEN
        PERFORM 1 FROM fedis.account_memberships m
            JOIN fedis.users u ON u.id = m.user_id
            JOIN fedis.accounts a ON a.id = m.account_id
            WHERE m.id = member AND u.state = 'active' AND NOT a.suspended FOR SHARE;
        IF NOT FOUND THEN RETURN; END IF;
        SELECT * INTO c FROM fedis.authorization_codes
            WHERE digest = code_hash AND membership_id = member FOR UPDATE;
        IF FOUND THEN
            IF c.expires_at <= clock_timestamp() OR c.application_id <> app.id
                OR c.callback <> uri OR c.s256 IS DISTINCT FROM proof
                OR c.grant_generation <> app.grant_generation OR NOT c.scopes <@ app.scopes
            THEN RETURN; END IF;
            DELETE FROM fedis.authorization_codes WHERE digest = code_hash;
            INSERT INTO fedis.user_tokens (token_digest, code_digest, membership_id,
                application_id, grant_generation, callback, s256, scopes)
            VALUES (bearer, code_hash, member, app.id, app.grant_generation, uri, proof, c.scopes)
            RETURNING scopes, floor(extract(epoch FROM created_at))::bigint INTO approved, issued;
            RETURN NEXT;
            RETURN;
        END IF;
    END IF;

    -- A concurrent winner may have consumed the code during the lock wait.
    -- Use a fresh READ COMMITTED snapshot and commit this deletion on error.
    DELETE FROM fedis.user_tokens WHERE code_digest = code_hash AND application_id = app.id
        AND grant_generation = app.grant_generation AND callback = uri
        AND s256 IS NOT DISTINCT FROM proof;
END
$$;
REVOKE ALL ON FUNCTION fedis.exchange_code(text,bytea,text,bytea,bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.exchange_code(text,bytea,text,bytea,bytea) TO fedis_runtime;
