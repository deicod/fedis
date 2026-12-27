-- Staff can remove a single post or cover its media. A removed post looks
-- like a deleted one to every reader. What a local post consisted of moves to
-- a private copy until the time for an appeal is over.
CREATE TABLE fedis.post_decisions (
    id bigint DEFAULT nextval('fedis.account_decisions_id_seq') PRIMARY KEY,
    post_id bigint NOT NULL REFERENCES fedis.posts,
    actor_id bigint NOT NULL,
    report_id bigint,
    action text NOT NULL CHECK (action IN ('delete','mark_as_sensitive')),
    -- A cover applies from this version of the post on.
    version bigint NOT NULL,
    reason text NOT NULL CHECK (length(reason)<=1000),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    reversed_by bigint,
    reversed_at timestamptz,
    CHECK ((reversed_at IS NULL)=(reversed_by IS NULL))
);
CREATE INDEX covered_posts ON fedis.post_decisions(post_id)
    WHERE action='mark_as_sensitive' AND reversed_at IS NULL;
CREATE TABLE fedis.removed_posts (
    post_id bigint PRIMARY KEY REFERENCES fedis.posts,
    decision bigint UNIQUE NOT NULL REFERENCES fedis.post_decisions,
    post jsonb NOT NULL,
    revisions jsonb NOT NULL,
    recipients jsonb NOT NULL,
    media jsonb NOT NULL,
    attachments jsonb NOT NULL,
    poll jsonb,
    ballots jsonb NOT NULL,
    -- Who had asked for alerts at the publication, if some still wait for theirs
    alerts jsonb
);
-- Alerts about a like, boost or quote whose job came across a removed post
CREATE TABLE fedis.parked_alerts (
    post_id bigint REFERENCES fedis.removed_posts ON DELETE CASCADE,
    kind text,
    work_id bigint,
    PRIMARY KEY (post_id,kind,work_id)
);
REVOKE ALL ON fedis.post_decisions,fedis.removed_posts,fedis.parked_alerts FROM PUBLIC,fedis_runtime,fedis_operator;

ALTER TABLE fedis.appeals ADD post_id bigint;
ALTER TABLE fedis.audit_events DROP CONSTRAINT audit_events_action_check,
    ADD CONSTRAINT audit_events_action_check CHECK (action IN ('set_staff','remove_staff','read_audit',
        'list_reports','read_report','read_evidence','assign_to_self','unassign','resolve','reopen',
        'update_report','account_action','post_action','reverse_action','read_appeal','approve','reject',
        'manage_domain','manage_instance','manage_rule'));
-- A cover changes what readers see without a new version.
ALTER TABLE fedis.live_changes DROP CONSTRAINT live_changes_post_id_version_key;
CREATE INDEX live_changes_post ON fedis.live_changes(post_id,version);

CREATE OR REPLACE FUNCTION fedis.media_sensitive(subject bigint, item bigint, rev bigint) RETURNS boolean
LANGUAGE sql STABLE
RETURN (fedis.restricted(subject,'sensitive') OR EXISTS (SELECT FROM fedis.post_decisions d
        WHERE d.post_id=item AND d.action='mark_as_sensitive' AND d.reversed_at IS NULL AND rev>=d.version))
    AND fedis.attachment_view(item,rev)<>'[]'::jsonb;

-- A Delete went out for this post. Nothing announces it to other servers again.
CREATE FUNCTION fedis.withdrawn(item bigint) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT EXISTS (SELECT FROM fedis.outbound_deletes d
        JOIN fedis.post_events e ON e.id=d.event WHERE e.post_id=item);
END;

-- A job found nobody to alert. If a removed post is the reason, it waits there.
-- Returns true if the post came back in the meantime.
CREATE FUNCTION fedis.park_alert(job fedis.jobs) RETURNS boolean
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    INSERT INTO fedis.parked_alerts
    SELECT r.post_id,job.kind,job.work_id FROM fedis.removed_posts r WHERE r.post_id IN (
        SELECT post_id FROM fedis.interactions WHERE job.kind='favourite' AND id=job.work_id
        UNION ALL SELECT unnest(ARRAY[post_id,target_id]) FROM fedis.post_quotes
            WHERE job.kind='quote' AND post_id=job.work_id
        UNION ALL SELECT boost_of_id FROM fedis.posts WHERE job.kind='remote_alert' AND id=job.work_id
        UNION ALL SELECT b.boost_of_id FROM fedis.post_events e JOIN fedis.posts b ON b.id=e.post_id
            WHERE job.kind='notifications' AND e.id=job.work_id)
    ORDER BY r.post_id FOR SHARE OF r ON CONFLICT DO NOTHING;
    RETURN EXISTS (SELECT FROM fedis.alert_source(job));
END
$$;

-- Take a post away. The caller holds the row and its author's account.
CREATE FUNCTION fedis.remove_post(item bigint, decision_id bigint) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    old fedis.posts;
    kept boolean;
    event_id bigint;
BEGIN
    SELECT * INTO STRICT old FROM fedis.posts WHERE id=item;
    kept := EXISTS (SELECT FROM fedis.accounts WHERE id=old.author_id AND kind='local');
    IF kept THEN
        INSERT INTO fedis.removed_posts(post_id,decision,post,revisions,recipients,media,attachments,poll,ballots,alerts)
        SELECT item,decision_id,to_jsonb(old),
            coalesce((SELECT jsonb_agg(to_jsonb(r)) FROM fedis.post_revisions r WHERE r.post_id=item),'[]'),
            coalesce((SELECT jsonb_agg(to_jsonb(r)) FROM fedis.post_recipients r WHERE r.post_id=item),'[]'),
            coalesce((SELECT jsonb_agg(jsonb_build_object('id',m.id,'state',m.state))
                FROM fedis.media m WHERE m.post_id=item),'[]'),
            coalesce((SELECT jsonb_agg(to_jsonb(a)) FROM fedis.post_media a WHERE a.post_id=item),'[]'),
            (SELECT to_jsonb(q) FROM fedis.polls q WHERE q.post_id=item),
            coalesce((SELECT jsonb_agg(to_jsonb(b)) FROM fedis.ballots b
                JOIN fedis.polls q ON q.id=b.poll_id WHERE q.post_id=item),'[]'),
            (SELECT to_jsonb(g) FROM fedis.notification_progress g JOIN fedis.jobs j ON j.id=g.job_id
                JOIN fedis.post_events e ON e.id=j.work_id
                WHERE j.kind='notifications' AND e.post_id=item ORDER BY g.last_follower DESC LIMIT 1);
    ELSE
        -- The same record as after a deletion by its author keeps it away.
        INSERT INTO fedis.deleted_notes VALUES(old.author_id,old.object_uri) ON CONFLICT DO NOTHING;
        DELETE FROM fedis.incoming_recipients WHERE note=old.object_uri;
        UPDATE fedis.incoming_notes SET addressees=NULL,named=NULL WHERE uri=old.object_uri;
    END IF;
    UPDATE fedis.posts SET deleted_at=clock_timestamp(),version=version+1,
        url=NULL,published_at=NULL,received_at=NULL,edited_at=NULL,
        source_text=NULL,content_html=NULL,spoiler_text=NULL,sensitive=NULL,
        language=NULL,audience=NULL WHERE id=item;
    DELETE FROM fedis.post_revisions WHERE post_id=item;
    DELETE FROM fedis.post_recipients WHERE post_id=item;
    PERFORM fedis.cancel_post_jobs(item);
    -- For a local post this queues the federated Delete.
    event_id := fedis.record_post_event(item);
    -- Home entries and alerts of a kept post are hidden, not gone.
    IF NOT kept THEN
        PERFORM fedis.enqueue('home',event_id);
        PERFORM fedis.enqueue('notifications',event_id);
    END IF;
END
$$;

-- Put a kept post back as a new version of the same row. Nothing goes out.
CREATE FUNCTION fedis.restore_post(decision_id bigint) RETURNS boolean
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    kept fedis.removed_posts;
    old fedis.posts;
    latest bigint;
    event_id bigint;
    parked jsonb;
BEGIN
    PERFORM FROM fedis.removed_posts WHERE decision=decision_id FOR UPDATE;
    IF NOT FOUND THEN RETURN false; END IF;
    SELECT jsonb_agg(to_jsonb(p)) INTO parked FROM fedis.parked_alerts p
        JOIN fedis.removed_posts r USING(post_id) WHERE r.decision=decision_id;
    DELETE FROM fedis.removed_posts WHERE decision=decision_id RETURNING * INTO STRICT kept;
    old := jsonb_populate_record(NULL::fedis.posts,kept.post);
    UPDATE fedis.posts SET deleted_at=NULL,version=version+1,
        url=old.url,published_at=old.published_at,received_at=old.received_at,edited_at=old.edited_at,
        source_text=old.source_text,content_html=old.content_html,spoiler_text=old.spoiler_text,
        sensitive=old.sensitive,language=old.language,audience=old.audience,reply_to_uri=old.reply_to_uri
        WHERE id=kept.post_id RETURNING version INTO STRICT latest;
    INSERT INTO fedis.post_revisions
        SELECT * FROM jsonb_populate_recordset(NULL::fedis.post_revisions,kept.revisions);
    INSERT INTO fedis.post_recipients OVERRIDING SYSTEM VALUE
        SELECT * FROM jsonb_populate_recordset(NULL::fedis.post_recipients,kept.recipients);
    UPDATE fedis.media m SET state=f.state
        FROM jsonb_to_recordset(kept.media) f(id bigint,state text) WHERE m.id=f.id;
    INSERT INTO fedis.post_media
        SELECT post_id,CASE WHEN revision=old.version THEN latest ELSE revision END,
            "position",media_id,file_version,description,x,y
        FROM jsonb_populate_recordset(NULL::fedis.post_media,kept.attachments);
    IF kept.poll IS NOT NULL THEN
        INSERT INTO fedis.polls OVERRIDING SYSTEM VALUE
            SELECT * FROM jsonb_populate_record(NULL::fedis.polls,kept.poll);
        INSERT INTO fedis.ballots SELECT * FROM jsonb_populate_recordset(NULL::fedis.ballots,kept.ballots);
    END IF;
    event_id := fedis.record_post_event(kept.post_id);
    -- Finish what the removal has interrupted. Both skip what already exists.
    PERFORM fedis.enqueue('home',event_id);
    PERFORM fedis.enqueue('notifications',event_id);
    INSERT INTO fedis.notification_progress(job_id,publication,last_follower)
        SELECT j.id,g.publication,g.last_follower
        FROM jsonb_populate_record(NULL::fedis.notification_progress,kept.alerts) g
        JOIN fedis.jobs j ON j.kind='notifications' AND j.work_id=event_id
        WHERE kept.alerts IS NOT NULL;
    PERFORM fedis.enqueue(p.kind,p.work_id)
        FROM jsonb_populate_recordset(NULL::fedis.parked_alerts,parked) p;
    RETURN true;
END
$$;

CREATE FUNCTION fedis.lift_post_decision(decision_id bigint, actor bigint) RETURNS boolean
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    lifted fedis.post_decisions;
BEGIN
    UPDATE fedis.post_decisions SET reversed_by=actor,reversed_at=clock_timestamp()
        WHERE id=decision_id AND reversed_at IS NULL
          AND (action<>'delete' OR EXISTS (SELECT FROM fedis.removed_posts WHERE decision=decision_id))
        RETURNING * INTO lifted;
    IF NOT FOUND THEN RETURN false; END IF;
    IF lifted.action='delete' THEN
        IF NOT fedis.restore_post(decision_id) THEN RAISE serialization_failure; END IF;
    ELSE
        INSERT INTO fedis.live_changes(post_id,version,event)
            SELECT id,version,'edit' FROM fedis.posts WHERE id=lifted.post_id AND deleted_at IS NULL;
    END IF;
    RETURN true;
END
$$;

CREATE FUNCTION fedis.post_action(
    bearer bytea, item bigint, command text, report bigint, explanation text, reversal bigint
) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout='1s' AS $$
DECLARE
    subject bigint;
    note_uri text;
    actor bigint;
    decision bigint;
    kind_name text := command;
    current_version bigint;
BEGIN
    IF bearer IS NULL OR command IS NULL OR (command='reverse') IS DISTINCT FROM (reversal IS NOT NULL)
        OR command NOT IN ('delete','mark_as_sensitive','reverse') THEN RETURN NULL; END IF;
    SELECT author_id,object_uri INTO subject,note_uri FROM fedis.posts WHERE id=item AND boost_of_id IS NULL;
    IF NOT FOUND THEN RETURN NULL; END IF;
    -- Profiles in ID order, the address of the Note, the case, then the post.
    PERFORM fedis.lock_profiles(bearer,ARRAY[subject]);
    actor := fedis.authorize_staff(bearer,NULL,'moderate_post',subject::text);
    IF actor IS NULL THEN RETURN NULL; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(note_uri,47));
    IF reversal IS NOT NULL THEN
        SELECT d.action,d.report_id INTO kind_name,report FROM fedis.post_decisions d
            WHERE d.id=reversal AND d.post_id=item;
        IF NOT FOUND THEN RETURN NULL; END IF;
        PERFORM FROM fedis.posts WHERE id=item FOR UPDATE;
        IF NOT fedis.lift_post_decision(reversal,actor) THEN RETURN NULL; END IF;
        decision := reversal;
    ELSE
        IF report IS NOT NULL THEN
            PERFORM FROM fedis.reports r WHERE r.id=report AND r.target=subject FOR SHARE;
            IF NOT FOUND THEN RETURN NULL; END IF;
        END IF;
        SELECT version INTO current_version FROM fedis.posts WHERE id=item AND deleted_at IS NULL FOR UPDATE;
        IF NOT FOUND THEN RETURN NULL; END IF;
        INSERT INTO fedis.post_decisions(post_id,actor_id,report_id,action,version,reason)
            VALUES(item,actor,report,command,current_version,explanation) RETURNING id INTO decision;
        IF command='delete' THEN
            PERFORM fedis.remove_post(item,decision);
        ELSE
            INSERT INTO fedis.live_changes(post_id,version,event) VALUES(item,current_version,'edit');
        END IF;
    END IF;
    INSERT INTO fedis.audit_events(actor_user_id,target_user_id,case_id,action,reason_code,old_state,new_state)
        VALUES(actor,actor,report,CASE WHEN reversal IS NULL THEN 'post_action' ELSE 'reverse_action' END,
            'moderation',CASE WHEN reversal IS NOT NULL THEN jsonb_build_object('target',subject,'post',item,
                'decision',decision,'type',kind_name,'active',true) END,
            jsonb_build_object('target',subject,'post',item,'decision',decision,'type',kind_name,
                'active',reversal IS NULL));
    RETURN decision;
END
$$;

-- The time for an appeal is over and none is pending. Files follow with
-- the next cleanup, home entries and alerts as after any deletion.
CREATE FUNCTION fedis.expire_removed_posts() RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout='1s' AS $$
DECLARE
    event_id bigint;
BEGIN
    FOR event_id IN
        WITH due AS MATERIALIZED (
            SELECT r.post_id FROM fedis.removed_posts r JOIN fedis.appeals a USING(decision)
            WHERE a.deadline<=clock_timestamp() AND (a.submitted_at IS NULL OR a.reviewed_at IS NOT NULL)
            ORDER BY r.post_id LIMIT 32 FOR UPDATE OF a,r SKIP LOCKED
        ), gone AS (
            DELETE FROM fedis.removed_posts r USING due WHERE r.post_id=due.post_id RETURNING r.post_id
        )
        SELECT e.id FROM gone JOIN fedis.posts p ON p.id=gone.post_id
        JOIN fedis.post_events e ON e.post_id=p.id AND e.version=p.version
    LOOP
        PERFORM fedis.enqueue('home',event_id);
        PERFORM fedis.enqueue('notifications',event_id);
    END LOOP;
END
$$;
REVOKE ALL ON FUNCTION fedis.withdrawn(bigint),fedis.park_alert(fedis.jobs),fedis.remove_post(bigint,bigint),fedis.restore_post(bigint),
    fedis.lift_post_decision(bigint,bigint),fedis.post_action(bytea,bigint,text,bigint,text,bigint),
    fedis.expire_removed_posts() FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.post_action(bytea,bigint,text,bigint,text,bigint),
    fedis.expire_removed_posts() TO fedis_runtime;

-- Notices and appeals cover decisions about posts too.
CREATE OR REPLACE FUNCTION fedis.deliver_decision() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    item bigint := (NEW.new_state->>'decision')::bigint;
    subject bigint := (NEW.new_state->>'target')::bigint;
    kind_name text := NEW.new_state->>'type';
BEGIN
    IF NOT EXISTS (SELECT FROM fedis.accounts WHERE id=subject AND kind='local')
        THEN RETURN NULL; END IF;
    INSERT INTO fedis.appeals(decision,account_id,report_id,action,frozen_user,
        previous_state,deadline,retain_until,post_id)
    VALUES(item,subject,NEW.case_id,kind_name,
        CASE WHEN kind_name='disable' THEN NEW.target_user_id END,NEW.old_state->>'state',
        NEW.occurred_at+interval '480 hours',NEW.occurred_at+interval '720 hours',
        (NEW.new_state->>'post')::bigint);
    IF kind_name='disable' THEN
        INSERT INTO fedis.decision_inbox VALUES(NEW.target_user_id,item,NULL);
    ELSE
        INSERT INTO fedis.decision_inbox SELECT user_id,item,id FROM fedis.account_memberships
            WHERE account_id=subject AND role='owner';
    END IF;
    RETURN NULL;
END
$$;
DROP TRIGGER deliver_decision ON fedis.audit_events;
GRANT TRIGGER ON fedis.audit_events TO fedis_migrator;
CREATE TRIGGER deliver_decision AFTER INSERT ON fedis.audit_events
    FOR EACH ROW WHEN (NEW.action IN ('account_action','post_action')) EXECUTE FUNCTION fedis.deliver_decision();
REVOKE TRIGGER ON fedis.audit_events FROM fedis_migrator;

DO $edit$
DECLARE
    change record;
    definition text;
BEGIN
    FOR change IN SELECT * FROM (VALUES
        -- Keep the files of a post that can come back.
        ('fedis.retire_media()','AND NOT EXISTS (SELECT FROM fedis.report_media h',
         'AND NOT EXISTS (SELECT FROM fedis.removed_posts r WHERE r.post_id=m.post_id)
            AND NOT EXISTS (SELECT FROM fedis.report_media h'),
        -- A job from before the removal must leave its alerts alone.
        ('fedis.notification_batch(bigint,bigint)','    IF p.deleted_at IS NOT NULL THEN
        DELETE FROM fedis.notifications','    IF EXISTS (SELECT FROM fedis.removed_posts WHERE post_id=p.id) THEN RETURN false; END IF;
    IF p.deleted_at IS NOT NULL THEN
        DELETE FROM fedis.notifications'),
        ('fedis.notification_batch(bigint,bigint)','FROM fedis.alert_source(j);
        IF NOT FOUND THEN RETURN false; END IF;','FROM fedis.alert_source(j);
        IF NOT FOUND THEN RETURN fedis.park_alert(j); END IF;'),
        ('fedis.notification_batch(bigint,bigint)','FROM fedis.alert_source(j) s;
        RETURN false;','FROM fedis.alert_source(j) s;
        IF NOT FOUND THEN RETURN fedis.park_alert(j); END IF;
        RETURN false;'),
        -- Once a Delete went out, the post stays on this server. Later versions
        -- keep only what the home writer needs to know about the publication.
        ('fedis.capture_create()','    IF NEW.version > 1 THEN
','    IF NEW.version > 1 AND fedis.withdrawn(NEW.post_id) THEN
        INSERT INTO fedis.outbound_creates(event,uri,audience,explicit_ids,publication,last_follower,complete)
        SELECT NEW.id,p.object_uri || ''/updates/'' || NEW.version,p.audience,''{}'',c.publication,c.last_follower,true
        FROM fedis.posts p JOIN fedis.post_events e ON e.post_id=p.id
        JOIN fedis.outbound_creates c ON c.event=e.id
        WHERE p.id=NEW.post_id AND p.deleted_at IS NULL ORDER BY e.version DESC LIMIT 1;
        RETURN NEW;
    END IF;
    IF NEW.version > 1 THEN
'),
        -- A boost of such a post stays here too, also one from before.
        ('fedis.capture_reblog()','    SELECT * INTO STRICT original FROM','    IF fedis.withdrawn(wrapper.boost_of_id) THEN RETURN NULL; END IF;
    SELECT * INTO STRICT original FROM'),
        ('fedis.create_target(bigint,bigint,bigint)','AND original.deleted_at IS NULL',
         'AND original.deleted_at IS NULL AND NOT fedis.withdrawn(original.id)'),
        -- A quote request carries the text of the quoting post.
        ('fedis.nonvote_target(bigint,bigint,bigint)','ON c.id=q.post_id AND c.deleted_at IS NULL',
         'ON c.id=q.post_id AND c.deleted_at IS NULL AND NOT fedis.withdrawn(c.id)'),
        ('fedis.expand_content(bigint,bigint)','WHERE e.id=activity.event AND p.deleted_at IS NULL',
         'WHERE e.id=activity.event AND activity.payload IS NOT NULL AND p.deleted_at IS NULL'),
        -- A Delete already on its way still arrives after a restore.
        ('fedis.expand_public_delete(fedis.outbound_deletes)','WHERE e.id=retired.event AND p.deleted_at IS NOT NULL AND',
         'WHERE e.id=retired.event AND'),
        ('fedis.post_target(bigint,bigint,bigint)','ON p.id=e.post_id AND p.deleted_at IS NOT NULL','ON p.id=e.post_id'),
        ('fedis.appeal_inbox(bytea,bigint)','''submitted_at'',a.submitted_at,''approved'',a.approved)',
         '''submitted_at'',a.submitted_at,''approved'',a.approved) || CASE WHEN a.post_id IS NULL THEN ''{}'' ELSE
            jsonb_build_object(''status_id'',a.post_id::text,''copies_deleted'',a.action=''delete'') END'),
        ('fedis.review_appeal(bytea,bigint,text)','            ELSE
                UPDATE fedis.account_decisions','            ELSIF appeal.post_id IS NOT NULL THEN
                PERFORM FROM fedis.posts WHERE id=appeal.post_id FOR UPDATE;
                PERFORM fedis.lift_post_decision(item,actor);
            ELSE
                UPDATE fedis.account_decisions'),
        ('fedis.review_appeal(bytea,bigint,text)','''message'',appeal.message);',
         '''message'',appeal.message) || CASE WHEN appeal.post_id IS NULL THEN ''{}'' ELSE
            jsonb_build_object(''status_id'',appeal.post_id::text) END;')
    ) edits(target,anchor,replacement) LOOP
        definition := pg_get_functiondef(change.target::regprocedure);
        IF length(definition)-length(replace(definition,change.anchor,''))<>length(change.anchor) THEN
            RAISE EXCEPTION 'unexpected %',change.target;
        END IF;
        EXECUTE replace(definition,change.anchor,change.replacement);
    END LOOP;
END
$edit$;
