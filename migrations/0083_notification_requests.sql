ALTER TABLE fedis.membership_permissions DROP CONSTRAINT membership_permissions_permission_check,
    ADD CHECK (permission IN (
        'upload_media', 'publish_public', 'publish_unlisted', 'edit_public', 'edit_unlisted',
        'edit_profile', 'manage_follows', 'manage_blocks', 'read_followers_only',
        'read_direct', 'send_direct', 'invite', 'manage_memberships',
        'transfer_ownership', 'delete_account', 'manage_interactions','manage_notifications'
    ));

ALTER TABLE fedis.accounts
    ADD COLUMN notification_policy jsonb NOT NULL DEFAULT '{
        "for_not_following":"accept","for_not_followers":"accept","for_new_accounts":"accept",
        "for_private_mentions":"filter","for_limited_accounts":"filter","for_bots":"accept"}',
    ADD COLUMN bot boolean NOT NULL DEFAULT false,
    ADD COLUMN silenced boolean NOT NULL DEFAULT false;

ALTER TABLE fedis.local_follows ADD COLUMN active_since timestamptz NOT NULL DEFAULT now();
CREATE OR REPLACE FUNCTION fedis.mark_activation() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    NEW.activation := pg_current_xact_id();
    NEW.active_since := clock_timestamp();
    RETURN NEW;
END
$$;

CREATE TABLE fedis.notification_mutes (
    recipient_id bigint NOT NULL REFERENCES fedis.accounts,
    sender_id bigint REFERENCES fedis.accounts,
    thread_post bigint REFERENCES fedis.posts,
    CHECK (num_nonnulls(sender_id,thread_post)=1),
    UNIQUE NULLS NOT DISTINCT (recipient_id,sender_id,thread_post)
);
CREATE TABLE fedis.notification_decisions (
    cutoff bigint PRIMARY KEY,
    recipient_id bigint NOT NULL REFERENCES fedis.accounts,
    sender_id bigint NOT NULL REFERENCES fedis.accounts,
    accepted boolean NOT NULL,
    completed_at timestamptz
);
CREATE INDEX sender_decisions ON fedis.notification_decisions(recipient_id,sender_id,cutoff DESC);
CREATE INDEX pending_alerts ON fedis.notifications(recipient_id,sender_id,id) WHERE filtered;
-- Keep retry keys without retaining a notification or its target.
CREATE TABLE fedis.notification_suppression (
    recipient_id bigint NOT NULL,
    kind text NOT NULL,
    source_event_id bigint NOT NULL,
    PRIMARY KEY(recipient_id,kind,source_event_id)
);
REVOKE ALL ON fedis.notification_mutes, fedis.notification_decisions, fedis.notification_suppression
    FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.alert_thread(target bigint)
RETURNS TABLE(id bigint,author_id bigint,audience text)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH RECURSIVE thread AS (
        SELECT p.id,p.author_id,p.audience,p.reply_to_uri,0 AS depth FROM fedis.posts p WHERE p.id=target
        UNION ALL
        SELECT p.id,p.author_id,p.audience,p.reply_to_uri,t.depth+1
        FROM thread t JOIN fedis.posts p ON p.object_uri=t.reply_to_uri WHERE t.depth<101
    )
    SELECT t.id,t.author_id,t.audience FROM thread t;
END;

-- Both the original and the wrapper of a quote/boost must still be readable.
CREATE FUNCTION fedis.alert_visible(dst bigint, src bigint, action text, event bigint, target bigint,
                                   followers_ok boolean, direct_ok boolean)
RETURNS boolean LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT EXISTS (SELECT FROM fedis.accounts WHERE id=dst AND NOT suspended)
        AND EXISTS (SELECT FROM fedis.accounts WHERE id=src AND NOT suspended)
        AND NOT EXISTS (SELECT FROM fedis.local_blocks WHERE (blocker,blocked) IN ((dst,src),(src,dst)))
        AND NOT EXISTS (SELECT FROM fedis.notification_mutes WHERE recipient_id=dst AND sender_id=src)
        AND NOT EXISTS (
            SELECT FROM unnest(ARRAY[target,CASE WHEN action IN ('quote','reblog') THEN event END]) item
            WHERE item IS NOT NULL AND NOT EXISTS (
                SELECT FROM fedis.posts p WHERE p.id=item AND p.deleted_at IS NULL
                AND (p.audience IN ('public','unlisted') OR
                    (CASE WHEN p.audience='followers' THEN followers_ok ELSE direct_ok END
                     AND (p.author_id=dst OR EXISTS (SELECT FROM fedis.post_recipients
                            WHERE post_id=item AND account_id=dst)
                        OR (p.audience='followers' AND EXISTS (SELECT FROM fedis.local_follows
                            WHERE follower=dst AND followed=p.author_id AND active)))))
                AND NOT EXISTS (SELECT FROM fedis.notification_mutes m
                    WHERE m.recipient_id=dst AND m.thread_post IS NOT NULL
                      AND m.thread_post IN (SELECT id FROM fedis.alert_thread(item)))
            )
        );
END;

CREATE FUNCTION fedis.alert_action(dst bigint,src bigint,action text,target bigint)
RETURNS text LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH facts AS (
        SELECT a.notification_policy AS policy,s.bot,s.silenced,
            NOT EXISTS (SELECT FROM fedis.local_follows WHERE follower=dst AND followed=src AND active) AS stranger
        FROM fedis.accounts a JOIN fedis.accounts s ON s.id=src WHERE a.id=dst
    )
    SELECT CASE WHEN action='status' OR EXISTS (SELECT FROM fedis.notification_decisions
            WHERE recipient_id=dst AND sender_id=src AND accepted) THEN 'accept'
        ELSE (SELECT CASE max(choice) WHEN 2 THEN 'drop' WHEN 1 THEN 'filter' ELSE 'accept' END FROM (
            SELECT CASE policy->>rule WHEN 'drop' THEN 2 WHEN 'filter' THEN 1 END AS choice
            FROM facts CROSS JOIN LATERAL (VALUES
                ('for_not_following',stranger),
                ('for_not_followers',NOT EXISTS (SELECT FROM fedis.local_follows
                    WHERE follower=src AND followed=dst AND active AND active_since<=now()-interval '3 days')),
                ('for_new_accounts',stranger AND to_timestamp((src >> 16)/1000.0)>now()-interval '30 days'),
                ('for_limited_accounts',stranger AND silenced),
                ('for_bots',stranger AND bot),
                ('for_private_mentions',stranger AND action='mention' AND EXISTS (
                    SELECT FROM fedis.posts WHERE id=target AND audience='direct')
                    AND NOT EXISTS (SELECT FROM fedis.alert_thread(target) t
                        JOIN fedis.post_recipients r ON r.post_id=t.id
                        WHERE t.author_id=dst AND t.audience='direct' AND r.account_id=src AND r.mentioned))
            ) options(rule,applies) WHERE applies
        ) matches) END;
END;

CREATE OR REPLACE FUNCTION fedis.add_alert(dst bigint, src bigint, action text, event bigint, target bigint)
RETURNS void LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    outcome text;
BEGIN
    PERFORM FROM fedis.accounts WHERE id=dst AND kind='local' AND id<>src AND NOT suspended
        FOR NO KEY UPDATE;
    IF NOT FOUND THEN RETURN; END IF;
    IF EXISTS (SELECT FROM fedis.notifications WHERE recipient_id=dst AND source_event_id=event
            AND (kind=action OR (action='status' AND kind='mention')))
        OR EXISTS (SELECT FROM fedis.notification_suppression WHERE recipient_id=dst AND source_event_id=event
            AND (kind=action OR (action='status' AND kind='mention'))) THEN RETURN; END IF;

    outcome := CASE WHEN fedis.alert_visible(dst,src,action,event,target,true,true)
        THEN fedis.alert_action(dst,src,action,target) ELSE 'drop' END;
    IF outcome='drop' THEN
        IF action='mention' THEN
            DELETE FROM fedis.notifications WHERE recipient_id=dst AND kind='status' AND source_event_id=event;
        END IF;
        INSERT INTO fedis.notification_suppression VALUES(dst,action,event);
        RETURN;
    END IF;
    IF action='mention' THEN
        -- A newly filtered late mention must be above all previous decision
        -- cutoffs, even when its original status alert predates a dismissal.
        IF outcome='filter' THEN
            DELETE FROM fedis.notifications WHERE recipient_id=dst AND kind='status' AND source_event_id=event;
        END IF;
        UPDATE fedis.notifications SET kind='mention'
            WHERE recipient_id=dst AND kind='status' AND source_event_id=event;
        IF FOUND THEN RETURN; END IF;
    END IF;
    INSERT INTO fedis.notifications(recipient_id,sender_id,kind,source_event_id,post_id,filtered)
        VALUES(dst,src,action,event,target,outcome='filter');
END
$$;

CREATE FUNCTION fedis.notification_reader(digest bytea, writing boolean)
RETURNS TABLE(actor bigint, followers_ok boolean,direct_ok boolean)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT v.account_id,coalesce(f.allowed,f.role IN ('manager','owner')),
        coalesce(d.allowed,d.role IN ('manager','owner'))
    FROM fedis.verify_token(digest) v
    JOIN fedis.user_tokens t ON t.token_digest=digest
    JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=v.account_id
    CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_followers_only') f
    CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_direct') d
    CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'manage_notifications') p
    WHERE CASE WHEN writing THEN v.scopes && ARRAY['write','write:notifications']
        AND coalesce(p.allowed,p.role IN ('manager','owner'))
        ELSE v.scopes && ARRAY['read','read:notifications'] END;
END;

CREATE FUNCTION fedis.lock_notification_manager(digest bytea) RETURNS bigint
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE dst bigint;
BEGIN
    SELECT m.account_id INTO dst FROM fedis.user_tokens t
    JOIN fedis.account_memberships m ON m.id=t.membership_id
    JOIN fedis.oauth_applications a ON a.id=t.application_id
    JOIN fedis.users u ON u.id=m.user_id
    JOIN fedis.accounts p ON p.id=m.account_id
    WHERE t.token_digest=digest FOR SHARE OF t,m,a,u FOR NO KEY UPDATE OF p;
    RETURN (SELECT actor FROM fedis.notification_reader(digest,true) WHERE actor=dst);
END
$$;

CREATE FUNCTION fedis.set_notification_policy(digest bytea, patch jsonb)
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    dst bigint := fedis.lock_notification_manager(digest);
    policy jsonb;
    k text;
    v jsonb;
BEGIN
    IF dst IS NULL THEN RETURN NULL; END IF;
    SELECT notification_policy INTO policy FROM fedis.accounts WHERE id=dst;
    FOR k,v IN SELECT * FROM jsonb_each(patch) LOOP
        IF k LIKE 'filter\_%' AND jsonb_typeof(v)='boolean' THEN
            k := 'for_' || substr(k,8);
            IF patch ? k THEN RAISE invalid_parameter_value; END IF;
            v := CASE WHEN v='true' THEN '"filter"'::jsonb ELSE '"accept"'::jsonb END;
        END IF;
        IF NOT policy ? k OR v NOT IN ('"accept"','"filter"','"drop"') THEN
            RAISE invalid_parameter_value;
        END IF;
        policy := jsonb_set(policy,ARRAY[k],v);
    END LOOP;
    UPDATE fedis.accounts SET notification_policy=policy WHERE id=dst;
    RETURN policy;
END
$$;

CREATE FUNCTION fedis.pending_alerts_for(dst bigint,src bigint)
RETURNS SETOF fedis.notifications LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT n.* FROM fedis.notifications n
    WHERE n.recipient_id=dst AND n.sender_id=src AND n.filtered
      AND n.id>coalesce((SELECT max(cutoff) FROM fedis.notification_decisions
          WHERE recipient_id=dst AND sender_id=src),0);
END;

CREATE FUNCTION fedis.notification_requests(digest bytea, after_sender bigint DEFAULT 0)
RETURNS TABLE(sender bigint, pending bigint, latest bigint)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT n.sender_id,count(*),max(n.id) FILTER (WHERE n.kind IN ('mention','quote'))
    FROM fedis.notification_reader(digest,false) r
    JOIN fedis.notifications n ON n.recipient_id=r.actor AND n.sender_id>after_sender AND n.filtered
    WHERE n.id>coalesce((SELECT max(cutoff) FROM fedis.notification_decisions
              WHERE recipient_id=r.actor AND sender_id=n.sender_id),0)
      AND fedis.alert_visible(r.actor,n.sender_id,n.kind,n.source_event_id,n.post_id,r.followers_ok,r.direct_ok)
    GROUP BY n.sender_id HAVING bool_or(n.kind IN ('mention','quote'))
    ORDER BY n.sender_id LIMIT 64;
END;

CREATE FUNCTION fedis.decide_notification_request(digest bytea,src bigint,accepting boolean)
RETURNS boolean LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    dst bigint := fedis.lock_notification_manager(digest);
    last_id bigint;
BEGIN
    IF dst IS NULL THEN RETURN false; END IF;
    SELECT max(n.id) INTO last_id FROM fedis.pending_alerts_for(dst,src) n
    CROSS JOIN fedis.notification_reader(digest,true) r
    HAVING bool_or(n.kind IN ('mention','quote'))
       AND bool_and(fedis.alert_visible(dst,src,n.kind,n.source_event_id,n.post_id,r.followers_ok,r.direct_ok));
    IF last_id IS NULL THEN RETURN false; END IF;
    INSERT INTO fedis.notification_decisions(cutoff,recipient_id,sender_id,accepted)
        VALUES(last_id,dst,src,accepting);
    PERFORM fedis.enqueue('notification_decision',last_id);
    RETURN true;
END
$$;

CREATE FUNCTION fedis.apply_notification_decision(task bigint, token bigint)
RETURNS boolean LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    decision fedis.notification_decisions;
    item fedis.notifications;
    processed integer := 0;
BEGIN
    IF NOT fedis.lock_job(task,token) THEN RAISE insufficient_privilege; END IF;
    SELECT d.* INTO STRICT decision FROM fedis.notification_decisions d
        JOIN fedis.jobs j ON j.work_id=d.cutoff WHERE j.id=task AND j.kind='notification_decision';
    PERFORM FROM fedis.accounts WHERE id=decision.recipient_id FOR NO KEY UPDATE;
    FOR item IN SELECT n.* FROM fedis.notifications n
        WHERE n.recipient_id=decision.recipient_id AND n.sender_id=decision.sender_id AND n.filtered
          AND n.id<=decision.cutoff AND n.id>coalesce((SELECT max(cutoff) FROM fedis.notification_decisions
              WHERE recipient_id=decision.recipient_id AND sender_id=decision.sender_id
                AND cutoff<decision.cutoff),0)
        ORDER BY n.id LIMIT 64 FOR UPDATE
    LOOP
        IF decision.accepted AND fedis.alert_visible(item.recipient_id,item.sender_id,item.kind,
                item.source_event_id,item.post_id,true,true) THEN
            UPDATE fedis.notifications SET filtered=false WHERE id=item.id;
        ELSE
            INSERT INTO fedis.notification_suppression VALUES(item.recipient_id,item.kind,item.source_event_id);
            DELETE FROM fedis.notifications WHERE id=item.id;
        END IF;
        processed := processed+1;
    END LOOP;
    IF processed=64 THEN RETURN true; END IF;
    UPDATE fedis.notification_decisions SET completed_at=clock_timestamp() WHERE cutoff=decision.cutoff;
    IF decision.accepted THEN PERFORM pg_notify('notifications_merged',''); END IF;
    RETURN false;
END
$$;

REVOKE ALL ON FUNCTION fedis.alert_thread(bigint),fedis.alert_visible(bigint,bigint,text,bigint,bigint,boolean,boolean),
    fedis.alert_action(bigint,bigint,text,bigint),fedis.notification_reader(bytea,boolean),
    fedis.lock_notification_manager(bytea),fedis.pending_alerts_for(bigint,bigint),
    fedis.set_notification_policy(bytea,jsonb),fedis.notification_requests(bytea,bigint),
    fedis.decide_notification_request(bytea,bigint,boolean),fedis.apply_notification_decision(bigint,bigint)
    FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.set_notification_policy(bytea,jsonb),fedis.notification_requests(bytea,bigint),
    fedis.decide_notification_request(bytea,bigint,boolean),fedis.apply_notification_decision(bigint,bigint)
    TO fedis_runtime;
