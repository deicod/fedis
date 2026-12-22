-- A missing row closes the subscription. A null author suppresses just this
-- event. A null target probes authorization without disclosing any post.
CREATE FUNCTION fedis.live_view(digest bytea, wanted bigint, target bigint, revision bigint)
RETURNS TABLE(member bigint, removed boolean, author bigint, audience_name text,
    viewer bigint, addressed boolean, following boolean, blocked boolean,
    followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT v.account_id, t.membership_id
        FROM fedis.verify_token(digest) v
        JOIN fedis.user_tokens t ON t.token_digest=digest
        WHERE v.scopes && ARRAY['read','read:statuses']
          AND (wanted IS NULL OR fedis.owns_list(digest,wanted))
    ), eligible AS (
        SELECT p.id,p.author_id,p.deleted_at IS NOT NULL AS gone
        FROM reader r JOIN fedis.posts p ON p.id=target AND p.version=revision
        JOIN fedis.accounts a ON a.id=p.author_id AND NOT a.suspended
        WHERE NOT EXISTS (SELECT FROM fedis.local_blocks b
            WHERE (b.blocker,b.blocked) IN ((r.account_id,p.author_id),(p.author_id,r.account_id)))
        AND CASE WHEN wanted IS NULL THEN
            p.author_id=r.account_id OR (
                NOT EXISTS (SELECT FROM fedis.list_members m JOIN fedis.lists l ON l.id=m.list_id
                    WHERE m.owner_id=r.account_id AND m.author_id=p.author_id AND l.exclusive)
                AND (EXISTS (SELECT FROM fedis.local_follows f WHERE f.follower=r.account_id
                            AND f.followed=p.author_id AND f.active)
                    OR (p.audience='public' AND EXISTS (SELECT FROM fedis.post_tags t
                        JOIN fedis.tag_follows h USING(tag)
                        WHERE t.post_id=p.id AND h.account_id=r.account_id))
                    -- Tags are erased on deletion. Require proof of actual
                    -- delivery on this subscription in the writer.
                    OR p.deleted_at IS NOT NULL))
        ELSE (p.deleted_at IS NOT NULL OR p.audience IN ('public','unlisted','followers'))
            AND EXISTS (SELECT FROM fedis.list_members m JOIN fedis.local_follows f
                ON f.follower=m.owner_id AND f.followed=m.author_id AND f.active
                WHERE m.owner_id=r.account_id AND m.list_id=wanted AND m.author_id=p.author_id)
        END
    )
    SELECT r.membership_id, coalesce(e.gone,false),
        CASE WHEN e.gone THEN e.author_id ELSE s.author END,
        s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
        s.followers_access,s.direct_access,s.payload
    FROM reader r LEFT JOIN eligible e ON true
    LEFT JOIN LATERAL fedis.status_batch(ARRAY[e.id],digest) s ON e.id IS NOT NULL;
END;
REVOKE ALL ON FUNCTION fedis.live_view(bytea,bigint,bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.live_view(bytea,bigint,bigint,bigint) TO fedis_runtime;
