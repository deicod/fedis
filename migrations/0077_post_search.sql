ALTER TABLE fedis.accounts ADD COLUMN indexable boolean NOT NULL DEFAULT false;

CREATE TABLE fedis.post_search (
    post_id bigint PRIMARY KEY REFERENCES fedis.posts ON DELETE CASCADE,
    public_entry boolean NOT NULL,
    terms tsvector NOT NULL,
    oversized boolean NOT NULL CHECK (NOT oversized OR NOT public_entry)
);
CREATE INDEX public_search_terms ON fedis.post_search USING gin(terms) WHERE public_entry;

-- Private candidate set only. The reader still needs per-member policy checks.
CREATE VIEW fedis.public_search AS
    SELECT d.post_id,d.terms FROM fedis.post_search d
    JOIN fedis.posts p ON p.id=d.post_id JOIN fedis.accounts a ON a.id=p.author_id
    WHERE d.public_entry AND a.indexable AND NOT a.suspended
        AND p.audience='public' AND p.deleted_at IS NULL AND p.boost_of_id IS NULL;

CREATE TABLE fedis.search_batches (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    author bigint NOT NULL,
    after_id bigint NOT NULL DEFAULT 0
);
REVOKE ALL ON fedis.search_batches, fedis.post_search, fedis.public_search
    FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.refresh_search(target bigint) RETURNS void
LANGUAGE plpgsql STRICT SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    p fedis.posts;
    eligible boolean;
    local_author boolean;
    body text;
    document tsvector;
BEGIN
    SELECT * INTO p FROM fedis.posts WHERE id=target FOR NO KEY UPDATE;
    IF NOT FOUND THEN RETURN; END IF;
    IF p.deleted_at IS NOT NULL OR p.boost_of_id IS NOT NULL THEN
        DELETE FROM fedis.post_search WHERE post_id=target;
        RETURN;
    END IF;
    -- Serialize even an uncommitted insert with an author consent change,
    -- so the subsequent scan cannot miss a concurrent old-consent write.
    SELECT a.indexable AND p.audience='public',a.kind='local'
        INTO STRICT eligible,local_author FROM fedis.accounts a WHERE id=p.author_id FOR SHARE;
    IF NOT (eligible OR local_author
        OR EXISTS (SELECT FROM fedis.post_recipients r JOIN fedis.accounts a ON a.id=r.account_id
            WHERE r.post_id=target AND r.mentioned AND a.kind='local')
        OR EXISTS (SELECT FROM fedis.interactions i JOIN fedis.accounts a ON a.id=i.account_id
            WHERE i.post_id=target AND a.kind='local')
        OR EXISTS (SELECT FROM fedis.posts b JOIN fedis.accounts a ON a.id=b.author_id
            WHERE b.boost_of_id=target AND b.deleted_at IS NULL AND a.kind='local')
        OR EXISTS (SELECT FROM fedis.polls q JOIN fedis.ballots b ON b.poll_id=q.id
            JOIN fedis.accounts a ON a.id=b.voter WHERE q.post_id=target AND a.kind='local'))
    THEN
        DELETE FROM fedis.post_search WHERE post_id=target;
        RETURN;
    END IF;

    -- Imported Notes have only the sanitized paragraph from note_html.
    body := concat_ws(' ',p.spoiler_text,
        coalesce(p.source_text,regexp_replace(p.content_html,'<[^>]*>',' ','g')),
        (SELECT array_to_string(options,' ') FROM fedis.polls WHERE post_id=target),
        (SELECT string_agg(description,' ' ORDER BY position)
            FROM fedis.post_media WHERE post_id=target AND revision=p.version),
        (SELECT string_agg(doc->>'name',' ' ORDER BY n) FROM fedis.remote_documents d
            CROSS JOIN LATERAL jsonb_array_elements(d.documents) WITH ORDINALITY AS x(doc,n)
            WHERE d.post_id=target AND d.revision=p.version));
    -- An imported summary can approach the full inbox request limit.
    -- Bound parser work and replace any previous vector on overflow.
    IF octet_length(body)<=131072 THEN
        BEGIN
            document := to_tsvector('simple',body);
        EXCEPTION WHEN program_limit_exceeded THEN
            document := NULL;
        END;
    END IF;
    INSERT INTO fedis.post_search VALUES(target,eligible AND document IS NOT NULL,
        coalesce(document,''::tsvector),document IS NULL)
    ON CONFLICT (post_id) DO UPDATE SET public_entry=excluded.public_entry,
        terms=excluded.terms,oversized=excluded.oversized;
END
$$;
REVOKE ALL ON FUNCTION fedis.refresh_search(bigint) FROM PUBLIC;

CREATE FUNCTION fedis.search_post_change() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    PERFORM fedis.refresh_search(NEW.id);
    PERFORM fedis.refresh_search(NEW.boost_of_id);
    IF TG_OP='UPDATE' AND OLD.boost_of_id IS DISTINCT FROM NEW.boost_of_id THEN
        PERFORM fedis.refresh_search(OLD.boost_of_id);
    END IF;
    RETURN NULL;
END
$$;
CREATE TRIGGER search_post AFTER INSERT OR UPDATE ON fedis.posts
    FOR EACH ROW EXECUTE FUNCTION fedis.search_post_change();

CREATE FUNCTION fedis.search_detail_change() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_TABLE_NAME='ballots' THEN
        -- Cascaded deletes are covered by the parent poll trigger.
        PERFORM fedis.refresh_search(post_id) FROM fedis.polls WHERE id=coalesce(NEW.poll_id,OLD.poll_id);
    ELSE
        PERFORM fedis.refresh_search(coalesce(NEW.post_id,OLD.post_id));
    END IF;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.search_post_change(),fedis.search_detail_change() FROM PUBLIC;
CREATE TRIGGER search_mentions AFTER INSERT OR UPDATE OR DELETE ON fedis.post_recipients
    FOR EACH ROW EXECUTE FUNCTION fedis.search_detail_change();
CREATE TRIGGER search_actions AFTER INSERT OR DELETE ON fedis.interactions
    FOR EACH ROW EXECUTE FUNCTION fedis.search_detail_change();
CREATE TRIGGER search_votes AFTER INSERT OR DELETE ON fedis.ballots
    FOR EACH ROW EXECUTE FUNCTION fedis.search_detail_change();
CREATE TRIGGER search_options AFTER INSERT OR UPDATE OF options OR DELETE ON fedis.polls
    FOR EACH ROW EXECUTE FUNCTION fedis.search_detail_change();
CREATE TRIGGER search_media AFTER INSERT OR UPDATE OR DELETE ON fedis.post_media
    FOR EACH ROW EXECUTE FUNCTION fedis.search_detail_change();
CREATE TRIGGER search_documents AFTER INSERT OR UPDATE OR DELETE ON fedis.remote_documents
    FOR EACH ROW EXECUTE FUNCTION fedis.search_detail_change();

-- Each change gets a fresh cursor. No stale lease can consume a newer request.
CREATE FUNCTION fedis.search_consent_change() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    work bigint;
BEGIN
    INSERT INTO fedis.search_batches(author) VALUES(NEW.id) RETURNING id INTO work;
    PERFORM fedis.enqueue('search',work);
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.search_consent_change() FROM PUBLIC;
CREATE TRIGGER search_consent AFTER UPDATE OF indexable ON fedis.accounts
    FOR EACH ROW WHEN (OLD.indexable<>NEW.indexable) EXECUTE FUNCTION fedis.search_consent_change();

CREATE FUNCTION fedis.search_batch(job_id bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    batch fedis.search_batches;
    target bigint;
    processed integer := 0;
BEGIN
    IF NOT fedis.lock_job(job_id,token) THEN RAISE insufficient_privilege; END IF;
    SELECT b.* INTO STRICT batch FROM fedis.jobs j
        JOIN fedis.search_batches b ON b.id=j.work_id WHERE j.id=job_id AND j.kind='search';
    FOR target IN SELECT id FROM fedis.posts WHERE author_id=batch.author AND deleted_at IS NULL
        AND id>batch.after_id ORDER BY id LIMIT 64
    LOOP
        PERFORM fedis.refresh_search(target);
        batch.after_id := target;
        processed := processed+1;
    END LOOP;
    IF processed=64 THEN
        UPDATE fedis.search_batches SET after_id=batch.after_id WHERE id=batch.id;
        RETURN true;
    END IF;
    DELETE FROM fedis.search_batches WHERE id=batch.id;
    RETURN false;
END
$$;
REVOKE ALL ON FUNCTION fedis.search_batch(bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.search_batch(bigint,bigint) TO fedis_runtime;

WITH backfill AS (
    INSERT INTO fedis.search_batches(author)
        SELECT DISTINCT author_id FROM fedis.posts WHERE deleted_at IS NULL RETURNING id
)
INSERT INTO fedis.jobs(kind,work_id) SELECT 'search',id FROM backfill;
