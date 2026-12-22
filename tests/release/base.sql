CREATE TABLE fedis.counters (id bigint PRIMARY KEY, total bigint NOT NULL);
INSERT INTO fedis.counters SELECT n, n FROM generate_series(1,12) n;
CREATE TABLE fedis.inputs (id bigint PRIMARY KEY, target bigint REFERENCES fedis.counters);
INSERT INTO fedis.inputs VALUES (1,1),(2,1),(3,1),(4,1),(5,1);
CREATE TABLE fedis.receipts (job_id bigint NOT NULL);

CREATE FUNCTION fedis.increment_v1(job bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF NOT fedis.lock_job(job, token) THEN RAISE EXCEPTION 'lost lease'; END IF;
    UPDATE fedis.counters c SET total = c.total + 1
      FROM fedis.jobs j JOIN fedis.inputs i ON j.work_id = i.id
     WHERE j.id = job AND j.kind = 'release_v1' AND c.id = i.target;
    IF NOT FOUND THEN RAISE EXCEPTION 'invalid job'; END IF;
    INSERT INTO fedis.receipts VALUES (job);
    RETURN false;
END
$$;
REVOKE ALL ON FUNCTION fedis.increment_v1(bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.increment_v1(bigint,bigint) TO fedis_runtime;

INSERT INTO fedis.account_ids VALUES (70000,'https://one.test/a');
INSERT INTO fedis.accounts(id,kind,username) VALUES (70000,'local','a');
INSERT INTO fedis.users(email,state) VALUES ('a@one.test','active');
INSERT INTO fedis.account_memberships(account_id,user_id,role)
SELECT 70000,id,'owner' FROM fedis.users;
