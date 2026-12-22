ALTER TABLE fedis.reports
    ADD revision bigint NOT NULL DEFAULT 1,
    ADD assigned_to bigint,
    ADD resolved_at timestamptz,
    -- No deadline while open. Resolution starts the minimum retention period.
    ADD hold_until timestamptz NOT NULL DEFAULT 'infinity';
CREATE INDEX reports_open ON fedis.reports(target,id) WHERE resolved_at IS NULL;

ALTER TABLE fedis.audit_events
    DROP CONSTRAINT audit_events_action_check,
    DROP CONSTRAINT audit_events_reason_code_check,
    ADD CHECK (action IN ('set_staff','remove_staff','read_audit','read_report',
        'read_evidence','assign_to_self','unassign','resolve','reopen')),
    ADD CHECK (reason_code IN ('operator','membership_removed','inspection','case_review'));

CREATE FUNCTION fedis.review_report(bearer bytea, report bigint, command text,
    expected bigint, item bigint)
RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout='1s' AS $$
DECLARE
    current_case fedis.reports;
    actor bigint;
    op text;
    subject bigint;
    observed bigint;
    prior jsonb;
    result jsonb;
BEGIN
    op := CASE
        WHEN command IN ('read_report','read_evidence') THEN 'read_report'
        WHEN command IN ('assign_to_self','unassign') THEN 'assign_report'
        WHEN command IN ('resolve','reopen') THEN 'resolve_report'
    END;
    SELECT target,revision INTO subject,observed FROM fedis.reports WHERE id=report;
    actor := fedis.authorize_staff(bearer,NULL,op,subject::text);
    IF actor IS NULL THEN RETURN QUERY SELECT 404,NULL::text; RETURN; END IF;

    SELECT * INTO current_case FROM fedis.reports WHERE id=report AND target=subject FOR UPDATE;
    IF NOT FOUND THEN RETURN QUERY SELECT 404,NULL::text; RETURN; END IF;
    prior := jsonb_build_object('target',subject,'revision',current_case.revision,
        'assigned_to',current_case.assigned_to,'resolved_at',current_case.resolved_at,
        'hold_until',current_case.hold_until);
    IF op <> 'read_report' THEN
        IF current_case.revision <> coalesce(expected,observed)
            OR (current_case.resolved_at IS NOT NULL) <> (command='reopen')
            OR (command='assign_to_self' AND current_case.assigned_to IS NOT NULL)
            OR (command='unassign' AND current_case.assigned_to IS NULL)
        THEN RETURN QUERY SELECT 409,NULL::text; RETURN; END IF;
        UPDATE fedis.reports SET revision=revision+1,
            assigned_to=CASE command WHEN 'assign_to_self' THEN actor
                WHEN 'unassign' THEN NULL ELSE assigned_to END,
            resolved_at=CASE command WHEN 'resolve' THEN clock_timestamp()
                WHEN 'reopen' THEN NULL ELSE resolved_at END,
            hold_until=CASE command WHEN 'resolve' THEN clock_timestamp()+interval '30 days'
                WHEN 'reopen' THEN 'infinity'::timestamptz ELSE hold_until END
        WHERE id=report RETURNING * INTO current_case;
    END IF;

    result := jsonb_build_object('id',report::text,'revision',current_case.revision,
        'action_taken',current_case.resolved_at IS NOT NULL,'action_taken_at',current_case.resolved_at,
        'assigned',current_case.assigned_to IS NOT NULL,
        'assigned_to_self',current_case.assigned_to IS NOT DISTINCT FROM actor);
    IF command='read_report' THEN
        result := result || jsonb_build_object('target_id',subject::text,
            'created_at',current_case.created_at,'category',current_case.category,
            'comment',current_case.comment,'rules',current_case.rules,
            'status_ids',ARRAY(SELECT post_id::text FROM fedis.report_posts
                WHERE report_id=report AND selected ORDER BY post_id));
    ELSIF command='read_evidence' THEN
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
        prior,jsonb_build_object('target',subject,'revision',current_case.revision,
            'assigned_to',current_case.assigned_to,'resolved_at',current_case.resolved_at,
            'hold_until',current_case.hold_until),
        CASE WHEN command='read_evidence' THEN item END);
    RETURN QUERY SELECT 200,result::text;
END
$$;
REVOKE ALL ON FUNCTION fedis.review_report(bytea,bigint,text,bigint,bigint) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.review_report(bytea,bigint,text,bigint,bigint) TO fedis_runtime;
