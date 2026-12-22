CREATE UNIQUE INDEX local_handles ON fedis.accounts(username) WHERE kind = 'local';

CREATE FUNCTION fedis.webfinger(handle text) RETURNS text
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT i.actor_uri
    FROM fedis.accounts a JOIN fedis.account_ids i ON i.id = a.id
    WHERE a.kind = 'local' AND a.username = handle AND NOT a.suspended
      AND EXISTS (
          SELECT FROM fedis.account_memberships m JOIN fedis.users u ON u.id = m.user_id
          WHERE m.account_id = a.id AND u.state = 'active'
      );
END;
REVOKE ALL ON FUNCTION fedis.webfinger(text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.webfinger(text) TO fedis_runtime;
