-- Unpositioned rows are the pending queue. Acknowledging a batch moves
-- its rows into the readable range in the same transaction.
CREATE TABLE fedis.live_counter (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    last_position bigint NOT NULL DEFAULT 0
);
INSERT INTO fedis.live_counter DEFAULT VALUES;

CREATE TABLE fedis.live_changes (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    post_id bigint NOT NULL,
    version bigint NOT NULL,
    event text NOT NULL CHECK (event IN ('create','edit','delete')),
    previous_audience text,
    previous_recipients bigint[],
    batch_position bigint,
    batched_at timestamptz,
    UNIQUE (post_id,version)
);
CREATE INDEX live_pending ON fedis.live_changes(id) WHERE batch_position IS NULL;
CREATE INDEX live_log ON fedis.live_changes(batch_position,id) WHERE batch_position IS NOT NULL;
REVOKE ALL ON fedis.live_counter, fedis.live_changes FROM PUBLIC, fedis_runtime, fedis_operator;

-- Remote imports can create posts without a post_events row. Both local
-- and remote deletions still have their explicit recipients at this point.
CREATE FUNCTION fedis.capture_live_change() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_OP='UPDATE' AND NEW.version=OLD.version THEN RETURN NULL; END IF;
    IF NEW.deleted_at IS NOT NULL THEN
        IF TG_OP='INSERT' THEN RETURN NULL; END IF;
        INSERT INTO fedis.live_changes(post_id,version,event,previous_audience,previous_recipients)
        VALUES (NEW.id,NEW.version,'delete',OLD.audience,
            ARRAY(SELECT account_id FROM fedis.post_recipients WHERE post_id=NEW.id ORDER BY account_id));
    ELSE
        INSERT INTO fedis.live_changes(post_id,version,event)
        VALUES (NEW.id,NEW.version,CASE WHEN TG_OP='INSERT' THEN 'create' ELSE 'edit' END);
    END IF;
    RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION fedis.capture_live_change() FROM PUBLIC;
CREATE TRIGGER capture_live_change AFTER INSERT OR UPDATE OF version ON fedis.posts
    FOR EACH ROW EXECUTE FUNCTION fedis.capture_live_change();

CREATE FUNCTION fedis.publish_live_batch() RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    page bigint[];
    assigned bigint;
BEGIN
    IF NOT EXISTS (SELECT FROM fedis.live_changes WHERE batch_position IS NULL) THEN
        RETURN false;
    END IF;
    -- Serialize selection too. Skipping individual locked rows could let
    -- an edit overtake its create. A competing worker can do other work.
    PERFORM FROM fedis.live_counter FOR UPDATE SKIP LOCKED;
    IF NOT FOUND THEN RETURN false; END IF;
    -- Post writes serialize revisions of one object. A lower identity for
    -- another object may commit later, so always scan from the first pending row.
    page := ARRAY(SELECT id FROM fedis.live_changes WHERE batch_position IS NULL ORDER BY id LIMIT 64);
    IF cardinality(page)=0 THEN RETURN false; END IF;
    UPDATE fedis.live_counter SET last_position=last_position+1 RETURNING last_position INTO assigned;
    UPDATE fedis.live_changes SET batch_position=assigned, batched_at=statement_timestamp()
        WHERE id=ANY(page);
    RETURN true;
END;
$$;
REVOKE ALL ON FUNCTION fedis.publish_live_batch() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.publish_live_batch() TO fedis_runtime;
