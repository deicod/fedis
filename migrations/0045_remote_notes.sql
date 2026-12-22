-- Remote Notes have no local composition source. Preserve the local source
-- requirement and the content-free tombstone shape from migration 0032.
ALTER TABLE fedis.posts
    DROP CONSTRAINT post_shape,
    DROP CONSTRAINT posts_audience_check,
    ADD CHECK (audience IN ('public','unlisted','followers','direct','limited')),
    ADD CONSTRAINT post_shape CHECK (
        CASE WHEN deleted_at IS NULL THEN
            num_nulls(url,published_at,received_at,content_html,spoiler_text,sensitive,audience) = 0
        ELSE
            num_nonnulls(url,published_at,received_at,edited_at,source_text,content_html,
                         spoiler_text,sensitive,language,audience) = 0
        END
    );

CREATE FUNCTION fedis.check_post_source() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF NOT EXISTS (SELECT FROM fedis.accounts WHERE id=NEW.author_id AND kind='remote') THEN
        RAISE check_violation;
    END IF;
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION fedis.check_post_source() FROM PUBLIC;
CREATE TRIGGER check_post_source BEFORE INSERT OR UPDATE ON fedis.posts
FOR EACH ROW WHEN (NEW.deleted_at IS NULL AND NEW.source_text IS NULL)
EXECUTE FUNCTION fedis.check_post_source();

-- Plain text subset. Stripping tags is only for readability. Escape every
-- remaining angle bracket independently, even on malformed input. Existing
-- character references stay in HTML text context. No remote attributes survive.
CREATE FUNCTION fedis.note_html(body text) RETURNS text
LANGUAGE sql IMMUTABLE STRICT SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT '<p>' || replace(replace(regexp_replace(
        replace(replace(body,'<br>',E'\n'),'</p><p>',E'\n\n'),
        '<[^<>]*>', '', 'g'), '<', '&lt;'), '>', '&gt;') || '</p>';
END;
REVOKE ALL ON FUNCTION fedis.note_html(text) FROM PUBLIC;

-- Call inside Lease::finish. Only the authenticated receipt selects the
-- sender, object, rendered content and recipients.
CREATE FUNCTION fedis.import_note(work bigint) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    receipt fedis.inbox;
    doc jsonb;
    note jsonb;
    note_uri text;
    author bigint;
    visibility text;
    addresses text[];
    published timestamptz;
    milliseconds bigint;
    candidate bigint;
    existing fedis.posts;
    html text;
BEGIN
    SELECT * INTO STRICT receipt FROM fedis.inbox WHERE id=work FOR SHARE;
    SELECT a.id INTO author FROM fedis.accounts a JOIN fedis.account_ids i USING(id)
        WHERE i.actor_uri=receipt.sender AND a.kind='remote' AND NOT a.suspended FOR SHARE;
    IF NOT FOUND THEN RETURN NULL; END IF;
    BEGIN
        doc := convert_from(receipt.body,'UTF8')::jsonb;
    EXCEPTION WHEN data_exception THEN RETURN NULL;
    END;
    note := doc->'object';
    note_uri := note->>'id';
    IF jsonb_typeof(note->'content') IS DISTINCT FROM 'string'
       OR octet_length(note->>'content') NOT BETWEEN 1 AND 65536
       OR jsonb_typeof(note->'summary') NOT IN ('string','null')
       OR jsonb_typeof(note->'sensitive') <> 'boolean'
    THEN RETURN NULL; END IF;
    html := fedis.note_html(note->>'content');
    IF html = '<p></p>' THEN RETURN NULL; END IF;

    -- record_create validates both layers and locks the Note across retries.
    IF NOT fedis.record_create(work) THEN RETURN NULL; END IF;
    SELECT audience INTO STRICT visibility FROM fedis.incoming_notes WHERE incoming_notes.uri=note_uri;
    IF NOT (note ?| ARRAY['to','cc']) THEN
        addresses := fedis.addresses(doc->'to') || fedis.addresses(doc->'cc');
    ELSE
        addresses := fedis.addresses(note->'to') || fedis.addresses(note->'cc');
    END IF;
    IF visibility IN ('direct','limited') AND (receipt.sender || '/followers') = ANY(addresses)
    THEN visibility := 'followers'; END IF;

    SELECT * INTO existing FROM fedis.posts WHERE object_uri=note_uri FOR UPDATE;
    IF FOUND THEN
        IF existing.author_id <> author OR existing.deleted_at IS NOT NULL OR existing.version <> 1
        THEN RAISE EXCEPTION SQLSTATE 'FD002'; END IF;
        candidate := existing.id;
        IF existing.audience='direct' AND visibility='limited' THEN
            UPDATE fedis.posts SET audience='limited' WHERE id=candidate;
        END IF;
    ELSE
        IF note->>'published' ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}([.][0-9]{1,9})?(Z|[+-][0-9]{2}:[0-9]{2})$' THEN
            BEGIN
                published := (note->>'published')::timestamptz;
            EXCEPTION WHEN data_exception THEN published := NULL;
            END;
        END IF;
        published := coalesce(published, receipt.received_at);
        milliseconds := floor(extract(epoch FROM published)*1000);
        IF milliseconds NOT BETWEEN 1 AND 140737488355327 OR published > receipt.received_at THEN
            milliseconds := floor(extract(epoch FROM receipt.received_at)*1000);
        END IF;
        FOR attempt IN 1..16 LOOP
            candidate := (milliseconds << 16) | (nextval('fedis.status_suffix') & 65535);
            INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
                                    content_html,spoiler_text,sensitive,audience)
            VALUES(candidate,author,note_uri,note_uri,published,receipt.received_at,html,
                   coalesce(note->>'summary',''),coalesce((note->>'sensitive')::boolean,false),visibility)
            ON CONFLICT (id) DO NOTHING;
            EXIT WHEN FOUND;
            IF attempt=16 THEN RAISE EXCEPTION 'remote post ID exhaustion'; END IF;
        END LOOP;
    END IF;

    -- A personal delivery of a collection post must not outlive a follow.
    INSERT INTO fedis.post_recipients
        SELECT candidate,recipient,NOT silent FROM fedis.incoming_recipients
        WHERE incoming_recipients.note=note_uri AND (NOT silent OR visibility='limited')
        ON CONFLICT DO NOTHING;
    RETURN candidate;
EXCEPTION WHEN SQLSTATE 'FD002' THEN RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.import_note(bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.import_note(bigint) TO fedis_runtime;
