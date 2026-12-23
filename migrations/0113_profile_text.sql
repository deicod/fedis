-- Share the credential projection without granting reads by arbitrary account ID.
CREATE FUNCTION fedis.credential_details(target bigint) RETURNS text
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT
        (fedis.alert_account(a.id, false) || jsonb_build_object(
            'created_at', to_char(to_timestamp((a.id >> 16)/1000.0) AT TIME ZONE 'UTC',
                                  'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
            'note', replace(replace(replace(a.bio, '&', '&amp;'), '<', '&lt;'), '>', '&gt;'),
            'header', '', 'header_static', '', 'emojis', '[]'::jsonb, 'fields', '[]'::jsonb,
            'discoverable', a.discoverable,
            'source', jsonb_build_object('note', a.bio, 'fields', '[]'::jsonb,
                                         'indexable', a.indexable)
        ))::text
    FROM fedis.accounts a WHERE a.id=target;
END;
REVOKE ALL ON FUNCTION fedis.credential_details(bigint) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.verify_account(digest bytea)
RETURNS TABLE (id bigint, name text, website text, account_id bigint,
               username text, actor_uri text, scopes text[], details text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT v.*, CASE WHEN v.scopes && ARRAY['read','read:accounts','profile'] THEN
        fedis.credential_details(v.account_id) END
    FROM fedis.verify_token(digest) v;
END;

CREATE FUNCTION fedis.update_profile_text(digest bytea, new_name text, new_note text)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    target bigint;
    member_id bigint;
    person bigint;
BEGIN
    SELECT m.account_id,m.id,m.user_id INTO target,member_id,person
    FROM fedis.user_tokens t
    JOIN fedis.account_memberships m ON m.id=t.membership_id
    JOIN fedis.oauth_applications a ON a.id=t.application_id
    JOIN fedis.users u ON u.id=m.user_id
    JOIN fedis.accounts p ON p.id=m.account_id
    WHERE t.token_digest=digest
    FOR SHARE OF m,t,a,u FOR NO KEY UPDATE OF p;

    -- Take a fresh snapshot after any wait for revocation or override changes.
    IF NOT FOUND OR NOT EXISTS (
        SELECT FROM fedis.verify_token(digest) v WHERE v.account_id=target
            AND v.scopes && ARRAY['write','write:accounts']
    ) THEN RETURN NULL; END IF;
    IF NOT EXISTS (
        SELECT FROM fedis.permission_inputs(person,member_id,target,'edit_profile') p
        WHERE coalesce(p.allowed,p.role IN ('manager','owner'))
    ) THEN RAISE insufficient_privilege; END IF;

    UPDATE fedis.accounts SET display_name=coalesce(new_name,display_name),
        bio=coalesce(new_note,bio) WHERE id=target;
    RETURN fedis.credential_details(target);
END
$$;
REVOKE ALL ON FUNCTION fedis.update_profile_text(bytea,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.update_profile_text(bytea,text,text) TO fedis_runtime;
