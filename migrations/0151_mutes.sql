-- Whom a profile does not want to see. A mute ends with its time, because
-- everything that reads it asks active_mutes. Nothing has to run for that.
CREATE TABLE fedis.mutes (
    muter bigint NOT NULL REFERENCES fedis.accounts,
    muted bigint NOT NULL REFERENCES fedis.accounts,
    page_id bigint GENERATED ALWAYS AS IDENTITY,
    hide_alerts boolean NOT NULL DEFAULT true,
    expires_at timestamptz,
    PRIMARY KEY (muter,muted),
    CHECK (muter<>muted)
);
CREATE UNIQUE INDEX mutes_by_age ON fedis.mutes(muter,page_id);
CREATE VIEW fedis.active_mutes AS
    SELECT * FROM fedis.mutes WHERE expires_at IS NULL OR expires_at>statement_timestamp();
-- A muted conversation is everything below the first post of it that is known.
-- A deletion splits it. Its parts keep the number of that post. A part that was
-- muted on its own before the others arrived has more than one.
CREATE TABLE fedis.thread_mutes (
    account_id bigint NOT NULL REFERENCES fedis.accounts,
    post_id bigint NOT NULL REFERENCES fedis.posts,
    conversation bigint NOT NULL,
    PRIMARY KEY (account_id,post_id,conversation)
);
CREATE INDEX muted_posts_of_threads ON fedis.thread_mutes(post_id);
REVOKE ALL ON fedis.mutes, fedis.active_mutes, fedis.thread_mutes
    FROM PUBLIC, fedis_runtime, fedis_operator;

-- So far only an administrator could write these, separately for search and alerts.
INSERT INTO fedis.mutes(muter,muted,hide_alerts)
    SELECT dst,src,bool_or(alerts) FROM (
        SELECT reader,subject,false FROM fedis.search_mutes
        UNION ALL
        SELECT recipient_id,sender_id,true FROM fedis.notification_mutes WHERE sender_id IS NOT NULL
    ) old(dst,src,alerts)
    WHERE dst<>src AND (SELECT count(*) FROM fedis.accounts WHERE id IN (dst,src))=2 GROUP BY dst,src;
INSERT INTO fedis.thread_mutes
    SELECT recipient_id,thread_post,thread_post FROM fedis.notification_mutes WHERE thread_post IS NOT NULL;

-- The post itself comes first, then what it answers, and so on.
CREATE OR REPLACE FUNCTION fedis.alert_thread(target bigint)
RETURNS TABLE(id bigint,author_id bigint,audience text)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH RECURSIVE thread AS (
        SELECT p.id,p.author_id,p.audience,p.reply_to_uri,0 AS depth FROM fedis.posts p WHERE p.id=target
        UNION ALL
        SELECT p.id,p.author_id,p.audience,p.reply_to_uri,t.depth+1
        FROM thread t JOIN fedis.posts p ON p.object_uri=t.reply_to_uri WHERE t.depth<101
    )
    SELECT t.id,t.author_id,t.audience FROM thread t ORDER BY t.depth;
END;

-- A deleted post forgets what it answered, so whatever answers it loses the way
-- to the beginning. A mute covers both parts from then on. Somebody who takes it
-- back right now comes first or finds both.
CREATE OR REPLACE FUNCTION fedis.clear_reply() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF OLD.reply_to_uri IS NOT NULL THEN
        INSERT INTO fedis.thread_mutes SELECT m.account_id,OLD.id,m.conversation
            FROM fedis.alert_thread(OLD.id) t JOIN fedis.thread_mutes m ON m.post_id=t.id
            ORDER BY m.account_id,m.post_id,m.conversation FOR SHARE OF m
            ON CONFLICT DO NOTHING;
    END IF;
    NEW.reply_to_uri := NULL;
    RETURN NEW;
END
$$;

CREATE FUNCTION fedis.thread_muted(reader bigint, target bigint) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN CASE WHEN EXISTS (SELECT FROM fedis.thread_mutes WHERE account_id=reader)
    THEN EXISTS (SELECT FROM fedis.alert_thread(target) t
        JOIN fedis.thread_mutes m ON m.account_id=reader AND m.post_id=t.id)
    ELSE false END;

-- The posts that a reader does not see in this place because of a mute. Their
-- own posts always stay. A profile shows its own posts to everybody. Home and
-- lists also leave out what names a muted person, as the reference does. For
-- an alert about a mention only mutes count that cover alerts.
CREATE FUNCTION fedis.muted_posts(targets bigint[], reader bigint, place text) RETURNS SETOF bigint
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH quiet AS MATERIALIZED (
        SELECT muted FROM fedis.active_mutes WHERE muter=reader AND (hide_alerts OR place<>'mention')
    ), parts AS MATERIALIZED (
        SELECT p.id AS entry,s.id,s.author_id,s.object_uri,s.reply_to_uri
        FROM fedis.posts p JOIN fedis.posts s ON s.id IN (p.id,p.boost_of_id)
        WHERE p.id=ANY(targets) AND p.author_id<>reader AND EXISTS (SELECT FROM quiet)
    ), names AS (
        SELECT entry,author_id AS person FROM parts WHERE place<>'profile' OR id<>entry
        UNION ALL
        SELECT p.entry,x.account_id FROM parts p JOIN fedis.post_recipients x ON x.post_id=p.id
        WHERE x.mentioned AND place IN ('home','list','mention')
        UNION ALL
        SELECT p.entry,i.id FROM parts p JOIN fedis.incoming_notes n ON n.uri=p.object_uri
        JOIN fedis.account_ids i ON i.actor_uri=ANY(n.named) WHERE place IN ('home','list','mention')
        UNION ALL
        SELECT p.entry,a.author_id FROM parts p JOIN fedis.posts a ON a.object_uri=p.reply_to_uri
        WHERE place='mention'
    )
    SELECT DISTINCT n.entry FROM names n JOIN quiet q ON q.muted=n.person;
END;

-- What nobody hears about from now on. An alert that is already in the inbox
-- stays there, but it does not reach a device any more. A new post by somebody
-- is no news if home leaves it out.
CREATE FUNCTION fedis.muted_alert(dst bigint, action text, event bigint, target bigint) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN fedis.thread_muted(dst,CASE action WHEN 'quote' THEN event ELSE target END)
    OR CASE WHEN action IN ('mention','status') AND EXISTS (SELECT FROM fedis.active_mutes WHERE muter=dst)
        THEN EXISTS (SELECT FROM fedis.muted_posts(ARRAY[target],dst,
            CASE action WHEN 'status' THEN 'home' ELSE action END))
        ELSE false END;

CREATE OR REPLACE FUNCTION fedis.relationship(viewer bigint, peer bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT jsonb_build_object('id',peer::text,
        'following',o.active IS TRUE,'requested',o.active IS FALSE,
        'showing_reblogs',o.active IS NOT NULL,'notifying',coalesce(o.notify,false),
        'languages',NULL,
        'followed_by',i.active IS TRUE,'requested_by',i.active IS FALSE,
        'blocking',EXISTS (SELECT FROM fedis.local_blocks WHERE blocker=viewer AND blocked=peer),
        'blocked_by',EXISTS (SELECT FROM fedis.local_blocks WHERE blocker=peer AND blocked=viewer),
        'muting',m.muted IS NOT NULL,'muting_notifications',coalesce(m.hide_alerts,false),
        'muting_expires_at',to_char(m.expires_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"Z"'),
        'domain_blocking',false,'endorsed',false,'note','')
    FROM (SELECT) pair
    LEFT JOIN fedis.local_follows o ON o.follower=viewer AND o.followed=peer
    LEFT JOIN fedis.local_follows i ON i.follower=peer AND i.followed=viewer
    LEFT JOIN fedis.active_mutes m ON m.muter=viewer AND m.muted=peer;
END;

-- The acting profile if this member may mute for it, else NULL. The locks keep
-- the grant and the membership as they are. Whoever waits for the second one
-- sees all mutes of the first.
CREATE FUNCTION fedis.lock_mutes(digest bytea, others bigint[], granted text[]) RETURNS bigint
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    actor bigint;
    person bigint;
    member bigint;
BEGIN
    PERFORM fedis.lock_profiles(digest,others);
    SELECT m.account_id,m.user_id,m.id INTO actor,person,member
    FROM fedis.user_tokens t
    JOIN fedis.oauth_applications a ON a.id=t.application_id
    JOIN fedis.account_memberships m ON m.id=t.membership_id
    JOIN fedis.users u ON u.id=m.user_id
    JOIN fedis.effective_accounts p ON p.id=m.account_id
    WHERE t.token_digest=digest AND t.grant_generation=a.grant_generation
      AND u.state='active' AND NOT p.suspended AND t.scopes<@a.scopes AND t.scopes && granted
    FOR SHARE;
    IF NOT FOUND OR NOT EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'manage_blocks')
        WHERE coalesce(allowed,role IN ('manager','owner'))) THEN RETURN NULL; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('mutes:' || actor,0));
    RETURN actor;
END
$$;

CREATE FUNCTION fedis.mute_person(digest bytea, peer bigint, adding boolean, alerts boolean, seconds bigint)
RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint := fedis.lock_mutes(digest,ARRAY[peer],ARRAY['write','write:mutes','follow']);
BEGIN
    IF actor IS NULL OR actor=peer THEN RAISE insufficient_privilege; END IF;
    -- As with a block, nobody starts anything with a suspended profile.
    IF NOT EXISTS (SELECT FROM fedis.effective_accounts p WHERE p.id=peer AND NOT (adding AND p.suspended)
        AND (p.kind='local' OR EXISTS (SELECT FROM fedis.remote_actors WHERE account_id=peer)))
    THEN RETURN NULL; END IF;
    -- Mutes that have run out leave no trace. A new one begins at the top of the list.
    DELETE FROM fedis.mutes WHERE muter=actor
        AND (expires_at<=clock_timestamp() OR (muted=peer AND NOT adding));
    IF adding THEN
        INSERT INTO fedis.mutes AS m(muter,muted,hide_alerts,expires_at) VALUES (actor,peer,
            coalesce(alerts,true),clock_timestamp()+make_interval(secs=>nullif(seconds,0)))
        ON CONFLICT (muter,muted) DO UPDATE
            SET hide_alerts=excluded.hide_alerts,expires_at=excluded.expires_at;
    END IF;
    RETURN fedis.relationship(actor,peer)::text;
END
$$;

-- NULL means not allowed and false that there is no such post for this member.
CREATE FUNCTION fedis.mute_thread(digest bytea, target bigint, adding boolean) RETURNS boolean
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint := fedis.lock_mutes(digest,'{}',ARRAY['write','write:mutes']);
    thread bigint[];
    beginning bigint;
    held bigint;
BEGIN
    IF actor IS NULL THEN RETURN NULL; END IF;
    IF NOT EXISTS (SELECT FROM fedis.visible_posts(ARRAY[target],digest) WHERE viewer=actor)
    THEN RETURN false; END IF;
    -- Nobody cuts this thread from here on. A deletion that was faster has.
    PERFORM FROM fedis.posts WHERE id=ANY(ARRAY(SELECT id FROM fedis.alert_thread(target)))
        ORDER BY id FOR SHARE;
    thread := ARRAY(SELECT id FROM fedis.alert_thread(target));
    beginning := thread[cardinality(thread)];
    IF adding THEN
        INSERT INTO fedis.thread_mutes SELECT actor,beginning,beginning WHERE NOT EXISTS (
            SELECT FROM fedis.thread_mutes WHERE account_id=actor AND post_id=beginning);
        RETURN true;
    END IF;
    -- A deletion elsewhere in the conversation may be adding to these. Wait for it
    -- and take what it leaves as well.
    LOOP
        PERFORM FROM fedis.thread_mutes WHERE account_id=actor ORDER BY post_id,conversation FOR UPDATE;
        GET DIAGNOSTICS held = ROW_COUNT;
        EXIT WHEN held=(SELECT count(*) FROM fedis.thread_mutes WHERE account_id=actor);
    END LOOP;
    -- Everything that is connected by a number or by answers ends together.
    WITH RECURSIVE known AS MATERIALIZED (
        SELECT m.post_id,m.conversation,ARRAY(SELECT id FROM fedis.alert_thread(m.post_id)) AS above
        FROM fedis.thread_mutes m WHERE m.account_id=actor
    ), part AS (
        SELECT * FROM known WHERE post_id=ANY(thread) OR beginning=ANY(above)
        UNION
        SELECT k.* FROM part p JOIN known k ON k.conversation=p.conversation
            OR k.post_id=ANY(p.above) OR p.post_id=ANY(k.above)
    )
    DELETE FROM fedis.thread_mutes m USING part p
        WHERE m.account_id=actor AND (m.post_id,m.conversation)=(p.post_id,p.conversation);
    RETURN true;
END
$$;

-- What a muted person writes is missing around a post, but not the answers to
-- it. They would lose their place, so the entry itself stays as a mark.
CREATE OR REPLACE FUNCTION fedis.thread(target bigint, digest bytea)
RETURNS TABLE(direction text, author bigint, audience_name text, viewer bigint,
    addressed boolean, following boolean, blocked boolean,
    followers_access boolean, direct_access boolean, payload text)
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    above bigint[] := '{}';
    below bigint[] := '{}';
    frontier bigint[] := ARRAY[target];
    node bigint := target;
    candidates bigint[];
    budget integer := 64;
    reader bigint;
    quiet bigint[];
BEGIN
    SELECT v.viewer INTO reader FROM fedis.visible_posts(frontier,digest) v;
    IF NOT FOUND THEN RETURN; END IF;
    FOR depth IN 1..16 LOOP
        SELECT p.id INTO node FROM fedis.posts c JOIN fedis.posts p ON p.object_uri=c.reply_to_uri
            WHERE c.id=node;
        EXIT WHEN node IS NULL OR node=target OR node=ANY(above)
            OR NOT EXISTS (SELECT FROM fedis.visible_posts(ARRAY[node],digest));
        above := node || above;
    END LOOP;
    FOR depth IN 1..16 LOOP
        candidates := ARRAY(
            SELECT child.id FROM unnest(frontier) WITH ORDINALITY f(id,ord)
            JOIN fedis.posts p ON p.id=f.id CROSS JOIN LATERAL (
                SELECT c.id FROM fedis.posts c WHERE c.reply_to_uri=p.object_uri
                    AND c.deleted_at IS NULL ORDER BY c.id LIMIT budget
            ) child WHERE child.id<>target AND child.id<>ALL(above)
            ORDER BY f.ord,child.id LIMIT budget);
        budget := budget-cardinality(candidates);
        frontier := ARRAY(SELECT s.post_id FROM fedis.visible_posts(candidates,digest) s
            ORDER BY array_position(candidates,s.post_id));
        below := below || frontier;
        EXIT WHEN budget=0 OR cardinality(frontier)=0;
    END LOOP;
    quiet := ARRAY(SELECT fedis.muted_posts(above || below,reader,'thread'));
    RETURN QUERY SELECT CASE WHEN s.post_id=target THEN 'root'
            WHEN s.post_id=ANY(above) THEN 'ancestors'
            WHEN s.post_id=ANY(quiet) THEN 'muted' ELSE 'descendants' END,
        s.author,s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
        s.followers_access,s.direct_access,s.payload
        FROM fedis.status_batch(above || target || below,digest) s
        WHERE NOT (s.post_id=ANY(above) AND s.post_id=ANY(quiet))
        ORDER BY array_position(above || target || below,s.post_id);
END
$$;

REVOKE ALL ON FUNCTION fedis.thread_muted(bigint,bigint), fedis.muted_posts(bigint[],bigint,text),
    fedis.muted_alert(bigint,text,bigint,bigint), fedis.lock_mutes(bytea,bigint[],text[]),
    fedis.mute_person(bytea,bigint,boolean,boolean,bigint), fedis.mute_thread(bytea,bigint,boolean)
    FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.mute_person(bytea,bigint,boolean,boolean,bigint),
    fedis.mute_thread(bytea,bigint,boolean) TO fedis_runtime;

DO $$
DECLARE
    edit record;
    definition text;
BEGIN
    FOR edit IN SELECT * FROM (VALUES
        -- Pages. The first boost that remains stands for the others.
        ('fill_page(bigint[],integer,bytea,integer,text,bigint,boolean,boolean,boolean,bigint[])',
         $a$                   WHERE ((fill_page.feed <> ALL (ARRAY['home'::text, 'list'::text]))$a$,
         $a$                   WHERE fitting.id NOT IN (SELECT fedis.muted_posts(ARRAY(SELECT f.id FROM fitting f),
                        (SELECT min(f.viewer) FROM fitting f), fill_page.feed))
                     AND ((fill_page.feed <> ALL (ARRAY['home'::text, 'list'::text]))$a$),
        -- Without their posts a page does not have to look past thousands of them.
        ('home_page(bytea,bigint,bigint,boolean,integer,integer,bigint[],boolean,boolean,boolean)',
         $a$ AND l.exclusive)))
         ), authors AS ($a$,$a$ AND l.exclusive)))
         UNION
          SELECT q.muted FROM reader r JOIN fedis.active_mutes q ON q.muter = r.account_id
         ), authors AS ($a$),
        ('home_original_page(bytea,bigint,bigint,boolean,integer,integer,bigint[],boolean,boolean,boolean,bigint,bigint)',
         $a$ AND l.exclusive)))
         ), authors AS ($a$,$a$ AND l.exclusive)))
         UNION
          SELECT q.muted FROM reader r JOIN fedis.active_mutes q ON q.muter = r.account_id
         ), authors AS ($a$),
        ('list_page(bytea,bigint,bigint,boolean,integer,integer,bigint[],boolean,boolean,bigint)',
         $a$AND ((list_page.amount >= 1) AND (list_page.amount <= 40)))$a$,
         $a$AND ((list_page.amount >= 1) AND (list_page.amount <= 40)) AND NOT EXISTS (
                SELECT FROM fedis.active_mutes q WHERE q.muter = m.owner_id AND q.muted = m.author_id))$a$),
        ('live_view(bytea,bigint,bigint,bigint)',
         $a$ AND fedis.include_reply(p.*, r_1.account_id, live_view.wanted, false, live_view.digest) AND$a$,
         $a$ AND fedis.include_reply(p.*, r_1.account_id, live_view.wanted, false, live_view.digest)
                AND NOT EXISTS (SELECT FROM fedis.muted_posts(ARRAY[p.id], r_1.account_id, 'home')) AND$a$),
        ('status_batch(bigint[],bytea,text)',
         $a$                     WHEN c.sensitive THEN '{"card": null}'::jsonb
                     ELSE '{}'::jsonb
                 END) ||$a$,
         $a$                     WHEN c.sensitive THEN '{"card": null}'::jsonb
                     ELSE '{}'::jsonb
                 END) || CASE WHEN i.viewer IS NULL THEN '{}'::jsonb
                     ELSE jsonb_build_object('muted', fedis.thread_muted(i.viewer, i.post_id)) END ||$a$),
        -- The reader still gets the quoted post and decides whether to look.
        ('status_batch(bigint[],bytea,text)',
         $a$ AND (t.post_id IS NULL)) THEN 'unauthorized'::text$a$,
         $a$ AND (t.post_id IS NULL)) THEN 'unauthorized'::text
                         WHEN q.state = 'accepted'::text AND EXISTS (SELECT FROM fedis.active_mutes m
                             WHERE m.muter = t.viewer AND m.muted = t.author) THEN 'muted_account'::text$a$),
        ('related_people(bytea,bigint,bigint,boolean,integer,text)',
         $a$CASE list WHEN 'blocks' THEN 'manage_blocks'$a$,
         $a$CASE WHEN list IN ('blocks','mutes') THEN 'manage_blocks'$a$),
        ('related_people(bytea,bigint,bigint,boolean,integer,text)',
         $a$THEN ARRAY['read','read:blocks','follow']$a$,
         $a$THEN ARRAY['read','read:blocks','follow']
                                WHEN 'mutes' THEN ARRAY['read','read:mutes','follow']$a$),
        ('related_people(bytea,bigint,bigint,boolean,integer,text)',
         $a$ORDER BY CASE WHEN newer THEN b.page_id END, b.page_id DESC LIMIT amount;$a$,
         $a$ORDER BY CASE WHEN newer THEN b.page_id END, b.page_id DESC LIMIT amount;
    ELSIF list='mutes' THEN
        RETURN QUERY SELECT m.page_id, (fedis.profile_card(m.muted,NULL,NULL)::jsonb || jsonb_build_object(
            'mute_expires_at',to_char(m.expires_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')))::text
        FROM fedis.active_mutes m
        WHERE m.muter=viewer AND amount BETWEEN 1 AND 40
          AND m.page_id>lo AND (hi IS NULL OR m.page_id<hi)
        ORDER BY CASE WHEN newer THEN m.page_id END, m.page_id DESC LIMIT amount;$a$),
        -- Alerts
        ('alert_visible(bigint,bigint,text,bigint,bigint,boolean,boolean)',
         $a$            FROM fedis.notification_mutes
           WHERE ((notification_mutes.recipient_id = alert_visible.dst) AND (notification_mutes.sender_id = alert_visible.src))$a$,
         $a$            FROM fedis.active_mutes m
           WHERE m.muter = alert_visible.dst AND m.muted = alert_visible.src AND m.hide_alerts$a$),
        ('alert_visible(bigint,bigint,text,bigint,bigint,boolean,boolean)',
         $a$ AND (NOT (EXISTS ( SELECT
                            FROM fedis.notification_mutes m
                           WHERE ((m.recipient_id = alert_visible.dst) AND (m.thread_post IS NOT NULL) AND (m.thread_post IN ( SELECT alert_thread.id
                                    FROM fedis.alert_thread(item.item) alert_thread(id, author_id, audience)))))))$a$,''),
        ('add_alert(bigint,bigint,text,bigint,bigint)',
         'CASE WHEN fedis.alert_visible(dst,src,action,event,target,true,true)',
         E'CASE WHEN fedis.alert_visible(dst,src,action,event,target,true,true)\n'
         || '            AND NOT fedis.muted_alert(dst,action,event,target)'),
        ('push_attempt(bigint,bigint)',' AND fedis.push_enabled(s.preferences, n.*)',
         ' AND fedis.push_enabled(s.preferences, n.*)
             AND NOT fedis.muted_alert(n.recipient_id, n.kind, n.source_event_id, n.post_id)'),
        -- Search leaves out posts and hashtags. People and addresses can still be found.
        ('status_search(bytea,text,jsonb,integer,integer,bigint,bigint,bigint,text[])',
         $a$                    FROM fedis.search_mutes m
                   WHERE ((m.reader = r.actor) AND (m.subject = a.id))$a$,
         $a$                    FROM fedis.active_mutes m
                   WHERE m.muter = r.actor AND m.muted = a.id$a$),
        ('status_search(bytea,text,jsonb,integer,integer,bigint,bigint,bigint,text[])',
         $a$ OR (EXISTS ( SELECT
                            FROM fedis.search_mutes m
                           WHERE ((m.reader = r.actor) AND (m.subject = t.author_id))))$a$,''),
        ('tag_page(bytea,text,boolean,integer,integer,text[])',
         $a$            FROM fedis.search_mutes m
           WHERE ((m.reader = r.account_id) AND (m.subject = a.id))$a$,
         $a$            FROM fedis.active_mutes m
           WHERE m.muter = r.account_id AND m.muted = a.id$a$),
        ('resolved_search(bytea,bigint,text,boolean,boolean)',
         $a$ AND (NOT (EXISTS ( SELECT
            FROM fedis.search_mutes m
           WHERE ((m.reader = r.actor) AND (m.subject = p.author_id))))) AND (NOT (EXISTS ( SELECT
            FROM ((fedis.post_quotes q
              JOIN fedis.posts quoted ON ((quoted.id = q.target_id)))
              JOIN fedis.search_mutes m ON (((m.subject = quoted.author_id) AND (m.reader = r.actor))))
           WHERE ((q.post_id = p.id) AND (q.state = 'accepted'::text)))))$a$,''),
        ('account_page(bytea,text,text,boolean,integer,integer)',
         $a$          AND NOT EXISTS (SELECT FROM fedis.search_mutes m WHERE m.reader=viewer AND m.subject=a.id)
$a$,''),
        ('account_page(bytea,text,text,boolean,integer,integer,text[])',
         $a$          AND NOT EXISTS (SELECT FROM fedis.search_mutes m WHERE m.reader=viewer AND m.subject=a.id)
$a$,'')
    ) AS edits(target,anchor,body)
    LOOP
        definition := pg_get_functiondef(('fedis.' || edit.target)::regprocedure);
        IF array_length(string_to_array(definition,edit.anchor),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unknown body of % at %',edit.target,edit.anchor;
        END IF;
        EXECUTE replace(definition,edit.anchor,edit.body);
    END LOOP;
END
$$;

DROP TABLE fedis.search_mutes, fedis.notification_mutes;
