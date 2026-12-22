-- Keep login decisions separate from reversible profile restrictions.
CREATE TABLE fedis.login_freezes (
    id bigint DEFAULT nextval('fedis.account_decisions_id_seq') PRIMARY KEY,
    actor_id bigint NOT NULL,
    user_id bigint NOT NULL,
    account_id bigint NOT NULL,
    profiles bigint[] NOT NULL,
    report_id bigint,
    reason text NOT NULL CHECK (length(reason)<=1000),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
REVOKE ALL ON fedis.login_freezes FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.freeze_login(bearer bytea, subject bigint, person bigint,
    report bigint, explanation text, confirmed bigint[])
RETURNS TABLE(decision bigint, profiles bigint[])
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    actor bigint;
    profile bigint;
    previous text;
BEGIN
    IF bearer IS NULL OR current_setting('transaction_isolation') <> 'read committed'
        THEN RETURN; END IF;
    actor := fedis.authorize_staff(bearer,NULL,'moderate_account',subject::text);
    IF actor IS NULL THEN RETURN; END IF;
    -- Serialize with credential issuance and new membership foreign keys.
    SELECT state INTO previous FROM fedis.users
        WHERE id=person AND state<>'disabled' FOR UPDATE;
    IF NOT FOUND THEN RETURN; END IF;
    -- Lock existing memberships against removal. No staff appointment
    -- can cover more than 1024 targets.
    profiles := ARRAY(SELECT account_id FROM fedis.account_memberships
        WHERE user_id=person ORDER BY account_id LIMIT 1025 FOR SHARE);
    IF subject IS NULL OR NOT subject=ANY(profiles) OR cardinality(profiles)>1024
        THEN RETURN; END IF;
    FOREACH profile IN ARRAY profiles LOOP
        IF fedis.authorize_staff(bearer,NULL,'moderate_account',profile::text)
            IS DISTINCT FROM actor THEN RETURN; END IF;
    END LOOP;
    IF report IS NOT NULL THEN
        PERFORM FROM fedis.reports WHERE id=report AND target=subject FOR SHARE;
        IF NOT FOUND THEN RETURN; END IF;
    END IF;
    IF confirmed IS NULL THEN RETURN NEXT; RETURN; END IF;
    IF confirmed IS DISTINCT FROM profiles THEN RETURN; END IF;

    PERFORM fedis.disable_user(person);
    INSERT INTO fedis.login_freezes(actor_id,user_id,account_id,profiles,report_id,reason)
        VALUES(actor,person,subject,profiles,report,explanation) RETURNING id INTO decision;
    INSERT INTO fedis.audit_events(actor_user_id,target_user_id,case_id,action,reason_code,old_state,new_state)
        VALUES(actor,person,report,'account_action','moderation',jsonb_build_object('state',previous),
            jsonb_build_object('target',subject,'decision',decision,'type','disable',
                'state','disabled','profiles',profiles));
    RETURN NEXT;
END
$$;
REVOKE ALL ON FUNCTION fedis.freeze_login(bytea,bigint,bigint,bigint,text,bigint[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.freeze_login(bytea,bigint,bigint,bigint,text,bigint[]) TO fedis_runtime;
