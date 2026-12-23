-- A replacement gets a fresh page key. Decisions still use the pair's generation.
ALTER TABLE fedis.local_follows ADD COLUMN page_id bigint GENERATED ALWAYS AS IDENTITY;
CREATE UNIQUE INDEX pending_by_target ON fedis.local_follows(followed,page_id) WHERE NOT active;

CREATE FUNCTION fedis.follow_requests(digest bytea, lo bigint, hi bigint,
    newer boolean, amount integer)
RETURNS TABLE(candidate bigint, payload text)
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan AS $$
DECLARE
    target bigint;
BEGIN
    SELECT v.account_id INTO target FROM fedis.verify_token(digest) v
    JOIN fedis.user_tokens t ON t.token_digest=digest
    JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=v.account_id
    CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,v.account_id,'manage_follows') p
    WHERE v.scopes && ARRAY['read','read:follows','follow']
      AND coalesce(p.allowed,p.role IN ('manager','owner'));
    IF NOT FOUND THEN RAISE insufficient_privilege; END IF;

    -- The public card checks suspension and handle ownership. Check both
    -- block directions here since a narrow follow grant cannot read profiles.
    RETURN QUERY
    SELECT f.page_id, CASE WHEN NOT EXISTS (SELECT FROM fedis.local_blocks
        WHERE (blocker,blocked) IN ((target,f.follower),(f.follower,target)))
        THEN fedis.profile_card(f.follower,NULL,NULL) END
    FROM fedis.local_follows f
    WHERE f.followed=target AND NOT f.active AND amount BETWEEN 1 AND 40
      AND f.page_id>lo AND (hi IS NULL OR f.page_id<hi)
    ORDER BY CASE WHEN newer THEN f.page_id END, f.page_id DESC LIMIT amount;
END
$$;
REVOKE ALL ON FUNCTION fedis.follow_requests(bytea,bigint,bigint,boolean,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.follow_requests(bytea,bigint,bigint,boolean,integer) TO fedis_runtime;
