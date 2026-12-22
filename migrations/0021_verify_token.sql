-- Read both token kinds and live authorization state in one snapshot.
CREATE FUNCTION fedis.verify_token(digest bytea)
RETURNS TABLE (id bigint, name text, website text, account_id bigint,
               username text, actor_uri text, scopes text[])
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT a.id, a.name, a.website, NULL::bigint, NULL::text, NULL::text, NULL::text[]
    FROM fedis.verify_app_token(digest) a
    UNION ALL
    SELECT a.id, a.name, a.website, p.id, p.username, i.actor_uri, t.scopes
    FROM fedis.user_tokens t
    JOIN fedis.oauth_applications a ON a.id = t.application_id
    JOIN fedis.account_memberships m ON m.id = t.membership_id
    JOIN fedis.users u ON u.id = m.user_id
    JOIN fedis.accounts p ON p.id = m.account_id
    JOIN fedis.account_ids i ON i.id = p.id
    WHERE t.token_digest = digest AND t.grant_generation = a.grant_generation
      AND u.state = 'active' AND NOT p.suspended AND t.scopes <@ a.scopes;
END;
REVOKE ALL ON FUNCTION fedis.verify_token(bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.verify_token(bytea) TO fedis_runtime;
