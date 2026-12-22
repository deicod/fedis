CREATE TABLE fedis.actor_keys (
    actor_uri text COLLATE "C" PRIMARY KEY,
    sealed bytea NOT NULL CHECK (octet_length(sealed) BETWEEN 41 AND 4096)
);
REVOKE ALL ON fedis.actor_keys FROM PUBLIC, fedis_runtime, fedis_operator;

-- NULL candidate probes without provisioning. Recheck eligibility on creation.
CREATE FUNCTION fedis.local_actor(actor text, candidate bytea)
RETURNS TABLE(domain text, handle text, application boolean, sealed bytea)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s'
AS $$
BEGIN
    SELECT i.domain INTO STRICT domain FROM fedis.instance i WHERE singleton;
    application := actor = 'https://' || domain || '/actor';
    IF application THEN
        IF EXISTS (
            SELECT FROM fedis.account_ids i LEFT JOIN fedis.accounts a USING (id)
            WHERE i.actor_uri = actor AND (a.kind IS DISTINCT FROM 'instance' OR a.suspended)
        ) THEN
            RETURN;
        END IF;
        handle := domain;
    ELSE
        SELECT a.username INTO handle
        FROM fedis.account_ids i JOIN fedis.accounts a USING (id)
        WHERE i.actor_uri = actor AND a.kind = 'local'
          AND starts_with(actor, 'https://' || domain || '/users/')
          AND fedis.webfinger(a.username) = actor;
        IF NOT FOUND THEN
            RETURN;
        END IF;
    END IF;

    IF candidate IS NOT NULL THEN
        INSERT INTO fedis.actor_keys AS k VALUES (actor, candidate)
        ON CONFLICT (actor_uri) DO SELECT RETURNING k.sealed INTO sealed;
    ELSE
        SELECT k.sealed INTO sealed FROM fedis.actor_keys k WHERE k.actor_uri = actor;
    END IF;
    RETURN NEXT;
END
$$;
REVOKE ALL ON FUNCTION fedis.local_actor(text, bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.local_actor(text, bytea) TO fedis_runtime;
