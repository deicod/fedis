-- Staff page through appeals and read each with its decision and the reason of its case.

ALTER TABLE fedis.audit_events
    DROP CONSTRAINT audit_events_action_check,
    ADD CONSTRAINT audit_events_action_check CHECK (action IN ('set_staff','remove_staff','read_audit',
        'list_reports','read_report','read_evidence','assign_to_self','unassign','resolve','reopen',
        'update_report','list_accounts','read_account','account_action','post_action','reverse_action',
        'list_appeals','read_appeal','approve','reject','manage_domain','manage_instance','manage_rule'));

-- Most decisions are never appealed.
CREATE INDEX pending_appeals ON fedis.appeals(decision) WHERE submitted_at IS NOT NULL AND reviewed_at IS NULL;
CREATE INDEX closed_appeals ON fedis.appeals(decision) WHERE submitted_at IS NOT NULL AND reviewed_at IS NOT NULL;

-- A frozen login acts for several profiles. Its appeal needs a grant for each, as the review does.
CREATE FUNCTION fedis.find_appeals(targets bigint[], closed boolean, lo bigint, hi bigint, newer boolean, amount integer)
RETURNS bigint[]
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    SELECT ARRAY(
        SELECT a.decision FROM fedis.appeals a
        WHERE a.submitted_at IS NOT NULL AND (a.reviewed_at IS NOT NULL) = closed
          AND a.decision > lo AND (hi IS NULL OR a.decision < hi)
          AND (targets IS NULL OR (a.account_id = ANY(targets) AND (a.frozen_user IS NULL
            OR (SELECT f.profiles FROM fedis.login_freezes f WHERE f.id = a.decision) <@ targets)))
        ORDER BY CASE WHEN newer THEN a.decision END, a.decision DESC LIMIT amount);
END;

-- What the affected person knows about the case, never who has reported. A colleague stays unnamed.
CREATE FUNCTION fedis.appeal_entities(items bigint[], actor bigint) RETURNS TABLE(id bigint, entity jsonb)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH decided AS MATERIALIZED (
        SELECT d.id, d.actor_id, d.reason, d.created_at, d.reversed_at AS lifted_at,
            CASE WHEN d.action = 'none' THEN 0 ELSE (SELECT count(*) FROM fedis.account_decisions o
                WHERE o.account_id = d.account_id AND o.action = d.action AND o.reversed_at IS NULL AND o.id <> d.id) END AS others
        FROM fedis.account_decisions d WHERE d.id = ANY(items)
        UNION ALL
        SELECT f.id, f.actor_id, f.reason, f.created_at, f.ended_at, (SELECT count(*) FROM fedis.login_freezes o
            WHERE o.user_id = f.user_id AND o.ended_at IS NULL AND o.id <> f.id)
        FROM fedis.login_freezes f WHERE f.id = ANY(items)
        UNION ALL
        SELECT d.id, d.actor_id, d.reason, d.created_at, d.reversed_at, (SELECT count(*) FROM fedis.post_decisions o
            WHERE o.post_id = d.post_id AND o.action = d.action AND o.reversed_at IS NULL AND o.id <> d.id)
        FROM fedis.post_decisions d WHERE d.id = ANY(items)
    ), people AS MATERIALIZED (
        SELECT t.account_id, fedis.admin_account(t.account_id) AS card
        FROM (SELECT DISTINCT a.account_id FROM fedis.appeals a WHERE a.decision = ANY(items)) t
    )
    SELECT a.decision, jsonb_build_object('id', a.decision::text, 'account_id', a.account_id::text,
        'action', a.action, 'message', a.message, 'submitted_at', fedis.api_time(a.submitted_at),
        'approved', a.approved, 'reviewed_at', fedis.api_time(a.reviewed_at), 'reviewed_by_self', a.reviewed_by = actor,
        'reason', coalesce(r.category, 'moderation'),
        'rules', (SELECT coalesce(jsonb_agg(jsonb_build_object('id', rule.value->>'id', 'text', rule.value->'description')
            ORDER BY (rule.value->>'id')::bigint), '[]') FROM jsonb_array_elements(coalesce(r.rules, '[]')) rule(value)),
        'decision', jsonb_build_object('id', a.decision::text, 'type', a.action, 'user_id', a.frozen_user::text,
            'status_id', a.post_id::text, 'report_id', a.report_id::text, 'text', d.reason,
            'created_at', fedis.api_time(d.created_at), 'lifted_at', fedis.api_time(d.lifted_at),
            'decided_by_self', d.actor_id = actor),
        'other_decisions', d.others, 'target_account', p.card,
        -- Somebody can have left a team since the freeze.
        'profiles', (SELECT coalesce(jsonb_agg(fedis.admin_account(m.account_id) ORDER BY m.account_id), '[]')
            FROM fedis.login_freezes f JOIN fedis.account_memberships m ON m.user_id = f.user_id AND m.account_id = ANY(f.profiles)
            WHERE f.id = a.decision)
        ) || CASE WHEN a.post_id IS NULL THEN '{}' ELSE jsonb_build_object('status_id', a.post_id::text) END
    FROM fedis.appeals a JOIN decided d ON d.id = a.decision JOIN people p ON p.account_id = a.account_id
    LEFT JOIN fedis.reports r ON r.id = a.report_id WHERE a.decision = ANY(items);
END;

CREATE FUNCTION fedis.list_appeals(bearer bytea, closed boolean, lo bigint, hi bigint, newer boolean, amount integer)
RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    pass text;
    actor bigint;
    targets bigint[];
    shown jsonb;
BEGIN
    -- Any grant opens the list. Its locks keep the whole appointment as it is
    -- until the page has been recorded.
    SELECT g.target INTO pass FROM fedis.user_tokens t
        JOIN fedis.account_memberships m ON m.id = t.membership_id
        JOIN fedis.staff_permissions g ON g.user_id = m.user_id
        WHERE t.token_digest = bearer AND g.action IN ('review_appeal','instance_admin') LIMIT 1;
    actor := fedis.authorize_staff(bearer, NULL, 'read_appeal', pass);
    IF actor IS NULL THEN RETURN QUERY SELECT 403, NULL::text; RETURN; END IF;
    IF NOT fedis.sees_all(actor) THEN
        targets := ARRAY(SELECT g.target::bigint FROM fedis.staff_permissions g
            WHERE g.user_id = actor AND g.action = 'review_appeal' AND g.target ~ '^[1-9][0-9]{0,17}$');
    END IF;

    SELECT jsonb_build_object('found', f.found, 'appeals', (
            SELECT coalesce(jsonb_agg(e.entity ORDER BY e.id DESC), '[]') FROM fedis.appeal_entities(f.found, actor) e))
        INTO STRICT shown FROM fedis.find_appeals(targets, closed, lo, hi, newer, amount) f(found);

    -- The page has the messages, so the event names each of them.
    INSERT INTO fedis.audit_events(actor_user_id, target_user_id, action, reason_code, new_state)
        VALUES (actor, actor, 'list_appeals', 'inspection', jsonb_build_object('appeals', shown->'found', 'closed', closed));
    RETURN QUERY SELECT 200, (shown->'appeals')::text;
END
$$;
REVOKE ALL ON FUNCTION fedis.find_appeals(bigint[],boolean,bigint,bigint,boolean,integer),
    fedis.appeal_entities(bigint[],bigint), fedis.list_appeals(bytea,boolean,bigint,bigint,boolean,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.list_appeals(bytea,boolean,bigint,bigint,boolean,integer) TO fedis_runtime;

DO $edit$
DECLARE
    change record;
    definition text;
BEGIN
    FOR change IN SELECT * FROM (VALUES
        ('fedis.authorize_staff(bytea,bytea,text,text)', '''manage_domain'',''read_domain'',''review_appeal'',',
         '''manage_domain'',''read_domain'',''review_appeal'',''read_appeal'','),
        ('fedis.authorize_staff(bytea,bytea,text,text)', ' WHEN op=''read_account'' THEN ''moderate_account'' ELSE op END',
         ' WHEN op=''read_account'' THEN ''moderate_account'' WHEN op=''read_appeal'' THEN ''review_appeal'' ELSE op END'),
        ('fedis.authorize_staff(bytea,bytea,text,text)', '        WHEN op = ''review_appeal'' THEN ''admin:write:appeals''',
         '        WHEN op = ''review_appeal'' THEN ''admin:write:appeals''
        WHEN op = ''read_appeal'' THEN ''admin:read:appeals'''),
        ('fedis.review_appeal(bytea,bigint,text)', '    result := jsonb_build_object(''id'',item::text,''account_id'',subject::text,
        ''action'',appeal.action,''approved'',appeal.approved,''message'',appeal.message) || CASE WHEN appeal.post_id IS NULL THEN ''{}'' ELSE
            jsonb_build_object(''status_id'',appeal.post_id::text) END;',
         '    SELECT e.entity INTO STRICT result FROM fedis.appeal_entities(ARRAY[item],actor) e;')
    ) edits(target,anchor,replacement) LOOP
        definition := pg_get_functiondef(change.target::regprocedure);
        IF length(definition)-length(replace(definition,change.anchor,''))<>length(change.anchor) THEN
            RAISE EXCEPTION 'unexpected % at %',change.target,change.anchor;
        END IF;
        EXECUTE replace(definition,change.anchor,change.replacement);
    END LOOP;
END
$edit$;
