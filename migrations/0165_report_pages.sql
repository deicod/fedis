-- Cases in the format of the reference, one at a time and as pages.

ALTER TABLE fedis.reports
    ADD COLUMN resolved_by bigint,
    -- Empty as long as nobody has changed the case
    ADD COLUMN changed_at timestamptz;
UPDATE fedis.reports r SET changed_at = e.changed_at,
        resolved_by = CASE WHEN r.resolved_at IS NOT NULL THEN e.resolved_by END
    FROM (SELECT case_id, max(occurred_at) AS changed_at,
            (array_agg(actor_user_id ORDER BY id DESC) FILTER (WHERE action = 'resolve'))[1] AS resolved_by
        FROM fedis.audit_events WHERE action IN ('assign_to_self','unassign','resolve','reopen')
        GROUP BY case_id) e
    WHERE e.case_id = r.id;

ALTER TABLE fedis.audit_events
    DROP CONSTRAINT audit_events_action_check,
    ADD CONSTRAINT audit_events_action_check CHECK (action IN ('set_staff','remove_staff','read_audit',
        'list_reports','read_report','read_evidence','assign_to_self','unassign','resolve','reopen',
        'update_report','account_action','reverse_action','read_appeal','approve','reject','manage_domain',
        'manage_instance','manage_rule'));

-- The reference shows a report from elsewhere as one by the actor of that
-- server. A signer may as well be a person, so only the host counts here. The
-- number is stable and negative, like the -99 of the reference's own actor.
CREATE FUNCTION fedis.report_source(sender text) RETURNS bigint
LANGUAGE sql IMMUTABLE
RETURN CASE WHEN sender IS NULL THEN -99
    ELSE -('x' || left(encode(sha256(convert_to(fedis.origin_host(sender),'UTF8')),'hex'),15))::bit(60)::bigint END;

-- The queue and the cases of one server. reports_open and reports_target
-- already serve those of one person.
CREATE INDEX reports_queue ON fedis.reports(id) WHERE resolved_at IS NULL;
CREATE INDEX reports_source ON fedis.reports(fedis.report_source(flag_sender), id);

CREATE FUNCTION fedis.api_time(moment timestamptz) RETURNS text
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN to_char(moment AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"');

-- The reference's entity for staff around an account. Email and addresses
-- stay empty, and nobody learns here who else is on the staff.
CREATE FUNCTION fedis.admin_entity(card jsonb, host text, state jsonb) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN jsonb_build_object('id', card->'id', 'username', card->'username', 'domain', host,
    'created_at', card->'created_at', 'email', NULL, 'ip', NULL, 'ips', '[]'::jsonb, 'confirmed', NULL,
    'suspended', false, 'silenced', false, 'sensitized', false, 'disabled', NULL, 'approved', NULL,
    'locale', NULL, 'invite_request', NULL, 'role', NULL, 'account', card) || state;

CREATE FUNCTION fedis.admin_account(target bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT fedis.admin_entity(
        fedis.author_card(a.id) || CASE WHEN a.suspended THEN jsonb_build_object('suspended', true,
            'display_name', '', 'note', '', 'fields', '[]'::jsonb, 'avatar', '', 'avatar_static', '',
            'header', '', 'header_static', '') ELSE '{}' END,
        CASE WHEN a.kind = 'remote' THEN coalesce(nullif(split_part(r.handle, '@', 2), ''),
            fedis.origin_host(i.actor_uri)) END,
        jsonb_build_object('suspended', a.suspended, 'silenced', fedis.restricted(a.id, 'silence'),
            'sensitized', fedis.restricted(a.id, 'sensitive'))
        || CASE WHEN a.kind = 'local' THEN jsonb_build_object('approved', true,
            'role', fedis.staff_role(NULL),
            'confirmed', EXISTS (SELECT FROM fedis.account_memberships m JOIN fedis.users u ON u.id = m.user_id
                WHERE m.account_id = a.id AND u.state <> 'pending'),
            -- Nobody can use the profile any more.
            'disabled', NOT EXISTS (SELECT FROM fedis.account_memberships m JOIN fedis.users u ON u.id = m.user_id
                WHERE m.account_id = a.id AND u.state <> 'disabled')) ELSE '{}' END)
    FROM fedis.effective_accounts a JOIN fedis.account_ids i ON i.id = a.id
    LEFT JOIN fedis.remote_actors r ON r.account_id = a.id
    WHERE a.id = target;
END;

-- A server instead of a person. Nobody knows when it began.
CREATE FUNCTION fedis.server_account(sender text) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT fedis.admin_entity(jsonb_build_object('id', fedis.report_source(sender)::text, 'username', s.host,
            'acct', CASE WHEN sender IS NULL THEN s.host ELSE s.host || '@' || s.host END, 'display_name', '',
            'locked', true, 'bot', true, 'created_at', '1970-01-01T00:00:00.000Z', 'note', '',
            'url', 'https://' || s.host || CASE WHEN sender IS NULL THEN '/about' ELSE '/' END,
            'uri', 'https://' || s.host || CASE WHEN sender IS NULL THEN '/actor' ELSE '/' END,
            'avatar', '', 'avatar_static', '', 'avatar_description', NULL, 'header', '', 'header_static', '',
            'followers_count', 0, 'following_count', 0, 'statuses_count', 0,
            'emojis', '[]'::jsonb, 'fields', '[]'::jsonb),
        CASE WHEN sender IS NOT NULL THEN s.host END, '{}')
    FROM (SELECT coalesce(fedis.origin_host(sender), i.domain) AS host FROM fedis.instance i) s;
END;

-- Cases as the actor may see them. Only the posts that every visitor can read
-- come along. status_ids names all of them, and a look at the others is a
-- request of its own.
CREATE FUNCTION fedis.report_entities(cases bigint[], actor bigint)
RETURNS TABLE(id bigint, entity jsonb)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH chosen AS MATERIALIZED (
        SELECT * FROM fedis.reports r WHERE r.id = ANY(cases)
    ), people AS MATERIALIZED (
        SELECT t.target, fedis.admin_account(t.target) AS card
        FROM (SELECT DISTINCT c.target FROM chosen c) t
    ), servers AS MATERIALIZED (
        SELECT t.sender, fedis.server_account(t.sender) AS card
        FROM (SELECT DISTINCT c.flag_sender AS sender FROM chosen c) t
    ), staff AS MATERIALIZED (
        SELECT fedis.server_account(NULL) AS colleague, (
            SELECT fedis.admin_account(m.account_id) FROM fedis.staff_profiles p
            JOIN fedis.account_memberships m ON m.id = p.membership_id WHERE p.user_id = actor) AS self
    ), selected AS MATERIALIZED (
        SELECT e.report_id, e.post_id FROM fedis.report_posts e WHERE e.report_id = ANY(cases) AND e.selected
    ), public AS MATERIALIZED (
        SELECT s.post_id, s.payload::jsonb AS status
        FROM fedis.status_batch(ARRAY(SELECT DISTINCT e.post_id FROM selected e), NULL::bytea, 'read:statuses') s
    ), posts AS MATERIALIZED (
        SELECT e.report_id, jsonb_agg(e.post_id::text ORDER BY e.post_id) AS ids,
            coalesce(jsonb_agg(p.status ORDER BY e.post_id DESC) FILTER (WHERE p.post_id IS NOT NULL), '[]') AS statuses
        FROM selected e LEFT JOIN public p USING (post_id) GROUP BY e.report_id
    ), signals AS MATERIALIZED (
        SELECT v.id, jsonb_agg(jsonb_build_object('reason', v.reason, 'expires_at', v.expires_at) ORDER BY v.reason) AS list
        FROM fedis.review_priority v WHERE v.id = ANY(cases) GROUP BY v.id
    )
    SELECT c.id, jsonb_build_object('id', c.id::text, 'revision', c.revision,
        'action_taken', c.resolved_at IS NOT NULL, 'action_taken_at', fedis.api_time(c.resolved_at),
        'assigned', c.assigned_to IS NOT NULL, 'assigned_to_self', c.assigned_to IS NOT DISTINCT FROM actor,
        'target_id', c.target::text, 'created_at', fedis.api_time(c.created_at),
        'updated_at', fedis.api_time(coalesce(c.changed_at, c.created_at)),
        'category', c.category, 'comment', c.comment,
        -- Only the delivery to the origin carries a comment, even an empty one.
        'forwarded', EXISTS (SELECT FROM fedis.report_flags f WHERE f.report_id = c.id AND f.comment IS NOT NULL),
        -- In the words that the case began with
        'rules', (SELECT coalesce(jsonb_agg(jsonb_build_object('id', rule->>'id', 'text', rule->'description',
                'hint', '', 'translations', '{}'::jsonb, 'revision', rule->'revision',
                'description', rule->'description') ORDER BY (rule->>'id')::bigint), '[]')
            FROM jsonb_array_elements(c.rules) rule),
        'status_ids', coalesce(p.ids, '[]'), 'statuses', coalesce(p.statuses, '[]'),
        'priority_signals', coalesce(g.list, '[]'),
        'account', s.card, 'target_account', t.card,
        'assigned_account', CASE WHEN c.assigned_to = actor THEN staff.self
            WHEN c.assigned_to IS NOT NULL THEN staff.colleague END,
        'action_taken_by_account', CASE WHEN c.resolved_at IS NULL THEN NULL
            WHEN c.resolved_by = actor THEN staff.self ELSE staff.colleague END)
    FROM chosen c CROSS JOIN staff JOIN people t ON t.target = c.target
    JOIN servers s ON s.sender IS NOT DISTINCT FROM c.flag_sender
    LEFT JOIN posts p ON p.report_id = c.id LEFT JOIN signals g ON g.id = c.id;
END;

-- What the audit trail keeps of a case. Comments stay out of it.
CREATE FUNCTION fedis.report_state(c fedis.reports) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN jsonb_build_object('target', (c).target, 'revision', (c).revision, 'assigned_to', (c).assigned_to,
    'resolved_at', (c).resolved_at, 'hold_until', (c).hold_until, 'category', (c).category,
    'rules', jsonb_path_query_array((c).rules, '$[*].id'));

-- The cases of one page. The posts of many cases fill it early, so that no
-- page grows without limit. Custom plans find the index for each filter. The
-- setting would slow down every function called below it, so it stays here.
CREATE FUNCTION fedis.find_reports(targets bigint[], closed boolean, source bigint, subject bigint,
    lo bigint, hi bigint, newer boolean, amount integer)
RETURNS TABLE(cases bigint[], more boolean)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp SET plan_cache_mode = 'force_custom_plan'
BEGIN ATOMIC
    WITH found AS MATERIALIZED (
        SELECT r.id FROM fedis.reports r
        WHERE r.id > lo AND (hi IS NULL OR r.id < hi)
            AND (closed IS NULL OR (r.resolved_at IS NOT NULL) = closed)
            AND (source IS NULL OR fedis.report_source(r.flag_sender) = source)
            AND (subject IS NULL OR r.target = subject)
            AND (targets IS NULL OR r.target = ANY(targets))
        ORDER BY CASE WHEN newer THEN r.id END, r.id DESC LIMIT amount
    ), sized AS (
        -- A long post counts as several.
        SELECT f.id, row_number() OVER w AS place, sum((
            SELECT sum(1 + coalesce(octet_length(p.content_html), 0) / 5000) FROM fedis.report_posts e
            LEFT JOIN fedis.posts p ON p.id = e.post_id WHERE e.report_id = f.id AND e.selected)) OVER w AS posts
        FROM found f WINDOW w AS (ORDER BY CASE WHEN newer THEN f.id END, f.id DESC)
    ), page AS (
        SELECT array_agg(s.id) AS ids, count(*) AS size FROM sized s
        WHERE s.place = 1 OR coalesce(s.posts, 0) <= 400
    )
    SELECT coalesce(p.ids, '{}'), n.size = amount OR p.size < n.size
    FROM page p CROSS JOIN (SELECT count(*) AS size FROM found) n;
END;

-- One page of the cases whose targets the actor may review, newest first
CREATE FUNCTION fedis.list_reports(bearer bytea, closed boolean, source bigint, subject bigint,
    lo bigint, hi bigint, newer boolean, amount integer)
RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    pass text;
    actor bigint;
    targets bigint[];
    shown jsonb;
BEGIN
    -- Any grant opens the queue. Its locks keep the whole appointment as it
    -- is until the page has been recorded.
    SELECT g.target INTO pass FROM fedis.user_tokens t
        JOIN fedis.account_memberships m ON m.id = t.membership_id
        JOIN fedis.staff_permissions g ON g.user_id = m.user_id
        WHERE t.token_digest = bearer AND g.action IN ('read_report','instance_admin') LIMIT 1;
    actor := fedis.authorize_staff(bearer, NULL, 'read_report', pass);
    IF actor IS NULL THEN RETURN QUERY SELECT 403, NULL::text; RETURN; END IF;
    IF NOT EXISTS (SELECT FROM fedis.staff_permissions g WHERE g.user_id = actor AND g.action = 'instance_admin') THEN
        targets := ARRAY(SELECT g.target::bigint FROM fedis.staff_permissions g
            WHERE g.user_id = actor AND g.action = 'read_report' AND g.target ~ '^[1-9][0-9]{0,17}$');
    END IF;

    SELECT jsonb_build_object('more', f.more, 'cases', f.cases, 'reports', (
            SELECT coalesce(jsonb_agg(e.entity ORDER BY e.id DESC), '[]') FROM fedis.report_entities(f.cases, actor) e))
        INTO STRICT shown FROM fedis.find_reports(targets, closed, source, subject, lo, hi, newer, amount) f;

    INSERT INTO fedis.audit_events(actor_user_id, target_user_id, action, reason_code, new_state)
    VALUES (actor, actor, 'list_reports', 'inspection', jsonb_build_object('cases', shown->'cases',
        'closed', closed, 'account', source, 'target', subject));
    RETURN QUERY SELECT 200, (shown - 'cases')::text;
END
$$;

-- The defaults keep the call of the release before this one.
DROP FUNCTION fedis.review_report(bytea,bigint,text,bigint,bigint), fedis.review_case(bytea,bigint,text,bigint,bigint);
CREATE FUNCTION fedis.review_report(bearer bytea, report bigint, command text, expected bigint, item bigint,
    kind text DEFAULT NULL, named bigint[] DEFAULT NULL)
RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    current_case fedis.reports;
    actor bigint;
    op text;
    subject bigint;
    observed bigint;
    prior jsonb;
    chosen jsonb;
    result jsonb;
BEGIN
    op := CASE
        WHEN command IN ('read_report','read_evidence') THEN 'read_report'
        WHEN command IN ('assign_to_self','unassign') THEN 'assign_report'
        WHEN command IN ('resolve','reopen','update_report') THEN 'resolve_report'
    END;
    SELECT target,revision INTO subject,observed FROM fedis.reports WHERE id=report;
    actor := fedis.authorize_staff(bearer,NULL,op,subject::text);
    IF actor IS NULL THEN RETURN QUERY SELECT 404,NULL::text; RETURN; END IF;

    SELECT * INTO current_case FROM fedis.reports WHERE id=report AND target=subject FOR UPDATE;
    IF NOT FOUND THEN RETURN QUERY SELECT 404,NULL::text; RETURN; END IF;
    prior := fedis.report_state(current_case);
    IF op <> 'read_report' AND current_case.revision <> coalesce(expected,observed)
    THEN RETURN QUERY SELECT 409,NULL::text; RETURN; END IF;

    IF command='update_report' THEN
        kind := coalesce(kind,current_case.category);
        chosen := current_case.rules;
        IF named IS NOT NULL THEN
            -- A rule that the case already names keeps the words the reporter saw.
            SELECT coalesce(jsonb_agg(coalesce(k.rule,to_jsonb(r)-'retired_at') ORDER BY r.id),'[]') INTO chosen
            FROM fedis.report_rules r LEFT JOIN jsonb_array_elements(current_case.rules) k(rule)
                ON k.rule->>'id'=r.id::text WHERE r.id=ANY(named);
        END IF;
        IF jsonb_array_length(chosen)<>coalesce(cardinality(named),jsonb_array_length(chosen))
            OR (kind<>'violation' AND chosen<>'[]')
        THEN RETURN QUERY SELECT 422,NULL::text; RETURN; END IF;
        IF (kind,chosen) IS DISTINCT FROM (current_case.category,current_case.rules) THEN
            UPDATE fedis.reports SET revision=revision+1,changed_at=clock_timestamp(),category=kind,rules=chosen
                WHERE id=report RETURNING * INTO current_case;
        END IF;
    ELSIF op <> 'read_report' THEN
        IF (current_case.resolved_at IS NOT NULL) <> (command='reopen')
            OR (command='assign_to_self' AND current_case.assigned_to IS NOT NULL)
            OR (command='unassign' AND current_case.assigned_to IS NULL)
        THEN RETURN QUERY SELECT 409,NULL::text; RETURN; END IF;
        UPDATE fedis.reports SET revision=revision+1,changed_at=clock_timestamp(),
            assigned_to=CASE command WHEN 'assign_to_self' THEN actor
                WHEN 'unassign' THEN NULL ELSE assigned_to END,
            resolved_at=CASE command WHEN 'resolve' THEN clock_timestamp()
                WHEN 'reopen' THEN NULL ELSE resolved_at END,
            resolved_by=CASE command WHEN 'resolve' THEN actor WHEN 'reopen' THEN NULL ELSE resolved_by END,
            hold_until=CASE command WHEN 'resolve' THEN clock_timestamp()+interval '30 days'
                WHEN 'reopen' THEN 'infinity'::timestamptz ELSE hold_until END
        WHERE id=report RETURNING * INTO current_case;
    END IF;

    SELECT entity INTO STRICT result FROM fedis.report_entities(ARRAY[report],actor);
    -- Whoever may change a case without reading it learns only its state.
    IF command='read_evidence' OR (op<>'read_report' AND NOT EXISTS (
        SELECT FROM fedis.staff_permissions g WHERE g.user_id=actor AND (g.action='instance_admin'
            OR (g.action='read_report' AND g.target=subject::text))))
    THEN
        SELECT jsonb_object_agg(key,value) INTO result FROM jsonb_each(result)
        WHERE key IN ('id','revision','action_taken','action_taken_at','assigned','assigned_to_self');
    END IF;
    IF command='read_evidence' THEN
        SELECT result || jsonb_build_object('status_id',post_id::text,'version',revision,
            'evidence',evidence,'media',ARRAY(SELECT jsonb_build_object(
                'id',media_id::text,'version',file_version,'description',description)
                FROM fedis.report_media WHERE report_id=report AND post_id=item ORDER BY position))
        INTO result FROM fedis.report_posts WHERE report_id=report AND post_id=item;
        IF NOT FOUND THEN RETURN QUERY SELECT 404,NULL::text; RETURN; END IF;
    END IF;

    -- Index by the reviewer for read_audit. Account targets are not user IDs.
    INSERT INTO fedis.audit_events(actor_user_id,target_user_id,case_id,action,reason_code,
        old_state,new_state,inspected_id)
    VALUES(actor,actor,report,command,
        CASE WHEN op='read_report' THEN 'inspection' ELSE 'case_review' END,
        prior,fedis.report_state(current_case),
        CASE WHEN command='read_evidence' THEN item END);
    RETURN QUERY SELECT 200,result::text;
END
$$;
REVOKE ALL ON FUNCTION fedis.report_source(text), fedis.api_time(timestamptz), fedis.admin_entity(jsonb,text,jsonb),
    fedis.admin_account(bigint), fedis.server_account(text), fedis.report_entities(bigint[],bigint),
    fedis.report_state(fedis.reports),
    fedis.find_reports(bigint[],boolean,bigint,bigint,bigint,bigint,boolean,integer),
    fedis.list_reports(bytea,boolean,bigint,bigint,bigint,bigint,boolean,integer),
    fedis.review_report(bytea,bigint,text,bigint,bigint,text,bigint[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.list_reports(bytea,boolean,bigint,bigint,bigint,bigint,boolean,integer),
    fedis.review_report(bytea,bigint,text,bigint,bigint,text,bigint[]) TO fedis_runtime;
