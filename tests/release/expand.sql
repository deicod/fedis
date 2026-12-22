ALTER TABLE fedis.counters ADD COLUMN mirror bigint;
CREATE TABLE fedis.progress (last_id bigint NOT NULL);
INSERT INTO fedis.progress VALUES (0);

-- Keep the old write path valid even behind the backfill cursor.
CREATE FUNCTION fedis.mirror_counter() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.mirror := NEW.total;
    RETURN NEW;
END
$$;
CREATE TRIGGER mirror_counter BEFORE INSERT OR UPDATE OF total ON fedis.counters
FOR EACH ROW EXECUTE FUNCTION fedis.mirror_counter();

-- V2 carries a delta in addition to the target. Leave V1's unit increment intact.
ALTER TABLE fedis.inputs ADD COLUMN delta bigint;
CREATE FUNCTION fedis.increment_v2(job bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF NOT fedis.lock_job(job, token) THEN RAISE EXCEPTION 'lost lease'; END IF;
    UPDATE fedis.counters c SET total = c.total + i.delta, mirror = c.total + i.delta
      FROM fedis.jobs j JOIN fedis.inputs i ON j.work_id = i.id
     WHERE j.id = job AND j.kind = 'release_v2' AND c.id = i.target;
    IF NOT FOUND THEN RAISE EXCEPTION 'invalid job'; END IF;
    INSERT INTO fedis.receipts VALUES (job);
    RETURN false;
END
$$;
REVOKE ALL ON FUNCTION fedis.increment_v2(bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.increment_v2(bigint,bigint) TO fedis_runtime;
