-- Private hints only. A source must still pass transport policy and decoding.
CREATE TABLE fedis.remote_documents (
    post_id bigint REFERENCES fedis.posts,
    revision bigint NOT NULL,
    documents jsonb NOT NULL,
    PRIMARY KEY (post_id,revision)
);
REVOKE ALL ON fedis.remote_documents FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.document_url(value jsonb) RETURNS text
LANGUAGE sql IMMUTABLE STRICT SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT CASE WHEN jsonb_typeof(value)='string' AND octet_length(url)<=2048
        AND url COLLATE "C" ~ '^https://[a-z0-9.-]+/[^[:space:][:cntrl:]#\\]+$'
        THEN url END FROM (SELECT value #>> '{}' AS url) u;
END;
REVOKE ALL ON FUNCTION fedis.document_url(jsonb) FROM PUBLIC;

CREATE FUNCTION fedis.documents(note jsonb) RETURNS jsonb
LANGUAGE plpgsql IMMUTABLE SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    items jsonb := note->'attachment';
    item jsonb;
    result jsonb := '[]';
    focus jsonb;
BEGIN
    IF jsonb_typeof(items)='object' THEN items := jsonb_build_array(items); END IF;
    IF jsonb_typeof(items) IS DISTINCT FROM 'array' THEN RETURN NULL; END IF;
    FOR item IN SELECT value FROM jsonb_array_elements(items) LIMIT 4 LOOP
        IF item->>'type' IS DISTINCT FROM 'Document' OR fedis.document_url(item->'url') IS NULL
            THEN CONTINUE; END IF;
        focus := item->'focalPoint';
        result := result || jsonb_strip_nulls(jsonb_build_object(
            'url',item->'url',
            'icon',CASE WHEN item->'icon'->>'type'='Image'
                        THEN fedis.document_url(item->'icon'->'url') END,
            'name',CASE WHEN jsonb_typeof(item->'name')='string'
                        THEN left(item->>'name',1500) END,
            'mediaType',CASE WHEN item->>'mediaType' COLLATE "C" ~ '^(image|audio|video)/[a-zA-Z0-9.+-]{1,80}$'
                        THEN item->>'mediaType' END,
            'focalPoint',CASE WHEN jsonb_typeof(focus)='array' AND focus->2 IS NULL
                AND focus->0 BETWEEN '-1'::jsonb AND '1'::jsonb
                AND focus->1 BETWEEN '-1'::jsonb AND '1'::jsonb
                AND octet_length(focus::text)<=100 THEN focus END));
    END LOOP;
    RETURN nullif(result,'[]');
END
$$;
REVOKE ALL ON FUNCTION fedis.documents(jsonb) FROM PUBLIC;

CREATE FUNCTION fedis.local_documents(p fedis.posts) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT jsonb_agg(jsonb_build_object('type','Document','url',base || '/full',
        'name',a.description,'mediaType',f.content_type,'width',f.width,'height',f.height,
        'duration',CASE WHEN f.duration_ms IS NOT NULL
            THEN 'PT' || trim_scale(f.duration_ms/1000.0) || 'S' END,
        'focalPoint',CASE WHEN a.x IS NOT NULL THEN jsonb_build_array(a.x,a.y) END,
        'icon',CASE WHEN preview.width IS NOT NULL THEN jsonb_build_object(
            'type','Image','url',base || '/preview','mediaType',preview.content_type,
            'width',preview.width,'height',preview.height) END) ORDER BY a.position)
    FROM fedis.post_media a JOIN fedis.media_files f
        ON f.media_id=a.media_id AND f.version=a.file_version AND f.rendition='full'
    LEFT JOIN fedis.media_files preview
        ON preview.media_id=a.media_id AND preview.version=a.file_version AND preview.rendition='preview'
    CROSS JOIN LATERAL (SELECT 'https://' || domain || '/media/' || a.media_id || '/' || a.file_version AS base
        FROM fedis.instance WHERE singleton) url
    WHERE a.post_id=p.id AND a.revision=p.version;
END;
REVOKE ALL ON FUNCTION fedis.local_documents(fedis.posts) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.local_note(p fedis.posts, actor text) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp SET timezone = 'UTC'
BEGIN ATOMIC
    SELECT jsonb_strip_nulls(jsonb_build_object(
        '@context','https://www.w3.org/ns/activitystreams',
        'type','Note','id',p.object_uri,'url',p.url,'attributedTo',actor,
        -- Never send a protected parent's identifier to a wider audience.
        'inReplyTo',(SELECT object_uri FROM fedis.posts WHERE object_uri=p.reply_to_uri
                     AND audience IN ('public','unlisted') AND deleted_at IS NULL),
        'attachment',fedis.local_documents(p),
        'published',p.published_at,'updated',p.edited_at,'content',p.content_html,
        'summary',p.spoiler_text,'sensitive',p.sensitive,
        'contentMap',CASE WHEN p.language IS NOT NULL THEN jsonb_build_object(p.language,p.content_html) END,
        'to',CASE p.audience
            WHEN 'public' THEN ARRAY['https://www.w3.org/ns/activitystreams#Public']
            WHEN 'unlisted' THEN ARRAY[actor || '/followers']
            WHEN 'followers' THEN ARRAY[actor || '/followers']
            ELSE ARRAY[]::text[] END,
        'cc',CASE p.audience
            WHEN 'public' THEN ARRAY[actor || '/followers']
            WHEN 'unlisted' THEN ARRAY['https://www.w3.org/ns/activitystreams#Public']
            ELSE ARRAY[]::text[] END)) || coalesce(fedis.question(p.id),'{}'::jsonb);
END;

CREATE OR REPLACE FUNCTION fedis.edit_status(target bigint, digest bytea, source text, spec jsonb DEFAULT NULL, attachments jsonb DEFAULT NULL)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    result text;
BEGIN
    IF EXISTS (SELECT FROM fedis.posts WHERE id=target AND boost_of_id IS NOT NULL)
    THEN RETURN NULL; END IF;
    result := fedis.edit_text_status(target,digest,source);
    IF result IS NULL THEN RETURN NULL; END IF;
    UPDATE fedis.post_revisions SET poll=fedis.poll_view(target,NULL)
    WHERE post_id=target AND version=(SELECT version-1 FROM fedis.posts WHERE id=target);
    PERFORM fedis.set_poll(target,spec);
    PERFORM fedis.attach_media(target,digest,attachments);
    -- edit_text_status captured the Update before the replacement was set.
    IF spec IS NOT NULL OR attachments IS NOT NULL OR EXISTS (SELECT FROM fedis.post_media WHERE post_id=target) THEN
        UPDATE fedis.outbound_creates c SET payload=jsonb_set(c.payload,'{object}',
            fedis.local_note(p,i.actor_uri))
        FROM fedis.posts p JOIN fedis.account_ids i ON i.id=p.author_id
        JOIN fedis.post_events e ON e.post_id=p.id AND e.version=p.version
        WHERE p.id=target AND c.event=e.id AND c.payload IS NOT NULL;
    END IF;
    -- Only return reader-specific data to a token with current read access.
    IF attachments IS NOT NULL OR EXISTS (SELECT FROM fedis.post_media WHERE post_id=target)
        OR EXISTS (SELECT FROM fedis.polls WHERE post_id=target) THEN
        RETURN coalesce((SELECT payload FROM fedis.status_lookup(target,digest)),result);
    END IF;
    RETURN result;
END
$$;

CREATE OR REPLACE FUNCTION fedis.import_note(work bigint) RETURNS bigint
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
    IF NOT FOUND THEN RETURN target; END IF;
    INSERT INTO fedis.remote_documents
        SELECT target,1,d FROM fedis.documents(doc->'object') d WHERE d IS NOT NULL;
    IF doc->'object'->>'type'='Question' THEN
        PERFORM fedis.save_question(target,fedis.parse_question(doc->'object'));
    END IF;
    -- Only the first accepted Create can establish the link.
    IF jsonb_typeof(doc->'object'->'inReplyTo')='string'
       AND octet_length(doc->'object'->>'inReplyTo') BETWEEN 1 AND 2048
       AND doc->'object'->>'inReplyTo' ~ '^https://[^[:space:]]+$' THEN
        UPDATE fedis.posts SET reply_to_uri=doc->'object'->>'inReplyTo' WHERE id=target;
    END IF;
    RETURN target;
END
$$;

CREATE OR REPLACE FUNCTION fedis.update_live_note(work bigint, expected bigint, fetched text)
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
    q fedis.polls;
    prior fedis.polls;
    unchanged boolean;
    files jsonb;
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
       OR (note->'type' IS DISTINCT FROM '"Note"'::jsonb
           AND (note->'type' IS DISTINCT FROM '"Question"'::jsonb
                OR fedis.parse_question(note) IS NULL))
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
       OR current_post.deleted_at IS NOT NULL
       OR NOT EXISTS (SELECT FROM fedis.accounts a JOIN fedis.account_ids i USING(id)
            WHERE a.id=current_post.author_id AND i.actor_uri=receipt.sender
              AND a.kind='remote' AND NOT a.suspended FOR SHARE)
       OR EXISTS (SELECT FROM fedis.incoming_activities WHERE uri=event_uri)
    THEN RETURN; END IF;
    html := fedis.note_html(note->>'content');
    warning := coalesce(note->>'summary','');
    sensitive_flag := coalesce((note->>'sensitive')::boolean,false);
    IF html='<p></p>' THEN RETURN; END IF;
    SELECT * INTO prior FROM fedis.polls WHERE post_id=current_post.id;
    IF note->>'type'='Question' THEN q := fedis.parse_question(note); END IF;
    files := fedis.documents(note);
    unchanged := (html,warning,sensitive_flag) =
       (current_post.content_html,current_post.spoiler_text,current_post.sensitive)
       AND files IS NOT DISTINCT FROM (SELECT documents FROM fedis.remote_documents
            WHERE post_id=current_post.id AND revision=current_post.version)
       AND (prior.options,prior.multiple,prior.expires_at,prior.hidden)
           IS NOT DISTINCT FROM (q.options,q.multiple,q.expires_at,q.hidden);
    IF NOT unchanged AND current_post.version>=64 THEN RETURN; END IF;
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
    IF unchanged THEN
        IF q.options IS NULL THEN RETURN; END IF;
        -- A tally refresh does not consume an edit history slot.
        PERFORM fedis.save_question(current_post.id,q);
        RETURN QUERY SELECT 'applied'::text,note_uri,original.generation+1;
        RETURN;
    END IF;
    INSERT INTO fedis.post_revisions VALUES(
        current_post.id,current_post.version,coalesce(current_post.edited_at,current_post.published_at),
        NULL,current_post.content_html,current_post.spoiler_text,current_post.sensitive,current_post.language,
        fedis.poll_view(current_post.id,NULL));
    PERFORM fedis.save_question(current_post.id,q);
    UPDATE fedis.posts SET content_html=html,spoiler_text=warning,sensitive=sensitive_flag,
        edited_at=greatest(stamp,coalesce(current_post.edited_at,current_post.published_at)),
        version=version+1 WHERE id=current_post.id;
    IF files IS NOT NULL THEN
        INSERT INTO fedis.remote_documents VALUES(current_post.id,current_post.version+1,files);
    END IF;
    event_id := fedis.record_post_event(current_post.id);
    PERFORM fedis.enqueue('home',event_id);
    PERFORM fedis.enqueue('notifications',event_id);
    RETURN QUERY SELECT 'applied'::text,note_uri,original.generation+1;
END
$$;

CREATE FUNCTION fedis.forget_documents() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    DELETE FROM fedis.remote_documents WHERE post_id=NEW.id;
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION fedis.forget_documents() FROM PUBLIC;
CREATE TRIGGER forget_documents AFTER UPDATE OF deleted_at ON fedis.posts
    FOR EACH ROW WHEN (NEW.deleted_at IS NOT NULL AND OLD.deleted_at IS NULL)
    EXECUTE FUNCTION fedis.forget_documents();
