-- One snapshot for grant, reader facts and content. Restrict the runtime
-- role at the database boundary as well as applying posts::can_read in Rust.
CREATE FUNCTION fedis.status_lookup(target bigint, digest bytea)
RETURNS TABLE(author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean,
    payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH reader AS (
        SELECT m.account_id AS actor,
            coalesce(f.allowed,f.role IN ('manager','owner')) AS followers_ok,
            coalesce(d.allowed,d.role IN ('manager','owner')) AS direct_ok
        FROM fedis.verify_token(digest) v
        JOIN fedis.user_tokens t ON t.token_digest=digest
        JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=v.account_id
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_followers_only') f
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_direct') d
        WHERE v.scopes && ARRAY['read','read:statuses']
        UNION ALL
        SELECT NULL::bigint,false,false WHERE digest IS NULL
    ), facts AS (
        SELECT p.*, a.username, r.*,
            EXISTS (SELECT FROM fedis.post_recipients
                    WHERE post_id=p.id AND account_id=r.actor) AS recipient,
            EXISTS (SELECT FROM fedis.local_follows
                    WHERE follower=r.actor AND followed=p.author_id AND active) AS follows,
            EXISTS (SELECT FROM fedis.local_blocks b
                    WHERE (b.blocker,b.blocked) IN ((r.actor,p.author_id),(p.author_id,r.actor))) AS denied
        FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
        CROSS JOIN reader r
        WHERE p.id=target AND p.deleted_at IS NULL AND NOT a.suspended
    )
    SELECT author_id,audience,actor,recipient,follows,denied,followers_ok,direct_ok,
        json_build_object('id',id::text,'uri',object_uri,'url',url,
            'account',json_build_object('id',author_id::text,'username',username),
            'created_at',published_at,'edited_at',edited_at,'content',content_html,
            'spoiler_text',spoiler_text,'sensitive',sensitive,'language',language)::text
    FROM facts
    WHERE NOT denied AND CASE audience
        WHEN 'public' THEN true
        WHEN 'unlisted' THEN true
        WHEN 'followers' THEN followers_ok AND (actor=author_id OR recipient OR follows)
        WHEN 'direct' THEN direct_ok AND (actor=author_id OR recipient)
        WHEN 'limited' THEN direct_ok AND (actor=author_id OR recipient)
        ELSE false END;
END;
REVOKE ALL ON FUNCTION fedis.status_lookup(bigint,bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.status_lookup(bigint,bytea) TO fedis_runtime;
