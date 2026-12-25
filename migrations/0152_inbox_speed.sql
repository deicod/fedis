-- An inbox can hold any number of alerts. A page, a count and a single alert
-- check only as many as they need, and each person and post among them once.

-- A parsed expression does not depend on a search path. Without one PostgreSQL
-- puts it into the query instead of calling a function for each person.
ALTER FUNCTION fedis.origin_host(text) RESET search_path;

-- Those whose alerts can reach a profile. `heard` leaves out people whom it
-- muted or whom the staff limited. Their posts can still carry an alert.
CREATE FUNCTION fedis.alert_people(dst bigint, ids bigint[]) RETURNS TABLE(id bigint, heard boolean)
LANGUAGE sql STABLE ROWS 40 SET search_path = pg_catalog, pg_temp SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH people AS MATERIALIZED (
        SELECT a.id, CASE WHEN a.kind = 'remote' THEN fedis.origin_host(i.actor_uri) END AS host
        FROM unnest(ids) wanted(id) JOIN fedis.accounts a ON a.id = wanted.id
        JOIN fedis.account_ids i ON i.id = a.id WHERE NOT a.suspended
    ), origins AS MATERIALIZED (
        -- As fedis.domain_limits, but for all servers at once
        SELECT h.host, bool_or(r.severity = 'suspend') AS suspended, bool_or(r.severity = 'silence') AS silenced
        FROM (SELECT DISTINCT host FROM people WHERE length(host) <= 253) h
        CROSS JOIN LATERAL string_to_array(h.host, '.') labels
        CROSS JOIN LATERAL generate_subscripts(labels, 1) first
        JOIN fedis.domain_rules r ON r.domain = array_to_string(labels[first:], '.')
        GROUP BY h.host
    )
    SELECT p.id, (EXISTS (SELECT FROM fedis.local_follows f WHERE f.follower = dst AND f.followed = p.id AND f.active)
            OR NOT (coalesce(o.silenced, false) OR EXISTS (SELECT FROM fedis.account_decisions d
                WHERE d.account_id = p.id AND d.action = 'silence' AND d.reversed_at IS NULL)))
        AND NOT EXISTS (SELECT FROM fedis.active_mutes m
            WHERE m.muter = dst AND m.muted = p.id AND m.hide_alerts)
    FROM people p LEFT JOIN origins o USING (host)
    WHERE o.suspended IS NOT TRUE
        AND NOT EXISTS (SELECT FROM fedis.local_blocks b WHERE b.blocker = dst AND b.blocked = p.id)
        AND NOT EXISTS (SELECT FROM fedis.local_blocks b WHERE b.blocker = p.id AND b.blocked = dst);
END;

-- The posts among these that a profile may read, whoever wrote them.
CREATE FUNCTION fedis.alert_posts(dst bigint, ids bigint[], followers_ok boolean, direct_ok boolean)
RETURNS TABLE(id bigint)
LANGUAGE sql STABLE ROWS 40 SET search_path = pg_catalog, pg_temp SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    SELECT p.id FROM unnest(ids) wanted(id) JOIN fedis.posts p ON p.id = wanted.id
    WHERE p.deleted_at IS NULL AND (p.audience IN ('public', 'unlisted')
        OR CASE WHEN p.audience = 'followers' THEN followers_ok ELSE direct_ok END
        AND (p.author_id = dst
            OR EXISTS (SELECT FROM fedis.post_recipients r
                WHERE r.post_id = p.id AND r.account_id = dst AND r.granted)
            OR p.audience = 'followers' AND EXISTS (SELECT FROM fedis.local_follows f
                WHERE f.follower = dst AND f.followed = p.author_id AND f.active)));
END;

-- The same rules for an alert that is about to begin
CREATE OR REPLACE FUNCTION fedis.alert_visible(
    dst bigint, src bigint, action text, event bigint, target bigint, followers_ok boolean, direct_ok boolean
) RETURNS boolean LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH items AS MATERIALIZED (
        SELECT DISTINCT id FROM unnest(ARRAY[target,
            CASE WHEN action IN ('quote', 'reblog') THEN event END]) id WHERE id IS NOT NULL
    )
    SELECT EXISTS (SELECT FROM fedis.effective_accounts a WHERE a.id = dst AND NOT a.suspended)
        AND EXISTS (SELECT FROM fedis.alert_people(dst, ARRAY[src]) p WHERE p.heard)
        AND (SELECT count(*) FROM items) = (SELECT count(*)
            FROM fedis.alert_posts(dst, ARRAY(SELECT id FROM items), followers_ok, direct_ok));
END;

-- Those of the given alerts that a member may see
CREATE FUNCTION fedis.member_alerts(member_id bigint, ids bigint[]) RETURNS SETOF fedis.notifications
LANGUAGE sql STABLE ROWS 40 SET search_path = pg_catalog, pg_temp SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT m.id AS member, m.account_id AS actor,
            coalesce(f.allowed, f.role IN ('manager', 'owner')) AS followers_ok,
            coalesce(d.allowed, d.role IN ('manager', 'owner')) AS direct_ok,
            coalesce((SELECT k.cleared FROM fedis.notification_markers k WHERE k.membership_id = m.id), 0) AS cleared
        FROM fedis.account_memberships m
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id, m.id, m.account_id, 'read_followers_only') f
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id, m.id, m.account_id, 'read_direct') d
        WHERE m.id = member_id LIMIT 1
    ), found AS MATERIALIZED (
        SELECT n.*, CASE WHEN n.kind IN ('quote', 'reblog') THEN n.source_event_id END AS own
        FROM fedis.notifications n CROSS JOIN reader r
        WHERE n.id = ANY(ids) AND n.recipient_id = r.actor AND n.id > r.cleared
            AND n.kind IN ('follow', 'follow_request', 'mention', 'status', 'quote', 'reblog', 'favourite')
            AND NOT EXISTS (SELECT FROM fedis.notification_dismissals d
                WHERE d.membership_id = r.member AND d.notification_id = n.id)
            AND (NOT n.filtered OR coalesce((SELECT c.accepted FROM fedis.notification_decisions c
                WHERE c.recipient_id = r.actor AND c.sender_id = n.sender_id AND c.cutoff >= n.id
                ORDER BY c.cutoff LIMIT 1), true))
    ), posts AS MATERIALIZED (
        SELECT p.id, p.author_id, p.boost_of_id, o.author_id AS owner
        FROM reader r CROSS JOIN LATERAL fedis.alert_posts(r.actor, ARRAY(
            SELECT post_id FROM found WHERE post_id IS NOT NULL
            UNION SELECT own FROM found WHERE own IS NOT NULL), r.followers_ok, r.direct_ok) readable
        JOIN fedis.posts p ON p.id = readable.id
        LEFT JOIN fedis.posts o ON o.id = p.boost_of_id AND o.deleted_at IS NULL
            AND o.boost_of_id IS NULL AND o.audience IN ('public', 'unlisted')
    ), people AS MATERIALIZED (
        SELECT p.id, p.heard FROM reader r CROSS JOIN LATERAL fedis.alert_people(r.actor, ARRAY(
            SELECT sender_id FROM found UNION SELECT author_id FROM posts
            UNION SELECT owner FROM posts WHERE owner IS NOT NULL)) p
    ), targets AS MATERIALIZED (
        SELECT p.id FROM posts p WHERE p.author_id IN (SELECT id FROM people)
            AND (p.boost_of_id IS NULL OR p.owner IN (SELECT id FROM people))
    )
    SELECT n.id, n.recipient_id, n.kind, n.source_event_id, n.sender_id, n.post_id, n.created_at, n.filtered
    FROM found n
    WHERE n.sender_id IN (SELECT id FROM people WHERE heard)
        AND (n.post_id IS NULL OR n.post_id IN (SELECT id FROM targets))
        AND (n.own IS NULL OR n.own IN (SELECT id FROM posts));
END;

-- Alerts of a profile with their group, before anybody checks who may see them.
-- PostgreSQL only merges a function into the query around it, and thus reads no
-- further than its LIMIT, if the function sets nothing. The parsed body does
-- not depend on a search path.
CREATE FUNCTION fedis.stored_alerts(actor bigint, opts jsonb) RETURNS TABLE(id bigint, key text)
LANGUAGE sql STABLE
BEGIN ATOMIC
    SELECT n.id, CASE WHEN NOT n.filtered AND g.anchor IS NOT NULL
            AND coalesce(opts->'grouped_types' ? n.kind, true)
        THEN g.prefix || '-' || g.anchor ELSE 'ungrouped-' || n.id END
    FROM fedis.notifications n LEFT JOIN fedis.notification_groups g ON g.notification_id = n.id
    WHERE n.recipient_id = actor
        AND (NOT n.filtered OR (opts->>'include_filtered')::boolean)
        AND (NOT opts ? 'account_id' OR n.sender_id = (opts->>'account_id')::bigint)
        AND (NOT opts ? 'types' OR opts->'types' ? n.kind)
        AND NOT coalesce(opts->'exclude_types' ? n.kind, false);
END;

-- The first groups of a page or a count and the alert that puts each there.
-- Once a group is found, the rest of it is skipped without a check.
CREATE FUNCTION fedis.alert_page(member_id bigint, opts jsonb, amount integer)
RETURNS TABLE(key text, cursor_id bigint)
LANGUAGE plpgsql STABLE ROWS 40 SET search_path = pg_catalog, pg_temp SET plan_cache_mode = force_custom_plan AS $$
DECLARE
    profile bigint;
    ascending_page boolean := opts ? 'min_id';
    lower_id bigint := greatest(0, (opts->>'min_id')::bigint, (opts->>'since_id')::bigint);
    upper_id bigint := coalesce((opts->>'max_id')::bigint, 9223372036854775807);
    step integer := greatest(amount, 64);
    named text[] := '{}';
    ids bigint[];
    keys text[];
BEGIN
    SELECT m.account_id, greatest(lower_id, k.cleared) INTO profile, lower_id
    FROM fedis.account_memberships m LEFT JOIN fedis.notification_markers k ON k.membership_id = m.id
    WHERE m.id = member_id;
    WHILE amount > 0 LOOP
        IF ascending_page THEN
            SELECT array_agg(n.id ORDER BY n.id), array_agg(n.key ORDER BY n.id) INTO ids, keys FROM (
                SELECT a.id, a.key FROM fedis.stored_alerts(profile, opts) a
                WHERE a.id > lower_id AND a.id < upper_id AND a.key <> ALL(named) ORDER BY a.id LIMIT step) n;
            lower_id := ids[cardinality(ids)];
        ELSE
            SELECT array_agg(n.id ORDER BY n.id DESC), array_agg(n.key ORDER BY n.id DESC) INTO ids, keys FROM (
                SELECT a.id, a.key FROM fedis.stored_alerts(profile, opts) a
                WHERE a.id > lower_id AND a.id < upper_id AND a.key <> ALL(named) ORDER BY a.id DESC LIMIT step) n;
            upper_id := ids[cardinality(ids)];
        END IF;
        EXIT WHEN ids IS NULL;
        FOR key, cursor_id IN
            SELECT n.key, CASE WHEN ascending_page THEN min(n.id) ELSE max(n.id) END
            FROM unnest(ids, keys) n(id, key) JOIN fedis.member_alerts(member_id, ids) USING (id)
            GROUP BY n.key ORDER BY CASE WHEN ascending_page THEN min(n.id) END, max(n.id) DESC LIMIT amount
        LOOP
            RETURN NEXT;
            amount := amount - 1;
            -- An alert of its own cannot appear again.
            IF key NOT LIKE 'ungrouped-%' THEN named := named || key; END IF;
        END LOOP;
        EXIT WHEN cardinality(ids) < step;
        -- Whoever has to skip much should not do it in small steps.
        step := least(4 * step, 8192);
    END LOOP;
END
$$;

-- What a member may see of these groups, up to an alert. Everything can also
-- be asked for as `ungrouped-<id>`.
CREATE FUNCTION fedis.group_members(member_id bigint, keys text[], upto bigint, src bigint)
RETURNS TABLE(id bigint, key text, kind text, sender bigint, target bigint, created_at timestamptz, filtered boolean)
LANGUAGE sql STABLE ROWS 40 SET search_path = pg_catalog, pg_temp SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH named AS MATERIALIZED (
        SELECT key, CASE WHEN key ~ '^ungrouped-[1-9][0-9]{0,17}$' THEN substr(key, 11)::bigint END AS single,
            CASE WHEN key ~ '-[0-9]{1,18}$' THEN substring(key, '[0-9]+$')::bigint END AS anchor
        FROM unnest(keys) key
    ), listed AS MATERIALIZED (
        SELECT single AS id, key FROM named WHERE single IS NOT NULL
        UNION ALL
        SELECT g.notification_id, n.key FROM named n JOIN fedis.account_memberships m ON m.id = member_id
        JOIN fedis.notification_groups g ON g.recipient_id = m.account_id AND g.anchor = n.anchor
            AND g.prefix = left(n.key, -1 - length(n.anchor::text))
    )
    SELECT a.id, l.key, a.kind, a.sender_id,
        CASE WHEN a.kind = 'quote' THEN a.source_event_id ELSE a.post_id END, a.created_at, a.filtered
    FROM fedis.member_alerts(member_id, ARRAY(SELECT id FROM listed WHERE upto IS NULL OR id <= upto)) a
    JOIN listed l ON l.id = a.id
    WHERE (NOT a.filtered OR l.key LIKE 'ungrouped-%') AND (src IS NULL OR a.sender_id = src);
END;

DO $$
DECLARE
    edit record;
    definition text;
BEGIN
    FOR edit IN SELECT * FROM (VALUES
        ('individual_notifications(bytea,text,jsonb)',
         $a$        SELECT member_id,coalesce(max(n.id),0) FROM fedis.notifications n
        JOIN fedis.account_memberships m ON m.account_id=n.recipient_id WHERE m.id=member_id
$a$,
         $a$        SELECT member_id,coalesce((SELECT max(n.id) FROM fedis.notifications n
            WHERE n.recipient_id=(SELECT account_id FROM fedis.account_memberships WHERE id=member_id)),0)
$a$),
        ('individual_notifications(bytea,text,jsonb)',
         'SELECT member_id,id FROM fedis.member_alerts(member_id) WHERE id=wanted;',
         'SELECT member_id,id FROM fedis.member_alerts(member_id,ARRAY[wanted]);'),
        ('individual_notifications(bytea,text,jsonb)',
         $a$    ELSE
        WITH page AS MATERIALIZED (
            SELECT n.*,CASE WHEN n.kind='quote' THEN n.source_event_id ELSE n.post_id END AS target
            FROM fedis.member_alerts(member_id) n
            WHERE CASE WHEN op='show' THEN n.id=wanted ELSE
                (NOT n.filtered OR (opts->>'include_filtered')::boolean)
                AND (NOT opts ? 'account_id' OR n.sender_id=(opts->>'account_id')::bigint)
                AND (NOT opts ? 'types' OR opts->'types' ? n.kind)
                AND NOT coalesce(opts->'exclude_types' ? n.kind,false)
                AND CASE WHEN op='count' THEN n.id>coalesce((SELECT last_read FROM fedis.notification_markers
                    WHERE membership_id=member_id),0) ELSE
                    n.id>greatest(0,(opts->>'min_id')::bigint,(opts->>'since_id')::bigint)
                    AND (NOT opts ? 'max_id' OR n.id<(opts->>'max_id')::bigint) END END
            ORDER BY CASE WHEN ascending_page THEN n.id END ASC,n.id DESC
            LIMIT least(amount,CASE WHEN op='count' THEN 1000 ELSE 40 END)
        ), statuses AS ($a$,
         $a$    ELSIF op='count' THEN
        SELECT jsonb_build_object('count',count(*)) INTO result
        FROM fedis.alert_page(member_id,fedis.unread_alerts(member_id,opts) || '{"grouped_types":[]}',least(amount,1000));
    ELSE
        WITH page AS MATERIALIZED (
            SELECT n.*,CASE WHEN n.kind='quote' THEN n.source_event_id ELSE n.post_id END AS target
            FROM fedis.member_alerts(member_id,CASE WHEN op='show' THEN ARRAY[wanted] ELSE
                ARRAY(SELECT cursor_id FROM fedis.alert_page(member_id,opts || '{"grouped_types":[]}',least(amount,40)))
                END) n
        ), statuses AS ($a$),
        ('individual_notifications(bytea,text,jsonb)',
         $a$        SELECT CASE WHEN op='count' THEN jsonb_build_object('count',(SELECT count(*) FROM page))
            ELSE (SELECT jsonb_agg($a$, $a$        SELECT (SELECT jsonb_agg($a$),
        ('individual_notifications(bytea,text,jsonb)',
         'WHERE p.target IS NULL OR s.post_id IS NOT NULL) END INTO result;',
         'WHERE p.target IS NULL OR s.post_id IS NOT NULL) INTO result;'),
        ('individual_notifications(bytea,text,jsonb)', E'    ascending_page boolean := opts ? ''min_id'';\n', ''),
        ('grouped_notifications(bytea,text,jsonb)',
         'SELECT member_id,id FROM fedis.group_members(member_id,opts) WHERE key=wanted;',
         'SELECT member_id,id FROM fedis.group_members(member_id,ARRAY[wanted],NULL,NULL);'),
        ('grouped_notifications(bytea,text,jsonb)',
         $a$INTO result FROM (
            SELECT DISTINCT key FROM fedis.group_members(member_id,opts)
            WHERE id>coalesce((SELECT last_read FROM fedis.notification_markers WHERE membership_id=member_id),0)
            LIMIT amount) unread;$a$,
         $a$INTO result
        FROM fedis.alert_page(member_id,fedis.unread_alerts(member_id,opts),amount);$a$),
        ('grouped_notifications(bytea,text,jsonb)',
         $a$FROM fedis.group_members(member_id,opts)
            WHERE key=wanted AND id>lower_id AND (upper_id IS NULL OR id<upper_id)$a$,
         $a$FROM fedis.group_members(member_id,ARRAY[wanted],upper_id-1,NULL)
            WHERE id>lower_id$a$),
        ('grouped_notifications(bytea,text,jsonb)',
         $a$        WITH eligible AS MATERIALIZED (
            SELECT * FROM fedis.group_members(member_id,opts)
            WHERE (wanted IS NULL OR key=wanted) AND (upper_id IS NULL OR id<upper_id)
        ), page AS MATERIALIZED (
            SELECT key,CASE WHEN ascending_page THEN min(id) ELSE max(id) END AS cursor_id
            FROM eligible WHERE id>lower_id GROUP BY key
            ORDER BY CASE WHEN ascending_page THEN min(id) END ASC,max(id) DESC LIMIT amount
        ), bounds AS ($a$,
         $a$        WITH page AS MATERIALIZED (
            SELECT wanted AS key,0::bigint AS cursor_id WHERE op='group_show'
            UNION ALL
            SELECT p.key,p.cursor_id FROM fedis.alert_page(member_id,opts,amount) p WHERE op='groups'
        ), bounds AS ($a$),
        ('grouped_notifications(bytea,text,jsonb)',
         $a$            FROM eligible e JOIN page p USING(key) CROSS JOIN bounds b
            WHERE NOT ascending_page OR NOT b.full_page OR id<=b.hi$a$,
         $a$            FROM bounds b CROSS JOIN LATERAL fedis.group_members(member_id,ARRAY(SELECT key FROM page),
                CASE WHEN ascending_page AND b.full_page THEN b.hi ELSE upper_id-1 END,
                CASE WHEN op='groups' THEN (opts->>'account_id')::bigint END) e JOIN page p USING(key)$a$),
        -- Looking for one alert no longer reads the inbox.
        ('live_alert(bytea,boolean,bigint,boolean)',
         $a$FROM fedis.notification_merges g JOIN fedis.member_alerts(reader.member) n
                   ON n.id=g.notification_id WHERE g.cutoff=target AND NOT n.filtered$a$,
         $a$FROM fedis.member_alerts(reader.member,ARRAY(SELECT notification_id
                   FROM fedis.notification_merges WHERE cutoff=target)) n WHERE NOT n.filtered$a$),
        -- PostgreSQL would otherwise look for the alert even if there is no device.
        ('queue_push()',
         $a$        SELECT s.revision,s.provider FROM fedis.account_memberships m
        JOIN fedis.user_tokens t ON t.membership_id=m.id
        JOIN fedis.push_subscriptions s USING(token_digest)
        WHERE m.account_id=NEW.recipient_id AND fedis.push_enabled(s.preferences,NEW)
          AND EXISTS (SELECT FROM fedis.member_alerts(m.id) WHERE id=NEW.id)
          AND EXISTS (SELECT FROM fedis.verify_token(t.token_digest)
                      WHERE account_id=m.account_id AND 'push'=ANY(scopes))$a$,
         $a$        WITH devices AS MATERIALIZED (
            SELECT s.revision,s.provider,s.token_digest,t.membership_id FROM fedis.account_memberships m
            JOIN fedis.user_tokens t ON t.membership_id=m.id
            JOIN fedis.push_subscriptions s USING(token_digest)
            WHERE m.account_id=NEW.recipient_id AND fedis.push_enabled(s.preferences,NEW)
        )
        SELECT d.revision,d.provider FROM devices d
        WHERE EXISTS (SELECT FROM fedis.member_alerts(d.membership_id,ARRAY[NEW.id]))
          AND EXISTS (SELECT FROM fedis.verify_token(d.token_digest)
                      WHERE account_id=NEW.recipient_id AND 'push'=ANY(scopes))$a$),
        ('push_attempt(bigint,bigint)', 'fedis.member_alerts(t.membership_id)',
         'fedis.member_alerts(t.membership_id, ARRAY[w.notification_id])')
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
DROP FUNCTION fedis.group_members(bigint, jsonb), fedis.member_alerts(bigint);

-- A count covers everything after the marker, wherever a page would begin.
CREATE FUNCTION fedis.unread_alerts(member_id bigint, opts jsonb) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN opts - ARRAY['min_id', 'max_id'] || jsonb_build_object('since_id', coalesce(
    (SELECT k.last_read FROM fedis.notification_markers k WHERE k.membership_id = member_id), 0));

-- Alerts stay for 180 days. The profile comes first, as everywhere, so nobody
-- dismisses an alert that is just leaving. Whatever is busy waits for the next pass.
CREATE INDEX alerts_by_age ON fedis.notifications(created_at);
CREATE FUNCTION fedis.expire_alerts() RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    old bigint[];
    people bigint[];
BEGIN
    SELECT array_agg(id), array_agg(DISTINCT recipient_id) INTO old, people FROM (
        SELECT id, recipient_id FROM fedis.notifications
        WHERE created_at <= statement_timestamp() - interval '180 days' ORDER BY created_at LIMIT 256) n;
    IF old IS NULL THEN RETURN; END IF;
    people := ARRAY(SELECT id FROM fedis.accounts WHERE id = ANY(people) ORDER BY id FOR NO KEY UPDATE SKIP LOCKED);
    WITH held AS MATERIALIZED (
        SELECT id FROM fedis.notifications WHERE id = ANY(old) AND recipient_id = ANY(people)
        ORDER BY id FOR UPDATE SKIP LOCKED
    ), gone AS (
        DELETE FROM fedis.notifications n USING held WHERE n.id = held.id
        RETURNING n.recipient_id, n.kind, n.source_event_id
    )
    -- Editing a post or deciding about a quote runs their jobs again.
    INSERT INTO fedis.notification_suppression
    SELECT * FROM gone WHERE kind IN ('mention', 'quote') ON CONFLICT DO NOTHING;
END
$$;

REVOKE ALL ON FUNCTION fedis.alert_people(bigint,bigint[]), fedis.alert_posts(bigint,bigint[],boolean,boolean),
    fedis.member_alerts(bigint,bigint[]), fedis.stored_alerts(bigint,jsonb), fedis.alert_page(bigint,jsonb,integer),
    fedis.group_members(bigint,text[],bigint,bigint), fedis.unread_alerts(bigint,jsonb),
    fedis.expire_alerts() FROM PUBLIC, fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.expire_alerts() TO fedis_runtime;
