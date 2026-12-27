-- Keep staff alerts with the appointment that received them. Replacing the
-- appointment removes its alerts, even when it names the same membership.
ALTER TABLE fedis.notifications
    ALTER COLUMN sender_id DROP NOT NULL,
    ADD COLUMN staff_member_id bigint REFERENCES fedis.staff_profiles(membership_id) ON DELETE CASCADE,
    DROP CONSTRAINT notifications_recipient_id_kind_source_event_id_key,
    ADD UNIQUE NULLS NOT DISTINCT (recipient_id, kind, source_event_id, staff_member_id),
    ADD CHECK ((staff_member_id IS NOT NULL) = (kind IN ('admin.report', 'admin.sign_up'))),
    ADD CHECK ((sender_id IS NULL) = (kind = 'admin.report')),
    ADD CHECK (staff_member_id IS NULL OR (post_id IS NULL AND NOT filtered));
CREATE INDEX staff_alerts_by_member ON fedis.notifications(staff_member_id, id)
    WHERE staff_member_id IS NOT NULL;

-- Refresh the parsed projection to include the new column for ordinary requests.
CREATE OR REPLACE FUNCTION fedis.pending_alerts_for(dst bigint, src bigint)
RETURNS SETOF fedis.notifications LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT n.* FROM fedis.notifications n
    WHERE n.recipient_id = dst AND n.sender_id = src AND n.filtered
        AND n.id > coalesce((SELECT max(cutoff) FROM fedis.notification_decisions
            WHERE recipient_id = dst AND sender_id = src), 0);
END;

ALTER TABLE fedis.notification_groups ADD COLUMN staff_member_id bigint;
CREATE INDEX staff_group_anchor ON fedis.notification_groups(staff_member_id, prefix, anchor)
    WHERE staff_member_id IS NOT NULL;

ALTER TABLE fedis.notification_progress ADD COLUMN staff_event_at timestamptz;

-- The same grants open the reports and people queues. A target is a single
-- profile ID. Neither a shared profile nor a write-only report grant qualifies.
CREATE FUNCTION fedis.staff_alert_granted(member bigint, kind text, subject bigint) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT EXISTS (SELECT FROM fedis.staff_profiles p JOIN fedis.staff_permissions g USING (user_id)
        WHERE p.membership_id = member AND (g.action = 'instance_admin'
            OR (g.target = subject::text AND g.action = CASE kind
                WHEN 'admin.report' THEN 'read_report'
                WHEN 'admin.sign_up' THEN 'moderate_account' END)));
END;

CREATE FUNCTION fedis.queue_staff_alert(kind text, event bigint, happened timestamptz) RETURNS void
LANGUAGE sql SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH queued AS (
        INSERT INTO fedis.jobs(kind, work_id) VALUES (kind, event)
        ON CONFLICT DO NOTHING RETURNING id
    )
    INSERT INTO fedis.notification_progress(job_id, staff_event_at) SELECT id, happened FROM queued;
END;

CREATE FUNCTION fedis.first_open_report() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    -- Both local submissions and verified Flags can report the same target.
    -- Keep their eligibility checks serialized without upgrading their SHARE locks.
    PERFORM pg_advisory_xact_lock(hashtextextended('staff report:' || NEW.target, 0));
    IF NOT EXISTS (SELECT FROM fedis.reports r WHERE r.target = NEW.target
        AND r.id <> NEW.id AND r.resolved_at IS NULL) THEN
        PERFORM fedis.queue_staff_alert('admin.report', NEW.id, NEW.created_at);
    END IF;
    RETURN NULL;
END
$$;
CREATE TRIGGER first_open_report AFTER INSERT ON fedis.reports FOR EACH ROW
    WHEN (NEW.resolved_at IS NULL) EXECUTE FUNCTION fedis.first_open_report();

CREATE FUNCTION fedis.staff_alert_batch(task bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    work fedis.jobs;
    progress fedis.notification_progress;
    subject bigint;
    members bigint[];
BEGIN
    IF NOT fedis.lock_job(task, token) THEN RAISE insufficient_privilege; END IF;
    SELECT * INTO STRICT work FROM fedis.jobs WHERE id = task AND kind IN ('admin.report', 'admin.sign_up');
    SELECT * INTO STRICT progress FROM fedis.notification_progress WHERE job_id = task;
    IF work.kind = 'admin.report' THEN
        SELECT target INTO subject FROM fedis.reports WHERE id = work.work_id;
    ELSE
        SELECT id INTO subject FROM fedis.accounts WHERE id = work.work_id AND kind = 'local';
    END IF;
    IF subject IS NULL THEN RETURN false; END IF;

    members := ARRAY(SELECT p.membership_id FROM fedis.staff_profiles p
        WHERE p.membership_id > progress.after_id AND p.appointed_at <= progress.staff_event_at
            AND fedis.staff_alert_granted(p.membership_id, work.kind, subject)
        ORDER BY p.membership_id LIMIT 64);
    IF cardinality(members) = 0 THEN RETURN false; END IF;

    -- Serialize ID allocation in account order. Recheck and hold the original
    -- appointments after any wait, before the new rows and delivery work exist.
    PERFORM FROM fedis.accounts a WHERE a.id IN (
        SELECT m.account_id FROM fedis.account_memberships m WHERE m.id = ANY(members))
        ORDER BY a.id FOR NO KEY UPDATE;
    WITH recipients AS MATERIALIZED (
        SELECT m.id, m.account_id
        FROM fedis.staff_profiles p JOIN fedis.account_memberships m
            ON m.id = p.membership_id AND m.user_id = p.user_id
        JOIN fedis.users u ON u.id = p.user_id JOIN fedis.accounts a ON a.id = m.account_id
        WHERE p.membership_id = ANY(members) AND p.appointed_at <= progress.staff_event_at
            AND u.state = 'active' AND NOT a.suspended
            AND fedis.staff_alert_granted(p.membership_id, work.kind, subject)
        FOR KEY SHARE OF p
    )
    INSERT INTO fedis.notifications(recipient_id, kind, source_event_id, sender_id, staff_member_id)
        SELECT r.account_id, work.kind, work.work_id,
            CASE WHEN work.kind = 'admin.sign_up' THEN subject END, r.id
        FROM recipients r ORDER BY r.account_id, r.id ON CONFLICT DO NOTHING;

    IF cardinality(members) < 64 THEN RETURN false; END IF;
    UPDATE fedis.notification_progress SET after_id = members[64] WHERE job_id = task;
    RETURN true;
END
$$;

CREATE OR REPLACE FUNCTION fedis.assign_alert_group(n fedis.notifications) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    bucket bigint := floor(extract(epoch FROM n.created_at) / 3600);
    label text := CASE
        WHEN n.kind IN ('follow','admin.sign_up') THEN n.kind
        WHEN n.kind IN ('favourite','reblog') THEN n.kind || '-' || n.post_id END;
    previous bigint;
BEGIN
    IF n.filtered OR label IS NULL THEN RETURN; END IF;
    PERFORM FROM fedis.accounts WHERE id = n.recipient_id FOR NO KEY UPDATE;
    IF n.staff_member_id IS NULL THEN
        SELECT max(anchor) INTO previous FROM fedis.notification_groups
            WHERE recipient_id = n.recipient_id AND prefix = label AND anchor BETWEEN bucket-11 AND bucket;
    ELSE
        SELECT max(anchor) INTO previous FROM fedis.notification_groups
            WHERE staff_member_id = n.staff_member_id AND prefix = label AND anchor BETWEEN bucket-11 AND bucket;
    END IF;
    INSERT INTO fedis.notification_groups(notification_id, recipient_id, prefix, anchor, staff_member_id)
        VALUES (n.id, n.recipient_id, label, coalesce(previous, bucket), n.staff_member_id);
END
$$;

CREATE OR REPLACE FUNCTION fedis.member_alerts(member_id bigint, ids bigint[]) RETURNS SETOF fedis.notifications
LANGUAGE sql STABLE ROWS 40 SET search_path = pg_catalog, pg_temp SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT m.id AS member, m.account_id AS actor,
            coalesce(f.allowed, f.role IN ('manager', 'owner')) AS followers_ok,
            coalesce(d.allowed, d.role IN ('manager', 'owner')) AS direct_ok,
            coalesce((SELECT k.cleared FROM fedis.notification_markers k WHERE k.membership_id = m.id), 0) AS cleared
        FROM fedis.account_memberships m
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id, m.id, m.account_id, 'read_followers_only') f
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id, m.id, m.account_id, 'read_direct') d
        WHERE m.id = member_id LIMIT 1
    ), found AS MATERIALIZED (
        SELECT n.*, CASE WHEN n.kind IN ('quote', 'reblog') THEN n.source_event_id END AS own
        FROM fedis.notifications n CROSS JOIN reader r
        WHERE n.id = ANY(ids) AND n.recipient_id = r.actor AND n.id > r.cleared
            AND CASE n.kind
                WHEN 'admin.report' THEN n.staff_member_id = r.member AND EXISTS (
                    SELECT FROM fedis.reports c WHERE c.id = n.source_event_id
                        AND fedis.staff_alert_granted(r.member, n.kind, c.target))
                WHEN 'admin.sign_up' THEN n.staff_member_id = r.member
                    AND fedis.staff_alert_granted(r.member, n.kind, n.sender_id)
                    AND EXISTS (SELECT FROM fedis.accounts a WHERE a.id = n.sender_id AND NOT a.suspended)
                WHEN 'moderation_warning' THEN EXISTS (
                    SELECT FROM fedis.decision_inbox i JOIN fedis.account_memberships m ON m.id = i.membership_id
                    WHERE i.decision = n.source_event_id AND m.id = r.member AND i.user_id = m.user_id AND m.role = 'owner')
                ELSE n.kind IN ('follow', 'follow_request', 'mention', 'status', 'quote', 'reblog', 'favourite') END
            AND NOT EXISTS (SELECT FROM fedis.notification_dismissals d
                WHERE d.membership_id = r.member AND d.notification_id = n.id)
            AND (NOT n.filtered OR coalesce((SELECT c.accepted FROM fedis.notification_decisions c
                WHERE c.recipient_id = r.actor AND c.sender_id = n.sender_id AND c.cutoff >= n.id
                ORDER BY c.cutoff LIMIT 1), true))
    ), posts AS MATERIALIZED (
        SELECT p.id, p.author_id, p.boost_of_id, o.author_id AS owner
        FROM reader r CROSS JOIN LATERAL fedis.alert_posts(r.actor, ARRAY(
            SELECT post_id FROM found WHERE post_id IS NOT NULL
            UNION SELECT own FROM found WHERE own IS NOT NULL), r.followers_ok, r.direct_ok) readable
        JOIN fedis.posts p ON p.id = readable.id
        LEFT JOIN fedis.posts o ON o.id = p.boost_of_id AND o.deleted_at IS NULL
            AND o.boost_of_id IS NULL AND o.audience IN ('public', 'unlisted')
    ), people AS MATERIALIZED (
        SELECT p.id, p.heard FROM reader r CROSS JOIN LATERAL fedis.alert_people(r.actor, ARRAY(
            SELECT sender_id FROM found WHERE staff_member_id IS NULL UNION SELECT author_id FROM posts
            UNION SELECT owner FROM posts WHERE owner IS NOT NULL)) p
    ), targets AS MATERIALIZED (
        SELECT p.id FROM posts p WHERE p.author_id IN (SELECT id FROM people)
            AND (p.boost_of_id IS NULL OR p.owner IN (SELECT id FROM people))
    )
    SELECT n.id, n.recipient_id, n.kind, n.source_event_id, n.sender_id, n.post_id, n.created_at, n.filtered,
        n.staff_member_id
    FROM found n
    WHERE (n.staff_member_id IS NOT NULL OR n.sender_id IN (SELECT id FROM people
        WHERE heard OR n.kind = 'moderation_warning' OR (n.filtered AND heard IS NULL)))
        AND (n.post_id IS NULL OR n.post_id IN (SELECT id FROM targets))
        AND (n.own IS NULL OR n.own IN (SELECT id FROM posts));
END;

-- Use the same anonymous server entity as the case queue for local and
-- federated reporters. Never store or filter on a reporter's personal ID.
CREATE FUNCTION fedis.alert_sender_id(n fedis.notifications) RETURNS bigint
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN CASE WHEN n.kind = 'admin.report' THEN (
    SELECT fedis.report_source(c.flag_sender) FROM fedis.reports c WHERE c.id = n.source_event_id)
    ELSE n.sender_id END;

CREATE FUNCTION fedis.alert_reporter(alert bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT fedis.server_account(c.flag_sender)->'account'
    FROM fedis.notifications n JOIN fedis.reports c ON c.id = n.source_event_id
    WHERE n.id = alert AND n.kind = 'admin.report';
END;

CREATE FUNCTION fedis.alert_report(alert bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT jsonb_build_object('id', c.id::text, 'action_taken', c.resolved_at IS NOT NULL,
        'action_taken_at', fedis.api_time(c.resolved_at), 'category', c.category, 'comment', c.comment,
        'forwarded', EXISTS (SELECT FROM fedis.report_flags f WHERE f.report_id = c.id AND f.comment IS NOT NULL),
        'created_at', fedis.api_time(c.created_at), 'target_account', fedis.admin_account(c.target)->'account',
        'status_ids', ARRAY(SELECT e.post_id::text FROM fedis.report_posts e
            WHERE e.report_id = c.id AND e.selected ORDER BY e.post_id),
        'rule_ids', (SELECT jsonb_agg(r->>'id' ORDER BY (r->>'id')::bigint) FROM jsonb_array_elements(c.rules) r),
        'collection_ids', '[]'::jsonb)
    FROM fedis.notifications n JOIN fedis.reports c ON c.id = n.source_event_id
    WHERE n.id = alert AND n.kind = 'admin.report';
END;

-- The page's cheap scan leaves other appointments out before gathering IDs.
CREATE FUNCTION fedis.stored_alerts(actor bigint, member bigint, opts jsonb) RETURNS TABLE(id bigint, key text)
LANGUAGE sql STABLE
BEGIN ATOMIC
    SELECT n.id, CASE WHEN NOT n.filtered AND g.anchor IS NOT NULL
            AND coalesce(opts->'grouped_types' ? n.kind, true)
        THEN g.prefix || '-' || g.anchor ELSE 'ungrouped-' || n.id END
    FROM fedis.notifications n LEFT JOIN fedis.notification_groups g ON g.notification_id = n.id
    WHERE n.recipient_id = actor AND (n.staff_member_id IS NULL OR n.staff_member_id = member)
        AND (NOT n.filtered OR (opts->>'include_filtered')::boolean)
        AND (NOT opts ? 'account_id' OR CASE WHEN n.kind = 'admin.report'
            THEN fedis.alert_sender_id(n) ELSE n.sender_id END = (opts->>'account_id')::bigint)
        AND (NOT opts ? 'types' OR opts->'types' ? n.kind)
        AND NOT coalesce(opts->'exclude_types' ? n.kind, false);
END;

CREATE OR REPLACE FUNCTION fedis.group_members(member_id bigint, keys text[], upto bigint, src bigint)
RETURNS TABLE(id bigint, key text, kind text, sender bigint, target bigint, created_at timestamptz, filtered boolean)
LANGUAGE sql STABLE ROWS 40 SET search_path = pg_catalog, pg_temp SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH named AS MATERIALIZED (
        SELECT key, CASE WHEN key ~ '^ungrouped-[1-9][0-9]{0,17}$' THEN substr(key, 11)::bigint END AS single,
            CASE WHEN key ~ '-[0-9]{1,18}$' THEN substring(key, '[0-9]+$')::bigint END AS anchor
        FROM unnest(keys) key
    ), listed AS MATERIALIZED (
        SELECT single AS id, key FROM named WHERE single IS NOT NULL
        UNION ALL
        SELECT g.notification_id, n.key FROM named n JOIN fedis.account_memberships m ON m.id = member_id
        JOIN fedis.notification_groups g ON g.recipient_id = m.account_id AND g.anchor = n.anchor
            AND g.prefix = left(n.key, -1 - length(n.anchor::text))
            AND (g.staff_member_id IS NULL OR g.staff_member_id = member_id)
    )
    SELECT a.id, l.key, a.kind, CASE WHEN a.kind = 'admin.report' THEN fedis.alert_sender_id(a) ELSE a.sender_id END,
        CASE WHEN a.kind = 'quote' THEN a.source_event_id ELSE a.post_id END, a.created_at, a.filtered
    FROM fedis.member_alerts(member_id, ARRAY(SELECT id FROM listed WHERE upto IS NULL OR id <= upto)) a
    JOIN listed l ON l.id = a.id
    WHERE (NOT a.filtered OR l.key LIKE 'ungrouped-%') AND (src IS NULL OR src = CASE WHEN a.kind = 'admin.report'
        THEN fedis.alert_sender_id(a) ELSE a.sender_id END);
END;

ALTER TABLE fedis.audit_events
    DROP CONSTRAINT audit_events_action_check,
    ADD CONSTRAINT audit_events_action_check CHECK (action IN ('set_staff','remove_staff','read_audit',
        'list_audit','list_reports','read_report','read_evidence','assign_to_self','unassign','resolve','reopen',
        'update_report','list_accounts','read_account','account_action','post_action','reverse_action',
        'list_appeals','read_appeal','approve','reject','manage_domain','manage_instance','manage_rule',
        'list_domains','read_domain','preview_domain',
        'list_email_domain_blocks','read_email_domain_block','manage_email_domain_block', 'staff_alerts'));

CREATE FUNCTION fedis.audit_staff_alerts(member bigint, op text, ids bigint[]) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    actor bigint;
    shown jsonb;
BEGIN
    IF ids IS NULL OR current_setting('transaction_read_only') = 'on' THEN RETURN; END IF;
    SELECT jsonb_agg(jsonb_build_object('id', n.id, 'type', n.kind, 'event', n.source_event_id) ORDER BY n.id)
        INTO shown FROM fedis.notifications n
        WHERE n.staff_member_id = member AND n.id = ANY(ids);
    IF shown IS NULL THEN RETURN; END IF;
    -- The snapshot that authorized the responses must still own its appointment
    -- when the audit event commits. A racing replacement invalidates the read.
    SELECT user_id INTO STRICT actor FROM fedis.staff_profiles WHERE membership_id = member FOR KEY SHARE;
    INSERT INTO fedis.audit_events(actor_user_id, target_user_id, action, reason_code, new_state)
        VALUES (actor, actor, 'staff_alerts', 'inspection', jsonb_build_object('operation', op, 'alerts', shown));
END
$$;

DO $edit$
DECLARE
    change record;
    definition text;
BEGIN
    FOR change IN SELECT * FROM (VALUES
        ('fedis.activate_signup(bytea,text,bytea,text)', '    RETURN true;',
         $a$    PERFORM fedis.queue_staff_alert('admin.sign_up', m.account_id, clock_timestamp())
        FROM fedis.account_memberships m WHERE m.user_id = person;
    RETURN true;$a$),
        ('fedis.alert_page(bigint,jsonb,integer)', 'fedis.stored_alerts(profile, opts)',
         'fedis.stored_alerts(profile, member_id, opts)'),
        ('fedis.individual_notifications(bytea,text,jsonb)', '    result jsonb;',
         E'    result jsonb;\n    shown bigint[];'),
        ('fedis.individual_notifications(bytea,text,jsonb)', '    IF op=''clear'' THEN',
         $a$    IF op='clear' THEN
        SELECT ARRAY[max(n.id)] INTO shown FROM fedis.notifications n WHERE n.staff_member_id = member_id;$a$),
        ('fedis.individual_notifications(bytea,text,jsonb)',
         'WHERE n.recipient_id=(SELECT account_id FROM fedis.account_memberships WHERE id=member_id)),0)',
         $a$WHERE n.recipient_id=(SELECT account_id FROM fedis.account_memberships WHERE id=member_id)
              AND (n.staff_member_id IS NULL OR n.staff_member_id = member_id)),0)$a$),
        ('fedis.individual_notifications(bytea,text,jsonb)',
         'SELECT member_id,id FROM fedis.member_alerts(member_id,ARRAY[wanted]);',
         E'SELECT member_id,id FROM fedis.member_alerts(member_id,ARRAY[wanted]);\n        shown := ARRAY[wanted];'),
        ('fedis.individual_notifications(bytea,text,jsonb)',
         'SELECT jsonb_build_object(''count'',count(*)) INTO result',
         'SELECT jsonb_build_object(''count'',count(*)), array_agg(cursor_id) INTO result, shown'),
        ('fedis.individual_notifications(bytea,text,jsonb)', '''group_key'',''ungrouped-''||p.id',
         $a$'group_key',coalesce(CASE WHEN p.kind='admin.sign_up' THEN (
                    SELECT prefix || '-' || anchor FROM fedis.notification_groups WHERE notification_id=p.id) END,
                    'ungrouped-'||p.id)$a$),
        ('fedis.individual_notifications(bytea,text,jsonb)', '''account'',fedis.author_card(p.sender_id))',
         $a$'account',CASE WHEN p.kind='admin.report' THEN fedis.alert_reporter(p.id) ELSE fedis.author_card(p.sender_id) END)
                || CASE WHEN p.kind='admin.report' THEN jsonb_build_object('report',fedis.alert_report(p.id)) ELSE '{}' END$a$),
        ('fedis.individual_notifications(bytea,text,jsonb)',
         'WHERE p.target IS NULL OR s.post_id IS NOT NULL) INTO result;',
         $a$WHERE p.target IS NULL OR s.post_id IS NOT NULL),
                ARRAY(SELECT id FROM page WHERE staff_member_id IS NOT NULL) INTO result, shown;$a$),
        ('fedis.individual_notifications(bytea,text,jsonb)', '    RETURN QUERY SELECT 200,coalesce(result::text,''[]'');',
         $a$    PERFORM fedis.audit_staff_alerts(member_id, op, shown);
    RETURN QUERY SELECT 200,coalesce(result::text,'[]');$a$),
        ('fedis.grouped_notifications(bytea,text,jsonb)', '    result jsonb;',
         E'    result jsonb;\n    shown bigint[];'),
        ('fedis.grouped_notifications(bytea,text,jsonb)',
         $a$        INSERT INTO fedis.notification_dismissals
        SELECT member_id,id FROM fedis.group_members(member_id,ARRAY[wanted],NULL,NULL);
        IF NOT FOUND THEN$a$,
         $a$        WITH dismissed AS (
            INSERT INTO fedis.notification_dismissals
                SELECT member_id,id FROM fedis.group_members(member_id,ARRAY[wanted],NULL,NULL)
                RETURNING notification_id
        )
        SELECT ARRAY[max(notification_id)] INTO shown FROM dismissed;
        IF shown[1] IS NULL THEN$a$),
        ('fedis.grouped_notifications(bytea,text,jsonb)',
         'SELECT jsonb_build_object(''count'',count(*)) INTO result',
         'SELECT jsonb_build_object(''count'',count(*)), array_agg(cursor_id) INTO result, shown'),
        ('fedis.grouped_notifications(bytea,text,jsonb)',
         $a$'body',coalesce(jsonb_agg(fedis.author_card(sender) ORDER BY id DESC),'[]'))
        INTO result FROM page;$a$,
         $a$'body',coalesce(jsonb_agg(CASE WHEN sender < 0 THEN fedis.alert_reporter(id)
                ELSE fedis.author_card(sender) END ORDER BY id DESC),'[]')),
            array_agg(id) INTO result, shown FROM page;$a$),
        ('fedis.grouped_notifications(bytea,text,jsonb)', 'SELECT sender,abbreviated AND bool_and(ord>1) AS partial',
         $a$SELECT sender,abbreviated AND bool_and(ord>1) AS partial,
                min(latest) FILTER (WHERE kind='admin.report') AS report_alert$a$),
        ('fedis.grouped_notifications(bytea,text,jsonb)', 'SELECT coalesce(jsonb_agg(fedis.author_card(sender) ORDER BY sender)',
         $a$SELECT coalesce(jsonb_agg(CASE WHEN report_alert IS NOT NULL THEN fedis.alert_reporter(report_alert)
                    ELSE fedis.author_card(sender) END ORDER BY sender)$a$),
        ('fedis.grouped_notifications(bytea,text,jsonb)', '                || CASE WHEN target IS NULL THEN',
         $a$                || CASE WHEN kind='admin.report' THEN jsonb_build_object('report',fedis.alert_report(latest)) ELSE '{}' END
                || CASE WHEN target IS NULL THEN$a$),
        ('fedis.grouped_notifications(bytea,text,jsonb)', '        INTO result FROM objects CROSS JOIN groups;',
         $a$            , (SELECT array_agg(latest) FROM summary WHERE kind IN ('admin.report','admin.sign_up'))
        INTO result, shown FROM objects CROSS JOIN groups;$a$),
        ('fedis.grouped_notifications(bytea,text,jsonb)', '    RETURN QUERY SELECT 200,result::text;',
         $a$    PERFORM fedis.audit_staff_alerts(member_id, op, shown);
    RETURN QUERY SELECT 200,result::text;$a$),
        ('fedis.queue_push()', 'WHERE m.account_id=NEW.recipient_id AND fedis.push_enabled(s.preferences,NEW)',
         $a$WHERE m.account_id=NEW.recipient_id AND (NEW.staff_member_id IS NULL OR m.id=NEW.staff_member_id)
              AND fedis.push_enabled(s.preferences,NEW)$a$)
    ) edits(target, anchor, replacement) LOOP
        definition := pg_get_functiondef(change.target::regprocedure);
        IF length(definition)-length(replace(definition,change.anchor,'')) <> length(change.anchor) *
            (CASE WHEN change.anchor = 'fedis.stored_alerts(profile, opts)' THEN 2 ELSE 1 END) THEN
            RAISE EXCEPTION 'unexpected % at %', change.target, change.anchor;
        END IF;
        EXECUTE replace(definition,change.anchor,change.replacement);
    END LOOP;
END
$edit$;

DROP FUNCTION fedis.stored_alerts(bigint,jsonb);

-- Tell the streaming router which connection may receive the candidate. A
-- queued candidate is still authorized again before it goes over the wire.
ALTER TABLE fedis.live_changes ADD COLUMN staff_member_id bigint;
CREATE OR REPLACE FUNCTION fedis.capture_live_alert() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_OP='INSERT' THEN
        IF NOT NEW.filtered THEN
            INSERT INTO fedis.live_changes(inbox_id,recipient_id,version,event,staff_member_id)
            VALUES(NEW.id,NEW.recipient_id,1,'notification',NEW.staff_member_id);
        END IF;
    ELSIF OLD.filtered AND NOT NEW.filtered THEN
        INSERT INTO fedis.notification_merges
        SELECT NEW.id,min(cutoff) FROM fedis.notification_decisions
        WHERE recipient_id=NEW.recipient_id AND sender_id=NEW.sender_id AND cutoff>=NEW.id;
    END IF;
    RETURN NULL;
END
$$;

DROP FUNCTION fedis.read_live_batch(bigint);
CREATE FUNCTION fedis.read_live_batch(cursor_position bigint)
RETURNS TABLE(head bigint, change_id bigint, target bigint, version bigint, event text,
    previous_audience text, previous_recipients bigint[], recipient_id bigint, staff_member_id bigint)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT last_position,c.id,coalesce(c.post_id,c.inbox_id),c.version,c.event,
        c.previous_audience,c.previous_recipients,c.recipient_id,c.staff_member_id
    FROM fedis.live_counter LEFT JOIN fedis.live_changes c ON c.batch_position=cursor_position+1;
END;

REVOKE ALL ON FUNCTION fedis.staff_alert_granted(bigint,text,bigint),
    fedis.queue_staff_alert(text,bigint,timestamptz), fedis.first_open_report(),
    fedis.staff_alert_batch(bigint,bigint), fedis.alert_sender_id(fedis.notifications),
    fedis.alert_reporter(bigint), fedis.alert_report(bigint), fedis.stored_alerts(bigint,bigint,jsonb),
    fedis.audit_staff_alerts(bigint,text,bigint[]), fedis.read_live_batch(bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.staff_alert_batch(bigint,bigint), fedis.read_live_batch(bigint) TO fedis_runtime;
