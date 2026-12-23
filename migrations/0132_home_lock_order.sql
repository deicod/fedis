-- The home and notification workers lock their readers in ID order. Whoever
-- needs more than one profile has to do the same before anything else. An
-- author's row in home_authors comes last. Any other order can deadlock.
CREATE FUNCTION fedis.lock_profiles(digest bytea, others bigint[]) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    actor bigint;
BEGIN
    SELECT m.account_id INTO actor FROM fedis.user_tokens t
    JOIN fedis.account_memberships m ON m.id=t.membership_id WHERE t.token_digest=digest;
    IF FOUND THEN
        PERFORM FROM fedis.accounts WHERE id=ANY(others || actor) ORDER BY id FOR SHARE;
    END IF;
END
$$;
REVOKE ALL ON FUNCTION fedis.lock_profiles(bytea,bigint[]) FROM PUBLIC;

-- Their own checks stay in place and now find these rows already locked.
DO $$
DECLARE
    item record;
    definition text;
    changed text;
BEGIN
    FOR item IN SELECT * FROM (VALUES
        ('fedis.publish(bytea,text,text,text,boolean,text,text,bigint[],bigint,bigint,text,jsonb,jsonb)',
         'recipients[1:64] || (SELECT author_id FROM fedis.posts WHERE id=quoted)'),
        ('fedis.local_relationship(bytea,bigint,text,bigint)','ARRAY[peer]'),
        ('fedis.submit_report(bytea,bigint,bigint[],text,text,bigint[])','ARRAY[subject]')
    ) f(signature,others) LOOP
        definition := pg_get_functiondef(item.signature::regprocedure);
        changed := regexp_replace(definition, E'\nBEGIN\n',
            format(E'\nBEGIN\n    PERFORM fedis.lock_profiles(digest,%s);\n',item.others));
        IF changed=definition THEN RAISE EXCEPTION 'unknown body of %',item.signature; END IF;
        EXECUTE changed;
    END LOOP;

    -- Removing a deleted post also updates follows. Without the readers' locks
    -- it can cross a rebuild that trims the same entry.
    definition := pg_get_functiondef('fedis.write_home(bigint,bigint)'::regprocedure);
    changed := regexp_replace(definition,'DELETE FROM fedis\.home_entries WHERE post_id=item\.id.*?RETURN removed=batch;',
        $part$page := ARRAY(SELECT account_id FROM fedis.home_entries WHERE post_id=item.id
            ORDER BY account_id LIMIT batch);
        PERFORM FROM fedis.accounts WHERE id=ANY(page) ORDER BY id FOR NO KEY UPDATE;
        DELETE FROM fedis.home_entries WHERE post_id=item.id AND account_id=ANY(page);
        RETURN cardinality(page)=batch;$part$);
    IF changed=definition THEN RAISE EXCEPTION 'unknown home writer'; END IF;
    EXECUTE replace(changed,E'    removed integer;\n','');
END
$$;

-- Most posts keep the author's path, so most batches never touch the row
-- that every publication of this author updates.
CREATE OR REPLACE FUNCTION fedis.prepare_home(task bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    source bigint;
    reach integer;
    rate integer;
    wanted boolean;
    on_demand boolean;
    more boolean := false;
BEGIN
    IF NOT fedis.lock_job(task,token) THEN RAISE insufficient_privilege; END IF;
    SELECT p.author_id INTO source FROM fedis.jobs j
    JOIN fedis.post_events e ON e.id=j.work_id
    JOIN fedis.posts p ON p.id=e.post_id AND p.version=e.version
    WHERE j.id=task AND j.kind='home' AND p.deleted_at IS NULL AND p.audience<>'direct'
      AND NOT EXISTS (SELECT FROM fedis.home_progress WHERE job_id=task);
    IF NOT FOUND THEN RETURN fedis.write_home(task,token); END IF;
    SELECT count(*) INTO reach FROM (SELECT FROM fedis.local_follows
        WHERE followed=source AND active AND local_reader LIMIT 1024) f;
    SELECT count(*) INTO rate FROM (SELECT FROM fedis.posts
        WHERE author_id=source AND audience<>'direct'
        AND received_at>=statement_timestamp()-interval '1 minute' LIMIT 4096) p;
    -- Between both limits NULL keeps whatever path is current.
    wanted := CASE WHEN reach>=1024 OR reach*rate>=4096 THEN true
                   WHEN reach<=512 AND reach*rate<=2048 THEN false END;
    SELECT coalesce(wanted,pull) INTO on_demand FROM fedis.home_authors WHERE author=source;
    IF NOT on_demand THEN more := fedis.write_home(task,token); END IF;
    UPDATE fedis.home_authors SET pull=wanted WHERE author=source AND pull<>wanted;
    RETURN more;
END
$$;
