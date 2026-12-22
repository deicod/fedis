-- An explicit instance appointment. Never interpret a scoped target as a wildcard.
ALTER TABLE fedis.staff_permissions DROP CONSTRAINT staff_permissions_action_check,
    ADD CHECK (action IN ('read_report','assign_report','resolve_report','moderate_post',
        'moderate_account','warn','manage_domain','review_appeal','read_audit')
        OR (action='instance_admin' AND target='instance'));

GRANT SELECT ON fedis.instance, fedis._sqlx_migrations TO fedis_operator;

CREATE FUNCTION fedis.admin_users(after_id bigint)
RETURNS TABLE(person bigint, login text, state text, profile text, administrator boolean)
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT u.id,u.email,u.state,a.username,EXISTS (
        SELECT FROM fedis.staff_permissions WHERE user_id=u.id AND action='instance_admin')
    FROM fedis.users u
    LEFT JOIN fedis.provisioning_history h ON h.user_id=u.id
    LEFT JOIN fedis.accounts a ON a.id=h.account_id
    WHERE u.id>after_id ORDER BY u.id LIMIT 100
$$;
CREATE INDEX provisioning_user ON fedis.provisioning_history(user_id);

-- Only an operator may appoint a pending owner. No staff session or token can
-- use that appointment before activation. Never silently replace scoped staff.
CREATE FUNCTION fedis.admin_access(person bigint, appoint boolean)
RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    member bigint;
    status text;
BEGIN
    IF current_setting('transaction_isolation') <> 'read committed' OR appoint IS NULL THEN
        RAISE EXCEPTION 'invalid appointment';
    END IF;
    IF appoint THEN
        SELECT m.id INTO STRICT member FROM fedis.provisioning_history h
            JOIN fedis.account_memberships m ON m.id=h.membership_id
            JOIN fedis.accounts a ON a.id=m.account_id
            WHERE h.user_id=person AND m.user_id=person AND m.role='owner'
                AND NOT a.suspended FOR SHARE OF a,m;
    END IF;
    SELECT state INTO STRICT status FROM fedis.users WHERE id=person FOR UPDATE;
    IF NOT appoint THEN
        PERFORM FROM fedis.staff_permissions WHERE user_id=person AND action='instance_admin' FOR UPDATE;
        IF NOT FOUND THEN RAISE EXCEPTION 'not an administrator'; END IF;
        PERFORM fedis.set_staff(person,NULL,NULL,NULL);
    ELSIF status='disabled' OR EXISTS (SELECT FROM fedis.staff_profiles WHERE user_id=person) THEN
        RAISE EXCEPTION 'appointment unavailable';
    ELSIF status='active' THEN
        PERFORM fedis.set_staff(person,member,ARRAY['instance_admin'],ARRAY['instance']);
    ELSE
        INSERT INTO fedis.staff_profiles(user_id,membership_id) VALUES(person,member);
        INSERT INTO fedis.staff_permissions VALUES(person,'instance_admin','instance');
        INSERT INTO fedis.audit_events(actor_login,target_user_id,action,reason_code,new_state)
            VALUES(session_user,person,'set_staff','operator',fedis.staff_state(person));
    END IF;
END
$$;
REVOKE ALL ON FUNCTION fedis.admin_access(bigint,boolean), fedis.admin_users(bigint)
    FROM PUBLIC, fedis_runtime;
GRANT EXECUTE ON FUNCTION fedis.admin_access(bigint,boolean), fedis.admin_users(bigint)
    TO fedis_operator;

CREATE OR REPLACE FUNCTION fedis.authorize_staff(bearer bytea, browser bytea, op text, subject text)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    person bigint;
    profile fedis.staff_profiles;
    required text;

BEGIN
    IF subject IS NULL OR (bearer IS NULL) = (browser IS NULL)
        OR current_setting('transaction_isolation') <> 'read committed' THEN RETURN NULL; END IF;
    IF browser IS NOT NULL THEN
        SELECT user_id INTO person FROM fedis.browser_sessions WHERE digest = browser;
    ELSE
        SELECT m.user_id INTO person FROM fedis.user_tokens t
            JOIN fedis.account_memberships m ON m.id = t.membership_id WHERE t.token_digest = bearer;
    END IF;
    PERFORM 1 FROM fedis.users WHERE id = person AND state = 'active' FOR SHARE;
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT p.* INTO profile FROM fedis.staff_profiles p
        JOIN fedis.staff_permissions g USING (user_id)
        JOIN fedis.account_memberships m ON m.id = p.membership_id AND m.user_id = p.user_id
        JOIN fedis.accounts a ON a.id = m.account_id
        WHERE p.user_id = person AND NOT a.suspended AND (
          (g.action='instance_admin' AND op IN ('read_report','assign_report','resolve_report',
            'moderate_post','moderate_account','warn','manage_domain','read_domain','review_appeal','read_audit'))
          OR (g.action<>'instance_admin' AND g.action = CASE WHEN op='read_domain' THEN 'manage_domain' ELSE op END
          AND g.target = subject))
        FOR SHARE;
    IF NOT FOUND THEN RETURN NULL; END IF;

    IF browser IS NOT NULL THEN
        IF fedis.staff_session(browser, profile.membership_id) THEN RETURN person; END IF;
        RETURN NULL;
    END IF;

    required := CASE
        WHEN op = 'read_report' THEN 'admin:read:reports'
        WHEN op IN ('assign_report','resolve_report') THEN 'admin:write:reports'
        WHEN op IN ('moderate_post','moderate_account','warn') THEN 'admin:write:accounts'
        WHEN op = 'read_domain' THEN 'admin:read:domain_blocks'
        WHEN op = 'manage_domain' THEN 'admin:write:domain_blocks'
        WHEN op = 'review_appeal' THEN 'admin:write:appeals'
        WHEN op = 'read_audit' THEN 'admin:read:audit'
    END;
    PERFORM 1 FROM fedis.user_tokens t JOIN fedis.oauth_applications a ON a.id = t.application_id
        WHERE t.token_digest = bearer AND t.membership_id = profile.membership_id
          AND t.grant_generation = a.grant_generation AND t.scopes <@ a.scopes
          AND t.scopes && ARRAY[required, split_part(required, ':', 1) || ':' || split_part(required, ':', 2)]
        FOR SHARE;
    IF FOUND THEN RETURN person; END IF;
    RETURN NULL;
END
$$;

CREATE OR REPLACE FUNCTION fedis.read_domains(bearer bytea, item bigint, before_id bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    result jsonb := '[]';
    rule fedis.domain_rules;
BEGIN
    FOR rule IN
        SELECT r.* FROM fedis.user_tokens t
        JOIN fedis.staff_profiles p ON p.membership_id=t.membership_id
        JOIN fedis.staff_permissions g ON g.user_id=p.user_id AND g.action IN ('manage_domain','instance_admin')
        JOIN fedis.domain_rules r ON (g.action='instance_admin' OR r.domain=g.target)
        WHERE t.token_digest=bearer AND (item IS NULL OR r.id=item)
            AND (before_id IS NULL OR r.id<before_id)
        ORDER BY r.id DESC LIMIT 100 FOR SHARE OF r
    LOOP
        IF fedis.authorize_staff(bearer,NULL,'read_domain',rule.domain) IS NULL THEN RETURN NULL; END IF;
        result := result || (to_jsonb(rule)-'created_by' || jsonb_build_object('id',rule.id::text));
    END LOOP;
    IF item IS NOT NULL THEN RETURN (result->0)::text; END IF;
    RETURN result::text;
END
$$;

-- Display only a successful, audited inspection of the latest appointment.
CREATE FUNCTION fedis.inspect_appointment(browser bytea, person bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    latest bigint;
    event fedis.audit_events;
BEGIN
    SELECT id INTO latest FROM fedis.audit_events WHERE target_user_id=person
        AND action IN ('set_staff','remove_staff') ORDER BY id DESC LIMIT 1;
    SELECT * INTO event FROM fedis.read_audit(NULL,browser,person,latest);
    IF event.id IS NULL THEN RETURN NULL; END IF;
    RETURN jsonb_build_object('event',event.id::text,'action',event.action,
        'time',event.occurred_at,'appointment',event.new_state)::text;
END
$$;
REVOKE ALL ON FUNCTION fedis.inspect_appointment(bytea,bigint) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.inspect_appointment(bytea,bigint) TO fedis_runtime;
