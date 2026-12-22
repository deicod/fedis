-- Only the HTTP sender is authenticated. The body (including addressing)
-- is untrusted until the activity and recipient checks run.
CREATE TABLE fedis.inbox (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    received_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    sender text NOT NULL,
    key_id text NOT NULL,
    target text NOT NULL,
    body bytea NOT NULL CHECK (octet_length(body) BETWEEN 1 AND 1048576)
);
REVOKE ALL ON fedis.inbox FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.accept_inbox(sender_uri text, kid text, destination text, payload bytea)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s'
AS $$
DECLARE
    base text;
    actor text;
    work bigint;
BEGIN
    SELECT 'https://' || domain INTO STRICT base FROM fedis.instance WHERE singleton;
    actor := left(split_part(destination, '?', 1), -6);
    IF split_part(destination, '?', 1) <> base || '/inbox' AND
       (right(split_part(destination, '?', 1), 6) <> '/inbox' OR
        NOT EXISTS (SELECT FROM fedis.local_actor(actor, NULL))) THEN
        RETURN false;
    END IF;

    -- Serialize admission to cap pending raw bodies even without a consumer.
    LOCK TABLE fedis.inbox IN SHARE ROW EXCLUSIVE MODE;
    IF (SELECT count(*) FROM fedis.inbox) >= 4096 THEN
        RAISE EXCEPTION 'inbox full';
    END IF;
    INSERT INTO fedis.inbox(sender, key_id, target, body)
        VALUES (sender_uri, kid, destination, payload) RETURNING id INTO work;
    PERFORM fedis.enqueue('inbox', work);
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION fedis.accept_inbox(text,text,text,bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.accept_inbox(text,text,text,bytea) TO fedis_runtime;
