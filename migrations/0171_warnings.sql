-- Owners hear in their inbox about a decision and read it with the mailed proof.

-- When each decision was made and lifted, whatever it is about
CREATE FUNCTION fedis.decision_times(items bigint[])
RETURNS TABLE(id bigint, created_at timestamptz, lifted_at timestamptz)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT d.id, d.created_at, d.reversed_at FROM fedis.account_decisions d WHERE d.id = ANY(items)
    UNION ALL SELECT f.id, f.created_at, f.ended_at FROM fedis.login_freezes f WHERE f.id = ANY(items)
    UNION ALL SELECT p.id, p.created_at, p.reversed_at FROM fedis.post_decisions p WHERE p.id = ANY(items);
END;

-- Nobody signs in with a frozen login or acts for a suspended profile, so they
-- get no alert, only the notice. The profile itself is the sender, as in the
-- reference, because nobody learns who has decided.
CREATE FUNCTION fedis.warn_owners(task bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    item bigint;
    subject bigint;
BEGIN
    IF NOT fedis.lock_job(task,token) THEN RAISE insufficient_privilege; END IF;
    SELECT a.decision,a.account_id INTO STRICT item,subject FROM fedis.jobs j
        JOIN fedis.appeals a ON a.decision=j.work_id WHERE j.id=task AND j.kind='moderation_warning';
    -- This lock comes before the ID of the entry, like for every other alert.
    PERFORM FROM fedis.accounts WHERE id=subject AND kind='local' AND NOT suspended FOR NO KEY UPDATE;
    IF FOUND THEN
        INSERT INTO fedis.notifications(recipient_id,sender_id,kind,source_event_id)
            VALUES(subject,subject,'moderation_warning',item) ON CONFLICT DO NOTHING;
    END IF;
    RETURN false;
END
$$;

-- What the entry says. It leaves out the private note of whoever has decided.
-- An appeal is private to the owner who wrote it, the others see its state.
CREATE FUNCTION fedis.alert_warning(alert bigint, member_id bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT jsonb_build_object('id', a.decision::text,
        'action', CASE a.action WHEN 'delete' THEN 'delete_statuses'
            WHEN 'mark_as_sensitive' THEN 'mark_statuses_as_sensitive' ELSE a.action END,
        'text', '', 'status_ids', CASE WHEN a.post_id IS NOT NULL THEN jsonb_build_array(a.post_id::text) END,
        'created_at', fedis.api_time(coalesce(d.created_at,a.deadline-interval '480 hours')),
        'target_account', fedis.author_card(a.account_id),
        'appeal', CASE WHEN a.submitted_at IS NOT NULL THEN jsonb_build_object(
            'text', CASE WHEN a.appellant = m.user_id THEN a.message ELSE '' END,
            'state', CASE a.approved WHEN true THEN 'approved' WHEN false THEN 'rejected' ELSE 'pending' END) END)
    FROM fedis.notifications n JOIN fedis.appeals a ON a.decision = n.source_event_id
    LEFT JOIN fedis.decision_times(ARRAY[n.source_event_id]) d ON d.id = a.decision
    JOIN fedis.account_memberships m ON m.id = member_id
    WHERE n.id = alert AND n.kind = 'moderation_warning';
END;

-- Null for a wrong or expired proof. Whoever is no owner any more finds nothing.
-- Never copy moderator notes, reporter identity or report comment to the inbox.
CREATE OR REPLACE FUNCTION fedis.appeal_inbox(proof bytea, before_id bigint) RETURNS text
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT (SELECT coalesce(jsonb_agg(page.notice || jsonb_build_object('created_at',
            fedis.api_time(coalesce(d.created_at,page.created_at)),
            'lifted_at',fedis.api_time(d.lifted_at)) ORDER BY page.decision DESC),'[]') FROM (
        SELECT a.decision,a.deadline-interval '480 hours' AS created_at,
            jsonb_build_object('id',a.decision::text,'account_id',a.account_id::text,
            'username',p.username,'action',a.action,'reason',coalesce(r.category,'moderation'),
            'rules',coalesce(r.rules,'[]'),'deadline',a.deadline,'route','/appeals',
            'can_appeal',a.submitted_at IS NULL AND clock_timestamp()<a.deadline,
            'submitted_at',a.submitted_at,'message',CASE WHEN a.appellant=k.user_id THEN a.message END,
            'approved',a.approved) || CASE WHEN a.post_id IS NULL THEN '{}' ELSE
            jsonb_build_object('status_id',a.post_id::text,'copies_deleted',a.action='delete') END AS notice
        FROM fedis.decision_inbox i JOIN fedis.appeals a USING(decision)
        JOIN fedis.accounts p ON p.id=a.account_id LEFT JOIN fedis.reports r ON r.id=a.report_id
        WHERE i.user_id=k.user_id AND (before_id IS NULL OR a.decision<before_id)
            AND (i.membership_id IS NULL OR EXISTS (SELECT FROM fedis.account_memberships
                WHERE id=i.membership_id AND role='owner' AND user_id=i.user_id))
        ORDER BY a.decision DESC LIMIT 10
    ) page LEFT JOIN LATERAL fedis.decision_times(ARRAY[page.decision]) d ON d.id=page.decision)::text
    FROM fedis.appeal_keys k WHERE k.digest=proof AND k.expires>clock_timestamp()
$$;

REVOKE ALL ON FUNCTION fedis.decision_times(bigint[]), fedis.warn_owners(bigint,bigint),
    fedis.alert_warning(bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.warn_owners(bigint,bigint) TO fedis_runtime;

DO $edit$
DECLARE
    change record;
    definition text;
BEGIN
    FOR change IN SELECT * FROM (VALUES
        ('fedis.deliver_decision()', '    RETURN NULL;
END', '    IF kind_name<>''disable'' THEN PERFORM fedis.enqueue(''moderation_warning'',item); END IF;
    RETURN NULL;
END'),
        -- One entry belongs to the profile, but only owners who got the notice see it.
        ('fedis.member_alerts(bigint,bigint[])', '''reblog''::text, ''favourite''::text]))',
         '''reblog''::text, ''favourite''::text, ''moderation_warning''::text]))
             AND ((n_1.kind <> ''moderation_warning''::text) OR (EXISTS ( SELECT
                    FROM fedis.decision_inbox i JOIN fedis.account_memberships m ON (m.id = i.membership_id)
                   WHERE (i.decision = n_1.source_event_id) AND (m.id = r.member) AND (i.user_id = m.user_id)
                     AND (m.role = ''owner''::text))))'),
        -- The profile sends it to itself. A limited profile still has to hear of that.
        ('fedis.member_alerts(bigint,bigint[])', 'WHERE (people.heard OR (n.filtered',
         'WHERE (people.heard OR (n.kind = ''moderation_warning''::text) OR (n.filtered'),
        ('fedis.individual_notifications(bytea,text,jsonb)', '''account'',fedis.author_card(p.sender_id))',
         '''account'',fedis.author_card(p.sender_id))
                || CASE WHEN p.kind=''moderation_warning'' THEN jsonb_build_object(
                    ''moderation_warning'',fedis.alert_warning(p.id,member_id)) ELSE ''{}'' END'),
        ('fedis.grouped_notifications(bytea,text,jsonb)', '                || CASE WHEN target IS NULL THEN',
         '                || CASE WHEN kind=''moderation_warning'' THEN jsonb_build_object(
                    ''moderation_warning'',fedis.alert_warning(latest,member_id)) ELSE ''{}'' END
                || CASE WHEN target IS NULL THEN')
    ) edits(target,anchor,replacement) LOOP
        definition := pg_get_functiondef(change.target::regprocedure);
        IF length(definition)-length(replace(definition,change.anchor,''))<>length(change.anchor) THEN
            RAISE EXCEPTION 'unexpected % at %',change.target,change.anchor;
        END IF;
        EXECUTE replace(definition,change.anchor,change.replacement);
    END LOOP;
END
$edit$;
