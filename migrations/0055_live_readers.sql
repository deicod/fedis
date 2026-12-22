-- Byte offsets count logical change rows, including uncompressed recipients.
CREATE TABLE fedis.live_batches (
    batch_position bigint PRIMARY KEY,
    published timestamptz NOT NULL,
    start_byte bigint NOT NULL,
    end_byte bigint NOT NULL
);
REVOKE ALL ON fedis.live_batches FROM PUBLIC, fedis_runtime, fedis_operator;
CREATE INDEX live_expiry ON fedis.live_batches(published);
CREATE INDEX live_bytes ON fedis.live_batches(start_byte);

CREATE FUNCTION fedis.live_size(c fedis.live_changes) RETURNS bigint
LANGUAGE sql IMMUTABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT 128::bigint + octet_length(c.event) + coalesce(octet_length(c.previous_audience),0)
        + 8::bigint * coalesce(cardinality(c.previous_recipients),0)
$$;
REVOKE ALL ON FUNCTION fedis.live_size(fedis.live_changes) FROM PUBLIC;

INSERT INTO fedis.live_batches
SELECT batch_position, published, boundary-size, boundary FROM (
    SELECT *, sum(size) OVER (ORDER BY batch_position)::bigint AS boundary FROM (
        SELECT batch_position, min(batched_at) AS published, sum(fedis.live_size(c))::bigint AS size
        FROM fedis.live_changes c WHERE batch_position IS NOT NULL GROUP BY batch_position
    ) sizes
) offsets;

ALTER FUNCTION fedis.publish_live_batch() RENAME TO stamp_live_batch;
REVOKE ALL ON FUNCTION fedis.stamp_live_batch() FROM fedis_runtime;

-- The worker calls this even while idle. Serialize pruning with publication
-- and remove only whole prefixes, including if the clock moves backwards.
CREATE FUNCTION fedis.publish_live_batch() RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    appended boolean;
    boundary bigint;
    cutoff bigint;
BEGIN
    PERFORM FROM fedis.live_counter FOR UPDATE SKIP LOCKED;
    IF NOT FOUND THEN RETURN false; END IF;
    SELECT coalesce((SELECT end_byte FROM fedis.live_batches ORDER BY batch_position DESC LIMIT 1),0)
        INTO boundary;
    appended := fedis.stamp_live_batch();
    IF appended THEN
        INSERT INTO fedis.live_batches
        SELECT batch_position, statement_timestamp(), boundary, boundary+sum(fedis.live_size(c))
        FROM fedis.live_changes c WHERE batch_position=(SELECT last_position FROM fedis.live_counter)
        GROUP BY batch_position RETURNING end_byte INTO boundary;
    END IF;
    SELECT max(batch_position) INTO cutoff FROM (SELECT batch_position FROM fedis.live_batches
        WHERE published <= statement_timestamp()-interval '5 minutes'
           OR start_byte < boundary-4194304 OFFSET 0) expired;
    IF cutoff IS NOT NULL THEN
        DELETE FROM fedis.live_changes WHERE batch_position <= cutoff;
        DELETE FROM fedis.live_batches WHERE batch_position <= cutoff;
    END IF;
    RETURN appended;
END;
$$;
REVOKE ALL ON FUNCTION fedis.publish_live_batch() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.publish_live_batch() TO fedis_runtime;

-- One snapshot distinguishes an empty tail from a missing next batch.
CREATE FUNCTION fedis.read_live_batch(cursor_position bigint)
RETURNS TABLE(head bigint, change_id bigint, post_id bigint, version bigint, event text,
              previous_audience text, previous_recipients bigint[])
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT last_position,c.id,c.post_id,c.version,c.event,c.previous_audience,c.previous_recipients
    FROM fedis.live_counter LEFT JOIN fedis.live_changes c ON c.batch_position=cursor_position+1
$$;
REVOKE ALL ON FUNCTION fedis.read_live_batch(bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.read_live_batch(bigint) TO fedis_runtime;
