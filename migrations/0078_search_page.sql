CREATE INDEX search_mentions ON fedis.post_recipients(account_id,post_id) WHERE mentioned;
CREATE INDEX search_votes ON fedis.ballots(voter,poll_id);
CREATE INDEX search_boosts ON fedis.posts(author_id,boost_of_id)
    WHERE boost_of_id IS NOT NULL AND deleted_at IS NULL;

-- Keep vectors and relationship provenance private. Search the two paths
-- separately so public matches can use the partial GIN index.
CREATE FUNCTION fedis.search_page(digest bytea, scope text, words text, amount integer, skipped integer)
RETURNS TABLE(post_id bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT v.account_id AS actor, fedis.interaction_reader(digest) AS manager
        FROM fedis.verify_token(digest) v
        WHERE v.account_id IS NOT NULL AND 'read'=ANY(v.scopes)
          AND amount BETWEEN 1 AND 40 AND skipped BETWEEN 0 AND 1000
          AND octet_length(words)<=1024
    ), library AS (
        SELECT p.id FROM fedis.posts p
        WHERE p.author_id=(SELECT actor FROM reader) AND p.deleted_at IS NULL AND p.boost_of_id IS NULL
        UNION ALL
        SELECT r.post_id FROM fedis.post_recipients r
        WHERE r.account_id=(SELECT actor FROM reader) AND r.mentioned
        UNION ALL
        SELECT i.post_id FROM fedis.interactions i WHERE i.account_id=(SELECT manager FROM reader)
        UNION ALL
        SELECT b.boost_of_id FROM fedis.posts b
        WHERE b.author_id=(SELECT manager FROM reader) AND b.deleted_at IS NULL AND b.boost_of_id IS NOT NULL
        UNION ALL
        SELECT q.post_id FROM fedis.ballots b JOIN fedis.polls q ON q.id=b.poll_id
        WHERE b.voter=(SELECT manager FROM reader)
    ), matches AS (
        SELECT l.id FROM library l JOIN fedis.post_search d ON d.post_id=l.id
        WHERE scope IN ('both','library') AND NOT d.oversized
          AND ((scope='library' AND words='') OR d.terms @@ plainto_tsquery('simple',words))
        UNION
        SELECT d.post_id FROM fedis.public_search d
        WHERE scope IN ('both','public') AND d.terms @@ plainto_tsquery('simple',words)
    ), page AS MATERIALIZED (
        SELECT m.id FROM reader r CROSS JOIN matches m
        WHERE EXISTS (SELECT FROM fedis.visible_posts(ARRAY[m.id],digest) v WHERE v.viewer=r.actor)
        ORDER BY m.id DESC LIMIT greatest(0,least(amount,40)) OFFSET greatest(0,least(skipped,1000))
    )
    SELECT s.* FROM fedis.status_batch(ARRAY(SELECT id FROM page),digest) s
    ORDER BY s.post_id DESC;
END;
REVOKE ALL ON FUNCTION fedis.search_page(bytea,text,text,integer,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.search_page(bytea,text,text,integer,integer) TO fedis_runtime;
