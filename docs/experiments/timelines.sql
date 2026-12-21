-- Run in a disposable PostgreSQL 19 database with psql -X -v ON_ERROR_STOP=1.
-- One session, synthetic data, ID selection only. All objects roll back.
-- Optional psql variable: -v pull_count=100 (0 to 500).
\set ON_ERROR_STOP on
\if :{?pull_count}
\else
  \set pull_count 10
\endif
BEGIN;
CREATE SCHEMA fedis_timeline_probe;
SET LOCAL search_path = fedis_timeline_probe, pg_catalog;
SET LOCAL jit = off;
SET LOCAL max_parallel_workers_per_gather = 0;
SHOW server_version;

-- A single popular post and one million eligible local timelines.
-- Exclude building the recipient set from the cost of copying IDs.
CREATE TABLE audience (reader_id bigint PRIMARY KEY);
INSERT INTO audience SELECT n FROM generate_series(5, 1000004) AS n;
CREATE TABLE home (
    reader_id bigint NOT NULL,
    post_id bigint NOT NULL,
    PRIMARY KEY (reader_id, post_id)
);
EXPLAIN (ANALYZE, TIMING OFF, SUMMARY ON, COSTS OFF)
INSERT INTO home SELECT reader_id, 1000000 FROM audience
ON CONFLICT DO NOTHING;
SELECT count(*) AS inserted, pg_total_relation_size('home') AS bytes_with_index
FROM home;

-- One million posts in chronological order across 10,000 active authors.
CREATE TABLE posts (id bigint PRIMARY KEY, author_id bigint NOT NULL);
INSERT INTO posts SELECT n, 1 + (n - 1) % 10000
FROM generate_series(1, 1000000) AS n;
CREATE INDEX posts_by_author ON posts (author_id, id DESC);

-- Both readers follow 500 accounts. Reader 1 follows 500 active authors.
-- Reader 2 follows five active authors and 495 silent accounts.
-- Distribute the on-demand authors across the posting order.
CREATE TABLE sources (
    reader_id bigint,
    author_id bigint,
    on_demand boolean NOT NULL,
    PRIMARY KEY (reader_id, author_id)
);
CREATE TEMP TABLE config (pull_count int NOT NULL CHECK (pull_count BETWEEN 0 AND 500));
INSERT INTO config VALUES (:pull_count);
INSERT INTO sources
SELECT 1, 10000 - (n * 37 % 500) * 20, n < pull_count
FROM generate_series(0, 499) AS n CROSS JOIN config
UNION ALL
SELECT 2, CASE WHEN n % 100 = 0 THEN 10000 - n * 20 ELSE 10000 + n END,
       n < pull_count FROM generate_series(0, 499) AS n CROSS JOIN config;
SELECT reader_id, count(*) FILTER (WHERE on_demand) AS pulled,
       count(*) FILTER (WHERE on_demand AND author_id <= 10000) AS active_pulled
FROM sources GROUP BY reader_id ORDER BY reader_id;
ANALYZE sources;
ANALYZE posts;

-- Readers 1 and 2 have fully prepared feeds. Readers 3 and 4 are their
-- hybrid counterparts. The cache depth is a fixture, not a product limit.
INSERT INTO home
SELECT r.id, page.id FROM generate_series(1, 4) AS r(id)
CROSS JOIN LATERAL (
    SELECT p.id FROM posts p JOIN sources s USING (author_id)
    WHERE s.reader_id = 1 + (r.id - 1) % 2 AND (r.id <= 2 OR NOT s.on_demand)
    ORDER BY p.id DESC LIMIT 800
) AS page;
ANALYZE home;

CREATE FUNCTION page(strategy text, reader bigint, upper_id bigint)
RETURNS bigint[] LANGUAGE plpgsql STABLE AS $$
BEGIN
    CASE strategy
    WHEN 'prepared' THEN
        RETURN ARRAY(SELECT post_id FROM home
                     WHERE reader_id = reader AND post_id < upper_id
                     ORDER BY post_id DESC LIMIT 20);
    WHEN 'scan' THEN
        RETURN ARRAY(SELECT p.id FROM posts p JOIN sources s USING (author_id)
                     WHERE s.reader_id = reader AND p.id < upper_id
                     ORDER BY p.id DESC LIMIT 20);
    WHEN 'per_author' THEN
        RETURN ARRAY(SELECT recent.id FROM sources s
                     CROSS JOIN LATERAL (
                         SELECT id FROM posts
                         WHERE author_id = s.author_id AND id < upper_id
                         ORDER BY id DESC LIMIT 20
                     ) recent
                     WHERE s.reader_id = reader
                     ORDER BY recent.id DESC LIMIT 20);
    WHEN 'hybrid' THEN
        RETURN ARRAY(
            (SELECT post_id FROM home
             WHERE reader_id = reader + 2 AND post_id < upper_id
             ORDER BY post_id DESC LIMIT 20)
            UNION
            (SELECT recent.id FROM sources s
             CROSS JOIN LATERAL (
                 SELECT id FROM posts
                 WHERE author_id = s.author_id AND id < upper_id
                 ORDER BY id DESC LIMIT 20
             ) recent
             WHERE s.reader_id = reader AND s.on_demand
             ORDER BY recent.id DESC LIMIT 20)
            ORDER BY post_id DESC LIMIT 20
        );
    END CASE;
END $$;

-- Check the actual IDs, including page boundaries. Discard ten warm-up
-- reads per reader and strategy, then sample the first ten pages ten times.
CREATE TEMP TABLE timings (reader int, strategy text, elapsed_ms double precision);
DO $$
DECLARE
    cursor_id bigint;
    strategy text;
    expected bigint[];
    actual bigint[];
    started timestamptz;
    elapsed double precision;
BEGIN
    FOR reader IN 1..2 LOOP
        FOR pass IN 0..10 LOOP
            cursor_id := 1000001;
            FOR page_no IN 1..10 LOOP
                expected := NULL;
                FOREACH strategy IN ARRAY ARRAY['scan','per_author','prepared','hybrid'] LOOP
                    started := clock_timestamp();
                    actual := page(strategy, reader, cursor_id);
                    elapsed := 1000 * extract(epoch FROM clock_timestamp() - started);
                    IF cardinality(actual) <> 20 OR
                       (expected IS NOT NULL AND actual IS DISTINCT FROM expected) THEN
                        RAISE EXCEPTION 'Mismatch for reader %, page %, strategy %',
                            reader, page_no, strategy;
                    END IF;
                    expected := actual;
                    IF pass > 0 THEN
                        INSERT INTO timings VALUES (reader, strategy, elapsed);
                    END IF;
                END LOOP;
                cursor_id := expected[20];
            END LOOP;
        END LOOP;
    END LOOP;
END $$;
SELECT reader, strategy, count(*) AS samples,
       round(percentile_cont(0.50) WITHIN GROUP (ORDER BY elapsed_ms)::numeric, 3) AS p50_ms,
       round(percentile_cont(0.95) WITHIN GROUP (ORDER BY elapsed_ms)::numeric, 3) AS p95_ms
FROM timings GROUP BY reader, strategy ORDER BY reader, strategy;
ROLLBACK;
