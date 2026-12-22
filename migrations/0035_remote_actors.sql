CREATE TABLE fedis.remote_actors (
    account_id bigint PRIMARY KEY,
    kind text GENERATED ALWAYS AS ('remote') STORED,
    FOREIGN KEY (account_id, kind) REFERENCES fedis.accounts(id, kind),
    handle text COLLATE "C" UNIQUE,
    key_id text COLLATE "C" NOT NULL,
    public_pem text NOT NULL,
    inbox text NOT NULL,
    shared_inbox text
);
REVOKE ALL ON fedis.remote_actors FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.cache_actor(actor text, username text, host text,
    kid text, pem text, individual text, shared text)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s'
AS $$
DECLARE
    profile bigint;
    fresh boolean;
    address text := lower(username COLLATE "C") || '@' || host;
BEGIN
    IF host COLLATE "C" !~ '^[a-z0-9.-]+$' OR host LIKE '%.' OR NOT starts_with(actor, 'https://' || host || '/')
       OR NOT EXISTS (SELECT FROM fedis.instance WHERE singleton AND domain <> host) THEN
        RAISE EXCEPTION 'invalid remote origin';
    END IF;
    SELECT account_id, created INTO STRICT profile, fresh
    FROM fedis.reserve_account_id(actor, floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint);
    IF fresh THEN
        INSERT INTO fedis.accounts(id, kind, username) VALUES(profile, 'remote', username);
    ELSE
        UPDATE fedis.accounts SET username = $2
        WHERE id = profile AND kind = 'remote' AND NOT suspended;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'remote profile unavailable';
        END IF;
    END IF;

    -- Reassignment invalidates a lookup, never the previous actor's identity.
    UPDATE fedis.remote_actors SET handle = NULL WHERE handle = address AND account_id <> profile;
    INSERT INTO fedis.remote_actors(account_id, handle, key_id, public_pem, inbox, shared_inbox)
    VALUES(profile, address, kid, pem, individual, shared)
    ON CONFLICT (account_id) DO UPDATE SET handle = address, key_id = kid,
        public_pem = pem, inbox = individual, shared_inbox = shared;
    RETURN profile;
END
$$;
REVOKE ALL ON FUNCTION fedis.cache_actor(text,text,text,text,text,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.cache_actor(text,text,text,text,text,text,text) TO fedis_runtime;
