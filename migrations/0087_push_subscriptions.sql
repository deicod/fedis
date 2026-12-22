CREATE TABLE fedis.push_subscriptions (
    revision bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    token_digest bytea UNIQUE NOT NULL REFERENCES fedis.user_tokens ON DELETE CASCADE,
    sealed bytea NOT NULL CHECK (octet_length(sealed) BETWEEN 41 AND 32768),
    preferences jsonb NOT NULL CHECK (jsonb_typeof(preferences)='object')
);
REVOKE ALL ON fedis.push_subscriptions FROM PUBLIC, fedis_runtime, fedis_operator;

-- A replacement gets a fresh identity even when the previous row was deleted.
-- Worker operations require an exact revision, including after a provider reply.
CREATE FUNCTION fedis.push_subscription(digest bytea, op text, device bytea DEFAULT NULL,
    prefs jsonb DEFAULT NULL, expected bigint DEFAULT NULL)
RETURNS TABLE(code integer, id bigint, ciphertext bytea, settings text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    PERFORM 1 FROM fedis.user_tokens WHERE token_digest=digest FOR UPDATE;
    IF NOT FOUND OR NOT EXISTS (SELECT FROM fedis.verify_token(digest)
        WHERE account_id IS NOT NULL AND 'push'=ANY(scopes)) THEN
        code := 401;
        RETURN NEXT;
        RETURN;
    END IF;
    CASE op
        WHEN 'POST' THEN
            DELETE FROM fedis.push_subscriptions WHERE token_digest=digest;
            INSERT INTO fedis.push_subscriptions(token_digest,sealed,preferences)
                VALUES (digest,device,prefs);
        WHEN 'PUT' THEN
            UPDATE fedis.push_subscriptions SET preferences=prefs WHERE token_digest=digest;
        WHEN 'DELETE','retire' THEN
            DELETE FROM fedis.push_subscriptions WHERE token_digest=digest
                AND (op='DELETE' OR revision=expected);
            code := CASE WHEN FOUND OR op='DELETE' THEN 200 ELSE 404 END;
            RETURN NEXT;
            RETURN;
        WHEN 'GET','attempt' THEN NULL;
        ELSE RAISE EXCEPTION 'invalid subscription operation';
    END CASE;
    SELECT revision,sealed,preferences::text INTO id,ciphertext,settings
    FROM fedis.push_subscriptions WHERE token_digest=digest AND (op<>'attempt' OR revision=expected);
    code := CASE WHEN FOUND THEN 200 ELSE 404 END;
    RETURN NEXT;
END
$$;
REVOKE ALL ON FUNCTION fedis.push_subscription(bytea,text,bytea,jsonb,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.push_subscription(bytea,text,bytea,jsonb,bigint) TO fedis_runtime;
