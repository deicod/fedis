ALTER TABLE fedis.deliveries
    DROP CONSTRAINT deliveries_check,
    ADD COLUMN flag boolean CHECK (flag),
    ADD CHECK (num_nonnulls(event,message,reply,retirement,like_message,quote_request,vote,flag)=1);

-- Pin the exact disclosure. Losing the submitting grant cancels pending work.
CREATE TABLE fedis.report_flags (
    delivery bigint PRIMARY KEY REFERENCES fedis.deliveries,
    report_id bigint NOT NULL REFERENCES fedis.reports,
    digest bytea REFERENCES fedis.user_tokens ON DELETE SET NULL,
    recipient text NOT NULL,
    objects text[] NOT NULL,
    comment text,
    UNIQUE (report_id,recipient)
);
CREATE INDEX report_flags_grant ON fedis.report_flags(digest);
REVOKE ALL ON fedis.report_flags FROM PUBLIC, fedis_runtime, fedis_operator;

-- One personal inbox per domain. Only the target origin may receive the
-- comment or restricted references. Never expand a boost to its evidence.
CREATE FUNCTION fedis.flag_routes(case_id bigint, bearer bytea)
RETURNS TABLE(recipient text, inbox text, objects text[], comment text)
LANGUAGE sql STABLE STRICT SET search_path = pg_catalog, pg_temp AS $$
    WITH subject AS (
        SELECT r.*,i.actor_uri,split_part(i.actor_uri,'/',3) AS host,
            CASE WHEN 'write'=ANY(v.scopes) THEN 'write' ELSE 'write:reports' END AS scope
        FROM fedis.reports r
        JOIN fedis.account_ids i ON i.id=r.target
        JOIN fedis.accounts a ON a.id=r.target AND NOT a.suspended
        JOIN fedis.remote_actors remote ON remote.account_id=r.target
        JOIN fedis.user_tokens t ON t.membership_id=r.membership_id AND t.token_digest=bearer
        JOIN fedis.account_memberships m ON m.id=t.membership_id
        JOIN fedis.verify_token(bearer) v ON v.account_id=r.reporter
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,r.reporter,'submit_reports') perm
        WHERE r.id=case_id AND v.scopes && ARRAY['write','write:reports']
          AND coalesce(perm.allowed,perm.role IN ('manager','owner'))
          AND NOT EXISTS (SELECT FROM fedis.local_blocks
              WHERE (blocker,blocked) IN ((r.reporter,r.target),(r.target,r.reporter)))
    ), selected AS (
        SELECT * FROM fedis.report_posts WHERE report_id=case_id AND selected
    ), live AS (
        SELECT p.* FROM subject s
        CROSS JOIN LATERAL fedis.visible_posts(ARRAY(SELECT post_id FROM selected),bearer,s.scope) v
        JOIN selected e ON e.post_id=v.post_id
        JOIN fedis.posts p ON p.id=e.post_id AND p.version=e.revision
        WHERE v.author=s.target AND p.object_uri=e.evidence->>'uri'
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
        JOIN fedis.accounts a ON a.id=i.id AND NOT a.suspended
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
REVOKE ALL ON FUNCTION fedis.flag_routes(bigint,bytea) FROM PUBLIC;

CREATE FUNCTION fedis.submit_report(digest bytea, subject bigint, statuses bigint[],
    reason text, kind text, rules_requested bigint[], forwarding boolean, domains text[])
RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout='1s' AS $$
DECLARE
    route record;
    item bigint;
    result jsonb;
BEGIN
    SELECT r.code,r.payload INTO code,payload
        FROM fedis.submit_report(digest,subject,statuses,reason,kind,rules_requested) r;
    IF code=200 AND forwarding THEN
        result := payload::jsonb;
        FOR route IN SELECT * FROM fedis.flag_routes((result->>'id')::bigint,digest)
            WHERE CASE WHEN domains IS NULL THEN comment IS NOT NULL
                       ELSE split_part(recipient,'/',3)=ANY(domains) END
            ORDER BY inbox
        LOOP
            INSERT INTO fedis.deliveries(inbox,flag) VALUES(route.inbox,true) RETURNING id INTO item;
            INSERT INTO fedis.report_flags VALUES(item,(result->>'id')::bigint,digest,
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
REVOKE ALL ON FUNCTION fedis.submit_report(bytea,bigint,bigint[],text,text,bigint[],boolean,text[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.submit_report(bytea,bigint,bigint[],text,text,bigint[],boolean,text[]) TO fedis_runtime;

ALTER FUNCTION fedis.delivery_target(bigint,bigint,bigint) RENAME TO nonflag_target;
REVOKE ALL ON FUNCTION fedis.nonflag_target(bigint,bigint,bigint) FROM fedis_runtime;
CREATE FUNCTION fedis.delivery_target(job bigint, token bigint, item bigint)
RETURNS TABLE(author text, actor text, inbox text, activity text, payload text, remaining bigint)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT * FROM fedis.nonflag_target(job,token,item)
    UNION ALL
    SELECT sender,f.recipient,d.inbox,uri,
        jsonb_strip_nulls(jsonb_build_object('@context','https://www.w3.org/ns/activitystreams',
            'type','Flag','id',uri,'actor',sender,'object',f.objects,'content',f.comment))::text,
        floor(extract(epoch FROM j.lease_until-statement_timestamp())*1000)::bigint
    FROM fedis.jobs j
    JOIN fedis.delivery_origins o ON o.id=j.work_id
    JOIN fedis.deliveries d ON d.id=o.current_delivery AND d.origin=o.authority
    JOIN fedis.report_flags f ON f.delivery=d.id
    JOIN LATERAL fedis.flag_routes(f.report_id,f.digest) r ON r.recipient=f.recipient
        AND r.inbox=d.inbox AND r.objects=f.objects AND r.comment IS NOT DISTINCT FROM f.comment
    CROSS JOIN (SELECT 'https://'||domain||'/actor' AS sender FROM fedis.instance WHERE singleton) local_actor
    CROSS JOIN LATERAL (SELECT sender||'#flags/'||d.id AS uri) activity_id
    WHERE j.id=job AND j.kind='deliver' AND j.generation=token AND j.lease_until>statement_timestamp()
      AND d.id=item AND d.outcome='pending'
$$;
REVOKE ALL ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) FROM PUBLIC, fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) TO fedis_runtime;
