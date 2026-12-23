-- Schedule the local poll identity, not a particular edit. Replacements
-- receive a new identity, deadline edits move the timer, deletion cancels it.
CREATE FUNCTION fedis.schedule_poll_close() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_OP='DELETE' THEN
        DELETE FROM fedis.jobs WHERE kind='poll_close' AND work_id=OLD.id;
    ELSIF EXISTS (SELECT FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
        WHERE p.id=NEW.post_id AND a.kind='local' AND p.deleted_at IS NULL) THEN
        INSERT INTO fedis.jobs(kind,work_id,run_at) VALUES('poll_close',NEW.id,NEW.expires_at)
        ON CONFLICT(kind,work_id) DO UPDATE SET run_at=excluded.run_at,lease_until=NULL;
    END IF;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.schedule_poll_close() FROM PUBLIC;
CREATE TRIGGER schedule_poll_close AFTER INSERT OR UPDATE OF expires_at OR DELETE ON fedis.polls
FOR EACH ROW EXECUTE FUNCTION fedis.schedule_poll_close();
INSERT INTO fedis.jobs(kind,work_id,run_at)
    SELECT 'poll_close',q.id,q.expires_at FROM fedis.polls q JOIN fedis.posts p ON p.id=q.post_id
    JOIN fedis.accounts a ON a.id=p.author_id AND a.kind='local'
    WHERE p.deleted_at IS NULL AND q.expires_at>statement_timestamp();

-- Wait for the last accepted ballot to commit before starting a fresh
-- expansion. A negative tally identifies the final Update even at zero
-- votes or after a public intermediate tally with the same count.
ALTER TABLE fedis.outbound_creates ADD COLUMN final_poll bigint;
CREATE FUNCTION fedis.close_poll(job bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    event_id bigint;
    poll bigint;
BEGIN
    IF NOT fedis.lock_job(job,token) THEN RAISE insufficient_privilege; END IF;
    SELECT q.id,e.id INTO poll,event_id FROM fedis.jobs j
    JOIN fedis.polls q ON q.id=j.work_id JOIN fedis.posts p ON p.id=q.post_id
    JOIN fedis.post_events e ON e.post_id=p.id AND e.version=p.version
    JOIN fedis.accounts a ON a.id=p.author_id AND a.kind='local'
    WHERE j.id=job AND j.kind='poll_close' AND q.expires_at<=clock_timestamp()
        AND p.deleted_at IS NULL FOR UPDATE OF p,q;
    IF NOT FOUND THEN RETURN false; END IF;
    INSERT INTO fedis.jobs AS j(kind,work_id) VALUES('expand',event_id)
        ON CONFLICT(kind,work_id) DO UPDATE SET run_at=j.run_at;
    UPDATE fedis.outbound_creates SET final_poll=poll,tally_after=0 WHERE event=event_id;
    RETURN false;
END
$$;
REVOKE ALL ON FUNCTION fedis.close_poll(bigint,bigint) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.close_poll(bigint,bigint) TO fedis_runtime;

-- Preserve the delivery fences, follower snapshot and public voter route
-- from the intermediate tally path. Suppress stale intermediate attempts.
DO $$
DECLARE
    expand text := pg_get_functiondef('fedis.expand_content(bigint,bigint)'::regprocedure);
    send text := pg_get_functiondef('fedis.create_target(bigint,bigint,bigint)'::regprocedure);
BEGIN
    IF strpos(expand,'SELECT id,votes INTO STRICT poll,total')=0
        OR strpos(send,'q.votes=d.tally AND NOT q.hidden')=0
        OR strpos(send,'q.post_id=p.id AND d.tally>0')=0
        OR strpos(send,'(fedis.question(p.id) - ''closed'')')=0
        OR strpos(send,'c.uri || ''/tallies/'' || d.tally')=0
    THEN RAISE EXCEPTION 'missing tally predicate'; END IF;
    EXECUTE replace(expand,'SELECT id,votes INTO STRICT poll,total',
        'SELECT id,coalesce(-activity.final_poll,votes) INTO STRICT poll,total');
    send := replace(send,'q.post_id=p.id AND d.tally>0','q.post_id=p.id AND d.tally<>0');
    send := replace(send,'c.uri || ''/tallies/'' || d.tally',
        'c.uri || CASE WHEN d.tally<0 THEN ''/closed/'' || q.id ELSE ''/tallies/'' || d.tally END');
    send := replace(send,'(fedis.question(p.id) - ''closed'')',
        '(CASE WHEN d.tally<0 THEN fedis.question(p.id) ELSE fedis.question(p.id) - ''closed'' END)');
    EXECUTE replace(send,'q.votes=d.tally AND NOT q.hidden',
        '(q.votes=d.tally AND NOT q.hidden AND q.expires_at>statement_timestamp())
          OR (d.tally=-q.id AND c.final_poll=q.id AND q.expires_at<=statement_timestamp())');
END
$$;
