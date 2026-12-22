-- Keep token digests private and expose only the current app identity.
CREATE FUNCTION fedis.verify_app_token(digest bytea)
RETURNS TABLE (id bigint, name text, website text)
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
AS $$
    SELECT a.id, a.name, a.website
    FROM fedis.app_tokens t
    JOIN fedis.oauth_applications a ON a.id = t.application_id
    WHERE t.token_digest = digest AND a.confidential
      AND t.grant_generation = a.grant_generation
$$;
REVOKE ALL ON FUNCTION fedis.verify_app_token(bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.verify_app_token(bytea) TO fedis_runtime;
