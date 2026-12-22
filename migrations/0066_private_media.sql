ALTER TABLE fedis.account_memberships ADD UNIQUE (account_id, id);

CREATE TABLE fedis.media (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    account_id bigint NOT NULL,
    account_kind text GENERATED ALWAYS AS ('local') STORED,
    FOREIGN KEY (account_id, account_kind) REFERENCES fedis.accounts(id, kind),
    -- Revocation strands the draft. A later invitation gets a fresh id.
    uploader bigint,
    FOREIGN KEY (account_id, uploader) REFERENCES fedis.account_memberships(account_id, id)
        ON DELETE SET NULL (uploader),
    version bigint NOT NULL DEFAULT 1 CHECK (version > 0),
    kind text NOT NULL DEFAULT 'unknown' CHECK (kind IN ('unknown','image','gifv','audio','video')),
    state text NOT NULL DEFAULT 'processing' CHECK (state IN ('processing','ready','failed','retired')),
    CHECK (state <> 'ready' OR kind <> 'unknown'),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX media_by_owner ON fedis.media(account_id, uploader);

CREATE FUNCTION fedis.guard_media_owner() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NEW.uploader IS NULL THEN RAISE EXCEPTION 'missing uploader'; END IF;
    ELSIF NEW.account_id <> OLD.account_id OR
          (NEW.uploader IS NOT NULL AND NEW.uploader IS DISTINCT FROM OLD.uploader) THEN
        RAISE EXCEPTION 'media cannot change owners';
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER media_owner BEFORE INSERT OR UPDATE ON fedis.media
FOR EACH ROW EXECUTE FUNCTION fedis.guard_media_owner();

-- Only completed writes get references. Keep old versions for post history.
CREATE TABLE fedis.media_files (
    object_key text COLLATE "C" PRIMARY KEY CHECK (object_key ~ '^[sd][0-9a-f]{64}$'),
    media_id bigint NOT NULL REFERENCES fedis.media,
    version bigint NOT NULL CHECK (version > 0),
    rendition text NOT NULL CHECK (rendition IN ('input','thumbnail_input','full','preview','thumbnail')),
    CHECK ((left(object_key,1) = 's') = (rendition IN ('input','thumbnail_input'))),
    byte_count bigint NOT NULL CHECK (byte_count > 0),
    content_type text NOT NULL CHECK (length(content_type) BETWEEN 1 AND 255),
    width integer CHECK (width > 0),
    height integer CHECK (height > 0),
    CHECK ((width IS NULL) = (height IS NULL)),
    duration_ms bigint CHECK (duration_ms >= 0),
    UNIQUE (media_id, version, rendition)
);
REVOKE ALL ON fedis.media, fedis.media_files FROM PUBLIC, fedis_runtime, fedis_operator;
