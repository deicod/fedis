-- Discovery stores canonical HTTPS URLs (including elision of port 443).
ALTER TABLE fedis.deliveries
    ADD COLUMN origin text COLLATE "C" GENERATED ALWAYS AS
        (split_part(inbox,'/',3)) STORED NOT NULL,
    ADD COLUMN due timestamptz NOT NULL DEFAULT clock_timestamp(),
    ADD COLUMN attempts integer NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 6),
    ADD COLUMN outcome text NOT NULL DEFAULT 'pending'
        CHECK (outcome IN ('pending','sent','permanent','exhausted')),
    ADD COLUMN last_error text;
CREATE INDEX pending_deliveries ON fedis.deliveries(origin,due,id) WHERE outcome='pending';

CREATE TABLE fedis.delivery_origins (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    authority text COLLATE "C" UNIQUE NOT NULL,
    cooldown timestamptz NOT NULL DEFAULT '-infinity',
    failures integer NOT NULL DEFAULT 0,
    current_delivery bigint REFERENCES fedis.deliveries
);
REVOKE ALL ON fedis.delivery_origins FROM PUBLIC, fedis_runtime, fedis_operator;

-- Include work expanded before the upgrade.
INSERT INTO fedis.delivery_origins(authority) SELECT DISTINCT origin FROM fedis.deliveries;
INSERT INTO fedis.jobs(kind,work_id) SELECT 'deliver',id FROM fedis.delivery_origins;

-- Lock in authority order across expansion pages. The conflict update takes
-- the scheduling lock even if a live worker owns this origin. Read cooldown
-- in a separate statement so a concurrent finish is visible after the wait.
CREATE FUNCTION fedis.schedule_deliveries() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    peer text;
    target bigint;
BEGIN
    FOR peer IN SELECT DISTINCT origin FROM arrivals ORDER BY origin LOOP
        INSERT INTO fedis.delivery_origins(authority) VALUES(peer)
            ON CONFLICT DO NOTHING;
        SELECT id INTO STRICT target FROM fedis.delivery_origins WHERE authority=peer;
        INSERT INTO fedis.jobs AS j(kind,work_id) VALUES('deliver',target)
            ON CONFLICT(kind,work_id) DO UPDATE SET run_at=j.run_at;
        UPDATE fedis.jobs j SET run_at=greatest(o.cooldown,least(j.run_at,clock_timestamp()))
        FROM fedis.delivery_origins o WHERE j.kind='deliver' AND j.work_id=target
            AND o.id=target AND j.lease_until IS NULL;
    END LOOP;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.schedule_deliveries() FROM PUBLIC;
CREATE TRIGGER schedule_deliveries AFTER INSERT ON fedis.deliveries
REFERENCING NEW TABLE AS arrivals FOR EACH STATEMENT EXECUTE FUNCTION fedis.schedule_deliveries();

-- Reserve delivery claims for the path that charges an attempt.
ALTER FUNCTION fedis.claim_jobs(text,integer) RENAME TO claim_queue_jobs;
REVOKE EXECUTE ON FUNCTION fedis.claim_queue_jobs(text,integer) FROM fedis_runtime;
CREATE FUNCTION fedis.claim_jobs(queue_name text, slots integer)
RETURNS TABLE(job_id bigint, work_id bigint, generation bigint)
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF queue_name <> 'deliver' THEN
        RETURN QUERY SELECT * FROM fedis.claim_queue_jobs(queue_name,slots);
    END IF;
END
$$;

-- Generic completion must never remove an origin with outstanding sends.
ALTER FUNCTION fedis.finish_job(bigint,bigint,integer) RENAME TO finish_queue_job;
REVOKE EXECUTE ON FUNCTION fedis.finish_queue_job(bigint,bigint,integer) FROM fedis_runtime;
CREATE FUNCTION fedis.finish_job(job_id bigint, token bigint, retry_seconds integer)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF NOT EXISTS (SELECT FROM fedis.jobs WHERE id=job_id AND kind<>'deliver') THEN
        RETURN false;
    END IF;
    RETURN fedis.finish_queue_job(job_id,token,retry_seconds);
END
$$;

-- Caller holds the job lock. Put a still-ready origin behind waiting peers.
CREATE FUNCTION fedis.next_delivery(job bigint, token bigint, peer bigint) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    wake timestamptz;
BEGIN
    UPDATE fedis.delivery_origins SET current_delivery=NULL WHERE id=peer;
    SELECT greatest(d.due,o.cooldown,clock_timestamp()) INTO wake
    FROM fedis.delivery_origins o JOIN fedis.deliveries d ON d.origin=o.authority
    WHERE o.id=peer AND d.outcome='pending' ORDER BY d.due,d.id LIMIT 1;
    IF wake IS NULL THEN
        DELETE FROM fedis.jobs WHERE id=job AND generation=token AND lease_until>clock_timestamp();
    ELSE
        UPDATE fedis.jobs SET run_at=wake,lease_until=NULL
        WHERE id=job AND generation=token AND lease_until>clock_timestamp();
    END IF;
    IF NOT FOUND THEN RAISE EXCEPTION 'delivery lease expired'; END IF;
END
$$;
REVOKE ALL ON FUNCTION fedis.next_delivery(bigint,bigint,bigint) FROM PUBLIC;

CREATE FUNCTION fedis.claim_deliveries(slots integer)
RETURNS TABLE(job bigint, token bigint, delivery bigint)
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    lease record;
    peer fedis.delivery_origins%ROWTYPE;
BEGIN
    FOR lease IN SELECT * FROM fedis.claim_queue_jobs('deliver',slots) LOOP
        SELECT * INTO STRICT peer FROM fedis.delivery_origins WHERE id=lease.work_id;
        job := lease.job_id;
        token := lease.generation;
        -- A lost worker also consumes an attempt, including the final one.
        UPDATE fedis.deliveries SET last_error='expired',
            outcome=CASE WHEN attempts=6 THEN 'exhausted' ELSE 'pending' END
        WHERE id=peer.current_delivery;
        SELECT id INTO delivery FROM fedis.deliveries
        WHERE origin=peer.authority AND outcome='pending'
            AND due<=statement_timestamp() AND peer.cooldown<=statement_timestamp()
        ORDER BY due,id LIMIT 1;
        IF FOUND THEN
            UPDATE fedis.deliveries SET attempts=attempts+1 WHERE id=delivery;
            UPDATE fedis.delivery_origins SET current_delivery=delivery WHERE id=peer.id;
            RETURN NEXT;
        ELSE
            PERFORM fedis.next_delivery(job,token,peer.id);
        END IF;
    END LOOP;
END
$$;

CREATE FUNCTION fedis.finish_delivery(job bigint, token bigint, result text, retry_after integer DEFAULT 0)
RETURNS boolean LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    peer fedis.delivery_origins%ROWTYPE;
    attempt integer;
    retry_at timestamptz;
BEGIN
    IF NOT fedis.lock_job(job,token) THEN RETURN false; END IF;
    SELECT o.* INTO STRICT peer FROM fedis.jobs j JOIN fedis.delivery_origins o ON o.id=j.work_id
        WHERE j.id=job AND j.kind='deliver' AND o.current_delivery IS NOT NULL;
    IF result NOT IN ('sent','permanent','temporary','connection','limited') OR retry_after<0 THEN
        RAISE EXCEPTION 'invalid delivery result';
    END IF;
    SELECT attempts INTO STRICT attempt FROM fedis.deliveries WHERE id=peer.current_delivery;
    retry_at := clock_timestamp() + make_interval(secs =>
        greatest(retry_after,least(300,10*(1 << (attempt-1))*(1+random()))));
    UPDATE fedis.deliveries SET
        outcome=CASE WHEN result IN ('sent','permanent') THEN result
                     WHEN attempt=6 THEN 'exhausted' ELSE 'pending' END,
        last_error=nullif(result,'sent'), due=retry_at
    WHERE id=peer.current_delivery;
    UPDATE fedis.delivery_origins SET
        failures=CASE WHEN result='connection' THEN least(failures+1,2) ELSE 0 END,
        cooldown=CASE WHEN result='limited' OR (result='connection' AND failures>=1)
                        OR (result='temporary' AND retry_after>0)
                      THEN retry_at ELSE '-infinity' END
    WHERE id=peer.id;
    PERFORM fedis.next_delivery(job,token,peer.id);
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION fedis.claim_jobs(text,integer), fedis.finish_job(bigint,bigint,integer), fedis.claim_deliveries(integer),
    fedis.finish_delivery(bigint,bigint,text,integer) FROM PUBLIC, fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.claim_jobs(text,integer), fedis.finish_job(bigint,bigint,integer), fedis.claim_deliveries(integer),
    fedis.finish_delivery(bigint,bigint,text,integer) TO fedis_runtime;
