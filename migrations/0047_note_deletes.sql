-- An early Delete reserves only the pair, never the Note URI.
CREATE TABLE fedis.deleted_notes (
    author bigint REFERENCES fedis.accounts,
    uri text COLLATE "C",
    PRIMARY KEY(author,uri)
);
REVOKE ALL ON fedis.deleted_notes FROM PUBLIC, fedis_runtime, fedis_operator;

-- Serialize even when there is no incoming_notes row to lock yet.
CREATE FUNCTION fedis.note_retired(work bigint) RETURNS boolean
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
    RETURN EXISTS (SELECT FROM fedis.deleted_notes d JOIN fedis.account_ids i ON i.id=d.author
                   WHERE i.actor_uri=receipt.sender AND d.uri=object_id);
END
$$;
REVOKE ALL ON FUNCTION fedis.note_retired(bigint) FROM PUBLIC;

ALTER FUNCTION fedis.record_create(bigint) RENAME TO record_live_create;
ALTER FUNCTION fedis.update_note(bigint,bigint,text) RENAME TO update_live_note;
REVOKE EXECUTE ON FUNCTION fedis.record_live_create(bigint), fedis.update_live_note(bigint,bigint,text)
    FROM fedis_runtime;

CREATE FUNCTION fedis.record_create(work bigint) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    IF fedis.note_retired(work) THEN RETURN false; END IF;
    RETURN fedis.record_live_create(work);
END
$$;

CREATE FUNCTION fedis.update_note(work bigint, expected bigint, fetched text)
RETURNS TABLE(action text, object_uri text, generation bigint)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    IF fedis.note_retired(work) THEN RETURN; END IF;
    RETURN QUERY SELECT * FROM fedis.update_live_note(work,expected,fetched);
END
$$;

CREATE FUNCTION fedis.delete_note(work bigint) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    receipt fedis.inbox;
    doc jsonb;
    note_uri text;
    event_uri text;
    origin text;
    actor bigint;
    target bigint;
    event_id bigint;
BEGIN
    SELECT * INTO STRICT receipt FROM fedis.inbox WHERE id=work FOR SHARE;
    BEGIN
        doc := convert_from(receipt.body,'UTF8')::jsonb;
    EXCEPTION WHEN data_exception THEN RETURN false;
    END;
    IF jsonb_typeof(doc->'object')='string' THEN
        note_uri := doc->>'object';
    ELSIF doc->'object'->>'type' IN ('Tombstone','Note')
          AND jsonb_typeof(doc->'object'->'id')='string' THEN
        note_uri := doc->'object'->>'id';
    ELSE RETURN false;
    END IF;
    event_uri := doc->>'id';
    origin := substring(receipt.sender COLLATE "C" FROM '^(https://[a-z0-9.-]+/)');
    IF doc->'type' IS DISTINCT FROM '"Delete"'::jsonb
       OR doc->'actor' IS DISTINCT FROM to_jsonb(receipt.sender)
       OR jsonb_typeof(doc->'id') IS DISTINCT FROM 'string'
       OR origin IS NULL OR origin=(SELECT 'https://' || domain || '/' FROM fedis.instance)
       OR NOT starts_with(note_uri,origin) OR NOT starts_with(event_uri,origin)
       OR event_uri=note_uri OR octet_length(note_uri)>2048 OR octet_length(event_uri)>2048
       OR (event_uri || note_uri) COLLATE "C" ~ '[[:space:][:cntrl:]]'
    THEN RETURN false; END IF;
    SELECT a.id INTO actor FROM fedis.accounts a JOIN fedis.account_ids i USING(id)
        WHERE i.actor_uri=receipt.sender AND a.kind='remote' FOR SHARE;
    IF NOT FOUND THEN RETURN false; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(note_uri,47));
    IF EXISTS (SELECT FROM fedis.incoming_notes WHERE uri=note_uri AND author<>receipt.sender)
       OR EXISTS (SELECT FROM fedis.posts WHERE object_uri=note_uri AND author_id<>actor)
       OR EXISTS (SELECT FROM fedis.deleted_notes WHERE uri=note_uri AND author=actor)
    THEN RETURN false; END IF;
    INSERT INTO fedis.incoming_activities VALUES(event_uri,NULL,sha256(convert_to(doc::text,'UTF8')))
    ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN false; END IF;
    INSERT INTO fedis.deleted_notes VALUES(actor,note_uri);
    DELETE FROM fedis.incoming_recipients WHERE note=note_uri;
    UPDATE fedis.posts SET deleted_at=clock_timestamp(), version=version+1,
        url=NULL, published_at=NULL, received_at=NULL, edited_at=NULL,
        source_text=NULL, content_html=NULL, spoiler_text=NULL, sensitive=NULL,
        language=NULL, audience=NULL
    WHERE object_uri=note_uri AND author_id=actor AND deleted_at IS NULL RETURNING id INTO target;
    IF FOUND THEN
        DELETE FROM fedis.post_revisions WHERE post_id=target;
        DELETE FROM fedis.post_recipients WHERE post_id=target;
        DELETE FROM fedis.jobs j USING fedis.post_events e
        WHERE e.post_id=target AND j.work_id=e.id AND j.kind IN ('home','notifications');
        event_id := fedis.record_post_event(target);
        PERFORM fedis.enqueue('home',event_id);
        PERFORM fedis.enqueue('notifications',event_id);
    END IF;
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION fedis.record_create(bigint), fedis.update_note(bigint,bigint,text),
    fedis.delete_note(bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.record_create(bigint), fedis.update_note(bigint,bigint,text),
    fedis.delete_note(bigint) TO fedis_runtime;

-- capture_create already cancels expansion and clears the previous payload.
-- The post version fence immediately invalidates all content sends. Walk the
-- immutable destinations in bounded pages, including attempts with no ACK.
CREATE TABLE fedis.outbound_deletes (
    event bigint PRIMARY KEY REFERENCES fedis.post_events,
    source_version bigint NOT NULL DEFAULT 1,
    after_delivery bigint NOT NULL DEFAULT 0
);
REVOKE ALL ON fedis.outbound_deletes FROM PUBLIC, fedis_runtime, fedis_operator;
ALTER TABLE fedis.deliveries
    DROP CONSTRAINT deliveries_check,
    ADD COLUMN retirement bigint REFERENCES fedis.outbound_deletes,
    ADD COLUMN previous bigint REFERENCES fedis.deliveries,
    ADD UNIQUE(retirement,inbox),
    ADD CHECK (num_nonnulls(event,message,reply,retirement)=1),
    ADD CHECK ((retirement IS NULL)=(previous IS NULL));
CREATE INDEX delivery_page ON fedis.deliveries(event,id) WHERE event IS NOT NULL;

CREATE FUNCTION fedis.capture_delete() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF EXISTS (SELECT FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
               WHERE p.id=NEW.post_id AND p.deleted_at IS NOT NULL AND a.kind='local') THEN
        INSERT INTO fedis.outbound_deletes(event) VALUES(NEW.id);
        PERFORM fedis.enqueue('expand',NEW.id);
    END IF;
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION fedis.capture_delete() FROM PUBLIC;
CREATE TRIGGER capture_delete AFTER INSERT ON fedis.post_events
FOR EACH ROW EXECUTE FUNCTION fedis.capture_delete();

ALTER FUNCTION fedis.expand_create(bigint,bigint) RENAME TO expand_content;
REVOKE EXECUTE ON FUNCTION fedis.expand_content(bigint,bigint) FROM fedis_runtime;
CREATE FUNCTION fedis.expand_create(job_id bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    cursor_row fedis.outbound_deletes;
    source_event bigint;
    final_version bigint;
    page bigint[];
BEGIN
    IF NOT fedis.lock_job(job_id,token) THEN RAISE insufficient_privilege; END IF;
    SELECT r.* INTO cursor_row FROM fedis.outbound_deletes r JOIN fedis.jobs j ON j.work_id=r.event
    WHERE j.id=job_id AND j.kind='expand' FOR UPDATE OF r;
    IF NOT FOUND THEN RETURN fedis.expand_content(job_id,token); END IF;
    SELECT prior.id, current_event.version INTO source_event,final_version
    FROM fedis.post_events current_event JOIN fedis.post_events prior USING(post_id)
    WHERE current_event.id=cursor_row.event AND prior.version=cursor_row.source_version
      AND prior.version<current_event.version;
    IF NOT FOUND THEN RETURN false; END IF;
    page := ARRAY(SELECT id FROM fedis.deliveries
                  WHERE event=source_event AND id>cursor_row.after_delivery ORDER BY id LIMIT 64);
    INSERT INTO fedis.deliveries(retirement,inbox,previous)
        SELECT cursor_row.event,inbox,id FROM fedis.deliveries WHERE id=ANY(page)
        ON CONFLICT (retirement,inbox) DO NOTHING;
    UPDATE fedis.deliveries SET outcome='permanent',last_error='deleted'
        WHERE id=ANY(page) AND outcome='pending';
    UPDATE fedis.outbound_deletes SET
        source_version=source_version+CASE WHEN cardinality(page)<64 THEN 1 ELSE 0 END,
        after_delivery=coalesce(page[64],0)
    WHERE event=cursor_row.event RETURNING * INTO cursor_row;
    RETURN cursor_row.source_version<final_version;
END
$$;
REVOKE ALL ON FUNCTION fedis.expand_create(bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.expand_create(bigint,bigint) TO fedis_runtime;

-- A late completion or expired lease cannot requeue cancelled content.
CREATE FUNCTION fedis.keep_cancelled() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    RETURN OLD;
END
$$;
REVOKE ALL ON FUNCTION fedis.keep_cancelled() FROM PUBLIC;
CREATE TRIGGER keep_cancelled BEFORE UPDATE ON fedis.deliveries
FOR EACH ROW WHEN (OLD.last_error='deleted') EXECUTE FUNCTION fedis.keep_cancelled();

ALTER FUNCTION fedis.delivery_target(bigint,bigint,bigint) RENAME TO live_target;
REVOKE EXECUTE ON FUNCTION fedis.live_target(bigint,bigint,bigint) FROM fedis_runtime;
CREATE FUNCTION fedis.delivery_target(job bigint, token bigint, item bigint)
RETURNS TABLE(author text, actor text, inbox text, activity text, payload text, remaining bigint)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT * FROM fedis.live_target(job,token,item)
    UNION ALL
    SELECT sender.actor_uri, recipient.actor_uri, d.inbox, p.object_uri || '/delete',
        jsonb_build_object('@context','https://www.w3.org/ns/activitystreams',
            'type','Delete','id',p.object_uri || '/delete','actor',sender.actor_uri,
            'object',jsonb_build_object('type','Tombstone','id',p.object_uri))::text,
        floor(extract(epoch FROM j.lease_until-statement_timestamp())*1000)::bigint
    FROM fedis.jobs j
    JOIN fedis.delivery_origins o ON o.id=j.work_id
    JOIN fedis.deliveries d ON d.id=o.current_delivery AND d.origin=o.authority
    JOIN fedis.post_events e ON e.id=d.retirement
    JOIN fedis.posts p ON p.id=e.post_id AND p.deleted_at IS NOT NULL
    JOIN fedis.account_ids sender ON sender.id=p.author_id
    JOIN LATERAL (SELECT recipient FROM fedis.delivery_recipients
                  WHERE delivery=d.previous ORDER BY recipient LIMIT 1) r ON true
    JOIN fedis.account_ids recipient ON recipient.id=r.recipient
    WHERE j.id=job AND j.kind='deliver' AND j.generation=token AND j.lease_until>statement_timestamp()
      AND d.id=item AND d.outcome='pending'
    LIMIT 1
$$;
REVOKE ALL ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) TO fedis_runtime;
