-- Project only the token's current local profile, in the same snapshot as
-- membership and scope verification. Keep app-only and insufficient-scope
-- rows distinguishable from expired grants for the HTTP error responses.
CREATE FUNCTION fedis.verify_account(digest bytea)
RETURNS TABLE (id bigint, name text, website text, account_id bigint,
               username text, actor_uri text, scopes text[], details text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT v.*, CASE WHEN v.scopes && ARRAY['read','read:accounts','profile'] THEN
        (fedis.alert_account(a.id, false) || jsonb_build_object(
            'created_at', to_char(to_timestamp((a.id >> 16)/1000.0) AT TIME ZONE 'UTC',
                                  'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
            'note', replace(replace(replace(a.bio, '&', '&amp;'), '<', '&lt;'), '>', '&gt;'),
            'header', '', 'header_static', '', 'emojis', '[]'::jsonb, 'fields', '[]'::jsonb,
            'discoverable', a.discoverable,
            'source', jsonb_build_object('note', a.bio, 'fields', '[]'::jsonb,
                                         'indexable', a.indexable)
        ))::text END
    FROM fedis.verify_token(digest) v LEFT JOIN fedis.accounts a ON a.id = v.account_id;
END;
REVOKE ALL ON FUNCTION fedis.verify_account(bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.verify_account(bytea) TO fedis_runtime;
