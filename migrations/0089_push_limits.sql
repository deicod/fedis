-- Only an origin digest is needed outside the sealed subscription.
-- Empty digests are pre-upgrade devices awaiting classification.
CREATE TABLE fedis.push_providers (
    provider bytea PRIMARY KEY,
    ready_at timestamptz NOT NULL DEFAULT '-infinity',
    throttles bigint NOT NULL DEFAULT 0,
    skipped bigint NOT NULL DEFAULT 0
);
INSERT INTO fedis.push_providers VALUES ('');
ALTER TABLE fedis.push_subscriptions
    ADD provider bytea NOT NULL DEFAULT '',
    ADD served timestamptz NOT NULL DEFAULT '-infinity';
ALTER TABLE fedis.push_attempts ADD provider bytea NOT NULL DEFAULT '';
CREATE INDEX pending_provider ON fedis.push_attempts(provider,revision);
CREATE SEQUENCE fedis.push_contention;
REVOKE ALL ON fedis.push_providers FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.bind_provider(device bigint, origin_hash bytea) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF octet_length(origin_hash)<>32 THEN RETURN false; END IF;
    UPDATE fedis.push_subscriptions SET provider=origin_hash
        WHERE revision=device AND provider='';
    IF NOT FOUND THEN RETURN false; END IF;
    INSERT INTO fedis.push_providers VALUES(origin_hash) ON CONFLICT DO NOTHING;
    UPDATE fedis.push_attempts SET provider=origin_hash WHERE revision=device;
    RETURN true;
END
$$;

CREATE FUNCTION fedis.trim_push(bucket bytea) RETURNS bigint
LANGUAGE sql SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH stale AS (
        SELECT j.id FROM fedis.push_attempts w JOIN fedis.jobs j ON j.id=w.job_id
        WHERE w.provider=bucket AND (
            NOT EXISTS (SELECT FROM fedis.notifications n WHERE n.id=w.notification_id
                AND n.created_at>statement_timestamp()-interval '48 hours')
            OR NOT EXISTS (SELECT FROM fedis.push_subscriptions s
                CROSS JOIN LATERAL fedis.verify_token(s.token_digest) v
                WHERE s.revision=w.revision AND v.account_id IS NOT NULL AND 'push'=ANY(v.scopes)))
        FOR UPDATE OF j SKIP LOCKED
    ), removed AS (
        DELETE FROM fedis.jobs j USING stale WHERE j.id=stale.id RETURNING j.id
    ) SELECT count(*) FROM removed;
END;

-- Bound the upgrade backlog too, preferring recent work after invalidation.
UPDATE fedis.push_providers SET skipped=fedis.trim_push('') WHERE provider='';
WITH ranked AS (
    SELECT job_id,row_number() OVER (PARTITION BY revision ORDER BY job_id DESC) AS position
    FROM fedis.push_attempts
), kept AS (
    SELECT job_id FROM ranked WHERE position<=16 ORDER BY job_id DESC LIMIT 256
), removed AS (
    DELETE FROM fedis.jobs WHERE kind='push' AND id NOT IN (SELECT job_id FROM kept) RETURNING id
)
UPDATE fedis.push_providers SET skipped=skipped+(SELECT count(*) FROM removed) WHERE provider='';

CREATE OR REPLACE FUNCTION fedis.queue_push() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    device record;
    job bigint;
    omitted bigint;
BEGIN
    FOR device IN
        SELECT s.revision,s.provider FROM fedis.account_memberships m
        JOIN fedis.user_tokens t ON t.membership_id=m.id
        JOIN fedis.push_subscriptions s USING(token_digest)
        WHERE m.account_id=NEW.recipient_id AND fedis.push_enabled(s.preferences,NEW)
          AND EXISTS (SELECT FROM fedis.member_alerts(m.id) WHERE id=NEW.id)
          AND EXISTS (SELECT FROM fedis.verify_token(t.token_digest)
                      WHERE account_id=m.account_id AND 'push'=ANY(scopes))
    LOOP
        -- Never wait behind a different inbox transaction for capacity.
        PERFORM FROM fedis.push_providers WHERE provider=device.provider FOR UPDATE SKIP LOCKED;
        IF NOT FOUND THEN
            PERFORM nextval('fedis.push_contention');
            CONTINUE;
        END IF;
        -- A legacy subscription may have moved while enumerating recipients.
        IF device.provider='' AND NOT EXISTS (SELECT FROM fedis.push_subscriptions
                WHERE revision=device.revision AND provider='') THEN
            PERFORM nextval('fedis.push_contention');
            CONTINUE;
        END IF;
        IF NEW.created_at<=statement_timestamp()-interval '48 hours' OR EXISTS (
            SELECT FROM fedis.push_attempts WHERE provider=device.provider
            HAVING count(*)>=256 OR count(*) FILTER (WHERE revision=device.revision)>=16
        ) THEN
            omitted := fedis.trim_push(device.provider);
            IF NEW.created_at<=statement_timestamp()-interval '48 hours' OR EXISTS (
                SELECT FROM fedis.push_attempts WHERE provider=device.provider
                HAVING count(*)>=256 OR count(*) FILTER (WHERE revision=device.revision)>=16
            ) THEN
                UPDATE fedis.push_providers SET skipped=skipped+omitted+1 WHERE provider=device.provider;
                CONTINUE;
            END IF;
            UPDATE fedis.push_providers SET skipped=skipped+omitted WHERE provider=device.provider;
        END IF;
        INSERT INTO fedis.jobs(kind,work_id) VALUES ('push',nextval('fedis.push_work'))
            RETURNING id INTO job;
        INSERT INTO fedis.push_attempts VALUES(job,NEW.id,device.revision,device.provider);
    END LOOP;
    RETURN NULL;
END
$$;

CREATE OR REPLACE FUNCTION fedis.claim_jobs(queue_name text, slots integer)
RETURNS TABLE(job_id bigint, work_id bigint, generation bigint)
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    bucket bytea;
    chosen bigint;
    device bigint;
    removed bigint;
BEGIN
    IF queue_name <> 'push' THEN
        IF queue_name <> 'deliver' THEN
            RETURN QUERY SELECT * FROM fedis.claim_queue_jobs(queue_name,slots);
        END IF;
        RETURN;
    END IF;
    FOR bucket IN
        SELECT p.provider FROM fedis.push_providers p
        WHERE p.ready_at<=statement_timestamp()
          AND EXISTS (SELECT FROM fedis.push_attempts w JOIN fedis.jobs j ON j.id=w.job_id
              WHERE w.provider=p.provider AND coalesce(j.lease_until,j.run_at)<=statement_timestamp())
          AND NOT EXISTS (SELECT FROM fedis.push_attempts w JOIN fedis.jobs j ON j.id=w.job_id
              WHERE w.provider=p.provider AND j.lease_until>statement_timestamp())
        ORDER BY p.ready_at,p.provider LIMIT greatest(0,least(slots,64)) FOR UPDATE SKIP LOCKED
    LOOP
        -- Recheck after locking. Another claimant can commit during the scan.
        IF EXISTS (SELECT FROM fedis.push_attempts w JOIN fedis.jobs j ON j.id=w.job_id
            WHERE w.provider=bucket AND j.lease_until>statement_timestamp()) THEN CONTINUE; END IF;
        removed := fedis.trim_push(bucket);
        SELECT j.id,s.revision INTO chosen,device FROM fedis.push_attempts w
        JOIN fedis.jobs j ON j.id=w.job_id JOIN fedis.push_subscriptions s USING(revision)
        WHERE w.provider=bucket AND coalesce(j.lease_until,j.run_at)<=statement_timestamp()
        ORDER BY s.served,j.run_at,j.id LIMIT 1 FOR UPDATE OF j,s SKIP LOCKED;
        UPDATE fedis.push_providers SET ready_at=clock_timestamp()+interval '1 second',
            skipped=skipped+removed WHERE provider=bucket;
        IF chosen IS NULL THEN CONTINUE; END IF;
        UPDATE fedis.push_subscriptions SET served=clock_timestamp() WHERE revision=device;
        RETURN QUERY UPDATE fedis.jobs j SET lease_until=clock_timestamp()+interval '1 minute',
            generation=j.generation+1 WHERE j.id=chosen RETURNING j.id,j.work_id,j.generation;
    END LOOP;
END
$$;

CREATE FUNCTION fedis.finish_push(job bigint, lease bigint, outcome text, wait_seconds integer)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    bucket bytea;
    device bigint;
    expires timestamptz;
    delay integer;
BEGIN
    SELECT w.provider,w.revision,n.created_at+interval '48 hours' INTO bucket,device,expires
    FROM fedis.push_attempts w LEFT JOIN fedis.notifications n ON n.id=w.notification_id
    WHERE w.job_id=job;
    IF NOT FOUND THEN RETURN false; END IF;
    PERFORM FROM fedis.push_providers WHERE provider=bucket FOR UPDATE;
    IF NOT fedis.lock_job(job,lease) THEN RETURN false; END IF;
    IF outcome='gone' THEN
        DELETE FROM fedis.push_subscriptions WHERE revision=device;
    ELSIF outcome IN ('retry','limited') THEN
        delay := greatest(wait_seconds,ceil((1+random())*5*power(2,least(lease-1,9)))::integer);
        IF outcome='limited' OR wait_seconds>0 THEN
            UPDATE fedis.push_providers SET ready_at=greatest(ready_at,
                clock_timestamp()+make_interval(secs=>delay)),
                throttles=throttles+1 WHERE provider=bucket;
        END IF;
        IF expires IS NULL OR clock_timestamp()+make_interval(secs=>delay)>=expires THEN
            delay := NULL;
        END IF;
    END IF;
    IF delay IS NULL AND outcome<>'sent' THEN
        UPDATE fedis.push_providers SET skipped=skipped+1 WHERE provider=bucket;
    END IF;
    IF NOT fedis.finish_queue_job(job,lease,delay) THEN RAISE EXCEPTION 'push lease lost'; END IF;
    RETURN true;
END
$$;

CREATE VIEW fedis.push_stats AS
    SELECT p.provider,p.skipped,p.throttles,p.ready_at,count(w.job_id) AS pending,
        statement_timestamp()-min(n.created_at) AS oldest_age
    FROM fedis.push_providers p LEFT JOIN fedis.push_attempts w USING(provider)
    LEFT JOIN fedis.notifications n ON n.id=w.notification_id GROUP BY p.provider;
REVOKE ALL ON FUNCTION fedis.trim_push(bytea), fedis.bind_provider(bigint,bytea),
    fedis.finish_push(bigint,bigint,text,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.bind_provider(bigint,bytea),
    fedis.finish_push(bigint,bigint,text,integer) TO fedis_runtime;
GRANT SELECT ON fedis.push_stats, fedis.push_contention TO fedis_operator;

-- Move pre-upgrade work before any network I/O. A new lease must be
-- acquired against the actual provider, including its current cooldown.
CREATE FUNCTION fedis.classify_push(job bigint, lease bigint, origin_hash bytea)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    device bigint;
    room integer;
    removed bigint;
BEGIN
    SELECT revision INTO device FROM fedis.push_attempts WHERE job_id=job AND provider='';
    IF NOT FOUND THEN RETURN false; END IF;
    PERFORM FROM fedis.push_providers WHERE provider='' FOR UPDATE;
    IF NOT fedis.lock_job(job,lease) THEN RETURN true; END IF;
    INSERT INTO fedis.push_providers VALUES(origin_hash) ON CONFLICT DO NOTHING;
    PERFORM FROM fedis.push_providers WHERE provider=origin_hash FOR UPDATE;
    removed := fedis.trim_push(origin_hash);
    SELECT greatest(0,256-count(*)) INTO room FROM fedis.push_attempts WHERE provider=origin_hash;
    IF NOT fedis.bind_provider(device,origin_hash) THEN RETURN true; END IF;
    UPDATE fedis.jobs SET lease_until=NULL WHERE id=job;
    DELETE FROM fedis.jobs WHERE id IN (SELECT w.job_id FROM fedis.push_attempts w
        WHERE w.revision=device ORDER BY w.job_id DESC OFFSET least(room,16));
    GET DIAGNOSTICS room = ROW_COUNT;
    UPDATE fedis.push_providers SET skipped=skipped+removed+room WHERE provider=origin_hash;
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION fedis.classify_push(bigint,bigint,bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.classify_push(bigint,bigint,bytea) TO fedis_runtime;
