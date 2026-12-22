CREATE TABLE fedis.app_tokens (
    token_digest bytea PRIMARY KEY CHECK (octet_length(token_digest) = 32),
    application_id bigint NOT NULL REFERENCES fedis.oauth_applications(id),
    grant_generation bigint NOT NULL,
    scopes text[] NOT NULL CHECK (cardinality(scopes) > 0),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
REVOKE ALL ON fedis.app_tokens FROM PUBLIC, fedis_runtime, fedis_operator;

-- Runtime cannot UPDATE applications, even to acquire a row lock.
-- Serialize the eligibility check and insertion with operator withdrawal.
CREATE FUNCTION fedis.issue_app_token(target text, requested text[], digest bytea)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s'
AS $$
DECLARE
    app fedis.oauth_applications%ROWTYPE;
    issued bigint;
BEGIN
    SELECT * INTO app FROM fedis.oauth_applications
    WHERE client_id = target AND confidential FOR SHARE;
    IF NOT FOUND THEN
        RETURN NULL;
    END IF;
    IF NOT requested <@ app.scopes THEN
        RETURN -1;
    END IF;

    INSERT INTO fedis.app_tokens (token_digest, application_id, grant_generation, scopes)
    VALUES (digest, app.id, app.grant_generation, requested)
    RETURNING floor(extract(epoch FROM created_at))::bigint INTO issued;
    RETURN issued;
END
$$;
REVOKE ALL ON FUNCTION fedis.issue_app_token(text, text[], bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.issue_app_token(text, text[], bytea) TO fedis_runtime;
