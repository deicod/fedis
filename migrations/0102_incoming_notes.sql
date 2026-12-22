-- Pick the queue once, before applying the due-time and free-slot limit.
-- A poll vote is also a Create Note, but has a name and no content.
-- The importer still validates authorship, addressing and replay.
CREATE FUNCTION fedis.is_note_create(payload bytea) RETURNS boolean
LANGUAGE plpgsql STRICT SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    doc jsonb;
BEGIN
    doc := convert_from(payload,'UTF8')::jsonb;
    RETURN doc->>'type'='Create' AND doc#>>'{object,type}'='Note'
        AND jsonb_typeof(doc#>'{object,content}')='string';
EXCEPTION WHEN data_exception THEN RETURN false;
END
$$;
REVOKE ALL ON FUNCTION fedis.is_note_create(bytea) FROM PUBLIC;

CREATE FUNCTION fedis.route_inbox() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF (SELECT fedis.is_note_create(body) FROM fedis.inbox WHERE id=NEW.work_id) THEN
        NEW.kind := 'incoming_note';
    END IF;
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION fedis.route_inbox() FROM PUBLIC;
CREATE TRIGGER route_inbox BEFORE INSERT ON fedis.jobs
    FOR EACH ROW WHEN (NEW.kind='inbox') EXECUTE FUNCTION fedis.route_inbox();

-- Keep the existing identity, schedule and lease for queued receipts.
UPDATE fedis.jobs j SET kind='incoming_note' FROM fedis.inbox i
WHERE j.kind='inbox' AND j.work_id=i.id AND fedis.is_note_create(i.body);

-- Run inside Lease::finish. A rejected Note is terminal too. On an error
-- or lost lease the import and removal of the raw envelope roll back.
CREATE FUNCTION fedis.apply_incoming_note(job bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    work bigint;
BEGIN
    SELECT work_id INTO STRICT work FROM fedis.jobs
    WHERE id=job AND kind='incoming_note' AND generation=token
        AND lease_until>clock_timestamp() FOR UPDATE;
    PERFORM fedis.import_note(work);
    DELETE FROM fedis.inbox WHERE id=work;
    RETURN false;
END
$$;
REVOKE ALL ON FUNCTION fedis.apply_incoming_note(bigint,bigint) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.apply_incoming_note(bigint,bigint) TO fedis_runtime;
