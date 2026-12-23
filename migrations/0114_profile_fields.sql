CREATE TABLE fedis.profile_fields (
    account_id bigint REFERENCES fedis.accounts ON DELETE CASCADE,
    position smallint CHECK (position BETWEEN 1 AND 4),
    name text NOT NULL CHECK (char_length(btrim(name)) > 0 AND char_length(name) <= 255),
    value text NOT NULL CHECK (char_length(value) <= 255),
    PRIMARY KEY (account_id, position)
);
REVOKE ALL ON fedis.profile_fields FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.field_text(input text, editable boolean) RETURNS text
LANGUAGE sql IMMUTABLE SET search_path = pg_catalog, pg_temp
RETURN CASE WHEN editable THEN input
    ELSE replace(replace(replace(input,'&','&amp;'),'<','&lt;'),'>','&gt;') END;

CREATE FUNCTION fedis.account_fields(target bigint, editable boolean) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'name',fedis.field_text(name,editable),
        'value',fedis.field_text(value,editable),
        'verified_at',NULL) ORDER BY position),'[]'::jsonb)
    FROM fedis.profile_fields WHERE account_id=target;
END;
REVOKE ALL ON FUNCTION fedis.field_text(text,boolean), fedis.account_fields(bigint,boolean) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.profile_card(subject bigint, digest bytea, scope text)
RETURNS text LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT (fedis.alert_account(a.id,false) || jsonb_build_object(
        'note',replace(replace(replace(a.bio,'&','&amp;'),'<','&lt;'),'>','&gt;'),
        'fields',fedis.account_fields(a.id,false),
        'followers_count',(SELECT count(*) FROM fedis.local_follows WHERE followed=a.id AND active),
        'following_count',(SELECT count(*) FROM fedis.local_follows WHERE follower=a.id AND active),
        'statuses_count',(SELECT count(*) FROM fedis.posts WHERE author_id=a.id
                          AND deleted_at IS NULL AND audience='public')))::text
    FROM fedis.effective_accounts a
    WHERE a.id=subject AND NOT a.suspended AND (a.kind='local' OR EXISTS (
        SELECT FROM fedis.remote_actors r WHERE r.account_id=a.id AND r.handle IS NOT NULL))
      AND (digest IS NULL OR EXISTS (
          SELECT FROM fedis.verify_token(digest) v WHERE v.account_id IS NOT NULL
            AND scope IN ('read:accounts','read:statuses') AND v.scopes && ARRAY['read',scope]
            AND NOT EXISTS (SELECT FROM fedis.local_blocks
                WHERE (blocker,blocked) IN ((v.account_id,a.id),(a.id,v.account_id)))
      ));
END;

-- Share the credential projection without granting reads by arbitrary account ID.
CREATE OR REPLACE FUNCTION fedis.credential_details(target bigint) RETURNS text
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
                                         'indexable', a.indexable)
        ))::text
    FROM fedis.accounts a WHERE a.id=target;
END;
REVOKE ALL ON FUNCTION fedis.credential_details(bigint) FROM PUBLIC;

DROP FUNCTION fedis.update_profile_text(bytea,text,text);
CREATE FUNCTION fedis.update_profile(digest bytea, new_name text, new_note text,
    names text[], vals text[])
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
    -- The account lock serializes replacements, including the first insert.
    IF names IS NOT NULL OR vals IS NOT NULL THEN
        IF names IS NULL OR vals IS NULL OR cardinality(names) <> cardinality(vals)
           OR cardinality(names) > 4 THEN RAISE invalid_parameter_value; END IF;
        DELETE FROM fedis.profile_fields WHERE account_id=target;
        INSERT INTO fedis.profile_fields(account_id,position,name,value)
            SELECT target,ordinality,name,value
            FROM unnest(names,vals) WITH ORDINALITY AS f(name,value,ordinality);
    END IF;
    RETURN fedis.credential_details(target);
END
$$;
REVOKE ALL ON FUNCTION fedis.update_profile(bytea,text,text,text[],text[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.update_profile(bytea,text,text,text[],text[]) TO fedis_runtime;
