-- An empty policy forgets the saved one, just like an empty language. NULL still
-- keeps both.
DO $$
DECLARE
    edit record;
    definition text;
BEGIN
    FOR edit IN SELECT * FROM (VALUES
        ($a$VALUES(member_id,visibility,nullif(lang,''),policy)$a$,
         $a$VALUES(member_id,visibility,nullif(lang,''),nullif(policy,''))$a$),
        ($a$quote_policy=coalesce(policy,d.quote_policy)$a$,
         $a$quote_policy=CASE WHEN policy IS NULL THEN d.quote_policy ELSE excluded.quote_policy END$a$)
    ) AS edits(anchor, body)
    LOOP
        definition := pg_get_functiondef(
            'fedis.update_profile(bytea,text,text,text[],text[],boolean,boolean,boolean,text,text,text)'::regprocedure);
        IF array_length(string_to_array(definition, edit.anchor), 1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unknown body of update_profile at %', edit.anchor;
        END IF;
        EXECUTE replace(definition, edit.anchor, edit.body);
    END LOOP;
END
$$;

-- Take the avatar or header off a profile. update_profile locks the account and
-- membership and revalidates the bearer, as it does for update_profile_images.
CREATE FUNCTION fedis.clear_profile_image(digest bytea, slot text) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    who fedis.account_memberships;
BEGIN
    IF fedis.update_profile(digest,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL) IS NULL
        THEN RETURN NULL; END IF;
    SELECT m.* INTO STRICT who FROM fedis.user_tokens t
        JOIN fedis.account_memberships m ON m.id=t.membership_id WHERE t.token_digest=digest;
    IF NOT EXISTS (
        SELECT FROM fedis.permission_inputs(who.user_id,who.id,who.account_id,'edit_profile') p
        WHERE coalesce(p.allowed,p.role IN ('manager','owner'))
    ) THEN RAISE insufficient_privilege; END IF;
    UPDATE fedis.media SET state='retired',profile_slot=NULL
        WHERE account_id=who.account_id AND profile_slot=slot;
    RETURN fedis.member_credentials(who.id);
END
$$;
REVOKE ALL ON FUNCTION fedis.clear_profile_image(bytea,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.clear_profile_image(bytea,text) TO fedis_runtime;
