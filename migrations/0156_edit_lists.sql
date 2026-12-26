-- Change the named settings of an own list or delete it with its members.
-- NULL means that the member may not do this, an empty text that there is no
-- such list.
CREATE FUNCTION fedis.edit_list(digest bytea, target bigint, label text, hide boolean,
    policy text, removing boolean)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    person bigint;
    member bigint;
    result text;
BEGIN
    SELECT m.account_id,m.user_id,m.id INTO actor,person,member
    FROM fedis.user_tokens t
    JOIN fedis.oauth_applications a ON a.id=t.application_id
    JOIN fedis.account_memberships m ON m.id=t.membership_id
    JOIN fedis.users u ON u.id=m.user_id
    JOIN fedis.effective_accounts p ON p.id=m.account_id
    WHERE t.token_digest=digest AND t.grant_generation=a.grant_generation
      AND u.state='active' AND NOT p.suspended AND t.scopes <@ a.scopes
      AND 'write'=ANY(t.scopes)
    FOR SHARE;
    IF NOT FOUND OR NOT EXISTS (
        SELECT FROM fedis.permission_inputs(person,member,actor,'manage_follows')
        WHERE coalesce(allowed,role IN ('manager','owner'))
    ) THEN RETURN NULL; END IF;
    IF removing THEN
        DELETE FROM fedis.lists WHERE owner_id=actor AND id=target RETURNING '{}' INTO result;
    ELSE
        UPDATE fedis.lists SET title=coalesce(label,title), exclusive=coalesce(hide,exclusive),
            replies_policy=coalesce(policy,replies_policy)
        WHERE owner_id=actor AND id=target
        RETURNING jsonb_build_object('id',id::text,'title',title,
            'exclusive',exclusive,'replies_policy',replies_policy)::text INTO result;
    END IF;
    RETURN coalesce(result,'');
END;
$$;
REVOKE ALL ON FUNCTION fedis.edit_list(bytea,bigint,text,boolean,text,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.edit_list(bytea,bigint,text,boolean,text,boolean) TO fedis_runtime;
