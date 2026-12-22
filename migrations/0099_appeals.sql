-- A decision and its private inbox entries commit together. Both kinds of
-- decision draw IDs from account_decisions_id_seq.
CREATE TABLE fedis.appeals (
    decision bigint PRIMARY KEY,
    account_id bigint NOT NULL,
    report_id bigint,
    action text NOT NULL,
    frozen_user bigint,
    previous_state text,
    deadline timestamptz NOT NULL,
    retain_until timestamptz NOT NULL,
    appellant bigint,
    message text CHECK (length(message) BETWEEN 1 AND 2000),
    submitted_at timestamptz,
    reviewed_by bigint,
    approved boolean,
    reviewed_at timestamptz
);
CREATE INDEX ON fedis.appeals(report_id);
CREATE TABLE fedis.decision_inbox (
    user_id bigint,
    decision bigint REFERENCES fedis.appeals,
    membership_id bigint,
    PRIMARY KEY (user_id,decision)
);
CREATE TABLE fedis.appeal_keys (
    user_id bigint PRIMARY KEY REFERENCES fedis.users ON DELETE CASCADE,
    digest bytea UNIQUE NOT NULL CHECK (octet_length(digest)=32),
    expires timestamptz NOT NULL
);
REVOKE ALL ON fedis.appeals,fedis.decision_inbox,fedis.appeal_keys
    FROM PUBLIC,fedis_runtime,fedis_operator;

CREATE FUNCTION fedis.deliver_decision() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    item bigint := (NEW.new_state->>'decision')::bigint;
    subject bigint := (NEW.new_state->>'target')::bigint;
    kind_name text := NEW.new_state->>'type';
BEGIN
    IF NOT EXISTS (SELECT FROM fedis.accounts WHERE id=subject AND kind='local')
        THEN RETURN NULL; END IF;
    INSERT INTO fedis.appeals(decision,account_id,report_id,action,frozen_user,
        previous_state,deadline,retain_until)
    VALUES(item,subject,NEW.case_id,kind_name,
        CASE WHEN kind_name='disable' THEN NEW.target_user_id END,NEW.old_state->>'state',
        NEW.occurred_at+interval '480 hours',NEW.occurred_at+interval '720 hours');
    IF kind_name='disable' THEN
        INSERT INTO fedis.decision_inbox VALUES(NEW.target_user_id,item,NULL);
    ELSE
        INSERT INTO fedis.decision_inbox SELECT user_id,item,id FROM fedis.account_memberships
            WHERE account_id=subject AND role='owner';
    END IF;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.deliver_decision() FROM PUBLIC;
GRANT TRIGGER ON fedis.audit_events TO fedis_migrator;
CREATE TRIGGER deliver_decision AFTER INSERT ON fedis.audit_events
    FOR EACH ROW WHEN (NEW.action='account_action') EXECUTE FUNCTION fedis.deliver_decision();
REVOKE TRIGGER ON fedis.audit_events FROM fedis_migrator;

CREATE FUNCTION fedis.appeal_link(mailbox text, proof bytea) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    INSERT INTO fedis.appeal_keys
        SELECT id,proof,clock_timestamp()+interval '15 minutes' FROM fedis.users
        WHERE email=mailbox AND EXISTS (SELECT FROM fedis.decision_inbox WHERE user_id=users.id)
        ON CONFLICT (user_id) DO UPDATE SET digest=excluded.digest,expires=excluded.expires;
    RETURN FOUND;
END
$$;

-- Never copy moderator notes, reporter identity or report comment to the inbox.
CREATE FUNCTION fedis.appeal_inbox(proof bytea, before_id bigint) RETURNS text
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT coalesce(jsonb_agg(notice ORDER BY decision DESC),'[]')::text FROM (
        SELECT a.decision,jsonb_build_object('id',a.decision::text,'account_id',a.account_id::text,
            'action',a.action,'reason',coalesce(r.category,'moderation'),
            'rules',coalesce(r.rules,'[]'),'deadline',a.deadline,'route','/appeals',
            'submitted_at',a.submitted_at,'approved',a.approved) AS notice
        FROM fedis.appeal_keys k JOIN fedis.decision_inbox i USING(user_id)
        JOIN fedis.appeals a USING(decision) LEFT JOIN fedis.reports r ON r.id=a.report_id
        WHERE k.digest=proof AND k.expires>clock_timestamp()
            AND (before_id IS NULL OR a.decision<before_id)
            AND (i.membership_id IS NULL OR EXISTS (SELECT FROM fedis.account_memberships
                WHERE id=i.membership_id AND role='owner' AND user_id=i.user_id))
        ORDER BY a.decision DESC LIMIT 10
    ) page
$$;

CREATE FUNCTION fedis.submit_appeal(proof bytea, item bigint, body text) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout='1s' AS $$
DECLARE
    person bigint;
    member bigint;
    report bigint;
BEGIN
    IF current_setting('transaction_isolation') <> 'read committed'
        OR body IS NULL OR length(trim(body)) NOT BETWEEN 1 AND 2000 THEN RETURN false; END IF;
    SELECT k.user_id,i.membership_id,a.report_id INTO person,member,report
        FROM fedis.appeal_keys k JOIN fedis.decision_inbox i USING(user_id)
        JOIN fedis.appeals a USING(decision)
        WHERE k.digest=proof AND k.expires>clock_timestamp() AND i.decision=item FOR SHARE OF k;
    IF NOT FOUND THEN RETURN false; END IF;
    IF member IS NOT NULL THEN
        PERFORM FROM fedis.account_memberships WHERE id=member AND user_id=person AND role='owner' FOR SHARE;
        IF NOT FOUND THEN RETURN false; END IF;
    END IF;
    IF report IS NOT NULL THEN
        PERFORM FROM fedis.reports WHERE id=report FOR UPDATE;
    END IF;
    PERFORM FROM fedis.appeals WHERE decision=item FOR UPDATE;
    UPDATE fedis.appeals SET appellant=person,message=body,submitted_at=clock_timestamp()
        WHERE decision=item AND submitted_at IS NULL AND clock_timestamp()<deadline
        AND EXISTS (SELECT FROM fedis.appeal_keys WHERE digest=proof AND expires>clock_timestamp());
    RETURN FOUND;
END
$$;

ALTER TABLE fedis.audit_events DROP CONSTRAINT audit_events_action_check,
    ADD CHECK (action IN ('set_staff','remove_staff','read_audit','read_report',
        'read_evidence','assign_to_self','unassign','resolve','reopen','account_action','reverse_action',
        'read_appeal','approve','reject'));

CREATE FUNCTION fedis.review_appeal(bearer bytea, item bigint, command text) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout='1s' AS $$
DECLARE
    appeal fedis.appeals;
    actor bigint;
    subject bigint;
    profile bigint;
    result jsonb;
BEGIN
    IF bearer IS NULL OR command IS NULL OR command NOT IN ('read_appeal','approve','reject')
        THEN RETURN NULL; END IF;
    SELECT account_id INTO subject FROM fedis.appeals WHERE decision=item;
    PERFORM FROM fedis.accounts WHERE id=subject FOR UPDATE;
    actor := fedis.authorize_staff(bearer,NULL,'review_appeal',subject::text);
    IF actor IS NULL THEN RETURN NULL; END IF;
    -- As in submission, lock the case before the appeal.
    PERFORM FROM fedis.reports WHERE id=(SELECT report_id FROM fedis.appeals WHERE decision=item) FOR UPDATE;
    SELECT * INTO appeal FROM fedis.appeals WHERE decision=item AND submitted_at IS NOT NULL FOR UPDATE;
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF appeal.frozen_user IS NOT NULL THEN
        FOREACH profile IN ARRAY (SELECT profiles FROM fedis.login_freezes WHERE id=item) LOOP
            IF fedis.authorize_staff(bearer,NULL,'review_appeal',profile::text)
                IS DISTINCT FROM actor THEN RETURN NULL; END IF;
        END LOOP;
    END IF;
    IF command<>'read_appeal' THEN
        IF appeal.reviewed_at IS NOT NULL THEN RETURN NULL; END IF;
        IF command='approve' THEN
            IF appeal.frozen_user IS NOT NULL THEN
                UPDATE fedis.users SET state=appeal.previous_state
                    WHERE id=appeal.frozen_user AND state='disabled';
            ELSE
                UPDATE fedis.account_decisions SET reversed_by=actor,reversed_at=clock_timestamp()
                    WHERE id=item AND account_id=subject AND reversed_at IS NULL;
            END IF;
        END IF;
        UPDATE fedis.appeals SET reviewed_by=actor,approved=command='approve',reviewed_at=clock_timestamp()
            WHERE decision=item RETURNING * INTO appeal;
    END IF;
    INSERT INTO fedis.audit_events(actor_user_id,target_user_id,case_id,action,reason_code,new_state)
        VALUES(actor,coalesce(appeal.frozen_user,actor),appeal.report_id,command,'case_review',
            jsonb_build_object('target',subject,'decision',item,'approved',appeal.approved));
    result := jsonb_build_object('id',item::text,'account_id',subject::text,
        'action',appeal.action,'approved',appeal.approved,'message',appeal.message);
    RETURN result::text;
END
$$;

-- Maintenance only. Take a fresh snapshot after waiting for submissions,
-- resolutions and reviews. Keep the case itself and other cases' media pins.
CREATE FUNCTION fedis.expire_evidence(report bigint) RETURNS boolean
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp SET lock_timeout='1s' AS $$
BEGIN
    IF current_setting('transaction_isolation') <> 'read committed' THEN RETURN false; END IF;
    PERFORM FROM fedis.reports WHERE id=report AND resolved_at IS NOT NULL
        AND hold_until<=clock_timestamp() FOR UPDATE;
    IF NOT FOUND OR EXISTS (SELECT FROM fedis.appeals WHERE report_id=report
        AND (retain_until>clock_timestamp() OR (submitted_at IS NOT NULL AND reviewed_at IS NULL)))
        THEN RETURN false; END IF;
    DELETE FROM fedis.report_posts WHERE report_id=report;
    RETURN FOUND;
END
$$;
REVOKE ALL ON FUNCTION fedis.appeal_link(text,bytea),fedis.appeal_inbox(bytea,bigint),
    fedis.submit_appeal(bytea,bigint,text),fedis.review_appeal(bytea,bigint,text),
    fedis.expire_evidence(bigint) FROM PUBLIC,fedis_runtime,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.appeal_link(text,bytea),fedis.appeal_inbox(bytea,bigint),
    fedis.submit_appeal(bytea,bigint,text),fedis.review_appeal(bytea,bigint,text) TO fedis_runtime;
