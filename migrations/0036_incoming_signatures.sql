CREATE FUNCTION fedis.actor_locked(actor text) RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT a.locked FROM fedis.account_ids i JOIN fedis.accounts a USING (id)
    WHERE i.actor_uri = actor AND a.kind = 'local' AND fedis.webfinger(a.username) = actor;
END;

-- Expire previously discovered keys even when the sender keeps using an old key.
ALTER TABLE fedis.remote_actors ADD COLUMN key_checked timestamptz NOT NULL DEFAULT '-infinity';
ALTER TABLE fedis.remote_actors ALTER COLUMN key_checked SET DEFAULT now();

-- No reservation means a first contact. A retired or suspended identity
-- must remain distinguishable from a first contact.
CREATE FUNCTION fedis.sender_key(actor text)
RETURNS TABLE(kid text, pem text, fresh boolean)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT r.key_id, r.public_pem, r.key_checked > now() - interval '1 hour'
    FROM fedis.account_ids i
    LEFT JOIN fedis.accounts a ON a.id = i.id AND a.kind = 'remote' AND NOT a.suspended
    LEFT JOIN fedis.remote_actors r ON r.account_id = a.id
    WHERE i.actor_uri = actor;
END;

-- Don't undo a concurrent discovery, transfer a handle or create a profile.
CREATE FUNCTION fedis.refresh_sender_key(actor text, old_id text, old_pem text, kid text, pem text)
RETURNS boolean LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s'
BEGIN ATOMIC
    UPDATE fedis.remote_actors r SET key_id = kid, public_pem = pem, key_checked = now()
    FROM fedis.account_ids i JOIN fedis.accounts a USING (id)
    WHERE i.actor_uri = actor AND r.account_id = i.id AND NOT a.suspended
      AND r.key_id = old_id AND r.public_pem = old_pem
    RETURNING true;
END;

REVOKE ALL ON FUNCTION fedis.actor_locked(text), fedis.sender_key(text),
    fedis.refresh_sender_key(text,text,text,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.actor_locked(text), fedis.sender_key(text),
    fedis.refresh_sender_key(text,text,text,text,text) TO fedis_runtime;
