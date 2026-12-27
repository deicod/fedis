ALTER TABLE fedis.audit_events
    DROP CONSTRAINT audit_events_action_check,
    ADD CONSTRAINT audit_events_action_check CHECK (action IN ('set_staff','remove_staff','read_audit',
        'list_audit','list_reports','read_report','read_evidence','assign_to_self','unassign','resolve','reopen',
        'update_report','list_accounts','read_account','account_action','post_action','reverse_action',
        'list_appeals','read_appeal','approve','reject','manage_domain','manage_instance','manage_rule',
        'list_domains','read_domain','preview_domain',
        'list_email_domain_blocks','read_email_domain_block','manage_email_domain_block'));

CREATE INDEX audit_events_actor ON fedis.audit_events(actor_user_id, id);
CREATE INDEX audit_events_action ON fedis.audit_events(action, id);
CREATE INDEX audit_events_time ON fedis.audit_events(occurred_at);

-- Historical JSON and older grants need not contain a valid bigint.
CREATE FUNCTION fedis.audit_id(value text) RETURNS bigint
LANGUAGE sql STABLE STRICT SET search_path = pg_catalog, pg_temp
RETURN CASE WHEN value COLLATE "C" ~ '^[1-9][0-9]{0,18}$' AND pg_input_is_valid(value, 'bigint')
    THEN value::bigint END;

-- Project selected fields explicitly. Some older snapshots contain free text.
CREATE FUNCTION fedis.audit_summary(e fedis.audit_events) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT jsonb_build_object('id', e.id::text, 'created_at', fedis.api_time(e.occurred_at),
        'action', e.action, 'actor_user_id', e.actor_user_id::text, 'target_user_id', e.target_user_id::text,
        'case_id', e.case_id::text, 'case_exists', c.id IS NOT NULL,
        'account_id', target.id::text, 'account_exists', a.id IS NOT NULL,
        'item_id', CASE e.action
            WHEN 'read_audit' THEN e.inspected_id
            WHEN 'read_evidence' THEN e.inspected_id
            WHEN 'read_domain' THEN fedis.audit_id(e.new_state->>'rule')
            WHEN 'manage_domain' THEN item.id
            WHEN 'manage_rule' THEN item.id
            WHEN 'read_email_domain_block' THEN item.id
            WHEN 'manage_email_domain_block' THEN item.id
            WHEN 'account_action' THEN details.decision
            WHEN 'post_action' THEN details.post
            WHEN 'reverse_action' THEN coalesce(details.post, details.decision)
            WHEN 'read_appeal' THEN details.decision
            WHEN 'approve' THEN details.decision
            WHEN 'reject' THEN details.decision END::text,
        'detail', CASE
            WHEN e.action IN ('account_action','post_action','reverse_action') AND
                details.kind IN ('none','sensitive','silence','suspend','disable','delete','mark_as_sensitive')
                THEN details.kind
            WHEN e.action IN ('manage_domain','manage_rule','manage_email_domain_block') THEN CASE
                WHEN e.action = 'manage_rule' AND e.new_state->>'retired_at' IS NOT NULL THEN 'remove'
                WHEN ids.old IS NULL AND ids.new IS NOT NULL THEN 'add'
                WHEN ids.new IS NULL AND ids.old IS NOT NULL THEN 'remove'
                WHEN item.id IS NOT NULL THEN 'change' END END)
    FROM (SELECT fedis.audit_id(e.old_state->>'id') AS old, fedis.audit_id(e.new_state->>'id') AS new) ids
    CROSS JOIN LATERAL (SELECT coalesce(ids.new, ids.old) AS id) item
    CROSS JOIN LATERAL (SELECT fedis.audit_id(e.new_state->>'decision') AS decision,
        fedis.audit_id(e.new_state->>'post') AS post, e.new_state->>'type' AS kind) details
    LEFT JOIN fedis.reports c ON c.id = e.case_id
    LEFT JOIN fedis.account_memberships m ON e.action IN ('set_staff','remove_staff') AND m.user_id = e.target_user_id
        AND m.id = coalesce(fedis.audit_id(e.new_state->>'membership'), fedis.audit_id(e.old_state->>'membership'))
    CROSS JOIN LATERAL (SELECT coalesce(CASE WHEN e.action IN ('read_report','read_evidence',
            'assign_to_self','unassign','resolve','reopen','update_report','read_account','account_action',
            'post_action','reverse_action','read_appeal','approve','reject')
            THEN coalesce(fedis.audit_id(e.new_state->>'target'), fedis.audit_id(e.old_state->>'target')) END,
        c.target, m.account_id) AS id) target
    LEFT JOIN fedis.accounts a ON a.id = target.id AND a.kind IN ('local','remote');
END;

-- Only sort keys here. Expand snapshots after finding a bounded page.
CREATE FUNCTION fedis.find_audit_events(targets bigint[], subject bigint, who bigint, kind text,
    after_time timestamptz, before_time timestamptz, lo bigint, hi bigint, newer boolean, amount integer)
RETURNS bigint[] LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    SELECT ARRAY(
        SELECT e.id FROM fedis.audit_events e
        WHERE e.id > lo AND (hi IS NULL OR e.id < hi)
            AND (subject IS NULL OR e.target_user_id = subject)
            AND (targets IS NULL OR e.target_user_id = ANY(targets))
            AND (who IS NULL OR e.actor_user_id = who)
            AND (kind IS NULL OR e.action = kind)
            AND (after_time IS NULL OR e.occurred_at >= after_time)
            AND (before_time IS NULL OR e.occurred_at < before_time)
        ORDER BY CASE WHEN newer THEN e.id END, e.id DESC LIMIT amount);
END;

CREATE FUNCTION fedis.list_audit(bearer bytea, subject bigint, who bigint, kind text,
    after_time timestamptz, before_time timestamptz, floor_id bigint, lo bigint, hi bigint,
    newer boolean, amount integer) RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    pass text;
    actor bigint;
    targets bigint[];
    found_ids bigint[];
    shown_ids bigint[];
    shown jsonb;
    oldest bigint;
    newest bigint;
    older_page boolean := false;
    newer_page boolean := false;
    page_size integer := least(greatest(amount, 1), 200);
BEGIN
    -- This checks the bearer, scope and live appointment, holding its locks
    -- until the selected rows and their inspection commit together.
    SELECT g.target INTO pass FROM fedis.user_tokens t
        JOIN fedis.account_memberships m ON m.id = t.membership_id
        JOIN fedis.staff_permissions g ON g.user_id = m.user_id
        WHERE t.token_digest = bearer AND (g.action = 'instance_admin' OR
            (g.action = 'read_audit' AND CASE WHEN subject IS NULL THEN fedis.audit_id(g.target) IS NOT NULL
                ELSE g.target = subject::text END)) LIMIT 1;
    actor := fedis.authorize_staff(bearer, NULL, 'read_audit', pass);
    IF actor IS NULL THEN RETURN QUERY SELECT 403, NULL::text; RETURN; END IF;

    IF NOT fedis.sees_all(actor) THEN
        -- Reuse the locked appointment to check every subject, before sorting
        -- or counting matches. Subjects need no surviving user or membership.
        targets := ARRAY(SELECT fedis.audit_id(g.target) FROM fedis.staff_permissions g
            WHERE g.user_id = actor AND g.action = 'read_audit' AND fedis.audit_id(g.target) IS NOT NULL);
        IF cardinality(targets) = 0 OR (subject IS NOT NULL AND NOT subject = ANY(targets)) THEN
            RETURN QUERY SELECT 403, NULL::text;
            RETURN;
        END IF;
    END IF;
    found_ids := fedis.find_audit_events(targets, subject, who, kind, after_time, before_time,
        greatest(floor_id, lo), hi, newer, page_size + 1);
    shown_ids := found_ids[1:page_size];

    IF cardinality(shown_ids) > 0 THEN
        SELECT min(id), max(id) INTO oldest, newest FROM unnest(shown_ids) ids(id);
        IF newer THEN
            newer_page := cardinality(found_ids) > page_size;
            older_page := cardinality(fedis.find_audit_events(targets, subject, who, kind, after_time,
                before_time, floor_id, oldest, false, 1)) > 0;
        ELSE
            older_page := cardinality(found_ids) > page_size;
            newer_page := cardinality(fedis.find_audit_events(targets, subject, who, kind, after_time,
                before_time, newest, NULL, true, 1)) > 0;
        END IF;
    END IF;

    SELECT coalesce(jsonb_agg(fedis.audit_summary(e) ORDER BY e.id DESC), '[]') INTO shown
        FROM fedis.audit_events e WHERE e.id = ANY(shown_ids);
    INSERT INTO fedis.audit_events(actor_user_id, target_user_id, action, reason_code, new_state)
        VALUES (actor, actor, 'list_audit', 'inspection', jsonb_build_object('events', shown_ids));
    RETURN QUERY SELECT 200, jsonb_build_object('events', shown, 'older', older_page, 'newer', newer_page)::text;
END
$$;

REVOKE ALL ON FUNCTION fedis.audit_id(text), fedis.audit_summary(fedis.audit_events),
    fedis.find_audit_events(bigint[],bigint,bigint,text,timestamptz,timestamptz,bigint,bigint,boolean,integer),
    fedis.list_audit(bytea,bigint,bigint,text,timestamptz,timestamptz,bigint,bigint,bigint,boolean,integer)
    FROM PUBLIC, fedis_runtime, fedis_operator;
GRANT EXECUTE ON FUNCTION
    fedis.list_audit(bytea,bigint,bigint,text,timestamptz,timestamptz,bigint,bigint,bigint,boolean,integer)
    TO fedis_runtime;
