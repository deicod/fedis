-- Leave out boosts of posts the reader cannot see before the page limit. So far
-- status_batch dropped them afterwards, and 160 in a row ended a profile. The
-- conditions are those of visible_posts, which still checks what remains.
CREATE OR REPLACE FUNCTION fedis.feed_page(digest bytea, lo bigint, hi bigint, newer boolean,
    amount integer, target bigint, origin text, hashtag text,
    no_replies boolean, only_media boolean, no_boosts boolean, no_quotes boolean)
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
          AND (NOT no_replies OR p.answers_others IS NOT TRUE) AND (NOT only_media OR p.has_media)
          AND (NOT no_boosts OR p.boost_of_id IS NULL)
          AND (p.boost_of_id IS NULL OR EXISTS (
              SELECT FROM fedis.posts o JOIN fedis.accounts w ON w.id=o.author_id
              JOIN fedis.account_ids i ON i.id=w.id
              WHERE o.id=p.boost_of_id AND o.deleted_at IS NULL AND o.boost_of_id IS NULL
                AND o.audience IN ('public','unlisted') AND NOT w.suspended
                AND NOT EXISTS (SELECT FROM fedis.local_blocks b
                    WHERE (b.blocker,b.blocked) IN ((r.actor,w.id),(w.id,r.actor)))
                -- effective_accounts would check the domain of every account first.
                AND (w.kind='local' OR NOT (SELECT d.suspended
                    FROM fedis.domain_limits(fedis.origin_host(i.actor_uri)) d))))
          AND (NOT no_quotes OR NOT EXISTS (
              SELECT FROM fedis.post_quotes q WHERE q.post_id IN (p.id,p.boost_of_id)))
          AND (hashtag IS NULL OR (p.audience='public' AND EXISTS (
              SELECT FROM fedis.post_tags t WHERE t.post_id=p.id AND t.tag=fedis.tag_name(hashtag))))
          AND NOT a.suspended AND a.kind IN ('local','remote') AND (origin IS NULL OR a.kind=origin)
          AND NOT EXISTS (SELECT FROM fedis.local_blocks b
              WHERE (b.blocker,b.blocked) IN ((r.actor,a.id),(a.id,r.actor)))
          AND ((target IS NULL AND p.audience='public' AND fedis.discoverable_by(a.id,r.actor)
                 AND NOT EXISTS (SELECT FROM fedis.posts o WHERE o.id=p.boost_of_id
                    AND NOT fedis.discoverable_by(o.author_id,r.actor))) OR
               (p.author_id=target AND (p.audience IN ('public','unlisted') OR
                  (p.audience='followers' AND r.followers_ok AND
                     (r.actor=target OR EXISTS (SELECT FROM fedis.local_follows
                         WHERE follower=r.actor AND followed=target AND active)
                      OR EXISTS (SELECT FROM fedis.post_recipients
                         WHERE post_id=p.id AND account_id=r.actor))))))
        ORDER BY CASE WHEN newer THEN p.id END, p.id DESC
        LIMIT CASE WHEN amount BETWEEN 1 AND 40 THEN amount ELSE 0 END
    )
    SELECT b.id,s.author,s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
           s.followers_access,s.direct_access,s.payload
    FROM batch b LEFT JOIN fedis.status_batch(ARRAY(SELECT id FROM batch),digest) s
      ON b.id=s.post_id
    ORDER BY CASE WHEN newer THEN b.id END, b.id DESC;
END;
