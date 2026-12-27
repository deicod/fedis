-- Accounts as staff see them, and the end of every restriction of one kind.

ALTER TABLE fedis.audit_events
    DROP CONSTRAINT audit_events_action_check,
    ADD CONSTRAINT audit_events_action_check CHECK (action IN ('set_staff','remove_staff','read_audit',
        'list_reports','read_report','read_evidence','assign_to_self','unassign','resolve','reopen',
        'update_report','list_accounts','read_account','account_action','post_action','reverse_action',
        'read_appeal','approve','reject','manage_domain','manage_instance','manage_rule'));

-- Only a freeze that still lasts can be lifted. It ends with an approved appeal,
-- when staff lift it and when an operator disables the login after all.
ALTER TABLE fedis.login_freezes
    ADD COLUMN ended_by bigint,
    ADD COLUMN ended_at timestamptz;
UPDATE fedis.login_freezes f SET ended_by = a.reviewed_by, ended_at = a.reviewed_at
    FROM fedis.appeals a WHERE a.decision = f.id AND a.approved;
UPDATE fedis.login_freezes f SET ended_at = clock_timestamp()
    WHERE f.ended_at IS NULL AND (
        EXISTS (SELECT FROM fedis.users u WHERE u.id = f.user_id AND u.state <> 'disabled')
        OR EXISTS (SELECT FROM fedis.disablement_history h WHERE h.user_id = f.user_id AND h.disabled_at > f.created_at));
CREATE INDEX frozen_logins ON fedis.login_freezes(user_id) WHERE ended_at IS NULL;

-- What `enable` ends for a profile: every freeze of its members and any that was
-- imposed on it, even if that person has left the team since.
CREATE FUNCTION fedis.lasting_freezes(subject bigint) RETURNS SETOF fedis.login_freezes
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT f.* FROM fedis.login_freezes f WHERE f.ended_at IS NULL AND (f.account_id = subject
        OR f.user_id IN (SELECT m.user_id FROM fedis.account_memberships m WHERE m.account_id = subject));
END;

-- Give a login the state back that it had before this freeze. Sessions and apps
-- stay gone. Null if the freeze is over already.
CREATE FUNCTION fedis.end_freeze(item bigint, actor bigint) RETURNS text
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    person bigint;
    earlier text;
BEGIN
    SELECT user_id INTO person FROM fedis.login_freezes WHERE id = item;
    PERFORM FROM fedis.users WHERE id = person FOR UPDATE;
    UPDATE fedis.login_freezes SET ended_by = actor, ended_at = clock_timestamp() WHERE id = item AND ended_at IS NULL;
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT h.previous_state INTO earlier FROM fedis.disablement_history h
        WHERE h.user_id = person ORDER BY h.disabled_at DESC LIMIT 1;
    UPDATE fedis.users SET state = earlier WHERE id = person AND state = 'disabled';
    RETURN earlier;
END
$$;

-- What a local profile does for this instance. Several of its members can be on
-- the staff, and the highest appointment counts.
CREATE FUNCTION fedis.account_role(target bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT s.role FROM (
        SELECT fedis.staff_role(p.membership_id) AS role
        FROM fedis.staff_profiles p JOIN fedis.account_memberships m ON m.id = p.membership_id
        WHERE m.account_id = target) s
    ORDER BY (s.role->>'id') = '1' DESC, (s.role->>'permissions')::bigint DESC LIMIT 1;
END;

-- Whether this person may see everything. Everybody else sees the accounts of
-- their grants and does not learn who is on the staff.
CREATE FUNCTION fedis.sees_all(person bigint) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN EXISTS (SELECT FROM fedis.staff_permissions g WHERE g.user_id = person AND g.action = 'instance_admin');

CREATE FUNCTION fedis.account_entity(target bigint, actor bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN fedis.admin_account(target) || coalesce((SELECT jsonb_build_object('role', r.role)
    FROM fedis.account_role(target) r(role) WHERE r.role IS NOT NULL AND fedis.sees_all(actor)), '{}');

-- All servers of known accounts to which a rule of this severity applies, also
-- through a parent domain. A look at the rules for each account would take seconds.
CREATE FUNCTION fedis.ruled_servers(wanted text) RETURNS text[]
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT ARRAY(
        SELECT DISTINCT s.name FROM (
            SELECT DISTINCT fedis.origin_host(i.actor_uri) AS name
            FROM fedis.accounts a JOIN fedis.account_ids i ON i.id = a.id WHERE a.kind = 'remote') s
        CROSS JOIN LATERAL (SELECT string_to_array(s.name, '.') AS parts) l
        CROSS JOIN LATERAL generate_series(1, cardinality(l.parts)) n
        JOIN fedis.domain_rules r ON r.domain = array_to_string(l.parts[n:], '.') AND r.severity = wanted);
END;

-- One page of accounts. Null leaves a filter out. `ruled` are the servers whose
-- rule has the effect that `status` asks for.
CREATE FUNCTION fedis.find_accounts(targets bigint[], origin text, status text, host text, username text, shown text,
    roles text[], ruled text[], lo bigint, hi bigint, newer boolean, amount integer) RETURNS bigint[]
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    SELECT ARRAY(
        SELECT a.id FROM fedis.accounts a JOIN fedis.account_ids i ON i.id = a.id
        LEFT JOIN fedis.remote_actors r ON r.account_id = a.id
        LEFT JOIN fedis.remote_profiles p ON p.subject = a.id AND p.handle = r.handle
        WHERE a.kind IN ('local','remote') AND a.id > lo AND (hi IS NULL OR a.id < hi)
          AND (targets IS NULL OR a.id = ANY(targets))
          AND (origin IS NULL OR a.kind = origin)
          AND (host IS NULL OR (a.kind = 'remote'
            AND coalesce(nullif(split_part(r.handle, '@', 2), ''), fedis.origin_host(i.actor_uri)) = lower(host)))
          AND (find_accounts.username IS NULL OR starts_with(lower(a.username), lower(find_accounts.username)))
          AND (shown IS NULL OR starts_with(lower(coalesce(p.details->>'display_name', a.display_name)), lower(shown)))
          AND (roles IS NULL OR a.id IN (SELECT m.account_id FROM fedis.staff_profiles s
            JOIN fedis.account_memberships m ON m.id = s.membership_id
            WHERE fedis.account_role(m.account_id)->>'id' = ANY(roles)))
          AND (status IS NULL OR CASE status
            WHEN 'active' THEN NOT (a.suspended OR (a.kind = 'remote'
                AND fedis.origin_host(i.actor_uri) = ANY(ruled)))
            WHEN 'suspended' THEN a.suspended OR (a.kind = 'remote'
                AND fedis.origin_host(i.actor_uri) = ANY(ruled))
            WHEN 'silenced' THEN a.id IN (SELECT d.account_id FROM fedis.account_decisions d
                    WHERE d.action = 'silence' AND d.reversed_at IS NULL)
                OR (a.kind = 'remote' AND fedis.origin_host(i.actor_uri) = ANY(ruled))
            WHEN 'sensitized' THEN a.id IN (SELECT d.account_id FROM fedis.account_decisions d
                WHERE d.action = 'sensitive' AND d.reversed_at IS NULL)
            WHEN 'disabled' THEN a.kind = 'local' AND NOT a.suspended AND NOT EXISTS (
                SELECT FROM fedis.account_memberships m JOIN fedis.users u ON u.id = m.user_id
                WHERE m.account_id = a.id AND u.state <> 'disabled')
            ELSE false END)
        ORDER BY CASE WHEN newer THEN a.id END, a.id DESC LIMIT amount);
END;

-- `wanted` is the filter as the audit trail keeps it. `unsupported` names what
-- Fedis cannot look for without repeating the value, which may be an email address.
CREATE FUNCTION fedis.list_accounts(bearer bytea, wanted jsonb, lo bigint, hi bigint, newer boolean, amount integer)
RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    pass text;
    actor bigint;
    targets bigint[];
    roles text[];
    found bigint[] := '{}';
    shown jsonb;
BEGIN
    -- Any grant opens the list. Its locks keep the whole appointment as it is
    -- until the page has been recorded.
    SELECT g.target INTO pass FROM fedis.user_tokens t
        JOIN fedis.account_memberships m ON m.id = t.membership_id
        JOIN fedis.staff_permissions g ON g.user_id = m.user_id
        WHERE t.token_digest = bearer AND g.action IN ('moderate_account','instance_admin') LIMIT 1;
    actor := fedis.authorize_staff(bearer, NULL, 'read_account', pass);
    IF actor IS NULL THEN RETURN QUERY SELECT 403, NULL::text; RETURN; END IF;
    IF NOT fedis.sees_all(actor) THEN
        targets := ARRAY(SELECT g.target::bigint FROM fedis.staff_permissions g
            WHERE g.user_id = actor AND g.action = 'moderate_account' AND g.target ~ '^[1-9][0-9]{0,17}$');
    END IF;
    IF wanted ? 'roles' THEN roles := ARRAY(SELECT jsonb_array_elements_text(wanted->'roles')); END IF;

    IF NOT wanted ? 'unsupported' AND (roles IS NULL OR targets IS NULL) THEN
        found := fedis.find_accounts(targets, wanted->>'origin', wanted->>'status', wanted->>'by_domain',
            wanted->>'username', wanted->>'display_name', roles,
            CASE WHEN wanted->>'origin' = 'local' THEN NULL
                WHEN wanted->>'status' = 'silenced' THEN fedis.ruled_servers('silence')
                WHEN wanted->>'status' IN ('active','suspended') THEN fedis.ruled_servers('suspend') END,
            lo, hi, newer, amount);
    END IF;
    SELECT coalesce(jsonb_agg(fedis.account_entity(f.id, actor) ORDER BY f.id DESC), '[]') INTO shown FROM unnest(found) f(id);
    INSERT INTO fedis.audit_events(actor_user_id, target_user_id, action, reason_code, new_state)
        VALUES (actor, actor, 'list_accounts', 'inspection', wanted || jsonb_build_object('accounts', found));
    RETURN QUERY SELECT 200, shown::text;
END
$$;

-- One account with everything that has been decided about it and with its logins.
-- Colleagues stay unnamed.
CREATE FUNCTION fedis.show_account(bearer bytea, subject bigint) RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    decisions jsonb;
    logins jsonb;
BEGIN
    actor := fedis.authorize_staff(bearer, NULL, 'read_account', subject::text);
    IF actor IS NULL OR NOT EXISTS (SELECT FROM fedis.accounts WHERE id = subject AND kind IN ('local','remote'))
    THEN RETURN QUERY SELECT 404, NULL::text; RETURN; END IF;

    SELECT coalesce(jsonb_agg(d.entry ORDER BY d.id DESC), '[]') INTO decisions FROM (
        SELECT c.id, jsonb_build_object('id', c.id::text, 'type', c.action, 'user_id', c.user_id::text,
            'status_id', c.post_id::text, 'report_id', c.report_id::text, 'text', c.reason,
            'created_at', fedis.api_time(c.created_at), 'lifted_at', fedis.api_time(c.lifted_at),
            'decided_by_self', c.actor_id = actor) AS entry
        FROM (
            SELECT id, action, NULL::bigint AS user_id, NULL::bigint AS post_id, report_id, reason, created_at,
                reversed_at AS lifted_at, actor_id
            FROM fedis.account_decisions WHERE account_id = subject
            UNION ALL
            SELECT id, 'disable', user_id, NULL, report_id, reason, created_at, ended_at, actor_id
            FROM fedis.login_freezes WHERE account_id = subject
            UNION ALL
            SELECT d.id, d.action, NULL, d.post_id, d.report_id, d.reason, d.created_at, d.reversed_at, d.actor_id
            FROM fedis.post_decisions d JOIN fedis.posts p ON p.id = d.post_id
            WHERE p.author_id = subject AND (fedis.sees_all(actor) OR EXISTS (SELECT FROM fedis.staff_permissions g
                WHERE g.user_id = actor AND g.action = 'moderate_post' AND g.target = subject::text))
        ) c
        -- What still holds is never missing behind a long history.
        ORDER BY c.lifted_at IS NULL DESC, c.id DESC LIMIT 100
    ) d;
    SELECT coalesce(jsonb_agg(jsonb_build_object('user_id', m.user_id::text, 'role', m.role, 'state', u.state,
            'frozen', u.state = 'disabled' AND EXISTS (SELECT FROM fedis.login_freezes f
                WHERE f.user_id = u.id AND f.ended_at IS NULL)) ORDER BY m.id), '[]') INTO logins
        FROM fedis.account_memberships m JOIN fedis.users u ON u.id = m.user_id WHERE m.account_id = subject;

    INSERT INTO fedis.audit_events(actor_user_id, target_user_id, action, reason_code, new_state)
        VALUES (actor, actor, 'read_account', 'inspection', jsonb_build_object('target', subject));
    RETURN QUERY SELECT 200, (fedis.account_entity(subject, actor)
        || jsonb_build_object('decisions', decisions, 'logins', logins))::text;
END
$$;

-- Before a decision, lock the profile that it is about and the own one, in ID
-- order as every other request. A worker may hold the own profile and name the
-- other in an alert, which this lock allows. False if there is no such profile.
CREATE FUNCTION fedis.lock_subject(bearer bytea, subject bigint) RETURNS boolean
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    item bigint;
BEGIN
    FOR item IN SELECT m.account_id FROM fedis.user_tokens t JOIN fedis.account_memberships m ON m.id = t.membership_id
        WHERE t.token_digest = bearer UNION SELECT subject ORDER BY 1
    LOOP
        IF item = subject THEN
            PERFORM FROM fedis.accounts WHERE id = item FOR NO KEY UPDATE;
        ELSE
            PERFORM FROM fedis.accounts WHERE id = item FOR SHARE;
        END IF;
    END LOOP;
    RETURN EXISTS (SELECT FROM fedis.accounts WHERE id = subject AND kind IN ('local','remote'));
END
$$;

-- Lift every restriction of one kind, whoever has imposed it. 403 is the answer
-- if staff here cannot lift what holds, 404 without a grant.
CREATE FUNCTION fedis.lift_account(bearer bytea, subject bigint, command text)
RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    kind_name text := CASE command WHEN 'enable' THEN 'disable' WHEN 'unsensitive' THEN 'sensitive'
        WHEN 'unsilence' THEN 'silence' WHEN 'unsuspend' THEN 'suspend' END;
    held fedis.login_freezes;
    earlier text;
    lifted bigint := 0;
BEGIN
    IF NOT fedis.lock_subject(bearer, subject) THEN RETURN QUERY SELECT 404, NULL::text; RETURN; END IF;
    actor := fedis.authorize_staff(bearer, NULL, 'moderate_account', subject::text);
    IF actor IS NULL OR kind_name IS NULL THEN RETURN QUERY SELECT 404, NULL::text; RETURN; END IF;

    IF kind_name = 'disable' THEN
        IF EXISTS (SELECT FROM fedis.accounts WHERE id = subject AND kind = 'remote') THEN RETURN QUERY SELECT 403, NULL::text; RETURN; END IF;
        -- A login acts for all its profiles, so this needs a grant for each of them, as the freeze did.
        IF EXISTS (SELECT FROM fedis.lasting_freezes(subject) f JOIN fedis.account_memberships m ON m.user_id = f.user_id
            WHERE fedis.authorize_staff(bearer, NULL, 'moderate_account', m.account_id::text) IS DISTINCT FROM actor)
        THEN RETURN QUERY SELECT 403, NULL::text; RETURN; END IF;
        FOR held IN SELECT * FROM fedis.lasting_freezes(subject) f ORDER BY f.id LOOP
            earlier := fedis.end_freeze(held.id, actor);
            -- Somebody was faster through another profile of this login.
            CONTINUE WHEN earlier IS NULL;
            INSERT INTO fedis.audit_events(actor_user_id, target_user_id, case_id, action, reason_code, old_state, new_state)
            VALUES (actor, held.user_id, held.report_id, 'reverse_action', 'moderation',
                jsonb_build_object('target', subject, 'decision', held.id, 'type', kind_name, 'active', true, 'state', 'disabled'),
                jsonb_build_object('target', subject, 'decision', held.id, 'type', kind_name, 'active', false, 'state', earlier));
            lifted := lifted + 1;
        END LOOP;
    ELSE
        WITH gone AS (
            UPDATE fedis.account_decisions SET reversed_by = actor, reversed_at = clock_timestamp()
            WHERE account_id = subject AND action = kind_name AND reversed_at IS NULL RETURNING id, report_id
        )
        INSERT INTO fedis.audit_events(actor_user_id, target_user_id, case_id, action, reason_code, old_state, new_state)
        SELECT actor, actor, g.report_id, 'reverse_action', 'moderation',
            jsonb_build_object('target', subject, 'decision', g.id, 'type', kind_name, 'active', true),
            jsonb_build_object('target', subject, 'decision', g.id, 'type', kind_name, 'active', false)
        FROM gone g ORDER BY g.id;
        GET DIAGNOSTICS lifted = ROW_COUNT;
        -- As in the reference, also for an account that its own server has suspended.
        IF lifted = 0 AND kind_name = 'suspend' THEN RETURN QUERY SELECT 403, NULL::text; RETURN; END IF;
    END IF;
    -- Nothing changed, but the answer shows the account.
    IF lifted = 0 THEN
        INSERT INTO fedis.audit_events(actor_user_id, target_user_id, action, reason_code, new_state)
        VALUES (actor, actor, 'read_account', 'inspection', jsonb_build_object('target', subject));
    END IF;
    RETURN QUERY SELECT 200, fedis.account_entity(subject, actor)::text;
END
$$;
REVOKE ALL ON FUNCTION fedis.lock_subject(bytea,bigint), fedis.lasting_freezes(bigint), fedis.end_freeze(bigint,bigint), fedis.account_role(bigint), fedis.sees_all(bigint),
    fedis.account_entity(bigint,bigint),
    fedis.ruled_servers(text),
    fedis.find_accounts(bigint[],text,text,text,text,text,text[],text[],bigint,bigint,boolean,integer),
    fedis.list_accounts(bytea,jsonb,bigint,bigint,boolean,integer), fedis.show_account(bytea,bigint),
    fedis.lift_account(bytea,bigint,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.list_accounts(bytea,jsonb,bigint,bigint,boolean,integer),
    fedis.show_account(bytea,bigint), fedis.lift_account(bytea,bigint,text) TO fedis_runtime;

DO $edit$
DECLARE
    change record;
    definition text;
BEGIN
    FOR change IN SELECT * FROM (VALUES
        ('fedis.authorize_staff(bytea,bytea,text,text)', '''read_audit'',''manage_instance'',''read_instance''',
         '''read_audit'',''manage_instance'',''read_instance'',''read_account'''),
        ('fedis.authorize_staff(bytea,bytea,text,text)', 'WHEN op=''read_instance'' THEN ''manage_instance'' ELSE',
         'WHEN op=''read_instance'' THEN ''manage_instance'' WHEN op=''read_account'' THEN ''moderate_account'' ELSE'),
        ('fedis.authorize_staff(bytea,bytea,text,text)', '        WHEN op = ''read_domain'' THEN',
         '        WHEN op = ''read_account'' THEN ''admin:read:accounts''
        WHEN op = ''read_domain'' THEN'),
        -- The reference names no login. The choice is clear only if nobody else is affected.
        -- An empty answer says that it is not.
        ('fedis.freeze_login(bytea,bigint,bigint,bigint,text,bigint[])', '    -- Serialize with credential',
         '    IF person IS NULL THEN
        SELECT min(m.user_id) INTO person FROM fedis.account_memberships m WHERE m.account_id=subject HAVING count(*)=1;
        IF person IS NULL OR EXISTS (SELECT FROM fedis.account_memberships m
            WHERE m.user_id=person AND m.account_id<>subject) THEN RETURN NEXT; RETURN; END IF;
        confirmed := ARRAY[subject];
    END IF;
    -- Serialize with credential'),
        -- An operator can take over from staff. After that nobody else lifts it.
        ('fedis.disable_user(bigint)', '        WHERE id = person AND state <> ''disabled'' FOR UPDATE;',
         '        WHERE id = person FOR UPDATE;
    UPDATE fedis.login_freezes SET ended_at = clock_timestamp() WHERE user_id = person AND ended_at IS NULL;
    IF previous = ''disabled'' AND NOT FOUND THEN RAISE no_data_found; END IF;'),
        ('fedis.account_action(bytea,bigint,text,bigint,text,bigint)',
         '    PERFORM FROM fedis.accounts WHERE id=subject AND kind IN (''local'',''remote'') FOR UPDATE;
    IF NOT FOUND THEN', '    IF NOT fedis.lock_subject(bearer,subject) THEN'),
        ('fedis.review_appeal(bytea,bigint,text)', 'PERFORM FROM fedis.accounts WHERE id=subject FOR UPDATE;',
         'PERFORM fedis.lock_subject(bearer,subject);'),
        -- Leave a login alone that was disabled once more since this decision.
        ('fedis.review_appeal(bytea,bigint,text)', '                UPDATE fedis.users SET state=appeal.previous_state
                    WHERE id=appeal.frozen_user AND state=''disabled'';', '                PERFORM fedis.end_freeze(item,actor);')
    ) edits(target,anchor,replacement) LOOP
        definition := pg_get_functiondef(change.target::regprocedure);
        IF length(definition)-length(replace(definition,change.anchor,''))<>length(change.anchor) THEN
            RAISE EXCEPTION 'unexpected %',change.target;
        END IF;
        EXECUTE replace(definition,change.anchor,change.replacement);
    END LOOP;
END
$edit$;
