-- A remote Like is a favourite. Its immutable activity ID distinguishes
-- successive generations. For Announce the wrapper URI already does this.
ALTER TABLE fedis.interactions ADD COLUMN activity text COLLATE "C" UNIQUE
    REFERENCES fedis.incoming_activities;
CREATE TABLE fedis.early_reaction_undos (
    actor bigint NOT NULL REFERENCES fedis.remote_actors,
    uri text COLLATE "C" NOT NULL,
    recipient bigint REFERENCES fedis.accounts,
    kind text,
    target text COLLATE "C"
);
CREATE INDEX early_reaction_lookup ON fedis.early_reaction_undos(actor,uri);
REVOKE ALL ON fedis.early_reaction_undos FROM PUBLIC, fedis_runtime, fedis_operator;

-- A later Create or Update cannot reinterpret an Announce as a Note.
CREATE OR REPLACE FUNCTION fedis.note_retired(work bigint) RETURNS boolean
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    receipt fedis.inbox;
    object_id text;
BEGIN
    SELECT * INTO STRICT receipt FROM fedis.inbox WHERE id=work FOR SHARE;
    BEGIN
        object_id := convert_from(receipt.body,'UTF8')::jsonb->'object'->>'id';
    EXCEPTION WHEN data_exception THEN RETURN true;
    END;
    IF object_id IS NULL OR octet_length(object_id)>2048 THEN RETURN true; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(object_id,47));
    RETURN EXISTS (SELECT FROM fedis.posts WHERE object_uri=object_id AND boost_of_id IS NOT NULL)
        OR EXISTS (SELECT FROM fedis.deleted_notes d JOIN fedis.account_ids i ON i.id=d.author
                   WHERE i.actor_uri=receipt.sender AND d.uri=object_id);
END
$$;

-- A personal delivery goes to the local original author or, for a boost,
-- a follower of its sender. A shared receipt still needs local relevance.
CREATE FUNCTION fedis.reaction_route(src bigint, owner_id bigint, kind text, dst bigint)
RETURNS boolean LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT EXISTS (SELECT FROM fedis.accounts a WHERE a.id=owner_id AND a.kind='local'
                   AND (dst IS NULL OR dst=a.id))
        OR (kind='Announce' AND EXISTS (
            SELECT FROM fedis.local_follows f JOIN fedis.accounts a ON a.id=f.follower
            WHERE f.followed=src AND f.active AND a.kind='local' AND NOT a.suspended
              AND (dst IS NULL OR dst=f.follower)));
END;
REVOKE ALL ON FUNCTION fedis.reaction_route(bigint,bigint,text,bigint) FROM PUBLIC;

-- Run inside Lease::finish. A signed Announce supplies no Note content or grants.
CREATE FUNCTION fedis.record_reaction(work bigint) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    receipt fedis.inbox;
    doc jsonb;
    ref jsonb;
    base text;
    origin text;
    route text;
    src bigint;
    dst bigint;
    cancel boolean;
    activity_uri text;
    action_type text;
    target_uri text;
    original fedis.posts;
    visibility text;
    everyone constant text := 'https://www.w3.org/ns/activitystreams#Public';
    targets text[];
    copies text[];
    published timestamptz;
    candidate bigint;
BEGIN
    SELECT * INTO STRICT receipt FROM fedis.inbox WHERE id=work FOR SHARE;
    BEGIN
        doc := convert_from(receipt.body,'UTF8')::jsonb;
    EXCEPTION WHEN data_exception THEN RETURN false;
    END;
    SELECT 'https://' || domain INTO STRICT base FROM fedis.instance WHERE singleton;
    origin := substring(receipt.sender COLLATE "C" FROM '^(https://[a-z0-9.-]+)/');
    IF origin IS NULL OR origin=base OR doc->'actor' IS DISTINCT FROM to_jsonb(receipt.sender)
       OR coalesce(doc->>'type','') NOT IN ('Like','Announce','Undo')
       OR jsonb_typeof(doc->'id') IS DISTINCT FROM 'string'
       OR NOT starts_with(doc->>'id',origin || '/') OR octet_length(doc->>'id')>2048
       OR (doc->>'id') COLLATE "C" ~ '[[:space:][:cntrl:]]'
    THEN RETURN false; END IF;
    cancel := doc->>'type'='Undo';
    ref := CASE WHEN cancel THEN doc->'object' ELSE doc END;
    IF cancel AND jsonb_typeof(ref)='string' THEN
        activity_uri := doc->>'object';
    ELSIF ref->>'type' IN ('Like','Announce') AND ref->'actor'=doc->'actor'
          AND jsonb_typeof(ref->'id')='string' AND jsonb_typeof(ref->'object')='string' THEN
        activity_uri := ref->>'id';
        action_type := ref->>'type';
        target_uri := ref->>'object';
        IF octet_length(target_uri) NOT BETWEEN 1 AND 2048 OR target_uri=activity_uri
        THEN RETURN false; END IF;
    ELSE RETURN false;
    END IF;
    IF NOT starts_with(activity_uri,origin || '/') OR octet_length(activity_uri)>2048
       OR activity_uri COLLATE "C" ~ '[[:space:][:cntrl:]]' OR (cancel AND activity_uri=doc->>'id')
    THEN RETURN false; END IF;
    SELECT a.id INTO src FROM fedis.account_ids i JOIN fedis.accounts a USING(id)
    JOIN fedis.remote_actors r ON r.account_id=i.id
    WHERE i.actor_uri=receipt.sender AND (cancel OR NOT a.suspended) FOR SHARE OF a;
    IF NOT FOUND THEN RETURN false; END IF;
    route := split_part(receipt.target,'?',1);
    IF route<>base || '/inbox' THEN
        SELECT i.id INTO dst FROM fedis.account_ids i JOIN fedis.accounts a USING(id)
        WHERE i.actor_uri=left(route,-6) AND right(route,6)='/inbox' AND a.kind='local';
        IF NOT FOUND THEN RETURN false; END IF;
    END IF;

    -- Serialize with Note imports (same object namespace) and earlier Undo.
    PERFORM pg_advisory_xact_lock(hashtextextended(activity_uri,47));
    IF cancel THEN
        SELECT p.* INTO original FROM fedis.posts p JOIN (
            SELECT post_id,'Like' AS action FROM fedis.interactions
                WHERE activity=activity_uri AND account_id=src AND interactions.kind='favourite'
            UNION ALL
            SELECT boost_of_id,'Announce' FROM fedis.posts WHERE object_uri=activity_uri
                AND author_id=src AND boost_of_id IS NOT NULL AND deleted_at IS NULL
        ) live ON live.post_id=p.id
        WHERE (action_type IS NULL OR action_type=live.action) AND (target_uri IS NULL OR target_uri=p.object_uri)
          AND (dst IS NULL OR fedis.reaction_route(src,p.author_id,live.action,dst));
        IF NOT FOUND AND EXISTS (SELECT FROM fedis.incoming_activities a WHERE a.uri=activity_uri)
        THEN RETURN false; END IF;
        INSERT INTO fedis.incoming_activities VALUES
            (doc->>'id',NULL,sha256(convert_to(doc::text,'UTF8'))) ON CONFLICT DO NOTHING;
        IF NOT FOUND THEN RETURN false; END IF;
        IF original.id IS NULL THEN
            INSERT INTO fedis.early_reaction_undos VALUES(src,activity_uri,dst,action_type,target_uri);
            RETURN true;
        END IF;
        DELETE FROM fedis.interactions WHERE activity=activity_uri AND account_id=src;
        IF FOUND THEN RETURN true; END IF;
        UPDATE fedis.posts SET deleted_at=clock_timestamp(),version=version+1,
            url=NULL,published_at=NULL,received_at=NULL,content_html=NULL,
            spoiler_text=NULL,sensitive=NULL,audience=NULL
        WHERE author_id=src AND object_uri=activity_uri AND boost_of_id=original.id AND deleted_at IS NULL;
        RETURN FOUND;
    END IF;

    SELECT p.* INTO original FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
    WHERE p.object_uri=target_uri AND p.deleted_at IS NULL AND p.boost_of_id IS NULL
      AND NOT a.suspended AND fedis.reaction_route(src,a.id,action_type,dst)
      AND NOT EXISTS (SELECT FROM fedis.local_blocks
                      WHERE (blocker,blocked) IN ((src,a.id),(a.id,src))) FOR SHARE OF p,a;
    IF NOT FOUND THEN RETURN false; END IF;
    IF action_type='Like' THEN
        IF fedis.read_note(target_uri,receipt.sender) IS NULL THEN RETURN false; END IF;
    ELSE
        targets := fedis.addresses(doc->'to');
        copies := fedis.addresses(doc->'cc');
        IF targets IS NULL OR copies IS NULL OR original.audience NOT IN ('public','unlisted')
           OR NOT everyone=ANY(targets || copies)
           OR EXISTS (SELECT FROM fedis.posts WHERE object_uri=activity_uri)
           OR EXISTS (SELECT FROM fedis.incoming_notes n WHERE n.uri=activity_uri)
           OR EXISTS (SELECT FROM fedis.deleted_notes d WHERE d.author=src AND d.uri=activity_uri)
        THEN RETURN false; END IF;
        visibility := CASE WHEN everyone=ANY(targets) AND original.audience='public'
                           THEN 'public' ELSE 'unlisted' END;
    END IF;
    INSERT INTO fedis.incoming_activities VALUES
        (activity_uri,NULL,sha256(convert_to(doc::text,'UTF8'))) ON CONFLICT DO NOTHING;
    IF NOT FOUND OR EXISTS (
        SELECT FROM fedis.early_reaction_undos u WHERE u.actor=src AND u.uri=activity_uri
          AND (u.kind IS NULL OR (u.kind=action_type AND u.target=target_uri))
          AND fedis.reaction_route(src,original.author_id,action_type,u.recipient))
    THEN RETURN false; END IF;
    IF action_type='Like' THEN
        INSERT INTO fedis.interactions(account_id,post_id,kind,activity)
        VALUES(src,original.id,'favourite',activity_uri) ON CONFLICT DO NOTHING;
        RETURN FOUND;
    END IF;
    published := least(fedis.note_time(doc->>'published'),receipt.received_at);
    IF published<timestamptz 'epoch' + interval '1 millisecond' THEN
        published := receipt.received_at;
    END IF;
    FOR attempt IN 1..16 LOOP
        candidate := (floor(extract(epoch FROM published)*1000)::bigint << 16)
                     | (nextval('fedis.status_suffix') & 65535);
        INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
                                content_html,audience,boost_of_id)
        VALUES(candidate,src,activity_uri,activity_uri,published,receipt.received_at,'',visibility,original.id)
        ON CONFLICT DO NOTHING;
        IF FOUND THEN RETURN true; END IF;
        IF EXISTS (SELECT FROM fedis.posts WHERE author_id=src AND boost_of_id=original.id
                   AND deleted_at IS NULL) THEN RETURN false; END IF;
        IF attempt=16 THEN RAISE EXCEPTION 'remote post ID exhaustion'; END IF;
    END LOOP;
END
$$;
REVOKE ALL ON FUNCTION fedis.record_reaction(bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.record_reaction(bigint) TO fedis_runtime;

-- Keep the Like identity after unfavouriting. Never send an Undo for a
-- pre-upgrade local favourite, or queue anything for private bookmarks.
CREATE TABLE fedis.like_messages (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    actor bigint NOT NULL REFERENCES fedis.accounts,
    post_id bigint NOT NULL REFERENCES fedis.posts,
    favourite bigint NOT NULL,
    undo boolean NOT NULL,
    payload jsonb NOT NULL,
    UNIQUE (actor,post_id,favourite,undo)
);
REVOKE ALL ON fedis.like_messages FROM PUBLIC, fedis_runtime, fedis_operator;
ALTER TABLE fedis.deliveries
    DROP CONSTRAINT deliveries_check,
    ADD COLUMN like_message bigint UNIQUE REFERENCES fedis.like_messages,
    ADD CHECK (num_nonnulls(event,message,reply,retirement,like_message)=1);

CREATE FUNCTION fedis.capture_like() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    f fedis.interactions;
    sender text;
    target text;
    endpoint text;
    activity jsonb;
    item bigint;
BEGIN
    f := CASE WHEN TG_OP='DELETE' THEN OLD ELSE NEW END;
    IF f.kind<>'favourite' THEN RETURN NULL; END IF;
    SELECT i.actor_uri,p.object_uri,r.inbox INTO sender,target,endpoint
    FROM fedis.posts p JOIN fedis.remote_actors r ON r.account_id=p.author_id
    JOIN fedis.accounts a ON a.id=f.account_id AND a.kind='local'
    JOIN fedis.account_ids i ON i.id=a.id
    WHERE p.id=f.post_id AND p.boost_of_id IS NULL;
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF TG_OP='INSERT' THEN
        activity := jsonb_build_object('type','Like','id',sender || '#likes/' || f.id,
            'actor',sender,'object',target);
    ELSE
        SELECT jsonb_build_object('type','Undo','id',(payload->>'id') || '/undo',
            'actor',sender,'object',payload - '@context') INTO activity
        FROM fedis.like_messages WHERE actor=f.account_id AND post_id=f.post_id
          AND favourite=f.id AND NOT undo;
        IF NOT FOUND THEN RETURN NULL; END IF;
    END IF;
    INSERT INTO fedis.like_messages(actor,post_id,favourite,undo,payload)
    VALUES(f.account_id,f.post_id,f.id,TG_OP='DELETE',activity ||
        jsonb_build_object('@context','https://www.w3.org/ns/activitystreams'))
    RETURNING id INTO item;
    INSERT INTO fedis.deliveries(like_message,inbox) VALUES(item,endpoint);
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.capture_like() FROM PUBLIC;
CREATE TRIGGER capture_like AFTER INSERT OR DELETE ON fedis.interactions
FOR EACH ROW EXECUTE FUNCTION fedis.capture_like();

-- Run after capture_create's wrapper snapshot. Use the same bounded
-- follower expansion as Notes plus a personal route to the original author.
CREATE FUNCTION fedis.capture_reblog() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp SET timezone = 'UTC' AS $$
DECLARE
    wrapper fedis.posts;
    original fedis.posts;
    sender text;
    addressing jsonb;
    prior bigint;
BEGIN
    SELECT p.* INTO wrapper FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
    WHERE p.id=NEW.post_id AND p.boost_of_id IS NOT NULL AND a.kind='local';
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF wrapper.deleted_at IS NOT NULL THEN
        SELECT id INTO STRICT prior FROM fedis.post_events WHERE post_id=wrapper.id AND version=1;
        DELETE FROM fedis.jobs WHERE kind='expand' AND work_id=prior;
        DELETE FROM fedis.post_recipients WHERE post_id=wrapper.id;
        UPDATE fedis.outbound_creates SET complete=true,explicit_ids='{}'
        WHERE event=prior AND payload IS NOT NULL;
        IF FOUND THEN
            INSERT INTO fedis.outbound_deletes(event) VALUES(NEW.id);
            PERFORM fedis.enqueue('expand',NEW.id);
        END IF;
        RETURN NULL;
    END IF;
    SELECT * INTO STRICT original FROM fedis.posts WHERE id=wrapper.boost_of_id;
    SELECT actor_uri INTO STRICT sender FROM fedis.account_ids WHERE id=wrapper.author_id;
    addressing := fedis.local_note(wrapper,sender);
    INSERT INTO fedis.post_recipients
        SELECT wrapper.id,account_id,false FROM fedis.remote_actors WHERE account_id=original.author_id;
    UPDATE fedis.outbound_creates SET
        explicit_ids=ARRAY(SELECT account_id FROM fedis.post_recipients WHERE post_id=wrapper.id),
        complete=false,
        payload=jsonb_build_object('@context',addressing->'@context','type','Announce',
            'id',wrapper.object_uri,'actor',sender,'object',original.object_uri,
            'published',wrapper.published_at,'to',addressing->'to','cc',addressing->'cc')
    WHERE event=NEW.id;
    PERFORM fedis.enqueue('expand',NEW.id);
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.capture_reblog() FROM PUBLIC;
CREATE TRIGGER capture_reblog AFTER INSERT ON fedis.post_events
FOR EACH ROW EXECUTE FUNCTION fedis.capture_reblog();

-- Each eligible route must still be able to see the independent original.
-- This also fences a pending Announce when the original has been deleted.
CREATE OR REPLACE FUNCTION fedis.create_target(job bigint, token bigint, item bigint)
RETURNS TABLE(author text, actor text, inbox text, activity text, payload text, remaining bigint)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT sender.actor_uri, recipient.actor_uri, d.inbox, c.uri, c.payload::text,
           floor(extract(epoch FROM j.lease_until-statement_timestamp())*1000)::bigint
    FROM fedis.jobs j
    JOIN fedis.delivery_origins o ON o.id=j.work_id
    JOIN fedis.deliveries d ON d.id=o.current_delivery AND d.origin=o.authority
    JOIN fedis.outbound_creates c ON c.event=d.event
    JOIN fedis.post_events e ON e.id=c.event
    JOIN fedis.posts p ON p.id=e.post_id AND p.version=e.version AND p.audience=c.audience
    JOIN fedis.accounts a ON a.id=p.author_id AND a.kind='local' AND NOT a.suspended
    JOIN fedis.account_ids sender ON sender.id=a.id
    JOIN fedis.delivery_recipients r ON r.delivery=d.id
    JOIN fedis.remote_actors remote ON remote.account_id=r.recipient
    JOIN fedis.accounts b ON b.id=r.recipient AND NOT b.suspended
    JOIN fedis.account_ids recipient ON recipient.id=b.id
    WHERE j.id=job AND j.kind='deliver' AND j.generation=token AND j.lease_until>statement_timestamp()
      AND d.id=item AND d.outcome='pending' AND p.deleted_at IS NULL
      AND (p.boost_of_id IS NULL OR EXISTS (
          SELECT FROM fedis.posts original JOIN fedis.accounts owner ON owner.id=original.author_id
          WHERE original.id=p.boost_of_id AND original.deleted_at IS NULL
            AND original.audience IN ('public','unlisted') AND NOT owner.suspended
            AND NOT EXISTS (SELECT FROM fedis.local_blocks
                WHERE (blocker,blocked) IN ((a.id,owner.id),(owner.id,a.id),
                                            (b.id,owner.id),(owner.id,b.id)))))
      AND d.inbox=CASE WHEN r.personal THEN remote.inbox ELSE remote.shared_inbox END
      AND NOT EXISTS (SELECT FROM fedis.local_blocks
                      WHERE (blocker,blocked) IN ((a.id,b.id),(b.id,a.id)))
      AND CASE WHEN b.id=ANY(c.explicit_ids) THEN r.personal AND EXISTS (
          SELECT FROM fedis.post_recipients WHERE post_id=p.id AND account_id=b.id)
      ELSE b.id<=c.last_follower AND EXISTS (
          SELECT FROM fedis.local_follows WHERE follower=b.id AND followed=a.id AND active
            AND pg_visible_in_snapshot(activation,c.publication))
      END
    ORDER BY r.recipient LIMIT 1
$$;

-- Retire Announce through the Delete destination walk. The peer must get
-- an embedded Undo, never a Delete for the original or the wrapper.
ALTER FUNCTION fedis.delivery_target(bigint,bigint,bigint) RENAME TO post_target;
REVOKE EXECUTE ON FUNCTION fedis.post_target(bigint,bigint,bigint) FROM fedis_runtime;
CREATE FUNCTION fedis.delivery_target(job bigint, token bigint, item bigint)
RETURNS TABLE(author text, actor text, inbox text, activity text, payload text, remaining bigint)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT t.author,t.actor,t.inbox,
        CASE WHEN c.event IS NULL THEN t.activity ELSE c.uri || '/undo' END,
        CASE WHEN c.event IS NULL THEN t.payload ELSE jsonb_build_object(
            '@context',c.payload->'@context','type','Undo','id',c.uri || '/undo',
            'actor',t.author,'object',c.payload - '@context',
            'to',c.payload->'to','cc',c.payload->'cc')::text END,t.remaining
    FROM fedis.post_target(job,token,item) t
    JOIN fedis.deliveries d ON d.id=item
    LEFT JOIN fedis.deliveries prev ON prev.id=d.previous
    LEFT JOIN fedis.outbound_creates c ON c.event=prev.event AND c.payload->>'type'='Announce'
    UNION ALL
    SELECT m.payload->>'actor',recipient.actor_uri,d.inbox,m.payload->>'id',m.payload::text,
        floor(extract(epoch FROM j.lease_until-statement_timestamp())*1000)::bigint
    FROM fedis.jobs j
    JOIN fedis.delivery_origins o ON o.id=j.work_id
    JOIN fedis.deliveries d ON d.id=o.current_delivery AND d.origin=o.authority
    JOIN fedis.like_messages m ON m.id=d.like_message
    JOIN fedis.posts p ON p.id=m.post_id
    JOIN fedis.remote_actors remote ON remote.account_id=p.author_id AND remote.inbox=d.inbox
    JOIN fedis.account_ids recipient ON recipient.id=p.author_id
    JOIN fedis.accounts a ON a.id=m.actor AND NOT a.suspended
    JOIN fedis.accounts b ON b.id=p.author_id AND NOT b.suspended
    WHERE j.id=job AND j.kind='deliver' AND j.generation=token AND j.lease_until>statement_timestamp()
      AND d.id=item AND d.outcome='pending'
      AND CASE WHEN m.undo THEN
          -- Mastodon removes Likes by account and post, even for an old ID.
          NOT EXISTS (SELECT FROM fedis.like_messages newer
                      JOIN fedis.deliveries sent ON sent.like_message=newer.id
                      WHERE newer.actor=m.actor AND newer.post_id=m.post_id
                        AND newer.favourite>m.favourite AND NOT newer.undo AND sent.attempts>0)
      ELSE p.deleted_at IS NULL AND EXISTS (SELECT FROM fedis.interactions WHERE id=m.favourite)
        AND NOT EXISTS (SELECT FROM fedis.local_blocks
                        WHERE (blocker,blocked) IN ((a.id,b.id),(b.id,a.id)))
        AND (p.audience IN ('public','unlisted')
            OR (p.audience='followers' AND EXISTS (
                SELECT FROM fedis.local_follows WHERE follower=a.id AND followed=b.id AND active))
            OR EXISTS (SELECT FROM fedis.post_recipients WHERE post_id=p.id AND account_id=a.id))
      END
$$;
REVOKE ALL ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) FROM PUBLIC, fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) TO fedis_runtime;

-- Track each Announce from expansion until its withdrawal is terminal.
-- A reboost can expand before the preceding Undo has even been queued.
-- The event ID orders generations under change_boost's actor/target lock.
CREATE TABLE fedis.announce_routes (
    delivery bigint PRIMARY KEY REFERENCES fedis.deliveries,
    actor bigint NOT NULL,
    original bigint NOT NULL,
    inbox text COLLATE "C" NOT NULL,
    event bigint NOT NULL,
    UNIQUE (actor,original,inbox,event)
);
REVOKE ALL ON fedis.announce_routes FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.track_announce() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    INSERT INTO fedis.announce_routes
    SELECT NEW.id,p.author_id,p.boost_of_id,NEW.inbox,NEW.event
    FROM fedis.post_events e JOIN fedis.posts p ON p.id=e.post_id
    WHERE e.id=NEW.event AND p.boost_of_id IS NOT NULL;
    RETURN NULL;
END
$$;
CREATE TRIGGER track_announce AFTER INSERT ON fedis.deliveries
FOR EACH ROW WHEN (NEW.event IS NOT NULL) EXECUTE FUNCTION fedis.track_announce();

CREATE FUNCTION fedis.release_announce() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    DELETE FROM fedis.announce_routes WHERE delivery=NEW.previous;
    RETURN NULL;
END
$$;
CREATE TRIGGER release_announce AFTER UPDATE OF outcome ON fedis.deliveries
FOR EACH ROW WHEN (NEW.previous IS NOT NULL AND NEW.outcome<>'pending')
EXECUTE FUNCTION fedis.release_announce();
REVOKE ALL ON FUNCTION fedis.track_announce(), fedis.release_announce() FROM PUBLIC;

-- Skip blocked attempts both when claiming and when scheduling the next
-- wakeup. A pending Undo owns the next retry time. If expansion hasn't
-- reached this destination yet, inserting the Undo wakes the origin.
CREATE VIEW fedis.ready_deliveries AS
    SELECT d.* FROM fedis.deliveries d WHERE d.outcome='pending'
      AND NOT EXISTS (
          SELECT FROM fedis.announce_routes current_route
          JOIN fedis.announce_routes prior USING(actor,original,inbox)
          WHERE current_route.delivery=d.id AND prior.event<current_route.event);
REVOKE ALL ON fedis.ready_deliveries FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE OR REPLACE FUNCTION fedis.next_delivery(job bigint, token bigint, peer bigint) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    wake timestamptz;
BEGIN
    UPDATE fedis.delivery_origins SET current_delivery=NULL WHERE id=peer;
    SELECT greatest(d.due,o.cooldown,clock_timestamp()) INTO wake
    FROM fedis.delivery_origins o JOIN fedis.ready_deliveries d ON d.origin=o.authority
    WHERE o.id=peer ORDER BY d.due,d.id LIMIT 1;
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

CREATE OR REPLACE FUNCTION fedis.claim_deliveries(slots integer)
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
        SELECT id INTO delivery FROM fedis.ready_deliveries
        WHERE origin=peer.authority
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
