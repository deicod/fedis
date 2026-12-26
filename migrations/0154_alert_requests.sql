-- Requests and the notification policy for every client. Until now both could
-- only be reached inside the database, and a list of requests checked every
-- waiting alert.
CREATE INDEX waiting_alerts ON fedis.notifications(recipient_id, sender_id, id)
    WHERE filtered AND kind IN ('mention', 'quote');
CREATE INDEX open_decisions ON fedis.notification_decisions(recipient_id, sender_id, cutoff)
    WHERE completed_at IS NULL;

-- A person whom the staff has limited is NULL here, neither heard nor silent.
-- What such a stranger sends can still wait in a request.
CREATE OR REPLACE FUNCTION fedis.alert_people(dst bigint, ids bigint[]) RETURNS TABLE(id bigint, heard boolean)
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
    SELECT p.id, CASE
        WHEN EXISTS (SELECT FROM fedis.active_mutes m
            WHERE m.muter = dst AND m.muted = p.id AND m.hide_alerts) THEN false
        WHEN EXISTS (SELECT FROM fedis.local_follows f WHERE f.follower = dst AND f.followed = p.id AND f.active)
            OR NOT (coalesce(o.silenced, false) OR EXISTS (SELECT FROM fedis.account_decisions d
                WHERE d.account_id = p.id AND d.action = 'silence' AND d.reversed_at IS NULL))
            OR EXISTS (SELECT FROM fedis.accounts a
                WHERE a.id = dst AND a.notification_policy->>'for_limited_accounts' = 'accept')
            OR EXISTS (SELECT FROM fedis.notification_decisions d
                WHERE d.recipient_id = dst AND d.sender_id = p.id AND d.accepted) THEN true
        END
    FROM people p LEFT JOIN origins o USING (host)
    WHERE o.suspended IS NOT TRUE
        AND NOT EXISTS (SELECT FROM fedis.local_blocks b WHERE b.blocker = dst AND b.blocked = p.id)
        AND NOT EXISTS (SELECT FROM fedis.local_blocks b WHERE b.blocker = p.id AND b.blocked = dst);
END;

DO $$
DECLARE
    edit record;
    definition text;
BEGIN
    FOR edit IN SELECT * FROM (VALUES
        -- Whether a limited person is dropped, waits or gets through is for the policy to say.
        ('alert_visible(bigint,bigint,text,bigint,bigint,boolean,boolean)',
         $a$WHERE p.heard))$a$, $a$WHERE (p.heard IS NOT FALSE)))$a$),
        ('member_alerts(bigint,bigint[])',
         $a$WHERE ((n.sender_id IN ( SELECT people.id
            FROM people
           WHERE people.heard))$a$,
         $a$WHERE ((n.sender_id IN ( SELECT people.id
            FROM people
           WHERE (people.heard OR (n.filtered AND (people.heard IS NULL)))))$a$),
        ('alert_action(bigint,bigint,text,bigint)',
         $a$             s.bot,
             s.silenced,$a$,
         $a$             (s.bot OR (EXISTS ( SELECT FROM fedis.remote_profiles r
                   WHERE r.subject = s.id AND r.details->'bot' = 'true'::jsonb))) AS bot,
             (s.silenced OR fedis.restricted(s.id, 'silence')) AS silenced,$a$)
    ) AS edits(target, anchor, body)
    LOOP
        definition := pg_get_functiondef(('fedis.' || edit.target)::regprocedure);
        IF array_length(string_to_array(definition, edit.anchor), 1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unknown body of % at %', edit.target, edit.anchor;
        END IF;
        EXECUTE replace(definition, edit.anchor, edit.body);
    END LOOP;
END
$$;

CREATE FUNCTION fedis.role_reads(audience text, followers_ok boolean, direct_ok boolean)
RETURNS boolean LANGUAGE sql IMMUTABLE
RETURN CASE audience WHEN 'public' THEN true WHEN 'unlisted' THEN true
    WHEN 'followers' THEN followers_ok ELSE direct_ok END;

-- What waits for a profile and its member may read by their role. An index holds
-- all that this needs, unless the role forbids something. Other reasons to miss
-- a post are the same for everybody. This has no SET, so PostgreSQL inlines it.
CREATE FUNCTION fedis.waiting_alerts(profile bigint, cleared bigint, followers_ok boolean, direct_ok boolean)
RETURNS TABLE(id bigint, sender_id bigint) LANGUAGE sql STABLE
BEGIN ATOMIC
    SELECT n.id, n.sender_id FROM fedis.notifications n
    WHERE n.recipient_id = profile AND n.filtered AND n.kind IN ('mention', 'quote') AND n.id > cleared
        AND NOT EXISTS (SELECT FROM fedis.notification_decisions d WHERE d.recipient_id = profile
            AND d.sender_id = n.sender_id AND d.cutoff >= n.id AND d.completed_at IS NULL)
        AND (followers_ok AND direct_ok OR NOT EXISTS (SELECT FROM fedis.posts p
            WHERE p.id = ANY(ARRAY[n.post_id, CASE n.kind WHEN 'quote' THEN n.source_event_id END])
                AND p.deleted_at IS NULL AND NOT fedis.role_reads(p.audience, followers_ok, direct_ok)));
END;

-- How much of what waits from a person a member sees, up to 100, and the latest.
-- A member can have dismissed any number of these entries one by one.
CREATE FUNCTION fedis.request_size(
    member_id bigint, person bigint, profile bigint, cleared bigint, followers_ok boolean, direct_ok boolean
) RETURNS TABLE(pending bigint, latest bigint)
LANGUAGE plpgsql STABLE ROWS 1 SET search_path = pg_catalog, pg_temp SET plan_cache_mode = force_custom_plan AS $$
DECLARE
    upper_id bigint := 9223372036854775807;
    step integer := 400;
    ids bigint[];
BEGIN
    pending := 0;
    LOOP
        ids := ARRAY(SELECT n.id FROM fedis.waiting_alerts(profile, cleared, followers_ok, direct_ok) n
            WHERE n.sender_id = person AND n.id < upper_id ORDER BY n.id DESC LIMIT step);
        SELECT least(100, pending + count(*)), coalesce(latest, max(v.id)) INTO pending, latest
        FROM fedis.member_alerts(member_id, ids) v;
        EXIT WHEN pending = 100 OR cardinality(ids) < step;
        upper_id := ids[step];
        step := least(4 * step, 8192);
    END LOOP;
    RETURN NEXT;
END
$$;

-- The requests a member sees, by the first entry that waits. That entry names
-- the request until somebody decides, so a later one gets another name.
-- Counts stop at 100, as in Mastodon.
CREATE FUNCTION fedis.request_page(member_id bigint, opts jsonb, amount integer)
RETURNS TABLE(id bigint, sender bigint, pending bigint, latest bigint)
LANGUAGE plpgsql STABLE ROWS 40 SET search_path = pg_catalog, pg_temp SET plan_cache_mode = force_custom_plan AS $$
DECLARE
    profile bigint;
    cleared bigint;
    followers_ok boolean;
    direct_ok boolean;
    ascending_page boolean := opts ? 'min_id';
    lower_id bigint := greatest(0, (opts->>'min_id')::bigint, (opts->>'since_id')::bigint);
    upper_id bigint := coalesce((opts->>'max_id')::bigint, 9223372036854775807);
    wanted bigint[] := ARRAY(SELECT jsonb_array_elements_text(opts->'ids')::bigint);
    firsts bigint[];
    senders bigint[];
    done integer := 0;
    step integer := 64;
BEGIN
    SELECT m.account_id, coalesce(k.cleared, 0), coalesce(f.allowed, f.role IN ('manager', 'owner')),
        coalesce(d.allowed, d.role IN ('manager', 'owner'))
    INTO profile, cleared, followers_ok, direct_ok
    FROM fedis.account_memberships m LEFT JOIN fedis.notification_markers k ON k.membership_id = m.id
    CROSS JOIN LATERAL fedis.permission_inputs(m.user_id, m.id, m.account_id, 'read_followers_only') f
    CROSS JOIN LATERAL fedis.permission_inputs(m.user_id, m.id, m.account_id, 'read_direct') d
    WHERE m.id = member_id;
    SELECT array_agg(w.first ORDER BY w.place), array_agg(w.sender_id ORDER BY w.place) INTO firsts, senders FROM (
        SELECT n.sender_id, min(n.id) AS first, CASE WHEN ascending_page THEN min(n.id) ELSE -min(n.id) END AS place
        FROM fedis.waiting_alerts(profile, cleared, followers_ok, direct_ok) n
        GROUP BY n.sender_id HAVING NOT opts ? 'ids' OR bool_or(n.id = ANY(wanted))) w
    WHERE w.first > lower_id AND w.first < upper_id;
    WHILE amount > 0 AND done < cardinality(firsts) LOOP
        FOR id, sender, pending, latest IN
            WITH slice AS MATERIALIZED (
                SELECT s.first, s.person
                FROM unnest(firsts[done + 1:done + step], senders[done + 1:done + step]) s(first, person)
                JOIN fedis.alert_people(profile, senders[done + 1:done + step]) p ON p.id = s.person
                WHERE p.heard IS NOT FALSE
            ), alerts AS MATERIALIZED (
                SELECT s.first, s.person, w.id FROM slice s CROSS JOIN LATERAL (
                    SELECT n.id FROM fedis.waiting_alerts(profile, cleared, followers_ok, direct_ok) n
                    WHERE n.sender_id = s.person
                    ORDER BY n.id DESC LIMIT 100) w
            ), sizes AS MATERIALIZED (
                SELECT a.first, a.person, count(v.id) AS pending, max(v.id) AS latest,
                    count(*) = 100 AND count(v.id) < 100 AS more
                FROM alerts a LEFT JOIN fedis.member_alerts(member_id, ARRAY(SELECT x.id FROM alerts x)) v ON v.id = a.id
                GROUP BY a.first, a.person
            )
            SELECT s.first, s.person, r.pending, r.latest FROM sizes s CROSS JOIN LATERAL (
                SELECT s.pending, s.latest WHERE NOT s.more
                -- Older entries can still be there if the member misses some of these.
                UNION ALL SELECT z.pending, z.latest FROM fedis.request_size(
                    member_id, s.person, profile, cleared, followers_ok, direct_ok) z WHERE s.more) r
            WHERE r.pending > 0 ORDER BY CASE WHEN ascending_page THEN s.first ELSE -s.first END LIMIT amount
        LOOP
            RETURN NEXT;
            amount := amount - 1;
        END LOOP;
        done := done + step;
        -- Whoever has to skip much should not do it in small steps.
        step := least(4 * step, 1024);
    END LOOP;
END
$$;

DROP FUNCTION fedis.notification_requests(bytea, bigint), fedis.decide_notification_request(bytea, bigint, boolean);

CREATE FUNCTION fedis.alert_requests(digest bytea, op text, opts jsonb) RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    member_id bigint;
    profile bigint;
    granted text[];
    rights record;
    senders bigint[];
    result jsonb;
BEGIN
    IF op IN ('accept', 'dismiss') THEN profile := fedis.lock_notification_manager(digest); END IF;
    IF op IN ('set_policy', 'set_flags') THEN result := fedis.set_notification_policy(digest, opts); END IF;
    SELECT t.membership_id, v.scopes INTO member_id, granted
    FROM fedis.verify_token(digest) v JOIN fedis.user_tokens t ON t.token_digest = digest
    WHERE v.account_id IS NOT NULL;
    IF NOT FOUND THEN RETURN QUERY SELECT 401, NULL::text; RETURN; END IF;
    IF (CASE WHEN op IN ('accept', 'dismiss') THEN profile IS NULL
        WHEN op IN ('set_policy', 'set_flags') THEN result IS NULL
        ELSE NOT granted && ARRAY['read', 'read:notifications'] END)
        THEN RETURN QUERY SELECT 403, NULL::text; RETURN; END IF;

    IF op IN ('accept', 'dismiss') THEN
        SELECT array_agg(r.sender ORDER BY r.sender) INTO senders FROM fedis.request_page(member_id, opts, 256) r;
        IF senders IS NULL THEN
            RETURN QUERY SELECT CASE WHEN opts ? 'one' THEN 404 ELSE 200 END, '{}'; RETURN;
        END IF;
        -- A decision covers everything that waits, so nobody makes it blindly.
        SELECT * INTO rights FROM fedis.notification_reader(digest, true);
        IF NOT (rights.followers_ok AND rights.direct_ok) AND EXISTS (
            SELECT FROM unnest(senders) s CROSS JOIN LATERAL fedis.pending_alerts_for(profile, s) n
            JOIN fedis.posts p ON p.id = ANY(ARRAY[n.post_id,
                CASE WHEN n.kind IN ('quote', 'reblog') THEN n.source_event_id END])
            WHERE p.deleted_at IS NULL AND NOT fedis.role_reads(p.audience, rights.followers_ok, rights.direct_ok))
            THEN RETURN QUERY SELECT 403, NULL::text; RETURN; END IF;
        WITH decided AS (
            INSERT INTO fedis.notification_decisions(cutoff, recipient_id, sender_id, accepted)
            SELECT max(n.id), profile, s, op = 'accept'
            FROM unnest(senders) s CROSS JOIN LATERAL fedis.pending_alerts_for(profile, s) n GROUP BY s
            RETURNING cutoff
        )
        SELECT '{}' INTO result FROM (SELECT count(fedis.enqueue('notification_decision', d.cutoff)) FROM decided d) q;
    ELSIF op = 'merged' THEN
        result := jsonb_build_object('merged', NOT EXISTS (SELECT FROM fedis.notification_decisions d
            WHERE d.recipient_id = (SELECT m.account_id FROM fedis.account_memberships m WHERE m.id = member_id)
                AND d.accepted AND d.completed_at IS NULL));
    ELSIF op IN ('policy', 'set_policy', 'flags', 'set_flags') THEN
        -- Version 1 has only yes and no, and nothing about limited accounts.
        SELECT CASE WHEN op LIKE '%flags' THEN (
                SELECT jsonb_object_agg('filter_' || substr(p.key, 5), p.value <> '"accept"')
                FROM jsonb_each(a.notification_policy) p WHERE p.key <> 'for_limited_accounts')
            ELSE a.notification_policy END || jsonb_build_object('summary', (
            SELECT jsonb_build_object('pending_requests_count', count(*),
                'pending_notifications_count', coalesce(sum(r.pending), 0))
            FROM fedis.request_page(member_id, '{}', 100) r)) INTO result
        FROM fedis.account_memberships m JOIN fedis.accounts a ON a.id = m.account_id WHERE m.id = member_id;
    ELSE
        WITH page AS MATERIALIZED (
            SELECT r.*, f.created_at, l.created_at AS updated_at,
                CASE l.kind WHEN 'quote' THEN l.source_event_id ELSE l.post_id END AS target
            FROM fedis.request_page(member_id, opts, coalesce((opts->>'limit')::integer, 1)) r
            JOIN fedis.notifications f ON f.id = r.id JOIN fedis.notifications l ON l.id = r.latest
        )
        SELECT coalesce(jsonb_agg(jsonb_build_object('id', p.id::text, 'created_at', p.created_at,
                'updated_at', p.updated_at, 'notifications_count', p.pending::text,
                'account', fedis.author_card(p.sender), 'last_status', s.payload::jsonb)
                ORDER BY p.id DESC), '[]') INTO result
        FROM page p LEFT JOIN fedis.status_batch(ARRAY(SELECT target FROM page), digest, 'read:notifications'::text) s
            ON s.post_id = p.target;
        IF op = 'show' THEN
            IF result = '[]' THEN RETURN QUERY SELECT 404, NULL::text; RETURN; END IF;
            result := result->0;
        END IF;
    END IF;
    RETURN QUERY SELECT 200, result::text;
END
$$;

REVOKE ALL ON FUNCTION fedis.role_reads(text, boolean, boolean),
    fedis.waiting_alerts(bigint, bigint, boolean, boolean),
    fedis.request_size(bigint, bigint, bigint, bigint, boolean, boolean), fedis.request_page(bigint, jsonb, integer),
    fedis.alert_requests(bytea, text, jsonb), fedis.set_notification_policy(bytea, jsonb)
    FROM PUBLIC, fedis_runtime;
GRANT EXECUTE ON FUNCTION fedis.alert_requests(bytea, text, jsonb) TO fedis_runtime;
