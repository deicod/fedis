-- Source IDs survive retries. A new edge or favourite gets a fresh identity.
ALTER TABLE fedis.local_follows
    ADD COLUMN notification_event bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
    ADD COLUMN notify boolean NOT NULL DEFAULT false,
    ADD COLUMN notify_since xid8;
CREATE INDEX notifying_followers ON fedis.local_follows(followed,follower) WHERE notify AND active;

CREATE TABLE fedis.notifications (
    id bigint GENERATED ALWAYS AS IDENTITY (CACHE 1) PRIMARY KEY,
    recipient_id bigint NOT NULL REFERENCES fedis.accounts,
    kind text NOT NULL,
    source_event_id bigint NOT NULL,
    sender_id bigint NOT NULL REFERENCES fedis.accounts,
    post_id bigint REFERENCES fedis.posts,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    filtered boolean NOT NULL DEFAULT false,
    UNIQUE (recipient_id,kind,source_event_id)
);
CREATE INDEX inbox_page ON fedis.notifications(recipient_id,id);
CREATE INDEX inbox_target ON fedis.notifications(post_id,id);
CREATE INDEX inbox_source ON fedis.notifications(kind,source_event_id);
CREATE TABLE fedis.notification_progress (
    job_id bigint PRIMARY KEY REFERENCES fedis.jobs ON DELETE CASCADE,
    after_id bigint NOT NULL DEFAULT 0,
    publication pg_snapshot NOT NULL DEFAULT pg_current_snapshot(),
    last_follower bigint NOT NULL DEFAULT 0
);
REVOKE ALL ON fedis.notifications, fedis.notification_progress FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.note_opt_in() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF NEW.notify AND (TG_OP='INSERT' OR NOT OLD.notify) THEN
        NEW.notify_since := pg_current_xact_id();
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER note_opt_in BEFORE INSERT OR UPDATE OF notify ON fedis.local_follows
FOR EACH ROW EXECUTE FUNCTION fedis.note_opt_in();

CREATE FUNCTION fedis.follow_alert() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_OP='UPDATE' AND NEW.active=OLD.active THEN RETURN NULL; END IF;
    IF TG_OP<>'INSERT' THEN
        DELETE FROM fedis.notifications WHERE kind IN ('follow','follow_request')
            AND source_event_id=OLD.notification_event;
    END IF;
    IF TG_OP<>'DELETE' AND EXISTS (SELECT FROM fedis.accounts WHERE id=NEW.followed AND kind='local') THEN
        PERFORM fedis.enqueue(CASE WHEN NEW.active THEN 'follow' ELSE 'follow_request' END,
                              NEW.notification_event);
    END IF;
    RETURN NULL;
END
$$;
CREATE TRIGGER follow_alert AFTER INSERT OR UPDATE OF active OR DELETE ON fedis.local_follows
FOR EACH ROW EXECUTE FUNCTION fedis.follow_alert();

CREATE FUNCTION fedis.favourite_alert() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_OP='DELETE' THEN
        DELETE FROM fedis.notifications WHERE kind='favourite' AND source_event_id=OLD.id;
    ELSIF NEW.kind='favourite' THEN
        PERFORM fedis.enqueue('favourite',NEW.id);
    END IF;
    RETURN NULL;
END
$$;
CREATE TRIGGER favourite_alert AFTER INSERT OR DELETE ON fedis.interactions
FOR EACH ROW EXECUTE FUNCTION fedis.favourite_alert();

-- Imported posts (including Announce) need not have a local publication event.
CREATE FUNCTION fedis.remote_alert() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF EXISTS (SELECT FROM fedis.accounts WHERE id=NEW.author_id AND kind='remote') THEN
        PERFORM fedis.enqueue('remote_alert',NEW.id);
    END IF;
    RETURN NULL;
END
$$;
CREATE TRIGGER remote_alert AFTER INSERT OR UPDATE OF deleted_at ON fedis.posts
FOR EACH ROW EXECUTE FUNCTION fedis.remote_alert();

-- A second personal delivery can add a recipient after the first job drained.
ALTER TABLE fedis.post_recipients ADD COLUMN mention_event bigint GENERATED ALWAYS AS IDENTITY UNIQUE;
CREATE FUNCTION fedis.remote_mention() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF EXISTS (SELECT FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
               WHERE p.id=NEW.post_id AND a.kind='remote') THEN
        PERFORM fedis.enqueue('mention',NEW.mention_event);
    END IF;
    RETURN NULL;
END
$$;
CREATE TRIGGER remote_mention AFTER INSERT ON fedis.post_recipients
FOR EACH ROW WHEN (NEW.mentioned) EXECUTE FUNCTION fedis.remote_mention();

CREATE FUNCTION fedis.quote_alert() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF NEW.state='accepted' THEN
        PERFORM fedis.enqueue('quote',NEW.post_id);
    ELSE
        DELETE FROM fedis.notifications WHERE kind='quote' AND source_event_id=NEW.post_id;
    END IF;
    RETURN NULL;
END
$$;
CREATE TRIGGER quote_alert AFTER INSERT OR UPDATE OF state ON fedis.post_quotes
FOR EACH ROW EXECUTE FUNCTION fedis.quote_alert();

-- Bound expansion to follows and opt-ins committed at publication.
CREATE FUNCTION fedis.alert_snapshot() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    INSERT INTO fedis.notification_progress(job_id,last_follower)
    SELECT NEW.id,coalesce((SELECT max(follower) FROM fedis.local_follows
        WHERE followed=p.author_id AND active AND notify),0)
    FROM fedis.posts p WHERE p.id=CASE WHEN NEW.kind='remote_alert' THEN NEW.work_id
        ELSE (SELECT post_id FROM fedis.post_events WHERE id=NEW.work_id AND version=1) END
        AND p.deleted_at IS NULL AND p.boost_of_id IS NULL;
    RETURN NULL;
END
$$;
CREATE TRIGGER alert_snapshot AFTER INSERT ON fedis.jobs
FOR EACH ROW WHEN (NEW.kind IN ('notifications','remote_alert')) EXECUTE FUNCTION fedis.alert_snapshot();

-- Acquire recipient locks in ascending order before assigning inbox IDs.
CREATE FUNCTION fedis.add_alert(dst bigint, src bigint, action text, event bigint, target bigint)
RETURNS void LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    PERFORM FROM fedis.accounts a JOIN fedis.accounts s ON s.id=src
        WHERE a.id=dst AND a.kind='local' AND a.id<>src AND NOT a.suspended AND NOT s.suspended
          AND NOT EXISTS (SELECT FROM fedis.local_blocks
              WHERE (blocker,blocked) IN ((dst,src),(src,dst)))
        FOR NO KEY UPDATE OF a;
    IF FOUND THEN
        -- A personal delivery may arrive after follower expansion. Preserve
        -- the existing inbox position, and never downgrade on a stale retry.
        IF action='mention' THEN
            UPDATE fedis.notifications SET kind='mention'
            WHERE recipient_id=dst AND kind='status' AND source_event_id=event;
            IF FOUND THEN RETURN; END IF;
        ELSIF action='status' AND EXISTS (SELECT FROM fedis.notifications
            WHERE recipient_id=dst AND kind='mention' AND source_event_id=event) THEN
            RETURN;
        END IF;
        INSERT INTO fedis.notifications(recipient_id,sender_id,kind,source_event_id,post_id)
        VALUES(dst,src,action,event,target) ON CONFLICT DO NOTHING;
    END IF;
END
$$;

CREATE FUNCTION fedis.notification_batch(task bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    j fedis.jobs;
    p fedis.posts;
    progress fedis.notification_progress;
    dst bigint;
    src bigint;
    target bigint;
    candidate record;
    processed integer := 0;
BEGIN
    IF NOT fedis.lock_job(task,token) THEN RAISE insufficient_privilege; END IF;
    SELECT * INTO STRICT j FROM fedis.jobs WHERE id=task;
    -- Serialize with undo. A delayed attempt must still find its exact source.
    IF j.kind IN ('follow','follow_request') THEN
        SELECT followed,follower INTO dst,src FROM fedis.local_follows
        WHERE notification_event=j.work_id AND active=(j.kind='follow') FOR SHARE;
        IF FOUND THEN PERFORM fedis.add_alert(dst,src,j.kind,j.work_id,NULL); END IF;
        RETURN false;
    ELSIF j.kind='favourite' THEN
        SELECT t.author_id,i.account_id,t.id INTO dst,src,target
        FROM fedis.interactions i JOIN fedis.posts t ON t.id=i.post_id
        WHERE i.id=j.work_id AND i.kind='favourite' AND t.deleted_at IS NULL FOR SHARE;
        IF FOUND THEN PERFORM fedis.add_alert(dst,src,j.kind,j.work_id,target); END IF;
        RETURN false;
    ELSIF j.kind='mention' THEN
        SELECT r.account_id,t.author_id,t.id INTO dst,src,target
        FROM fedis.post_recipients r JOIN fedis.posts t ON t.id=r.post_id
        WHERE r.mention_event=j.work_id AND r.mentioned AND t.deleted_at IS NULL FOR SHARE;
        IF FOUND THEN PERFORM fedis.add_alert(dst,src,j.kind,target,target); END IF;
        RETURN false;
    ELSIF j.kind='quote' THEN
        SELECT original.author_id,c.author_id,original.id INTO dst,src,target
        FROM fedis.post_quotes q JOIN fedis.posts c ON c.id=q.post_id
        JOIN fedis.posts original ON original.id=q.target_id
        WHERE q.post_id=j.work_id AND q.state='accepted'
          AND original.deleted_at IS NULL AND c.deleted_at IS NULL
          AND (c.audience IN ('public','unlisted') OR EXISTS (
              SELECT FROM fedis.post_recipients WHERE post_id=c.id AND account_id=original.author_id)
              OR (c.audience='followers' AND EXISTS (SELECT FROM fedis.local_follows
                  WHERE follower=original.author_id AND followed=c.author_id AND active)))
        FOR SHARE OF q,c,original;
        IF FOUND THEN PERFORM fedis.add_alert(dst,src,j.kind,j.work_id,target); END IF;
        RETURN false;
    ELSIF j.kind='notifications' THEN
        SELECT post_id INTO target FROM fedis.post_events WHERE id=j.work_id;
    ELSIF j.kind='remote_alert' THEN
        target := j.work_id;
    ELSE
        RAISE insufficient_privilege;
    END IF;
    -- Deletion locks the post before cancelling its jobs. Never wait for
    -- that lock while holding the job. Retry if the writer rolls back.
    SELECT * INTO p FROM fedis.posts WHERE id=target FOR SHARE SKIP LOCKED;
    IF NOT FOUND THEN RETURN EXISTS (SELECT FROM fedis.posts WHERE id=target); END IF;
    IF p.deleted_at IS NOT NULL THEN
        DELETE FROM fedis.notifications WHERE kind IN ('reblog','quote') AND source_event_id=p.id;
        DELETE FROM fedis.notifications WHERE id IN (
            SELECT id FROM fedis.notifications WHERE post_id=p.id ORDER BY id LIMIT 64);
        GET DIAGNOSTICS processed = ROW_COUNT;
        RETURN processed=64;
    END IF;
    IF p.boost_of_id IS NOT NULL THEN
        SELECT author_id INTO dst FROM fedis.posts WHERE id=p.boost_of_id
            AND deleted_at IS NULL AND audience IN ('public','unlisted') FOR SHARE;
        IF FOUND THEN PERFORM fedis.add_alert(dst,p.author_id,'reblog',p.id,p.boost_of_id); END IF;
        RETURN false;
    END IF;
    IF j.kind='notifications' AND NOT EXISTS (
        SELECT FROM fedis.post_events WHERE id=j.work_id AND version=1) THEN RETURN false; END IF;

    SELECT * INTO progress FROM fedis.notification_progress WHERE job_id=task;
    -- Pre-upgrade jobs have no opt-in snapshot. Still process explicit mentions.
    IF NOT FOUND THEN
        INSERT INTO fedis.notification_progress(job_id) VALUES(task) RETURNING * INTO progress;
    END IF;
    FOR candidate IN
        SELECT * FROM (
            (SELECT account_id AS reader,true AS mentioned,true AS eligible
             FROM fedis.post_recipients WHERE post_id=p.id AND mentioned
               AND account_id>progress.after_id ORDER BY account_id LIMIT 64)
            UNION ALL
            (SELECT follower,false,pg_visible_in_snapshot(activation,progress.publication)
                AND pg_visible_in_snapshot(notify_since,progress.publication)
             FROM fedis.local_follows WHERE followed=p.author_id AND active AND notify
               AND p.audience IN ('public','unlisted','followers') AND p.reply_to_uri IS NULL
               AND follower>progress.after_id AND follower<=progress.last_follower
             ORDER BY follower LIMIT 64)
        ) page ORDER BY reader,mentioned DESC LIMIT 64
    LOOP
        IF candidate.eligible AND candidate.reader>progress.after_id THEN
            PERFORM fedis.add_alert(candidate.reader,p.author_id,
                CASE WHEN candidate.mentioned THEN 'mention' ELSE 'status' END,p.id,p.id);
        END IF;
        progress.after_id := candidate.reader;
        processed := processed+1;
    END LOOP;
    IF processed<64 THEN RETURN false; END IF;
    UPDATE fedis.notification_progress SET after_id=progress.after_id WHERE job_id=task;
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION fedis.note_opt_in(), fedis.follow_alert(), fedis.favourite_alert(),
    fedis.remote_mention(), fedis.quote_alert(), fedis.remote_alert(), fedis.alert_snapshot(), fedis.add_alert(bigint,bigint,text,bigint,bigint),
    fedis.notification_batch(bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.notification_batch(bigint,bigint) TO fedis_runtime;
