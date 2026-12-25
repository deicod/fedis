-- Two rules keep requests from waiting for a worker that waits for them:
-- 1. A worker that fills home, writes alerts or ends a poll holds its own job
--    and then waits for nothing but profiles, which it takes in ID order. The
--    rest it takes if it is free. Otherwise it gives its job back for another try.
-- 2. Requests and incoming activities take the profiles such a worker can hold
--    in ID order before posts, follows, likes and quotes, and never wait for
--    the job of a running worker.

-- Take posts for as long as this transaction runs, unless somebody is changing
-- one of them. Whoever wants to change them later waits.
CREATE FUNCTION fedis.hold_posts(ids bigint[]) RETURNS boolean
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    held bigint;
BEGIN
    PERFORM FROM fedis.posts WHERE id=ANY(ids) ORDER BY id FOR SHARE SKIP LOCKED;
    GET DIAGNOSTICS held = ROW_COUNT;
    RETURN held=(SELECT count(*) FROM fedis.posts WHERE id=ANY(ids));
END
$$;

-- A job that runs right now finds the post held or changed and does nothing.
CREATE FUNCTION fedis.cancel_post_jobs(target bigint) RETURNS void
LANGUAGE sql SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH idle AS MATERIALIZED (
        SELECT j.id FROM fedis.post_events e JOIN fedis.jobs j ON j.work_id=e.id
        WHERE e.post_id=target AND j.kind IN ('home','notifications') FOR UPDATE OF j SKIP LOCKED
    )
    DELETE FROM fedis.jobs j USING idle WHERE j.id=idle.id;
END;

-- The one alert that a job is about, if there is still a reason for it.
CREATE FUNCTION fedis.alert_source(job fedis.jobs)
RETURNS TABLE(dst bigint, src bigint, action text, event bigint, target bigint, posts bigint[])
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT f.followed,f.follower,job.kind,job.work_id,NULL::bigint,'{}'::bigint[]
    FROM fedis.local_follows f
    WHERE job.kind IN ('follow','follow_request') AND f.notification_event=job.work_id
      AND f.active=(job.kind='follow')
    UNION ALL
    SELECT t.author_id,i.account_id,job.kind,job.work_id,t.id,ARRAY[t.id]
    FROM fedis.interactions i JOIN fedis.posts t ON t.id=i.post_id
    WHERE job.kind='favourite' AND i.id=job.work_id AND i.kind='favourite' AND t.deleted_at IS NULL
    UNION ALL
    SELECT r.account_id,t.author_id,job.kind,t.id,t.id,ARRAY[t.id]
    FROM fedis.post_recipients r JOIN fedis.posts t ON t.id=r.post_id
    WHERE job.kind='mention' AND r.mention_event=job.work_id AND r.mentioned AND t.deleted_at IS NULL
    UNION ALL
    SELECT t.author_id,c.author_id,job.kind,job.work_id,t.id,ARRAY[c.id,t.id]
    FROM fedis.post_quotes q JOIN fedis.posts c ON c.id=q.post_id
    JOIN fedis.posts t ON t.id=q.target_id
    WHERE job.kind='quote' AND q.post_id=job.work_id AND q.state IN ('pending','accepted')
      AND t.deleted_at IS NULL AND c.deleted_at IS NULL
      AND (c.audience IN ('public','unlisted') OR EXISTS (
          SELECT FROM fedis.post_recipients WHERE post_id=c.id AND account_id=t.author_id)
          OR (c.audience='followers' AND EXISTS (SELECT FROM fedis.local_follows
              WHERE follower=t.author_id AND followed=c.author_id AND active)))
    UNION ALL
    SELECT t.author_id,p.author_id,'reblog',p.id,t.id,ARRAY[p.id,t.id]
    FROM fedis.posts p JOIN fedis.posts t ON t.id=p.boost_of_id
    WHERE p.id=CASE job.kind WHEN 'remote_alert' THEN job.work_id
            WHEN 'notifications' THEN (SELECT post_id FROM fedis.post_events WHERE id=job.work_id) END
      AND p.deleted_at IS NULL AND t.deleted_at IS NULL AND t.audience IN ('public','unlisted');
END;

REVOKE ALL ON FUNCTION fedis.hold_posts(bigint[]),fedis.cancel_post_jobs(bigint),
    fedis.alert_source(fedis.jobs) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.notification_batch(task bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    j fedis.jobs;
    p fedis.posts;
    progress fedis.notification_progress;
    item record;
    page bigint[];
    named boolean[];
    invited boolean[];
    processed integer := 0;
BEGIN
    IF NOT fedis.lock_job(task,token) THEN RAISE insufficient_privilege; END IF;
    SELECT * INTO STRICT j FROM fedis.jobs WHERE id=task;
    IF j.kind IN ('notifications','remote_alert') THEN
        SELECT * INTO p FROM fedis.posts WHERE id=CASE j.kind WHEN 'remote_alert' THEN j.work_id
            ELSE (SELECT post_id FROM fedis.post_events WHERE id=j.work_id) END;
        IF NOT FOUND THEN RETURN false; END IF;
    ELSIF j.kind NOT IN ('follow','follow_request','favourite','mention','quote') THEN
        RAISE insufficient_privilege;
    END IF;

    IF p.id IS NULL OR (p.boost_of_id IS NOT NULL AND p.deleted_at IS NULL) THEN
        SELECT * INTO item FROM fedis.alert_source(j);
        IF NOT FOUND THEN RETURN false; END IF;
        PERFORM FROM fedis.accounts WHERE id=item.dst AND kind='local' FOR NO KEY UPDATE;
        -- Serialize with undo. A delayed attempt must still find its exact source.
        CASE j.kind
            WHEN 'favourite' THEN
                PERFORM FROM fedis.interactions WHERE id=j.work_id FOR SHARE SKIP LOCKED;
            WHEN 'mention' THEN
                PERFORM FROM fedis.post_recipients WHERE mention_event=j.work_id FOR SHARE SKIP LOCKED;
            WHEN 'quote' THEN
                PERFORM FROM fedis.post_quotes WHERE post_id=j.work_id FOR SHARE SKIP LOCKED;
            WHEN 'follow','follow_request' THEN
                PERFORM FROM fedis.local_follows WHERE notification_event=j.work_id FOR SHARE SKIP LOCKED;
            ELSE PERFORM true; -- A boost is a post itself.
        END CASE;
        IF NOT FOUND OR NOT fedis.hold_posts(item.posts) THEN RETURN true; END IF;
        PERFORM fedis.add_alert(s.dst,s.src,s.action,s.event,s.target) FROM fedis.alert_source(j) s;
        RETURN false;
    END IF;

    IF p.deleted_at IS NULL THEN
        -- Pre-upgrade jobs have no opt-in snapshot. Still process explicit mentions.
        INSERT INTO fedis.notification_progress(job_id) VALUES(task) ON CONFLICT DO NOTHING;
        SELECT * INTO STRICT progress FROM fedis.notification_progress WHERE job_id=task;
        SELECT array_agg(reader ORDER BY reader,mentioned DESC),
            array_agg(mentioned ORDER BY reader,mentioned DESC),
            array_agg(eligible ORDER BY reader,mentioned DESC) INTO page,named,invited FROM (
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
            ) candidates ORDER BY reader,mentioned DESC LIMIT 64) next;
        PERFORM FROM fedis.accounts WHERE id=ANY(page) AND kind='local' ORDER BY id FOR NO KEY UPDATE;
    END IF;
    -- An edit or a deletion meanwhile can change who gets an alert.
    IF NOT fedis.hold_posts(ARRAY[p.id])
        OR NOT EXISTS (SELECT FROM fedis.posts WHERE id=p.id AND version=p.version) THEN RETURN true; END IF;
    IF p.deleted_at IS NOT NULL THEN
        DELETE FROM fedis.notifications WHERE kind IN ('reblog','quote') AND source_event_id=p.id;
        DELETE FROM fedis.notifications WHERE id IN (
            SELECT id FROM fedis.notifications WHERE post_id=p.id ORDER BY id LIMIT 64);
        GET DIAGNOSTICS processed = ROW_COUNT;
        RETURN processed=64;
    END IF;
    FOR item IN SELECT * FROM unnest(page,named,invited) WITH ORDINALITY
        AS next(reader,mentioned,eligible,place) ORDER BY place
    LOOP
        IF item.eligible AND item.reader>progress.after_id THEN
            PERFORM fedis.add_alert(item.reader,p.author_id,
                CASE WHEN item.mentioned THEN 'mention' ELSE 'status' END,p.id,p.id);
        END IF;
        progress.after_id := item.reader;
        processed := processed+1;
    END LOOP;
    IF processed<64 THEN RETURN false; END IF;
    UPDATE fedis.notification_progress SET after_id=progress.after_id WHERE job_id=task;
    RETURN true;
END
$$;

DO $$
DECLARE
    edit record;
    definition text;
    changed text;
BEGIN
    FOR edit IN SELECT * FROM (VALUES
        -- The foreign key of an entry would wait for the post. A post that is
        -- gone by now has a job of its own that empties home.
        ('write_home(bigint,bigint)',
         E'    INSERT INTO fedis.home_entries SELECT unnest(readers), item.id',
         E'    IF NOT fedis.hold_posts(ARRAY[item.id]) OR NOT EXISTS (SELECT FROM fedis.posts\n'
         || E'        WHERE id=item.id AND deleted_at IS NULL) THEN RETURN true; END IF;\n'
         || E'    INSERT INTO fedis.home_entries SELECT unnest(readers), item.id'),
        ('delete_status(bigint,bytea)',
         E'DELETE FROM fedis.jobs j USING fedis.post_events e\n'
         || E'    WHERE e.post_id=target AND j.work_id=e.id AND j.kind IN (''home'',''notifications'');',
         'PERFORM fedis.cancel_post_jobs(target);'),
        ('delete_note(bigint)',
         E'DELETE FROM fedis.jobs j USING fedis.post_events e\n'
         || E'        WHERE e.post_id=target AND j.work_id=e.id AND j.kind IN (''home'',''notifications'');',
         'PERFORM fedis.cancel_post_jobs(target);'),
        ('change_boost(bytea,bigint,boolean)',
         E'DELETE FROM fedis.jobs j USING fedis.post_events e\n'
         || E'        WHERE e.post_id=wrapper AND j.work_id=e.id AND j.kind IN (''home'',''notifications'');',
         'PERFORM fedis.cancel_post_jobs(wrapper);'),
        -- The search record of a post locks its author as well.
        ('change_boost(bytea,bigint,boolean)',E'\nBEGIN\n',
         E'\nBEGIN\n    PERFORM fedis.lock_profiles(digest,ARRAY(SELECT o.author_id FROM fedis.posts p\n'
         || E'        JOIN fedis.posts o ON o.id=coalesce(p.boost_of_id,p.id) WHERE p.id=target));\n'),
        ('change_interaction(bytea,bigint,text,boolean)',E'\nBEGIN\n',
         E'\nBEGIN\n    PERFORM fedis.lock_profiles(digest,\n'
         || E'        ARRAY(SELECT author_id FROM fedis.posts WHERE id=target));\n'),
        ('vote(bytea,bigint,integer[])',E'\nBEGIN\n',
         E'\nBEGIN\n    PERFORM fedis.lock_profiles(digest,ARRAY(SELECT p.author_id FROM fedis.polls q\n'
         || E'        JOIN fedis.posts p ON p.id=q.post_id WHERE q.id=poll));\n'),
        ('record_vote(bigint)','    SELECT p.id,i.actor_uri INTO target,owner_uri',
         E'    PERFORM FROM fedis.accounts WHERE id=(SELECT author_id FROM fedis.posts\n'
         || E'        WHERE object_uri=note->>''inReplyTo'') FOR SHARE;\n'
         || '    SELECT p.id,i.actor_uri INTO target,owner_uri'),
        -- Ask again if somebody changes or deletes the post of a poll that ends.
        ('close_poll(bigint,bigint)',
         E'FOR UPDATE OF p,q;\n    IF NOT FOUND THEN RETURN false; END IF;',
         E'FOR UPDATE OF p,q SKIP LOCKED;\n    IF NOT FOUND THEN\n'
         || E'        RETURN EXISTS (SELECT FROM fedis.jobs j JOIN fedis.polls q ON q.id=j.work_id\n'
         || E'            JOIN fedis.posts p ON p.id=q.post_id JOIN fedis.accounts a ON a.id=p.author_id\n'
         || E'            WHERE j.id=job AND a.kind=''local'' AND q.expires_at<=clock_timestamp()\n'
         || E'              AND p.deleted_at IS NULL);\n    END IF;')
    ) f(target,old,new) LOOP
        definition := pg_get_functiondef(('fedis.' || edit.target)::regprocedure);
        IF (length(definition)-length(replace(definition,edit.old,'')))<>length(edit.old) THEN
            RAISE EXCEPTION 'unknown body of %',edit.target;
        END IF;
        changed := replace(definition,edit.old,edit.new);
        EXECUTE changed;
    END LOOP;
END
$$;
