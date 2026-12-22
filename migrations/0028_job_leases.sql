-- Workers use the runtime login without direct access to the queue.
CREATE FUNCTION fedis.claim_jobs(queue_name text, slots integer)
RETURNS TABLE(job_id bigint, work_id bigint, generation bigint)
LANGUAGE sql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH picked AS (
        SELECT j.id FROM fedis.jobs j
        WHERE j.kind = queue_name
          AND coalesce(j.lease_until, j.run_at) <= statement_timestamp()
        ORDER BY coalesce(j.lease_until, j.run_at), j.id
        LIMIT greatest(0, least(slots, 64)) FOR UPDATE SKIP LOCKED
    )
    UPDATE fedis.jobs j SET lease_until = clock_timestamp() + interval '1 minute',
                            generation = j.generation + 1
    FROM picked WHERE j.id = picked.id
    RETURNING j.id, j.work_id, j.generation;
END;

-- Check the clock after acquiring the lock, including after any wait.
CREATE FUNCTION fedis.lock_job(job_id bigint, token bigint) RETURNS boolean
LANGUAGE sql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH locked AS MATERIALIZED (
        SELECT lease_until FROM fedis.jobs
        WHERE id = job_id AND generation = token FOR UPDATE
    )
    SELECT EXISTS (SELECT FROM locked WHERE lease_until > clock_timestamp());
END;

CREATE FUNCTION fedis.renew_job(job_id bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF NOT fedis.lock_job(job_id, token) THEN RETURN false; END IF;
    UPDATE fedis.jobs SET lease_until = clock_timestamp() + interval '1 minute'
    WHERE id = job_id AND generation = token AND lease_until > clock_timestamp();
    RETURN FOUND;
END
$$;

-- NULL means done. Zero schedules the next batch immediately.
CREATE FUNCTION fedis.finish_job(job_id bigint, token bigint, retry_seconds integer)
RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF NOT fedis.lock_job(job_id, token) THEN RETURN false; END IF;
    IF retry_seconds IS NULL THEN
        DELETE FROM fedis.jobs
        WHERE id = job_id AND generation = token AND lease_until > clock_timestamp();
    ELSE
        UPDATE fedis.jobs SET lease_until = NULL,
            run_at = clock_timestamp() + make_interval(secs => retry_seconds)
        WHERE id = job_id AND generation = token AND lease_until > clock_timestamp()
            AND retry_seconds >= 0;
    END IF;
    RETURN FOUND;
END
$$;

REVOKE ALL ON FUNCTION fedis.claim_jobs(text,integer), fedis.lock_job(bigint,bigint),
    fedis.renew_job(bigint,bigint), fedis.finish_job(bigint,bigint,integer) FROM PUBLIC, fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.claim_jobs(text,integer), fedis.lock_job(bigint,bigint),
    fedis.renew_job(bigint,bigint), fedis.finish_job(bigint,bigint,integer) TO fedis_runtime;
