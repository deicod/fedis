-- Identity and receipt evidence only. These rows grant no read access.
CREATE TABLE fedis.incoming_notes (
    uri text COLLATE "C" PRIMARY KEY,
    author text COLLATE "C" NOT NULL,
    fingerprint bytea NOT NULL,
    audience text NOT NULL CHECK (audience IN ('public','unlisted','direct','limited'))
);
CREATE TABLE fedis.incoming_activities (
    uri text COLLATE "C" PRIMARY KEY,
    note text COLLATE "C" NOT NULL REFERENCES fedis.incoming_notes,
    fingerprint bytea NOT NULL
);
CREATE TABLE fedis.incoming_recipients (
    note text COLLATE "C" REFERENCES fedis.incoming_notes,
    recipient bigint REFERENCES fedis.accounts,
    silent boolean NOT NULL,
    PRIMARY KEY (note, recipient)
);
REVOKE ALL ON fedis.incoming_notes, fedis.incoming_activities, fedis.incoming_recipients
    FROM PUBLIC, fedis_runtime, fedis_operator;

-- Normalize a single URI or a bounded list. NULL signals malformed addressing.
CREATE FUNCTION fedis.addresses(field jsonb) RETURNS text[]
LANGUAGE plpgsql IMMUTABLE SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF field IS NULL THEN RETURN ARRAY[]::text[]; END IF;
    IF jsonb_typeof(field) = 'string' THEN field := jsonb_build_array(field); END IF;
    IF jsonb_typeof(field) <> 'array' THEN RETURN NULL; END IF;
    IF jsonb_array_length(field) > 256 OR EXISTS (
        SELECT FROM jsonb_array_elements(field) e
        WHERE jsonb_typeof(e) <> 'string' OR octet_length(e #>> '{}') NOT BETWEEN 1 AND 2048
    ) THEN RETURN NULL; END IF;
    RETURN ARRAY(SELECT DISTINCT value COLLATE "C" FROM jsonb_array_elements_text(field) ORDER BY 1);
END
$$;
REVOKE ALL ON FUNCTION fedis.addresses(jsonb) FROM PUBLIC;

-- Run inside Lease::finish. Never accept caller-supplied authors or recipients.
CREATE FUNCTION fedis.record_create(work bigint) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    delivery fedis.inbox;
    doc jsonb;
    note jsonb;
    event_uri text;
    note_uri text;
    origin text;
    base text;
    personal text;
    author_id bigint;
    targets text[];
    copies text[];
    everyone constant text := 'https://www.w3.org/ns/activitystreams#Public';
    visibility text;
    note_hash bytea;
    event_hash bytea;
BEGIN
    SELECT * INTO STRICT delivery FROM fedis.inbox WHERE id = work;
    BEGIN
        doc := convert_from(delivery.body,'UTF8')::jsonb;
    EXCEPTION WHEN data_exception THEN
        RETURN false;
    END;
    note := doc->'object';
    IF doc->'type' IS DISTINCT FROM '"Create"'::jsonb
       OR note->'type' IS DISTINCT FROM '"Note"'::jsonb
       OR doc->'actor' IS DISTINCT FROM to_jsonb(delivery.sender)
       OR note->'attributedTo' IS DISTINCT FROM to_jsonb(delivery.sender)
       OR jsonb_typeof(doc->'id') IS DISTINCT FROM 'string'
       OR jsonb_typeof(note->'id') IS DISTINCT FROM 'string'
    THEN RETURN false; END IF;

    event_uri := doc->>'id';
    note_uri := note->>'id';
    SELECT 'https://' || domain INTO STRICT base FROM fedis.instance WHERE singleton;
    origin := substring(delivery.sender COLLATE "C" FROM '^(https://[a-z0-9.-]+)/');
    IF origin IS NULL OR origin = base OR event_uri = note_uri
       OR NOT starts_with(event_uri, origin || '/') OR NOT starts_with(note_uri, origin || '/')
       OR octet_length(event_uri) > 2048 OR octet_length(note_uri) > 2048
       OR (event_uri || note_uri) COLLATE "C" ~ '[[:space:][:cntrl:]]'
    THEN RETURN false; END IF;
    SELECT i.id INTO author_id FROM fedis.account_ids i WHERE i.actor_uri = delivery.sender;
    IF author_id IS NOT NULL AND NOT EXISTS (
        SELECT FROM fedis.accounts WHERE id = author_id AND kind = 'remote' AND NOT suspended
    ) THEN RETURN false; END IF;

    -- Accept addressing on either layer, but never combine contradictory lists.
    targets := fedis.addresses(note->'to');
    copies := fedis.addresses(note->'cc');
    IF NOT (note ?| ARRAY['to','cc']) THEN
        targets := fedis.addresses(doc->'to');
        copies := fedis.addresses(doc->'cc');
    ELSIF doc ?| ARRAY['to','cc'] AND (
        targets IS DISTINCT FROM fedis.addresses(doc->'to')
        OR copies IS DISTINCT FROM fedis.addresses(doc->'cc')
    ) THEN RETURN false; END IF;
    IF targets IS NULL OR copies IS NULL THEN RETURN false; END IF;
    IF split_part(delivery.target,'?',1) <> base || '/inbox' THEN
        personal := left(split_part(delivery.target,'?',1), -6);
    END IF;
    visibility := CASE
        WHEN everyone = ANY(targets) THEN 'public'
        WHEN everyone = ANY(copies) THEN 'unlisted'
        ELSE 'direct' END;
    note_hash := sha256(convert_to(jsonb_build_array(note,targets,copies)::text,'UTF8'));
    event_hash := sha256(convert_to(doc::text,'UTF8'));

    -- The exception block rolls back even a new note if the activity ID
    -- already belongs to a different document. Serialize on the note first.
    BEGIN
        INSERT INTO fedis.incoming_notes VALUES (note_uri,delivery.sender,note_hash,visibility)
            ON CONFLICT DO NOTHING;
        PERFORM FROM fedis.incoming_notes
            WHERE uri = note_uri AND author = delivery.sender AND fingerprint = note_hash FOR UPDATE;
        IF NOT FOUND THEN RETURN false; END IF;
        INSERT INTO fedis.incoming_activities VALUES (event_uri,note_uri,event_hash)
            ON CONFLICT DO NOTHING;
        IF NOT FOUND AND NOT EXISTS (
            SELECT FROM fedis.incoming_activities act
            WHERE uri = event_uri AND act.note = note_uri AND fingerprint = event_hash
        ) THEN RAISE EXCEPTION SQLSTATE 'FD001'; END IF;
    EXCEPTION WHEN SQLSTATE 'FD001' THEN RETURN false;
    END;

    WITH effects AS (
        INSERT INTO fedis.incoming_recipients
        SELECT note_uri, i.id, NOT (i.actor_uri = ANY(targets || copies))
        FROM fedis.account_ids i JOIN fedis.accounts a USING (id)
        WHERE i.actor_uri = ANY(CASE WHEN personal IS NULL THEN targets || copies
                                     ELSE ARRAY[personal] END)
          AND a.kind = 'local' AND fedis.webfinger(a.username) = i.actor_uri
          AND NOT EXISTS (SELECT FROM fedis.local_blocks
              WHERE (blocker,blocked) IN ((i.id,author_id),(author_id,i.id)))
        ON CONFLICT DO NOTHING RETURNING silent
    )
    UPDATE fedis.incoming_notes SET audience = 'limited'
        WHERE uri = note_uri AND audience = 'direct' AND EXISTS (SELECT FROM effects WHERE silent);
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION fedis.record_create(bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.record_create(bigint) TO fedis_runtime;
