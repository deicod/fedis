-- Do not expose token ownership or whether a previous call removed the row.
CREATE FUNCTION fedis.revoke_app_token(target text, digest bytea)
RETURNS void LANGUAGE sql SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s'
AS $$
    DELETE FROM fedis.app_tokens t
    USING fedis.oauth_applications a
    WHERE a.client_id = target AND t.application_id = a.id
      AND t.token_digest = digest
$$;
REVOKE ALL ON FUNCTION fedis.revoke_app_token(text, bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.revoke_app_token(text, bytea) TO fedis_runtime;
