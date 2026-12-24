-- A name in the text is a mention. It never lets anyone read the post. Only
-- the addressing of a post grants access, so a follower who is named in a
-- followers-only post loses it after unfollowing like everybody else.
ALTER TABLE fedis.post_recipients ADD COLUMN granted boolean NOT NULL DEFAULT true;

-- Same surroundings and bound as fedis.text_handles, but for local names. The
-- own domain is optional. Both spellings of a name count once.
CREATE FUNCTION fedis.local_handles(body text) RETURNS SETOF text
LANGUAGE sql STABLE STRICT SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT lower(m[1] COLLATE "C")
    FROM regexp_matches(body COLLATE "C",
        $re$(?:^|[[:space:]([{<"'“‘,;:!?])@([a-zA-Z0-9_]{1,30})(?:@([a-zA-Z0-9-]+(?:[.][a-zA-Z0-9-]+)*))?(?=[.!?…]*($|[[:space:])\]}>"'”’,;:!?]))$re$,'g')
        WITH ORDINALITY AS t(m,n)
    WHERE m[2] IS NULL OR lower(m[2] COLLATE "C")=(SELECT domain FROM fedis.instance)
    GROUP BY 1 ORDER BY min(n) LIMIT 16;
END;
REVOKE ALL ON FUNCTION fedis.local_handles(text) FROM PUBLIC;

-- Every version names its people before its jobs start. No lock is needed.
-- Access, blocks and suspension are checked again for each reader and alert.
CREATE FUNCTION fedis.capture_people() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    p fedis.posts;
    named bigint[];
BEGIN
    SELECT * INTO p FROM fedis.posts
    WHERE id=NEW.post_id AND local AND source_text IS NOT NULL AND deleted_at IS NULL;
    IF NOT FOUND THEN RETURN NEW; END IF;
    named := ARRAY(
        SELECT a.id FROM fedis.local_handles(p.source_text) h
        JOIN fedis.accounts a ON a.username=h AND a.kind='local' AND NOT a.suspended
        WHERE NOT EXISTS (SELECT FROM fedis.local_blocks
                WHERE (blocker,blocked) IN ((p.author_id,a.id),(a.id,p.author_id)))
          AND (p.audience IN ('public','unlisted') OR a.id=p.author_id
            OR EXISTS (SELECT FROM fedis.post_recipients
                WHERE post_id=p.id AND account_id=a.id AND granted)
            OR (p.audience='followers' AND EXISTS (SELECT FROM fedis.local_follows
                WHERE follower=a.id AND followed=p.author_id AND active)))
        ORDER BY a.id);
    IF NEW.version>1 THEN
        DELETE FROM fedis.post_recipients
        WHERE post_id=p.id AND NOT granted AND account_id<>ALL(named);
        -- Recipients keep their access. Those of a direct post also stay
        -- visible to each other, whatever the text says.
        UPDATE fedis.post_recipients x SET mentioned=false FROM fedis.accounts a
        WHERE x.post_id=p.id AND a.id=x.account_id AND a.kind='local'
          AND x.mentioned AND x.granted AND x.account_id<>ALL(named) AND p.audience<>'direct';
    END IF;
    INSERT INTO fedis.post_recipients(post_id,account_id,mentioned,granted)
    SELECT p.id,id,true,false FROM unnest(named) id
    ON CONFLICT (post_id,account_id) DO UPDATE SET mentioned=true WHERE NOT post_recipients.mentioned;
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION fedis.capture_people() FROM PUBLIC;
CREATE TRIGGER capture_people BEFORE INSERT ON fedis.post_events
FOR EACH ROW EXECUTE FUNCTION fedis.capture_people();

-- The people a local post names, for one reader.
CREATE FUNCTION fedis.status_mentions(target bigint, viewer bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT coalesce(jsonb_agg(jsonb_build_object('id',m.account_id::text,'username',m.username,
        'acct',m.handle,'url',m.url) ORDER BY m.account_id),'[]'::jsonb)
    FROM (
        SELECT account_id,username,handle,actor_uri AS url FROM fedis.remote_mentions(target,viewer)
        UNION ALL
        SELECT a.id,a.username,a.username,
            'https://' || (SELECT domain FROM fedis.instance) || '/@' || a.username
        FROM fedis.post_recipients x JOIN fedis.posts p ON p.id=x.post_id AND p.local
        JOIN fedis.accounts a ON a.id=x.account_id AND a.kind='local' AND NOT a.suspended
        WHERE x.post_id=target AND x.mentioned
          AND NOT EXISTS (SELECT FROM fedis.local_blocks WHERE (blocker,blocked) IN
              ((p.author_id,a.id),(a.id,p.author_id),(viewer,a.id),(a.id,viewer)))
    ) m;
END;
REVOKE ALL ON FUNCTION fedis.status_mentions(bigint,bigint) FROM PUBLIC;

-- The account as posts have shown it since 0139. Mastodon for Android rejects
-- a whole page of notifications if an account lacks one of these fields.
CREATE FUNCTION fedis.author_card(target bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN jsonb_build_object(
    'created_at',to_char(to_timestamp((target >> 16)/1000.0) AT TIME ZONE 'UTC',
                         'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
    'note','','header','','header_static','','emojis','[]'::jsonb,'fields','[]'::jsonb)
    || fedis.alert_account(target,false) || fedis.status_profile(target);
REVOKE ALL ON FUNCTION fedis.author_card(bigint) FROM PUBLIC;

-- Someone who could only read a followers-only post by following must not
-- hear about its removal later.
CREATE OR REPLACE FUNCTION fedis.capture_live_change() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_OP='UPDATE' AND NEW.version=OLD.version THEN RETURN NULL; END IF;
    IF NEW.deleted_at IS NOT NULL THEN
        IF TG_OP='INSERT' THEN RETURN NULL; END IF;
        INSERT INTO fedis.live_changes(post_id,version,event,previous_audience,previous_recipients,previous_tags)
        VALUES (NEW.id,NEW.version,'delete',OLD.audience,
            ARRAY(SELECT account_id FROM fedis.post_recipients WHERE post_id=NEW.id
                AND (granted OR OLD.audience IN ('public','unlisted') OR EXISTS (
                    SELECT FROM fedis.local_follows
                    WHERE follower=account_id AND followed=NEW.author_id AND active))
                ORDER BY account_id),
            ARRAY(SELECT tag FROM fedis.post_tags WHERE post_id=NEW.id AND OLD.audience='public' ORDER BY tag));
    ELSE
        INSERT INTO fedis.live_changes(post_id,version,event)
        VALUES (NEW.id,NEW.version,CASE WHEN TG_OP='INSERT' THEN 'create' ELSE 'edit' END);
    END IF;
    RETURN NULL;
END;
$$;

-- Everything else in these functions stays. An anchor that is missing or
-- not unique stops the migration.
DO $$
DECLARE
    edit record;
    definition text;
BEGIN
    FOR edit IN SELECT * FROM (VALUES
        ('readable_posts(bigint[],bytea,text)','(post_recipients.account_id = a.actor)',
            '(post_recipients.account_id = a.actor) AND post_recipients.granted'),
        ('alert_visible(bigint,bigint,text,bigint,bigint,boolean,boolean)',
            '(post_recipients.account_id = alert_visible.dst)',
            '(post_recipients.account_id = alert_visible.dst) AND post_recipients.granted'),
        ('status_batch(bigint[],bytea,text)',
            substring(pg_get_functiondef('fedis.status_batch(bigint[],bytea,text)'::regprocedure)
                FROM $a$'mentions', (COALESCE\(\( SELECT jsonb_agg.*?fedis\.remote_mentions.*?'\[\]'::jsonb\))$a$),
            'fedis.status_mentions(i.post_id, i.viewer)'),
        ('status_batch(bigint[],bytea,text)',
            substring(pg_get_functiondef('fedis.status_batch(bigint[],bytea,text)'::regprocedure)
                FROM $a$ (\(\(jsonb_build_object\('created_at'.*?fedis\.status_profile\(a\.author\)\)) AS card$a$),
            'fedis.author_card(a.author)'),
        ('individual_notifications(bytea,text,jsonb)',
            $a$jsonb_build_object('id',a.id::text,'username',a.username,'acct',coalesce(r.handle,a.username),
                    'display_name',a.display_name,'locked',a.locked,'uri',i.actor_uri,
                    'url',CASE WHEN a.kind='local' THEN 'https://'||(SELECT domain FROM fedis.instance)||'/@'||a.username ELSE i.actor_uri END)$a$,
            'fedis.author_card(p.sender_id)'),
        ('individual_notifications(bytea,text,jsonb)',
            $a$FROM page p JOIN fedis.accounts a ON a.id=p.sender_id JOIN fedis.account_ids i ON i.id=a.id
                LEFT JOIN fedis.remote_actors r ON r.account_id=a.id LEFT JOIN$a$,'FROM page p LEFT JOIN'),
        ('grouped_notifications(bytea,text,jsonb)',$a$'body',coalesce(jsonb_agg(fedis.alert_account(sender,false)$a$,
            $a$'body',coalesce(jsonb_agg(fedis.author_card(sender)$a$),
        ('grouped_notifications(bytea,text,jsonb)','SELECT coalesce(jsonb_agg(fedis.alert_account(sender,false)',
            'SELECT coalesce(jsonb_agg(fedis.author_card(sender)'),
        -- The recipients of a direct post know about each other.
        ('publish(bytea,text,text,text,boolean,text,text,bigint[],bigint,bigint,text,jsonb,jsonb)',
            'array_fill(false,',$a$array_fill(visibility='direct',$a$),
        -- An edit alerts the people it adds. add_alert skips everybody who was
        -- told before, and without a snapshot no follower gets a post alert.
        ('notification_batch(bigint,bigint)',
            $a$    IF j.kind='notifications' AND NOT EXISTS (
        SELECT FROM fedis.post_events WHERE id=j.work_id AND version=1) THEN RETURN false; END IF;
$a$,'')
    ) AS edits(target,anchor,body)
    LOOP
        definition := pg_get_functiondef(('fedis.' || edit.target)::regprocedure);
        IF array_length(string_to_array(definition,edit.anchor),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unknown body of %',edit.target;
        END IF;
        EXECUTE replace(definition,edit.anchor,edit.body);
    END LOOP;
END
$$;
