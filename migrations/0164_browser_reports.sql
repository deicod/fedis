-- The bearer of a browser lasts an hour, but another server can need longer to
-- accept a Flag. One from the web client belongs to the signed-in browser
-- instead, like its alerts. Apps keep theirs with their token.
ALTER TABLE fedis.report_flags
    ADD COLUMN grant_id bigint REFERENCES fedis.browser_grants ON DELETE SET NULL,
    ADD CONSTRAINT one_sender CHECK (num_nonnulls(digest, grant_id) <= 1);
UPDATE fedis.report_flags f SET grant_id = t.grant_id, digest = NULL
    FROM fedis.issued_tokens t WHERE t.token_digest = f.digest AND t.grant_id IS NOT NULL;
CREATE INDEX report_flags_browser ON fedis.report_flags(grant_id);

-- Whoever reports somebody often blocks that person right afterwards. That
-- withdraws nothing, so only a block by the reported person cancels a Flag. The
-- block also ends the follow that had shown posts to followers.
DROP FUNCTION fedis.flag_routes(bigint, bytea);
CREATE FUNCTION fedis.flag_routes(case_id bigint, bearer bytea, web bigint)
RETURNS TABLE(recipient text, inbox text, objects text[], comment text)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp AS $$
    WITH subject AS (
        SELECT r.*,i.actor_uri,split_part(i.actor_uri,'/',3) AS host,
            coalesce(f.allowed,f.role IN ('manager','owner')) AS followers_ok,
            coalesce(d.allowed,d.role IN ('manager','owner')) AS direct_ok,
            EXISTS (SELECT FROM fedis.local_blocks
                WHERE blocker=r.reporter AND blocked=r.target) AS parted
        FROM fedis.reports r
        JOIN fedis.account_ids i ON i.id=r.target
        JOIN fedis.effective_accounts a ON a.id=r.target AND NOT a.suspended
        JOIN fedis.remote_actors remote ON remote.account_id=r.target
        JOIN fedis.account_memberships m ON m.id=r.membership_id AND m.account_id=r.reporter
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,r.reporter,'submit_reports') perm
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,r.reporter,'read_followers_only') f
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,r.reporter,'read_direct') d
        WHERE r.id=case_id AND coalesce(perm.allowed,perm.role IN ('manager','owner'))
          AND (EXISTS (SELECT FROM fedis.browser_grants g WHERE g.id=web AND g.user_id=m.user_id
                  AND least(g.idle_until,g.ends_at)>statement_timestamp())
            OR EXISTS (SELECT FROM fedis.user_tokens t CROSS JOIN LATERAL fedis.verify_token(bearer) v
                WHERE t.token_digest=bearer AND t.membership_id=m.id AND v.account_id=r.reporter
                  AND v.scopes && ARRAY['write','write:reports']))
          AND NOT EXISTS (SELECT FROM fedis.local_blocks
              WHERE blocker=r.target AND blocked=r.reporter)
    ), selected AS (
        SELECT * FROM fedis.report_posts WHERE report_id=case_id AND selected
    ), live AS (
        SELECT p.* FROM subject s CROSS JOIN selected e
        JOIN fedis.posts p ON p.id=e.post_id AND p.version=e.revision AND p.deleted_at IS NULL
        WHERE p.author_id=s.target AND p.object_uri=e.evidence->>'uri'
          AND (EXISTS (SELECT FROM fedis.alert_posts(s.reporter,ARRAY[p.id],s.followers_ok,s.direct_ok))
            OR (s.parted AND s.followers_ok AND p.audience='followers'))
          -- What a boost shows belongs to somebody else.
          AND (p.boost_of_id IS NULL OR EXISTS (
              SELECT FROM fedis.posts o
              JOIN fedis.effective_accounts a ON a.id=o.author_id AND NOT a.suspended
              WHERE o.id=p.boost_of_id AND o.deleted_at IS NULL AND o.boost_of_id IS NULL
                AND o.audience IN ('public','unlisted') AND (o.author_id=s.target OR NOT EXISTS (
                    SELECT FROM fedis.local_blocks
                    WHERE (blocker,blocked) IN ((s.reporter,o.author_id),(o.author_id,s.reporter))))))
    ), destinations AS (
        SELECT s.target AS peer,ARRAY[s.actor_uri] ||
            ARRAY(SELECT object_uri FROM live ORDER BY id) AS refs,s.comment
        FROM subject s WHERE (SELECT count(*) FROM live)=(SELECT count(*) FROM selected)
        UNION ALL
        SELECT min(parent.author_id),ARRAY[s.actor_uri] || array_agg(p.object_uri ORDER BY p.id),NULL
        FROM subject s CROSS JOIN live p
        JOIN fedis.posts parent ON parent.object_uri=p.reply_to_uri AND parent.deleted_at IS NULL
        JOIN fedis.remote_actors remote ON remote.account_id=parent.author_id
        JOIN fedis.account_ids i ON i.id=parent.author_id
        JOIN fedis.effective_accounts a ON a.id=i.id AND NOT a.suspended
        WHERE p.audience='public' AND split_part(i.actor_uri,'/',3)<>s.host
          AND NOT EXISTS (SELECT FROM fedis.local_blocks
              WHERE (blocker,blocked) IN ((s.reporter,i.id),(i.id,s.reporter)))
        GROUP BY s.actor_uri,split_part(i.actor_uri,'/',3)
    )
    SELECT i.actor_uri,r.inbox,d.refs,d.comment FROM destinations d
    JOIN fedis.account_ids i ON i.id=d.peer
    JOIN fedis.remote_actors r ON r.account_id=d.peer
    WHERE starts_with(r.inbox,'https://'||split_part(i.actor_uri,'/',3)||'/')
$$;
REVOKE ALL ON FUNCTION fedis.flag_routes(bigint,bytea,bigint) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.submit_report(digest bytea, subject bigint, statuses bigint[],
    reason text, kind text, rules_requested bigint[], forwarding boolean, domains text[])
RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout='1s' AS $$
DECLARE
    web bigint;
    route record;
    item bigint;
    result jsonb;
BEGIN
    IF forwarding THEN
        -- Signing in and out locks the user, the browser and then its bearers.
        PERFORM fedis.lock_profiles(digest,ARRAY[subject]);
        SELECT t.grant_id INTO web FROM fedis.user_tokens t WHERE t.token_digest=digest;
        PERFORM FROM fedis.users u JOIN fedis.browser_grants g ON g.user_id=u.id
            WHERE g.id=web FOR SHARE OF u;
        PERFORM FROM fedis.browser_grants g WHERE g.id=web FOR KEY SHARE;
    END IF;
    SELECT r.code,r.payload INTO code,payload
        FROM fedis.submit_report(digest,subject,statuses,reason,kind,rules_requested) r;
    IF code=200 AND forwarding THEN
        result := payload::jsonb;
        FOR route IN SELECT * FROM fedis.flag_routes((result->>'id')::bigint,digest,web)
            WHERE CASE WHEN domains IS NULL THEN comment IS NOT NULL
                       ELSE split_part(recipient,'/',3)=ANY(domains) END
            ORDER BY inbox
        LOOP
            INSERT INTO fedis.deliveries(inbox,flag) VALUES(route.inbox,true) RETURNING id INTO item;
            INSERT INTO fedis.report_flags(delivery,report_id,digest,grant_id,recipient,objects,comment)
                VALUES(item,(result->>'id')::bigint,CASE WHEN web IS NULL THEN digest END,web,
                    route.recipient,route.objects,route.comment);
            IF route.comment IS NOT NULL THEN
                result := result || '{"forwarded":true}'::jsonb;
            END IF;
        END LOOP;
        payload := result::text;
    END IF;
    RETURN NEXT;
END
$$;

DO $$
DECLARE
    target regprocedure := 'fedis.ordinary_target(bigint,bigint,bigint)';
    definition text := pg_get_functiondef(target);
    anchor text := 'fedis.flag_routes(f.report_id,f.digest)';
BEGIN
    IF strpos(definition, anchor) = 0 THEN RAISE EXCEPTION 'unexpected ordinary_target'; END IF;
    EXECUTE replace(definition, anchor, 'fedis.flag_routes(f.report_id,f.digest,f.grant_id)');
END
$$;
