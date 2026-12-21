#!/usr/bin/env bash
# Synthetic search workload. No network or external data.
set -euo pipefail

docker run --rm -i --network none --user postgres --cpus 2 --memory 2g \
    --tmpfs /tmp:size=1024m,mode=1777 postgres:19 bash -seu <<'CONTAINER'
export PGDATA=/tmp/data PGHOST=/tmp
initdb --locale=C.UTF-8 --encoding=UTF8 --auth-local=trust --auth-host=reject >/dev/null
pg_ctl -o "-k /tmp -c listen_addresses=''" -l /tmp/server.log -w start
trap 'pg_ctl -w -m fast stop' EXIT

psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
SHOW server_version;
SET jit = off;
SET max_parallel_workers_per_gather = 0;
SET plpgsql.check_asserts = on;

-- Each author is local, so every original has a library entry for its author.
CREATE TABLE authors (id bigint PRIMARY KEY, indexable boolean NOT NULL);
CREATE TABLE posts (
    id bigint PRIMARY KEY, author_id bigint NOT NULL, audience text DEFAULT 'public',
    deleted boolean DEFAULT false
);
CREATE TABLE post_search (post_id bigint PRIMARY KEY, public_entry bool NOT NULL, terms tsvector NOT NULL);
INSERT INTO authors SELECT n, n % 5 <> 0 FROM generate_series(1, 10000) n;
INSERT INTO posts (id, author_id) SELECT n, 1 + (n-1) % 10000 FROM generate_series(1, 1000000) n;
INSERT INTO post_search
SELECT n, n % 5 <> 0, to_tsvector('simple', 'heute im fediverse thema' || (n % 1000)
    || CASE WHEN n % 3 = 0 THEN ' berlin' ELSE '' END
    || CASE WHEN n % 9973 = 0 THEN ' kieselregen' ELSE '' END)
FROM generate_series(1, 1000000) n;
ANALYZE authors;
ANALYZE posts;
ALTER TABLE post_search ALTER COLUMN terms SET STATISTICS 1000;
ANALYZE post_search;

CREATE VIEW discoverable AS
    SELECT d.post_id, d.terms FROM post_search d
    JOIN posts p ON p.id = d.post_id JOIN authors a ON a.id = p.author_id
    WHERE d.public_entry AND a.indexable AND p.audience = 'public' AND NOT p.deleted;

-- For the personal path, isolate the cost of one relationship. All these
-- bookmarks point to readable posts whose authors opted out of public search.
CREATE TABLE actions (actor bigint, post_id bigint, reason text, PRIMARY KEY (actor, post_id, reason));
INSERT INTO actions SELECT 17, n * 1000, 'bookmark' FROM generate_series(1,1000) n
    UNION ALL SELECT 18, n * 20, 'bookmark' FROM generate_series(1,50000) n;
ANALYZE actions;

-- Prepare the same SQL afresh for each run. The parameter is an already
-- parsed query, so the cost of parsing client input is outside the timings.
CREATE TEMP TABLE timings (scenario text, term text, uses_gin bool, ms numeric);
CREATE FUNCTION measure(scenario text, reader bigint DEFAULT NULL) RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    word text;
    plan jsonb;
    sql text;
    ids bigint[];
    hit record;
BEGIN
    IF reader IS NULL THEN
        PREPARE page(tsquery) AS
            SELECT post_id FROM discoverable WHERE terms @@ $1 ORDER BY post_id DESC LIMIT 20;
    ELSE
        PREPARE page(tsquery, bigint) AS
            SELECT d.post_id FROM actions x JOIN post_search d USING (post_id)
            JOIN posts p ON p.id = d.post_id
            WHERE x.actor = $2 AND x.reason = 'bookmark' AND d.terms @@ $1
              AND p.audience = 'public' AND NOT p.deleted
            ORDER BY d.post_id DESC LIMIT 20;
    END IF;
    FOR run IN 0..7 LOOP
        FOREACH word IN ARRAY ARRAY['berlin','kieselregen','nirgends'] LOOP
            sql := CASE WHEN reader IS NULL THEN format('EXECUTE page(%L)', word)
                        ELSE format('EXECUTE page(%L, %L)', word, reader) END;
            IF run = 0 THEN
                -- Warm each query and check the exact IDs against the input distribution.
                ids := '{}';
                FOR hit IN EXECUTE sql LOOP
                    ids := array_append(ids, hit.post_id);
                END LOOP;
                ASSERT ids = ARRAY(
                    SELECT id FROM posts WHERE
                      CASE reader WHEN 17 THEN id % 1000 = 0 WHEN 18 THEN id % 20 = 0
                                  ELSE author_id % 5 <> 0 END AND
                      CASE word WHEN 'berlin' THEN id % 3 = 0
                                WHEN 'kieselregen' THEN id % 9973 = 0 ELSE false END
                    ORDER BY id DESC LIMIT 20);
            ELSE
                EXECUTE 'EXPLAIN (ANALYZE, TIMING OFF, BUFFERS OFF, FORMAT JSON) ' || sql INTO plan;
                INSERT INTO timings VALUES (scenario, word, plan::text LIKE '%"Index Name": "search_gin"%',
                    (plan->0->>'Planning Time')::numeric + (plan->0->>'Execution Time')::numeric);
            END IF;
        END LOOP;
    END LOOP;
    RAISE NOTICE '%: % custom and % generic plans including warmup', scenario,
        (SELECT custom_plans FROM pg_prepared_statements WHERE name = 'page'),
        (SELECT generic_plans FROM pg_prepared_statements WHERE name = 'page');
    DEALLOCATE page;
END $$;

BEGIN;
SET LOCAL plan_cache_mode = force_custom_plan;
SELECT measure('1. no GIN, custom');
COMMIT;
CREATE INDEX all_terms ON post_search USING gin(terms);
SELECT round(pg_relation_size('all_terms') / 1048576.0, 2) AS full_gin_mib;
DROP INDEX all_terms;
CREATE INDEX search_gin ON post_search USING gin(terms) WHERE public_entry;
SELECT round(pg_relation_size('search_gin') / 1048576.0, 2) AS gin_mib,
       round(pg_total_relation_size('post_search') / 1048576.0, 2) AS total_search_mib;
SELECT measure('2. GIN, auto');
BEGIN;
SET LOCAL plan_cache_mode = force_generic_plan;
SELECT measure('3. GIN, generic');
SET LOCAL plan_cache_mode = force_custom_plan;
SELECT measure('4. GIN, custom');
SELECT measure('5. 1k bookmarks',17);
SELECT measure('6. 50k bookmarks',18);
COMMIT;
SHOW plan_cache_mode;
SELECT scenario, term, count(*) FILTER (WHERE uses_gin) AS gin_plans,
       percentile_disc(0.5) WITHIN GROUP (ORDER BY ms) AS median_ms
FROM timings GROUP BY scenario, term ORDER BY scenario, term;

-- Separate policy fixture. Keep stale vectors deliberately. The table of
-- actions stands for current favourites, bookmarks, boosts and poll votes.
CREATE TABLE members (id int PRIMARY KEY, actor bigint, can_dm bool, can_followers bool);
INSERT INTO members VALUES (1,9,true,true), (2,9,false,false), (3,12,true,true);
INSERT INTO actions VALUES (9,2,'favourite'), (9,3,'bookmark'), (9,5,'boost'),
    (9,11,'bookmark'), (9,11,'vote');
CREATE TABLE recipients (actor bigint, post_id bigint, mentioned bool, PRIMARY KEY (actor, post_id));
INSERT INTO recipients VALUES (9,4,true), (9,6,false);
CREATE TABLE follows (actor bigint, author_id bigint, PRIMARY KEY (actor, author_id));
CREATE TABLE blocked (actor bigint, author_id bigint, PRIMARY KEY (actor, author_id));
INSERT INTO follows VALUES (9,3);
INSERT INTO blocked VALUES (9,7);
UPDATE post_search SET terms = to_tsvector('simple','Suchprobe') WHERE post_id <= 11;
UPDATE posts SET audience = 'unlisted' WHERE id = 2;
UPDATE posts SET audience = 'followers' WHERE id = 3;
UPDATE posts SET audience = 'direct' WHERE id IN (4,9);
UPDATE posts SET audience = 'limited' WHERE id = 6;
UPDATE posts SET deleted = true WHERE id = 8;
UPDATE post_search SET public_entry = false WHERE post_id IN (2,3,4,6,9);

-- A library reason alone cannot make a post visible. Apply permissions
-- before pagination, even for the author's own direct correspondence.
CREATE FUNCTION hits(member_id int, scope text, page_size int DEFAULT 20)
RETURNS bigint[] LANGUAGE sql STABLE AS $$
    SELECT ARRAY(
        SELECT p.id FROM post_search d
        JOIN posts p ON p.id = d.post_id JOIN authors a ON a.id = p.author_id
        JOIN members m ON m.id = member_id
        LEFT JOIN recipients r ON r.actor = m.actor AND r.post_id = p.id
        WHERE d.terms @@ plainto_tsquery('simple','suchprobe') AND NOT p.deleted
          AND NOT EXISTS (SELECT FROM blocked b WHERE b.actor = m.actor AND b.author_id = p.author_id)
          AND CASE p.audience
              WHEN 'public' THEN true
              WHEN 'unlisted' THEN true
              WHEN 'followers' THEN m.can_followers AND (
                  p.author_id = m.actor OR r.actor IS NOT NULL OR
                  EXISTS (SELECT FROM follows f WHERE f.actor = m.actor AND f.author_id = p.author_id))
              ELSE p.audience IN ('direct','limited') AND m.can_dm
                  AND (p.author_id = m.actor OR r.actor IS NOT NULL)
              END
          AND ((scope IN ('both','public') AND d.public_entry AND p.audience = 'public' AND a.indexable)
              OR (scope IN ('both','library') AND (p.author_id = m.actor OR r.mentioned OR
                  EXISTS (SELECT FROM actions x WHERE x.actor = m.actor AND x.post_id = p.id))))
        ORDER BY p.id DESC LIMIT page_size
    )
$$;

DO $$
BEGIN
    ASSERT hits(1,'public') = ARRAY[11,1]::bigint[];
    ASSERT hits(1,'library') = ARRAY[11,9,5,4,3,2]::bigint[];
    ASSERT hits(1,'both') = ARRAY[11,9,5,4,3,2,1]::bigint[];
    ASSERT hits(2,'both',2) = ARRAY[11,5]::bigint[];
    ASSERT hits(3,'both') = ARRAY[11,7,1]::bigint[];
    DELETE FROM follows WHERE actor = 9;
    ASSERT NOT (3 = ANY(hits(1,'both')));
    INSERT INTO actions VALUES (9,6,'bookmark');
    ASSERT 6 = ANY(hits(1,'library'));
    UPDATE members SET can_dm = false WHERE id = 1;
    ASSERT hits(1,'both') = ARRAY[11,5,2,1]::bigint[];
    UPDATE authors SET indexable = false WHERE id IN (1,11);
    ASSERT hits(1,'public') = '{}';
    DELETE FROM actions WHERE post_id = 11 AND reason = 'bookmark';
    ASSERT hits(1,'both') = ARRAY[11,5,2]::bigint[];
    DELETE FROM actions WHERE post_id = 11;
    UPDATE post_search SET terms = to_tsvector('simple','edited') WHERE post_id = 2;
    ASSERT hits(1,'both') = ARRAY[5]::bigint[];
    DELETE FROM members WHERE id = 1;
    ASSERT hits(1,'both') = '{}';

    ASSERT to_tsvector('simple','Blaue Häuser') @@ phraseto_tsquery('simple','blaue häuser');
    ASSERT NOT (to_tsvector('simple','Blaue alte Häuser') @@ phraseto_tsquery('simple','blaue häuser'));
    ASSERT NOT (to_tsvector('simple','Häuser') @@ plainto_tsquery('simple','Haus'));
    ASSERT to_tsvector('german','Häuser') @@ plainto_tsquery('german','Haus');
END $$;
SQL
CONTAINER
