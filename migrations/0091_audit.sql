-- No live foreign keys. Removing a subject must preserve their history.
CREATE TABLE fedis.audit_events (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    occurred_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    request_id uuid NOT NULL DEFAULT gen_random_uuid(),
    actor_login name,
    actor_user_id bigint,
    target_user_id bigint NOT NULL,
    action text NOT NULL CHECK (action IN ('set_staff','remove_staff','read_audit')),
    reason_code text NOT NULL CHECK (reason_code IN ('operator','membership_removed','inspection')),
    case_id bigint,
    old_state jsonb,
    new_state jsonb,
    inspected_id bigint,
    CHECK (num_nonnulls(actor_login, actor_user_id) = 1)
);
CREATE INDEX ON fedis.audit_events(target_user_id, id);
REVOKE ALL ON fedis.audit_events FROM PUBLIC, fedis_runtime, fedis_operator;
-- Even the owning migration role has no ordinary UPDATE, DELETE or TRUNCATE.
REVOKE ALL ON fedis.audit_events FROM fedis_migrator;
GRANT INSERT, SELECT ON fedis.audit_events TO fedis_migrator;

-- Only copy structured grant data. Older grants accepted arbitrary target text.
CREATE FUNCTION fedis.staff_state(person bigint)
RETURNS jsonb LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT jsonb_build_object('membership', p.membership_id, 'appointed_at', p.appointed_at,
        'permissions', jsonb_agg(jsonb_build_array(g.action, CASE
            WHEN g.action = 'manage_domain' AND g.target ~ '^[a-z0-9.-]+$' THEN g.target
            WHEN g.action <> 'manage_domain' AND g.target ~ '^[1-9][0-9]{0,18}$' THEN g.target
            ELSE NULL END) ORDER BY g.action,g.target))
    FROM fedis.staff_profiles p JOIN fedis.staff_permissions g USING (user_id)
    WHERE p.user_id = person GROUP BY p.user_id
$$;
REVOKE ALL ON FUNCTION fedis.staff_state(bigint) FROM PUBLIC, fedis_runtime, fedis_operator;

ALTER FUNCTION fedis.set_staff(bigint,bigint,text[],text[]) RENAME TO replace_staff;
REVOKE ALL ON FUNCTION fedis.replace_staff(bigint,bigint,text[],text[]) FROM fedis_operator;

CREATE FUNCTION fedis.set_staff(person bigint, member bigint, actions text[], targets text[])
RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    prior jsonb;
BEGIN
    -- Match change_membership: lock the account before the person and
    -- profile. replace_staff validates the membership under these locks.
    IF member IS NOT NULL THEN
        PERFORM 1 FROM fedis.accounts a JOIN fedis.account_memberships m ON m.account_id = a.id
            WHERE m.id = member AND m.user_id = person FOR SHARE OF a;
        IF NOT FOUND THEN RAISE EXCEPTION 'invalid appointment'; END IF;
    END IF;
    PERFORM 1 FROM fedis.users WHERE id = person FOR UPDATE;
    -- Membership removal locks the profile, not necessarily its user.
    -- Take a fresh snapshot after any wait for its cascade to commit.
    PERFORM 1 FROM fedis.staff_profiles WHERE user_id = person FOR UPDATE;
    prior := fedis.staff_state(person);
    PERFORM fedis.replace_staff(person, member, actions, targets);
    INSERT INTO fedis.audit_events(actor_login,target_user_id,action,reason_code,old_state,new_state)
    VALUES (session_user,person,CASE WHEN member IS NULL THEN 'remove_staff' ELSE 'set_staff' END,
            'operator',prior,fedis.staff_state(person));
END
$$;
REVOKE ALL ON FUNCTION fedis.set_staff(bigint,bigint,text[],text[]) FROM PUBLIC, fedis_runtime;
GRANT EXECUTE ON FUNCTION fedis.set_staff(bigint,bigint,text[],text[]) TO fedis_operator;

-- Capture the appointment before the membership FK cascades. apply_role
-- has already recorded the owner who requested removal.
CREATE FUNCTION fedis.audit_membership_removal()
RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    actor bigint;
BEGIN
    PERFORM 1 FROM fedis.staff_profiles WHERE membership_id = OLD.id FOR UPDATE;
    IF FOUND THEN
        SELECT actor_user_id INTO actor FROM fedis.membership_history
            WHERE membership_id = OLD.id AND new_role IS NULL ORDER BY id DESC LIMIT 1;
        INSERT INTO fedis.audit_events(actor_login,actor_user_id,target_user_id,action,reason_code,old_state)
        VALUES (CASE WHEN actor IS NULL THEN session_user END,actor,OLD.user_id,
                'remove_staff','membership_removed',fedis.staff_state(OLD.user_id));
    END IF;
    RETURN OLD;
END
$$;
REVOKE ALL ON FUNCTION fedis.audit_membership_removal() FROM PUBLIC, fedis_runtime, fedis_operator;
CREATE TRIGGER audit_membership_removal BEFORE DELETE ON fedis.account_memberships
    FOR EACH ROW EXECUTE FUNCTION fedis.audit_membership_removal();

-- One event per inspection. Scope reads to the user whose appointment changed.
CREATE FUNCTION fedis.read_audit(bearer bytea, browser bytea, person bigint, event_id bigint)
RETURNS fedis.audit_events LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    item fedis.audit_events;
BEGIN
    actor := fedis.authorize_staff(bearer,browser,'read_audit',person::text);
    IF actor IS NULL THEN RETURN NULL; END IF;
    SELECT * INTO item FROM fedis.audit_events WHERE id = event_id AND target_user_id = person;
    IF NOT FOUND THEN RETURN NULL; END IF;
    INSERT INTO fedis.audit_events(actor_user_id,target_user_id,action,reason_code,inspected_id)
    VALUES (actor,person,'read_audit','inspection',event_id);
    RETURN item;
END
$$;
REVOKE ALL ON FUNCTION fedis.read_audit(bytea,bytea,bigint,bigint) FROM PUBLIC, fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.read_audit(bytea,bytea,bigint,bigint) TO fedis_runtime;
