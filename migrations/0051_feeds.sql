CREATE INDEX public_posts ON fedis.posts(id DESC)
    WHERE deleted_at IS NULL AND audience='public';

CREATE FUNCTION fedis.profile_visible(target bigint, digest bytea)
RETURNS boolean LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT EXISTS (
        SELECT FROM fedis.accounts a
        WHERE a.id=target AND NOT a.suspended AND a.kind IN ('local','remote')
          AND (digest IS NULL OR EXISTS (
              SELECT FROM fedis.verify_token(digest) v
              WHERE v.scopes && ARRAY['read','read:statuses']
                AND NOT EXISTS (SELECT FROM fedis.local_blocks b
                    WHERE (b.blocker,b.blocked) IN ((v.account_id,target),(target,v.account_id)))
          ))
    );
END;
REVOKE ALL ON FUNCTION fedis.profile_visible(bigint,bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.profile_visible(bigint,bytea) TO fedis_runtime;

-- NULL target means public discovery. Exclude inaccessible posts before LIMIT
-- so a long run of restricted posts cannot truncate the visible feed.
CREATE FUNCTION fedis.feed_page(digest bytea, lo bigint, hi bigint, newer boolean,
    amount integer, target bigint, origin text)
RETURNS TABLE(candidate bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT v.account_id AS actor, coalesce(f.allowed,f.role IN ('manager','owner')) AS followers_ok
        FROM fedis.verify_token(digest) v
        JOIN fedis.user_tokens t ON t.token_digest=digest
        JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=v.account_id
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_followers_only') f
        WHERE v.scopes && ARRAY['read','read:statuses']
        UNION ALL SELECT NULL::bigint,false WHERE digest IS NULL
    ), batch AS MATERIALIZED (
        SELECT p.id FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id CROSS JOIN reader r
        WHERE p.deleted_at IS NULL AND p.id>lo AND (hi IS NULL OR p.id<hi)
          AND NOT a.suspended AND a.kind IN ('local','remote') AND (origin IS NULL OR a.kind=origin)
          AND NOT EXISTS (SELECT FROM fedis.local_blocks b
              WHERE (b.blocker,b.blocked) IN ((r.actor,a.id),(a.id,r.actor)))
          AND ((target IS NULL AND p.audience='public') OR
               (p.author_id=target AND (p.audience IN ('public','unlisted') OR
                  (p.audience='followers' AND r.followers_ok AND
                     (r.actor=target OR EXISTS (SELECT FROM fedis.local_follows
                         WHERE follower=r.actor AND followed=target AND active)
                      OR EXISTS (SELECT FROM fedis.post_recipients
                         WHERE post_id=p.id AND account_id=r.actor))))))
        ORDER BY CASE WHEN newer THEN p.id END, p.id DESC
        LIMIT CASE WHEN amount BETWEEN 1 AND 40 THEN amount ELSE 0 END
    )
    SELECT s.* FROM fedis.status_batch(ARRAY(SELECT id FROM batch),digest) s
    ORDER BY CASE WHEN newer THEN s.post_id END, s.post_id DESC;
END;
REVOKE ALL ON FUNCTION fedis.feed_page(bytea,bigint,bigint,boolean,integer,bigint,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.feed_page(bytea,bigint,bigint,boolean,integer,bigint,text) TO fedis_runtime;
