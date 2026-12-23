CREATE FUNCTION fedis.account_lists(digest bytea, subject bigint, lo bigint, hi bigint,
    newer boolean, amount integer)
RETURNS TABLE(candidate bigint, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    SELECT l.id, jsonb_build_object('id',l.id::text,'title',l.title,
        'exclusive',l.exclusive,'replies_policy',l.replies_policy)::text
    FROM fedis.verify_token(digest) v JOIN fedis.lists l ON l.owner_id=v.account_id
    WHERE 'read'=ANY(v.scopes) AND amount BETWEEN 1 AND 40
      AND l.id>lo AND (hi IS NULL OR l.id<hi)
      AND (subject IS NULL OR (fedis.profile_card(subject,digest,'read:accounts') IS NOT NULL AND EXISTS (
          SELECT FROM fedis.list_members m
          JOIN fedis.local_follows f ON f.follower=m.owner_id AND f.followed=m.author_id AND f.active
          WHERE m.owner_id=l.owner_id AND m.list_id=l.id AND m.author_id=subject)))
    ORDER BY CASE WHEN newer THEN l.id END, l.id DESC LIMIT amount;
END;

CREATE FUNCTION fedis.list_accounts(digest bytea, target bigint, lo bigint, hi bigint,
    newer boolean, amount integer)
RETURNS TABLE(candidate bigint, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    SELECT m.author_id, fedis.profile_card(m.author_id,digest,'read:accounts')
    FROM fedis.verify_token(digest) v
    JOIN fedis.list_members m ON m.owner_id=v.account_id AND m.list_id=target
    JOIN fedis.local_follows f ON f.follower=m.owner_id AND f.followed=m.author_id AND f.active
    WHERE 'read'=ANY(v.scopes) AND amount BETWEEN 1 AND 40
      AND m.author_id>lo AND (hi IS NULL OR m.author_id<hi)
    ORDER BY CASE WHEN newer THEN m.author_id END, m.author_id DESC LIMIT amount;
END;

REVOKE ALL ON FUNCTION fedis.account_lists(bytea,bigint,bigint,bigint,boolean,integer),
    fedis.list_accounts(bytea,bigint,bigint,bigint,boolean,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.account_lists(bytea,bigint,bigint,bigint,boolean,integer),
    fedis.list_accounts(bytea,bigint,bigint,bigint,boolean,integer) TO fedis_runtime;
