-- Keep immutable assignments separate from the row type used by member_alerts.
CREATE TABLE fedis.notification_groups (
    notification_id bigint PRIMARY KEY REFERENCES fedis.notifications ON DELETE CASCADE,
    recipient_id bigint NOT NULL,
    prefix text NOT NULL,
    anchor bigint NOT NULL
);
CREATE INDEX latest_alert_anchor ON fedis.notification_groups(recipient_id,prefix,anchor);

CREATE FUNCTION fedis.assign_alert_group(n fedis.notifications) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    bucket bigint := floor(extract(epoch FROM n.created_at)/3600);
    label text := CASE
        WHEN n.kind IN ('follow','admin.sign_up') THEN n.kind
        WHEN n.kind IN ('favourite','reblog') THEN n.kind||'-'||n.post_id END;
BEGIN
    IF n.filtered OR label IS NULL THEN RETURN; END IF;
    -- add_alert already holds this lock before allocating an inbox ID.
    PERFORM FROM fedis.accounts WHERE id=n.recipient_id FOR NO KEY UPDATE;
    INSERT INTO fedis.notification_groups
    SELECT n.id,n.recipient_id,label,coalesce(max(anchor),bucket)
    FROM fedis.notification_groups
    WHERE recipient_id=n.recipient_id AND prefix=label AND anchor BETWEEN bucket-11 AND bucket;
END
$$;
CREATE FUNCTION fedis.group_new_alert() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    PERFORM fedis.assign_alert_group(NEW);
    RETURN NULL;
END
$$;
CREATE TRIGGER group_new_alert AFTER INSERT ON fedis.notifications
FOR EACH ROW EXECUTE FUNCTION fedis.group_new_alert();
DO $$
DECLARE n fedis.notifications;
BEGIN
    FOR n IN SELECT * FROM fedis.notifications ORDER BY recipient_id,id LOOP
        PERFORM fedis.assign_alert_group(n);
    END LOOP;
END
$$;

CREATE FUNCTION fedis.group_members(member_id bigint, opts jsonb)
RETURNS TABLE(id bigint, key text, kind text, sender bigint, target bigint, created_at timestamptz, filtered boolean)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT n.id,CASE WHEN NOT n.filtered AND g.anchor IS NOT NULL
            AND (opts ? 'key' OR coalesce(opts->'grouped_types' ? n.kind,true))
            AND NOT coalesce(opts->>'key' LIKE 'ungrouped-%',false)
        THEN g.prefix||'-'||g.anchor ELSE 'ungrouped-'||n.id END,
        n.kind,n.sender_id,CASE WHEN n.kind='quote' THEN n.source_event_id ELSE n.post_id END,
        n.created_at,n.filtered
    FROM fedis.member_alerts(member_id) n
    LEFT JOIN fedis.notification_groups g ON g.notification_id=n.id
    WHERE opts ? 'key' OR (
        (NOT n.filtered OR (opts->>'include_filtered')::boolean)
        AND (NOT opts ? 'account_id' OR n.sender_id=(opts->>'account_id')::bigint)
        AND (NOT opts ? 'types' OR opts->'types' ? n.kind)
        AND NOT coalesce(opts->'exclude_types' ? n.kind,false));
END;

CREATE FUNCTION fedis.alert_account(sender bigint, abbreviated boolean)
RETURNS jsonb LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT jsonb_build_object('id',a.id::text,'acct',coalesce(r.handle,a.username),
        'locked',a.locked,'bot',a.bot,'avatar','','avatar_static','','avatar_description',NULL,
        'url',CASE WHEN a.kind='local' THEN 'https://'||(SELECT domain FROM fedis.instance)||'/@'||a.username ELSE i.actor_uri END)
        || CASE WHEN abbreviated THEN '{}'::jsonb ELSE jsonb_build_object(
            'username',a.username,'display_name',a.display_name,'uri',i.actor_uri) END
    FROM fedis.accounts a JOIN fedis.account_ids i ON i.id=a.id
    LEFT JOIN fedis.remote_actors r ON r.account_id=a.id WHERE a.id=sender;
END;

CREATE FUNCTION fedis.grouped_notifications(digest bytea, op text, opts jsonb)
RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout='1s' AS $$
DECLARE
    member_id bigint;
    granted text[];
    wanted text := opts->>'key';
    amount integer := least((opts->>'limit')::integer,CASE WHEN op='group_count' THEN 1000 ELSE 40 END);
    ascending_page boolean := opts ? 'min_id';
    lower_id bigint := greatest(0,(opts->>'min_id')::bigint,(opts->>'since_id')::bigint);
    upper_id bigint := (opts->>'max_id')::bigint;
    abbreviated boolean := coalesce(opts->>'expand_accounts'='partial_avatars',false);
    result jsonb;
BEGIN
    IF op='group_dismiss' THEN
        PERFORM FROM fedis.user_tokens t
        JOIN fedis.account_memberships m ON m.id=t.membership_id
        JOIN fedis.oauth_applications a ON a.id=t.application_id
        JOIN fedis.users u ON u.id=m.user_id
        JOIN fedis.accounts p ON p.id=m.account_id
        WHERE t.token_digest=digest FOR SHARE OF t,m,a,u FOR NO KEY UPDATE OF p;
    END IF;
    SELECT t.membership_id,v.scopes INTO member_id,granted
    FROM fedis.verify_token(digest) v JOIN fedis.user_tokens t ON t.token_digest=digest
    WHERE v.account_id IS NOT NULL;
    IF NOT FOUND THEN RETURN QUERY SELECT 401,NULL::text; RETURN; END IF;
    IF (granted && CASE
        WHEN op='group_dismiss' THEN ARRAY['write','write:notifications']
        WHEN op IN ('groups','group_show','group_count','group_accounts') THEN ARRAY['read','read:notifications']
        END) IS NOT TRUE THEN RETURN QUERY SELECT 403,NULL::text; RETURN; END IF;

    IF op='group_dismiss' THEN
        INSERT INTO fedis.notification_dismissals
        SELECT member_id,id FROM fedis.group_members(member_id,opts) WHERE key=wanted;
        IF NOT FOUND THEN RETURN QUERY SELECT 404,NULL::text; RETURN; END IF;
        result := '{}';
    ELSIF op='group_count' THEN
        SELECT jsonb_build_object('count',count(*)) INTO result FROM (
            SELECT DISTINCT key FROM fedis.group_members(member_id,opts)
            WHERE id>coalesce((SELECT last_read FROM fedis.notification_markers WHERE membership_id=member_id),0)
            LIMIT amount) unread;
    ELSIF op='group_accounts' THEN
        WITH page AS (
            SELECT id,sender FROM fedis.group_members(member_id,opts)
            WHERE key=wanted AND id>lower_id AND (upper_id IS NULL OR id<upper_id)
            ORDER BY CASE WHEN ascending_page THEN id END ASC,id DESC LIMIT amount
        )
        SELECT jsonb_build_object('first',max(id)::text,'last',min(id)::text,
            'body',coalesce(jsonb_agg(fedis.alert_account(sender,false) ORDER BY id DESC),'[]'))
        INTO result FROM page;
    ELSE
        -- Select one representative per key in scan order, then expand only
        -- those keys. Counts include older events, page IDs stay in range.
        WITH eligible AS MATERIALIZED (
            SELECT * FROM fedis.group_members(member_id,opts)
            WHERE (wanted IS NULL OR key=wanted) AND (upper_id IS NULL OR id<upper_id)
        ), page AS MATERIALIZED (
            SELECT key,CASE WHEN ascending_page THEN min(id) ELSE max(id) END AS cursor_id
            FROM eligible WHERE id>lower_id GROUP BY key
            ORDER BY CASE WHEN ascending_page THEN min(id) END ASC,max(id) DESC LIMIT amount
        ), bounds AS (
            SELECT min(cursor_id) AS lo,max(cursor_id) AS hi,
                count(*)=amount AS full_page FROM page
        ), ranked AS (
            SELECT e.*,p.cursor_id,b.lo,b.full_page,
                row_number() OVER (PARTITION BY key ORDER BY id DESC) AS position
            FROM eligible e JOIN page p USING(key) CROSS JOIN bounds b
            WHERE NOT ascending_page OR NOT b.full_page OR id<=b.hi
        ), summary AS MATERIALIZED (
            SELECT key,kind,target,filtered,cursor_id,count(*) AS total,max(id) AS latest,
                min(id) FILTER (WHERE id>lower_id AND (NOT full_page OR id>=lo)) AS earliest,
                max(created_at) FILTER (WHERE position=1) AS stamp,
                array_agg(sender ORDER BY id DESC) FILTER (WHERE position<=8) AS samples
            FROM ranked GROUP BY key,kind,target,filtered,cursor_id
        ), senders AS (
            SELECT sender,abbreviated AND bool_and(ord>1) AS partial
            FROM summary CROSS JOIN LATERAL unnest(samples) WITH ORDINALITY AS s(sender,ord)
            GROUP BY sender
        ), objects AS (
            SELECT coalesce(jsonb_agg(fedis.alert_account(sender,false) ORDER BY sender)
                    FILTER (WHERE NOT partial),'[]') AS accounts,
                coalesce(jsonb_agg(fedis.alert_account(sender,true) ORDER BY sender)
                    FILTER (WHERE partial),'[]') AS partial_accounts FROM senders
        ), groups AS (
            SELECT jsonb_agg(jsonb_build_object('group_key',key,'type',kind,'notifications_count',total,
                'most_recent_notification_id',latest::text,'sample_account_ids',samples::text[])
                || CASE WHEN op='groups' THEN jsonb_build_object('page_min_id',earliest::text,
                    'page_max_id',latest::text,'latest_page_notification_at',stamp) ELSE '{}'::jsonb END
                || CASE WHEN filtered THEN '{"filtered":true}'::jsonb ELSE '{}'::jsonb END
                || CASE WHEN target IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('status_id',target::text) END
                ORDER BY cursor_id DESC) AS items FROM summary
        )
        SELECT jsonb_build_object('first',(SELECT max(latest)::text FROM summary),
            'last',(SELECT min(earliest)::text FROM summary),'body',
            jsonb_build_object('accounts',accounts,'notification_groups',coalesce(items,'[]'),
                'statuses',coalesce((SELECT jsonb_agg(s.payload::jsonb ORDER BY s.post_id)
                    FROM fedis.status_batch(ARRAY(SELECT DISTINCT target FROM summary WHERE target IS NOT NULL),
                        digest,'read:notifications'::text) s),'[]'))
            || CASE WHEN abbreviated THEN jsonb_build_object('partial_accounts',partial_accounts) ELSE '{}'::jsonb END)
        INTO result FROM objects CROSS JOIN groups;
        IF op='group_show' AND result->>'first' IS NULL THEN RETURN QUERY SELECT 404,NULL::text; RETURN; END IF;
    END IF;
    RETURN QUERY SELECT 200,result::text;
END
$$;
REVOKE ALL ON FUNCTION fedis.assign_alert_group(fedis.notifications),fedis.group_new_alert(),
    fedis.group_members(bigint,jsonb),fedis.alert_account(bigint,boolean),
    fedis.grouped_notifications(bytea,text,jsonb) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.grouped_notifications(bytea,text,jsonb) TO fedis_runtime;
