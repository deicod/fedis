-- Only route activities with a production handler. Keep other inbox work
-- available for later consumers, including votes and signed Updates.
CREATE FUNCTION fedis.inbox_queue(payload bytea) RETURNS text
LANGUAGE plpgsql STRICT SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    doc jsonb;
BEGIN
    doc := convert_from(payload,'UTF8')::jsonb;
    IF doc->>'type' IN ('Accept','Reject','Delete') THEN
        RETURN 'incoming_response';
    END IF;
    IF doc->>'type'='Create' AND fedis.is_note_create(payload) THEN
        RETURN 'incoming_note';
    END IF;
    RETURN 'inbox';
EXCEPTION WHEN data_exception THEN RETURN 'inbox';
END
$$;
REVOKE ALL ON FUNCTION fedis.inbox_queue(bytea) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.route_inbox() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    SELECT fedis.inbox_queue(body) INTO STRICT NEW.kind FROM fedis.inbox WHERE id=NEW.work_id;
    RETURN NEW;
END
$$;

-- Preserve IDs, due times and any outstanding leases on upgrade.
UPDATE fedis.jobs j SET kind='incoming_response' FROM fedis.inbox i
WHERE j.kind='inbox' AND j.work_id=i.id AND fedis.inbox_queue(i.body)='incoming_response';

-- Lease::finish commits the effect, receipt cleanup and job removal together.
-- A stale, duplicate or unauthorized decision is terminal too.
CREATE FUNCTION fedis.apply_incoming_response(job bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    work bigint;
    doc jsonb;
BEGIN
    SELECT j.work_id, convert_from(i.body,'UTF8')::jsonb INTO STRICT work, doc
    FROM fedis.jobs j JOIN fedis.inbox i ON i.id=j.work_id
    WHERE j.id=job AND j.kind='incoming_response' AND j.generation=token
        AND j.lease_until>clock_timestamp() FOR UPDATE OF j;
    IF doc#>>'{object,type}' IN ('QuoteRequest','QuoteAuthorization') THEN
        PERFORM fedis.record_quote_response(work);
    ELSIF doc->>'type'='Delete' THEN
        PERFORM fedis.delete_note(work);
    ELSE
        PERFORM fedis.record_follow_decision(work);
    END IF;
    DELETE FROM fedis.inbox WHERE id=work;
    RETURN false;
END
$$;
REVOKE ALL ON FUNCTION fedis.apply_incoming_response(bigint,bigint) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.apply_incoming_response(bigint,bigint) TO fedis_runtime;
