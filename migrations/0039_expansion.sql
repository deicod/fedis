-- A committed activation visible at publication is an upper bound on the
-- follower audience. Re-approval always gets a new top-level transaction ID.
ALTER TABLE fedis.local_follows ADD COLUMN activation xid8 NOT NULL DEFAULT pg_current_xact_id();
CREATE FUNCTION fedis.mark_activation() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    NEW.activation := pg_current_xact_id();
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION fedis.mark_activation() FROM PUBLIC;
CREATE TRIGGER mark_activation BEFORE UPDATE OF active ON fedis.local_follows
FOR EACH ROW WHEN (NEW.active AND NOT OLD.active) EXECUTE FUNCTION fedis.mark_activation();
CREATE INDEX active_followers ON fedis.local_follows(followed,follower) WHERE active;

-- The event fixes post and version. Keep explicit remote grants separately
-- from the follower snapshot, including silent recipients.
CREATE TABLE fedis.outbound_creates (
    event bigint PRIMARY KEY REFERENCES fedis.post_events,
    uri text COLLATE "C" UNIQUE NOT NULL,
    audience text NOT NULL,
    explicit_ids bigint[] NOT NULL,
    publication pg_snapshot NOT NULL,
    last_follower bigint,
    after_id bigint NOT NULL DEFAULT 0,
    complete boolean NOT NULL DEFAULT false
);
CREATE TABLE fedis.deliveries (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    event bigint NOT NULL REFERENCES fedis.outbound_creates,
    inbox text COLLATE "C" NOT NULL,
    UNIQUE (event,inbox)
);
-- Retain every authorization path behind a shared endpoint for send-time checks.
CREATE TABLE fedis.delivery_recipients (
    delivery bigint REFERENCES fedis.deliveries,
    recipient bigint REFERENCES fedis.remote_actors,
    personal boolean NOT NULL,
    PRIMARY KEY (delivery,recipient)
);
REVOKE ALL ON fedis.outbound_creates, fedis.deliveries, fedis.delivery_recipients
    FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.capture_create() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF NEW.version > 1 THEN
        -- A stale Create must never acquire a new page after an edit or
        -- deletion. Retain prior destinations for later reconciliation.
        DELETE FROM fedis.jobs j USING fedis.post_events e
        WHERE e.post_id=NEW.post_id AND e.version=1 AND j.kind='expand' AND j.work_id=e.id;
        UPDATE fedis.outbound_creates SET explicit_ids='{}',complete=true
        WHERE event=(SELECT id FROM fedis.post_events WHERE post_id=NEW.post_id AND version=1);
        RETURN NEW;
    END IF;
    INSERT INTO fedis.outbound_creates(event,uri,audience,explicit_ids,publication,last_follower)
    SELECT NEW.id,p.object_uri || '/activity',p.audience,
        ARRAY(SELECT r.account_id FROM fedis.post_recipients r
              JOIN fedis.remote_actors USING(account_id) WHERE r.post_id=p.id),
        pg_current_snapshot(),
        CASE WHEN p.audience IN ('public','unlisted','followers') THEN (
            SELECT max(follower) FROM fedis.local_follows WHERE followed=p.author_id AND active
        ) END
    FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
    WHERE p.id=NEW.post_id AND a.kind='local' AND p.deleted_at IS NULL;
    IF EXISTS (SELECT FROM fedis.outbound_creates WHERE event=NEW.id AND
               (last_follower IS NOT NULL OR cardinality(explicit_ids)>0)) THEN
        PERFORM fedis.enqueue('expand',NEW.id);
    ELSE
        UPDATE fedis.outbound_creates SET complete=true WHERE event=NEW.id;
    END IF;
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION fedis.capture_create() FROM PUBLIC;
CREATE TRIGGER capture_create AFTER INSERT ON fedis.post_events
FOR EACH ROW EXECUTE FUNCTION fedis.capture_create();

-- Advance over candidates, including ineligible rows, so a page of withdrawn
-- or local recipients cannot terminate expansion early. Only a locked lease
-- may advance the cursor. The worker commits the page and job together.
CREATE FUNCTION fedis.expand_create(job_id bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    activity fedis.outbound_creates%ROWTYPE;
    author bigint;
    target bigint;
    page bigint[];
BEGIN
    IF NOT fedis.lock_job(job_id,token) THEN RAISE insufficient_privilege; END IF;
    SELECT c.* INTO STRICT activity FROM fedis.jobs j
    JOIN fedis.outbound_creates c ON c.event=j.work_id
    WHERE j.id=job_id AND j.kind='expand' FOR UPDATE OF c;
    IF activity.complete THEN RETURN false; END IF;
    SELECT p.author_id,p.id INTO author,target FROM fedis.post_events e
    JOIN fedis.posts p ON p.id=e.post_id AND p.version=e.version
    JOIN fedis.accounts a ON a.id=p.author_id
    WHERE e.id=activity.event AND p.deleted_at IS NULL AND NOT a.suspended
      AND p.audience=activity.audience;
    IF FOUND THEN
        page := ARRAY(
            (SELECT follower FROM fedis.local_follows
             WHERE follower<=activity.last_follower
               AND followed=author AND active AND follower>activity.after_id
             ORDER BY follower LIMIT 64)
            UNION
            SELECT id FROM unnest(activity.explicit_ids) id WHERE id>activity.after_id
            ORDER BY 1 LIMIT 64
        );
        WITH routes AS MATERIALIZED (
            SELECT r.account_id,
                CASE WHEN r.account_id=ANY(activity.explicit_ids) THEN r.inbox
                     ELSE coalesce(r.shared_inbox,r.inbox) END COLLATE "C" AS inbox,
                r.account_id=ANY(activity.explicit_ids) OR r.shared_inbox IS NULL AS personal
            FROM unnest(page) candidate
            JOIN fedis.remote_actors r ON r.account_id=candidate
            JOIN fedis.accounts a ON a.id=candidate
            WHERE NOT a.suspended AND NOT EXISTS (
                SELECT FROM fedis.local_blocks
                WHERE (blocker,blocked) IN ((author,candidate),(candidate,author)))
              AND CASE WHEN candidate=ANY(activity.explicit_ids) THEN EXISTS (
                  SELECT FROM fedis.post_recipients WHERE post_id=target AND account_id=candidate)
              ELSE EXISTS (
                  SELECT FROM fedis.local_follows WHERE followed=author AND follower=candidate
                    AND active AND pg_visible_in_snapshot(activation,activity.publication))
              END
        ), destinations AS (
            INSERT INTO fedis.deliveries(event,inbox)
            SELECT DISTINCT activity.event,inbox FROM routes ORDER BY inbox
            ON CONFLICT (event,inbox) DO SELECT RETURNING id,inbox
        )
        INSERT INTO fedis.delivery_recipients
            SELECT d.id,r.account_id,r.personal FROM routes r JOIN destinations d USING(inbox)
            ON CONFLICT DO NOTHING;
    END IF;
    UPDATE fedis.outbound_creates SET after_id=coalesce(page[cardinality(page)],after_id),
        complete=coalesce(cardinality(page),0)<64 WHERE event=activity.event;
    RETURN coalesce(cardinality(page),0)=64;
END
$$;
REVOKE ALL ON FUNCTION fedis.expand_create(bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.expand_create(bigint,bigint) TO fedis_runtime;
