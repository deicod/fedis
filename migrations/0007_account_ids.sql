-- Reservations outlive profiles. No cascading delete from account storage.
CREATE TABLE fedis.account_ids (
    id bigint PRIMARY KEY CHECK (id >= 65536),
    actor_uri text COLLATE "C" UNIQUE NOT NULL CHECK (actor_uri <> '')
);
CREATE SEQUENCE fedis.account_suffix;
REVOKE ALL ON fedis.account_ids, fedis.account_suffix
    FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.reserve_account_id(actor text, milliseconds bigint)
RETURNS TABLE(account_id bigint, created boolean)
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s'
AS $$
DECLARE
    collision text;
BEGIN
    IF milliseconds IS NULL OR milliseconds NOT BETWEEN 1 AND 140737488355327 THEN
        RAISE EXCEPTION 'invalid account timestamp';
    END IF;
    FOR attempt IN 1..16 LOOP
        BEGIN
            RETURN QUERY
                INSERT INTO fedis.account_ids AS a (id, actor_uri)
                VALUES ((milliseconds << 16) | (nextval('fedis.account_suffix') & 65535), actor)
                ON CONFLICT (actor_uri) DO SELECT
                RETURNING a.id, old.id IS NULL;
            RETURN;
        EXCEPTION WHEN unique_violation THEN
            -- Only the failed insert rolls back. The sequence keeps advancing.
            GET STACKED DIAGNOSTICS collision = CONSTRAINT_NAME;
            IF collision <> 'account_ids_pkey' THEN
                RAISE;
            END IF;
        END;
    END LOOP;
    -- Zero rows signals numeric exhaustion.
END
$$;
REVOKE ALL ON FUNCTION fedis.reserve_account_id(text, bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.reserve_account_id(text, bigint) TO fedis_operator;
