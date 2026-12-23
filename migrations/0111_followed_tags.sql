-- Keep the normalized (account_id, tag) key for idempotent follows.
ALTER TABLE fedis.tag_follows ADD COLUMN follow_id bigint GENERATED ALWAYS AS IDENTITY;
CREATE UNIQUE INDEX followed_tags_page ON fedis.tag_follows(account_id,follow_id);

CREATE FUNCTION fedis.followed_tags(digest bytea, lo bigint, hi bigint,
    newer boolean, amount integer)
RETURNS TABLE(candidate bigint, name text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    SELECT f.follow_id, f.tag
    FROM fedis.tag_follows f
    WHERE f.account_id=(SELECT v.account_id FROM fedis.verify_token(digest) v
        WHERE v.scopes && ARRAY['read','read:follows','follow'])
      AND amount BETWEEN 1 AND 40 AND f.follow_id>lo AND (hi IS NULL OR f.follow_id<hi)
    ORDER BY CASE WHEN newer THEN f.follow_id END, f.follow_id DESC LIMIT amount;
END;
REVOKE ALL ON FUNCTION fedis.followed_tags(bytea,bigint,bigint,boolean,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.followed_tags(bytea,bigint,bigint,boolean,integer) TO fedis_runtime;
