CREATE TABLE fedis.posting_defaults (
    membership_id bigint PRIMARY KEY REFERENCES fedis.account_memberships ON DELETE CASCADE,
    privacy text CHECK (privacy IN ('public','unlisted','private','direct')),
    language text CHECK (language COLLATE "C" ~ '^[A-Za-z]{2,8}(-[A-Za-z0-9]{1,8})*$'
                         AND length(language) <= 64),
    quote_policy text CHECK (quote_policy IN ('public','nobody'))
);
REVOKE ALL ON fedis.posting_defaults FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.member_credentials(member bigint) RETURNS text
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT
        (fedis.alert_account(a.id, false) || jsonb_build_object(
            'created_at', to_char(to_timestamp((a.id >> 16)/1000.0) AT TIME ZONE 'UTC',
                                  'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
            'note', replace(replace(replace(a.bio, '&', '&amp;'), '<', '&lt;'), '>', '&gt;'),
            'header', '', 'header_static', '', 'emojis', '[]'::jsonb, 'fields', fedis.account_fields(a.id,false),
            'discoverable', a.discoverable,
            'source', jsonb_build_object('note', a.bio, 'fields', fedis.account_fields(a.id,true),
                'indexable', a.indexable, 'sensitive', false,
                'privacy', coalesce(d.privacy, CASE WHEN a.locked THEN 'private' ELSE 'public' END),
                'language', d.language, 'quote_policy', d.quote_policy)
        ))::text
    FROM fedis.account_memberships m JOIN fedis.accounts a ON a.id=m.account_id
    LEFT JOIN fedis.posting_defaults d ON d.membership_id=m.id
    WHERE m.id=member;
END;
REVOKE ALL ON FUNCTION fedis.member_credentials(bigint) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.verify_account(digest bytea)
RETURNS TABLE (id bigint, name text, website text, account_id bigint,
               username text, actor_uri text, scopes text[], details text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT v.*, CASE WHEN v.scopes && ARRAY['read','read:accounts','profile'] THEN
        fedis.member_credentials(t.membership_id) END
    FROM fedis.verify_token(digest) v
    LEFT JOIN fedis.user_tokens t ON t.token_digest=digest AND v.account_id IS NOT NULL;
END;

DROP FUNCTION fedis.update_profile(bytea,text,text,text[],text[]);
DROP FUNCTION fedis.credential_details(bigint);

CREATE FUNCTION fedis.update_profile(digest bytea, new_name text, new_note text,
    names text[], vals text[], new_locked boolean, new_discoverable boolean,
    new_indexable boolean, visibility text, lang text, policy text)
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
    -- Android echoes the current discovery flags on personal saves. Compare
    -- under the account lock so an editor cannot overwrite a concurrent change.
    IF new_name IS NOT NULL OR new_note IS NOT NULL OR names IS NOT NULL OR vals IS NOT NULL
       OR EXISTS (SELECT FROM fedis.accounts WHERE id=target AND
           (locked <> new_locked OR discoverable <> new_discoverable OR indexable <> new_indexable)) THEN
        IF NOT EXISTS (
            SELECT FROM fedis.permission_inputs(person,member_id,target,'edit_profile') p
            WHERE coalesce(p.allowed,p.role IN ('manager','owner'))
        ) THEN RAISE insufficient_privilege; END IF;

        UPDATE fedis.accounts SET display_name=coalesce(new_name,display_name),
            bio=coalesce(new_note,bio), locked=coalesce(new_locked,locked),
            discoverable=coalesce(new_discoverable,discoverable),
            indexable=coalesce(new_indexable,indexable) WHERE id=target;
    END IF;
    -- The account lock serializes replacements, including the first insert.
    IF names IS NOT NULL OR vals IS NOT NULL THEN
        IF names IS NULL OR vals IS NULL OR cardinality(names) <> cardinality(vals)
           OR cardinality(names) > 4 THEN RAISE invalid_parameter_value; END IF;
        DELETE FROM fedis.profile_fields WHERE account_id=target;
        INSERT INTO fedis.profile_fields(account_id,position,name,value)
            SELECT target,ordinality,name,value
            FROM unnest(names,vals) WITH ORDINALITY AS f(name,value,ordinality);
    END IF;
    IF visibility IS NOT NULL OR lang IS NOT NULL OR policy IS NOT NULL THEN
        -- Empty lang explicitly clears the default. SQL NULL preserves it.
        INSERT INTO fedis.posting_defaults AS d (membership_id,privacy,language,quote_policy)
        VALUES(member_id,visibility,nullif(lang,''),policy)
        ON CONFLICT (membership_id) DO UPDATE SET
            privacy=coalesce(visibility,d.privacy),
            language=CASE WHEN lang IS NULL THEN d.language ELSE excluded.language END,
            quote_policy=coalesce(policy,d.quote_policy);
    END IF;
    RETURN fedis.member_credentials(member_id);
END
$$;
REVOKE ALL ON FUNCTION fedis.update_profile(bytea,text,text,text[],text[],boolean,boolean,boolean,text,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.update_profile(bytea,text,text,text[],text[],boolean,boolean,boolean,text,text,text) TO fedis_runtime;
