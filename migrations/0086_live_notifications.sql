-- Inbox IDs and decision cutoffs are independent of post revision keys.
ALTER TABLE fedis.live_changes
    DROP CONSTRAINT live_changes_event_check,
    ALTER COLUMN post_id DROP NOT NULL,
    ADD COLUMN inbox_id bigint,
    ADD COLUMN recipient_id bigint,
    ADD CHECK ((event IN ('create','edit','delete') AND post_id IS NOT NULL
                AND inbox_id IS NULL AND recipient_id IS NULL)
        OR (event IN ('notification','notifications_merged') AND post_id IS NULL
                AND inbox_id IS NOT NULL AND recipient_id IS NOT NULL));

-- A sender's cutoff range can also contain ordinary, never-filtered alerts.
-- Retain exact membership so those cannot authorize a private merge signal.
CREATE TABLE fedis.notification_merges (
    notification_id bigint PRIMARY KEY REFERENCES fedis.notifications ON DELETE CASCADE,
    cutoff bigint NOT NULL REFERENCES fedis.notification_decisions
);
CREATE INDEX merged_by_cutoff ON fedis.notification_merges(cutoff,notification_id);
REVOKE ALL ON fedis.notification_merges FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.capture_live_alert() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_OP='INSERT' THEN
        IF NOT NEW.filtered THEN
            INSERT INTO fedis.live_changes(inbox_id,recipient_id,version,event)
            VALUES(NEW.id,NEW.recipient_id,1,'notification');
        END IF;
    ELSIF OLD.filtered AND NOT NEW.filtered THEN
        INSERT INTO fedis.notification_merges
        SELECT NEW.id,min(cutoff) FROM fedis.notification_decisions
        WHERE recipient_id=NEW.recipient_id AND sender_id=NEW.sender_id AND cutoff>=NEW.id;
    END IF;
    RETURN NULL;
END
$$;
CREATE TRIGGER capture_live_alert AFTER INSERT OR UPDATE OF filtered ON fedis.notifications
FOR EACH ROW EXECUTE FUNCTION fedis.capture_live_alert();

CREATE FUNCTION fedis.capture_live_merge() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    INSERT INTO fedis.live_changes(inbox_id,recipient_id,version,event)
    VALUES(NEW.cutoff,NEW.recipient_id,1,'notifications_merged');
    RETURN NULL;
END
$$;
CREATE TRIGGER capture_live_merge AFTER UPDATE OF completed_at ON fedis.notification_decisions
FOR EACH ROW WHEN (NEW.accepted AND OLD.completed_at IS NULL AND NEW.completed_at IS NOT NULL)
EXECUTE FUNCTION fedis.capture_live_merge();
REVOKE ALL ON FUNCTION fedis.capture_live_alert(), fedis.capture_live_merge() FROM PUBLIC;

DROP FUNCTION fedis.read_live_batch(bigint);
CREATE FUNCTION fedis.read_live_batch(cursor_position bigint)
RETURNS TABLE(head bigint, change_id bigint, target bigint, version bigint, event text,
              previous_audience text, previous_recipients bigint[], recipient_id bigint)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT last_position,c.id,coalesce(c.post_id,c.inbox_id),c.version,c.event,
        c.previous_audience,c.previous_recipients,c.recipient_id
    FROM fedis.live_counter LEFT JOIN fedis.live_changes c ON c.batch_position=cursor_position+1
$$;

CREATE FUNCTION fedis.live_identity(digest bytea)
RETURNS TABLE(member bigint, viewer bigint, statuses boolean, alerts boolean)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT t.membership_id,v.account_id,v.scopes && ARRAY['read','read:statuses'],
        v.scopes && ARRAY['read','read:notifications']
    FROM fedis.verify_token(digest) v JOIN fedis.user_tokens t ON t.token_digest=digest
    WHERE v.account_id IS NOT NULL AND v.scopes && ARRAY['read','read:statuses','read:notifications']
$$;

CREATE FUNCTION fedis.live_alert(digest bytea, home boolean, target bigint, merged boolean)
RETURNS TABLE(payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    reader record;
BEGIN
    SELECT * INTO reader FROM fedis.live_identity(digest) r
    WHERE r.alerts AND (NOT home OR r.statuses);
    IF NOT FOUND THEN RETURN; END IF;
    IF merged THEN
        IF EXISTS (SELECT FROM fedis.notification_merges g JOIN fedis.member_alerts(reader.member) n
                   ON n.id=g.notification_id WHERE g.cutoff=target AND NOT n.filtered) THEN
            payload := '1';
        END IF;
    ELSIF target IS NOT NULL THEN
        SELECT a.payload INTO payload FROM fedis.individual_notifications(digest,'show',
            jsonb_build_object('id',target)) a WHERE a.code=200 AND NOT (a.payload::jsonb ? 'filtered');
    END IF;
    RETURN NEXT;
END
$$;
REVOKE ALL ON FUNCTION fedis.read_live_batch(bigint), fedis.live_identity(bytea),
    fedis.live_alert(bytea,boolean,bigint,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.read_live_batch(bigint), fedis.live_identity(bytea),
    fedis.live_alert(bytea,boolean,bigint,boolean) TO fedis_runtime;
