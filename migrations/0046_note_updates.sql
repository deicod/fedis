-- Retain the publication bound across edits. Never take a fresh snapshot
-- for an Update or rebuild a missing grant from today's followers.
CREATE OR REPLACE FUNCTION fedis.capture_create() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    prior fedis.outbound_creates;
    suffix text := '/activity';
BEGIN
    IF NEW.version > 1 THEN
        SELECT c.* INTO prior FROM fedis.outbound_creates c JOIN fedis.post_events e ON e.id=c.event
        WHERE e.post_id=NEW.post_id AND e.version=NEW.version-1;
        IF NOT FOUND THEN RETURN NEW; END IF;
        DELETE FROM fedis.jobs WHERE kind='expand' AND work_id=prior.event;
        UPDATE fedis.outbound_creates SET explicit_ids='{}',complete=true,payload=NULL
        WHERE event=prior.event;
        suffix := '/updates/' || NEW.version;
    END IF;
    INSERT INTO fedis.outbound_creates(event,uri,audience,explicit_ids,publication,last_follower,payload)
    SELECT NEW.id,p.object_uri || suffix,p.audience,
        coalesce(prior.explicit_ids,ARRAY(SELECT r.account_id FROM fedis.post_recipients r
              JOIN fedis.remote_actors USING(account_id) WHERE r.post_id=p.id)),
        coalesce(prior.publication,pg_current_snapshot()),
        CASE WHEN NEW.version>1 THEN prior.last_follower
             WHEN p.audience IN ('public','unlisted','followers') THEN (
            SELECT max(follower) FROM fedis.local_follows WHERE followed=p.author_id AND active
        ) END,
        jsonb_build_object('@context',note->'@context',
            'type',CASE WHEN NEW.version=1 THEN 'Create' ELSE 'Update' END,
            'id',p.object_uri || suffix,'actor',i.actor_uri,'object',note,
            'published',coalesce(note->'updated',note->'published'),'to',note->'to','cc',note->'cc')
    FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
    JOIN fedis.account_ids i ON i.id=a.id
    CROSS JOIN LATERAL fedis.local_note(p,i.actor_uri) note
    WHERE p.id=NEW.post_id AND a.kind='local' AND p.deleted_at IS NULL
      AND (NEW.version=1 OR (p.edited_at IS NOT NULL AND p.audience=prior.audience));
    IF EXISTS (SELECT FROM fedis.outbound_creates WHERE event=NEW.id AND
               (last_follower IS NOT NULL OR cardinality(explicit_ids)>0)) THEN
        PERFORM fedis.enqueue('expand',NEW.id);
    ELSE
        UPDATE fedis.outbound_creates SET complete=true WHERE event=NEW.id;
    END IF;
    RETURN NEW;
END
$$;

ALTER TABLE fedis.post_revisions ALTER COLUMN source_text DROP NOT NULL;
ALTER TABLE fedis.incoming_notes ADD COLUMN addressing bytea, ADD COLUMN latest timestamptz,
    ADD COLUMN generation bigint NOT NULL DEFAULT 0;

CREATE FUNCTION fedis.note_addresses(doc jsonb) RETURNS bytea
LANGUAGE plpgsql IMMUTABLE SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    note jsonb := doc->'object';
    targets text[] := fedis.addresses(note->'to');
    copies text[] := fedis.addresses(note->'cc');
BEGIN
    IF NOT (note ?| ARRAY['to','cc']) THEN
        targets := fedis.addresses(doc->'to');
        copies := fedis.addresses(doc->'cc');
    ELSIF doc ?| ARRAY['to','cc'] AND (
        targets IS DISTINCT FROM fedis.addresses(doc->'to')
        OR copies IS DISTINCT FROM fedis.addresses(doc->'cc')
    ) THEN RETURN NULL; END IF;
    IF targets IS NULL OR copies IS NULL THEN RETURN NULL; END IF;
    RETURN sha256(convert_to(jsonb_build_array(targets,copies)::text,'UTF8'));
END
$$;
REVOKE ALL ON FUNCTION fedis.note_addresses(jsonb) FROM PUBLIC;

CREATE FUNCTION fedis.note_time(stamp text) RETURNS timestamptz
LANGUAGE plpgsql STABLE STRICT SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF stamp ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}([.][0-9]{1,9})?(Z|[+-][0-9]{2}:[0-9]{2})$'
    THEN RETURN stamp::timestamptz; END IF;
    RETURN NULL;
EXCEPTION WHEN data_exception THEN RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.note_time(text) FROM PUBLIC;

-- Recover the immutable baseline of pre-upgrade imports only from the
-- exact Create recorded by record_create. A missing receipt fails closed.
DO $$
DECLARE
    receipt record;
    doc jsonb;
BEGIN
    FOR receipt IN SELECT body FROM fedis.inbox LOOP
        BEGIN
            doc := convert_from(receipt.body,'UTF8')::jsonb;
        EXCEPTION WHEN data_exception THEN CONTINUE;
        END;
        IF doc->>'type' = 'Create' THEN
            UPDATE fedis.incoming_notes n SET addressing=fedis.note_addresses(doc),
                latest=coalesce(fedis.note_time(doc->'object'->>'updated'),
                                fedis.note_time(doc->'object'->>'published'))
            FROM fedis.incoming_activities a
            WHERE a.uri=doc->>'id' AND n.uri=a.note AND n.addressing IS NULL
              AND a.fingerprint=sha256(convert_to(doc::text,'UTF8'));
        END IF;
    END LOOP;
END
$$;

ALTER FUNCTION fedis.import_note(bigint) RENAME TO import_create;
REVOKE EXECUTE ON FUNCTION fedis.import_create(bigint) FROM fedis_runtime;
CREATE FUNCTION fedis.import_note(work bigint) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    target bigint := fedis.import_create(work);
    doc jsonb;
BEGIN
    IF target IS NULL THEN RETURN NULL; END IF;
    SELECT convert_from(body,'UTF8')::jsonb INTO STRICT doc FROM fedis.inbox WHERE id=work;
    UPDATE fedis.incoming_notes SET addressing=fedis.note_addresses(doc),
        latest=coalesce(fedis.note_time(doc->'object'->>'updated'),
                        fedis.note_time(doc->'object'->>'published'))
    WHERE uri=doc->'object'->>'id' AND addressing IS NULL;
    RETURN target;
END
$$;
REVOKE ALL ON FUNCTION fedis.import_note(bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.import_note(bigint) TO fedis_runtime;

-- An empty result is terminal (invalid, duplicate or stale). Fetch and wait
-- need another step outside the transaction. Only the authenticated
-- inbox body supplies replacement content, even after an origin read.
CREATE FUNCTION fedis.update_note(work bigint, expected bigint, fetched text)
RETURNS TABLE(action text, object_uri text, generation bigint)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    receipt fedis.inbox;
    doc jsonb;
    note jsonb;
    event_uri text;
    note_uri text;
    original fedis.incoming_notes;
    current_post fedis.posts;
    stamp timestamptz;
    html text;
    warning text;
    sensitive_flag boolean;
    event_id bigint;
BEGIN
    SELECT * INTO STRICT receipt FROM fedis.inbox WHERE id=work FOR SHARE;
    BEGIN
        doc := convert_from(receipt.body,'UTF8')::jsonb;
    EXCEPTION WHEN data_exception THEN RETURN;
    END;
    note := doc->'object';
    note_uri := note->>'id';
    event_uri := doc->>'id';
    IF doc->'type' IS DISTINCT FROM '"Update"'::jsonb
       OR note->'type' IS DISTINCT FROM '"Note"'::jsonb
       OR doc->'actor' IS DISTINCT FROM to_jsonb(receipt.sender)
       OR note->'attributedTo' IS DISTINCT FROM to_jsonb(receipt.sender)
       OR jsonb_typeof(doc->'id') IS DISTINCT FROM 'string'
       OR jsonb_typeof(note->'id') IS DISTINCT FROM 'string'
       OR event_uri = note_uri OR octet_length(event_uri)>2048 OR octet_length(note_uri)>2048
       OR (event_uri || note_uri) COLLATE "C" ~ '[[:space:][:cntrl:]]'
       OR starts_with(event_uri,substring(receipt.sender COLLATE "C" FROM '^(https://[a-z0-9.-]+/)')) IS NOT TRUE
       OR jsonb_typeof(note->'content') IS DISTINCT FROM 'string'
       OR octet_length(note->>'content') NOT BETWEEN 1 AND 65536
       OR jsonb_typeof(note->'summary') NOT IN ('string','null')
       OR jsonb_typeof(note->'sensitive') <> 'boolean'
       OR doc ?| ARRAY['bto','bcc','audience'] OR note ?| ARRAY['bto','bcc','audience']
    THEN RETURN; END IF;
    SELECT * INTO original FROM fedis.incoming_notes WHERE uri=note_uri FOR UPDATE;
    IF FOUND AND original.author<>receipt.sender
    THEN RETURN; END IF;
    SELECT p.* INTO current_post FROM fedis.posts p WHERE p.object_uri=note_uri FOR UPDATE;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'wait'::text,NULL::text,NULL::bigint;
        RETURN;
    END IF;
    IF original.addressing IS NULL OR original.addressing IS DISTINCT FROM fedis.note_addresses(doc)
       OR current_post.deleted_at IS NOT NULL OR current_post.version>=64
       OR NOT EXISTS (SELECT FROM fedis.accounts a JOIN fedis.account_ids i USING(id)
            WHERE a.id=current_post.author_id AND i.actor_uri=receipt.sender
              AND a.kind='remote' AND NOT a.suspended FOR SHARE)
       OR EXISTS (SELECT FROM fedis.incoming_activities WHERE uri=event_uri)
    THEN RETURN; END IF;
    html := fedis.note_html(note->>'content');
    warning := coalesce(note->>'summary','');
    sensitive_flag := coalesce((note->>'sensitive')::boolean,false);
    IF html='<p></p>' THEN RETURN; END IF;
    stamp := fedis.note_time(note->>'updated');
    IF stamp<original.latest THEN RETURN; END IF;
    IF stamp IS NULL OR original.latest IS NULL OR stamp=original.latest THEN
        IF expected IS DISTINCT FROM original.generation OR fetched IS NULL THEN
            RETURN QUERY SELECT 'fetch'::text,note_uri,original.generation;
            RETURN;
        END IF;
        IF fetched::jsonb - '@context' IS DISTINCT FROM note - '@context' THEN RETURN; END IF;
    END IF;

    INSERT INTO fedis.incoming_activities VALUES(event_uri,note_uri,sha256(convert_to(doc::text,'UTF8')))
    ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN; END IF;
    UPDATE fedis.incoming_notes SET latest=stamp,generation=original.generation+1 WHERE uri=note_uri;
    IF (html,warning,sensitive_flag) =
       (current_post.content_html,current_post.spoiler_text,current_post.sensitive)
    THEN RETURN; END IF;
    INSERT INTO fedis.post_revisions VALUES(
        current_post.id,current_post.version,coalesce(current_post.edited_at,current_post.published_at),
        NULL,current_post.content_html,current_post.spoiler_text,current_post.sensitive,current_post.language);
    UPDATE fedis.posts SET content_html=html,spoiler_text=warning,sensitive=sensitive_flag,
        edited_at=greatest(stamp,coalesce(current_post.edited_at,current_post.published_at)),
        version=version+1 WHERE id=current_post.id;
    event_id := fedis.record_post_event(current_post.id);
    PERFORM fedis.enqueue('home',event_id);
    PERFORM fedis.enqueue('notifications',event_id);
    RETURN QUERY SELECT 'applied'::text,note_uri,original.generation+1;
END
$$;
REVOKE ALL ON FUNCTION fedis.update_note(bigint,bigint,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.update_note(bigint,bigint,text) TO fedis_runtime;
