-- A hashtag has a page before anybody has used it. An invalid name has none.
CREATE FUNCTION fedis.tag_state(digest bytea, raw text)
RETURNS TABLE(name text, following boolean)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    SELECT n.name, EXISTS (SELECT FROM fedis.verify_token(digest) v
        JOIN fedis.tag_follows f ON f.account_id=v.account_id
        WHERE f.tag=n.name AND v.scopes && ARRAY['read','read:follows','follow'])
    FROM (SELECT fedis.tag_name(raw) AS name) n WHERE n.name IS NOT NULL;
END;
REVOKE ALL ON FUNCTION fedis.tag_state(bytea,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.tag_state(bytea,text) TO fedis_runtime;

-- Find a copy by the address of its page here. Its author has to match, and
-- the reader needs the same access as for its own address.
CREATE FUNCTION fedis.copied_post(digest bytea, post bigint, acct text)
RETURNS text
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    SELECT s.payload FROM fedis.posts p
    JOIN fedis.remote_actors r ON r.account_id=p.author_id AND r.handle=acct
    CROSS JOIN LATERAL fedis.resolved_search(digest,NULL,p.object_uri,false,false) s(payload)
    WHERE p.id=post;
END;
REVOKE ALL ON FUNCTION fedis.copied_post(bytea,bigint,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.copied_post(bytea,bigint,text) TO fedis_runtime;
