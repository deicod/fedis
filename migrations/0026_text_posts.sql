CREATE SEQUENCE fedis.status_suffix;
CREATE TABLE fedis.posts (
    id bigint PRIMARY KEY CHECK (id >= 65536),
    author_id bigint NOT NULL REFERENCES fedis.accounts,
    object_uri text COLLATE "C" UNIQUE NOT NULL,
    url text NOT NULL,
    published_at timestamptz NOT NULL,
    received_at timestamptz NOT NULL,
    edited_at timestamptz,
    deleted_at timestamptz,
    version bigint NOT NULL DEFAULT 1 CHECK (version > 0),
    source_text text NOT NULL CHECK (source_text <> ''),
    content_html text NOT NULL,
    spoiler_text text NOT NULL DEFAULT '',
    sensitive boolean NOT NULL DEFAULT false,
    language text,
    audience text NOT NULL CHECK (audience IN ('public','unlisted','followers','direct'))
);
CREATE TABLE fedis.post_recipients (
    post_id bigint NOT NULL REFERENCES fedis.posts,
    account_id bigint NOT NULL REFERENCES fedis.accounts,
    mentioned boolean NOT NULL,
    PRIMARY KEY (post_id, account_id)
);
REVOKE ALL ON fedis.posts, fedis.post_recipients, fedis.status_suffix
    FROM PUBLIC, fedis_runtime, fedis_operator;

-- Private helper for a future authorized publish function. Never grant
-- runtime access to raw author selection or caller-supplied rendered HTML.
CREATE FUNCTION fedis.insert_text_post(
    author bigint, milliseconds bigint, source text, html text, warning text,
    sensitive_flag boolean, lang text, visibility text, recipients bigint[], mentions boolean[]
) RETURNS bigint LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    actor text;
    instant timestamptz;
    candidate bigint;
    uri text;
BEGIN
    SELECT r.actor_uri INTO STRICT actor
    FROM fedis.accounts a JOIN fedis.account_ids r USING (id)
    WHERE a.id = author AND a.kind = 'local' AND NOT a.suspended FOR SHARE;
    IF milliseconds IS NULL OR milliseconds NOT BETWEEN 1 AND 140737488355327 THEN
        RAISE EXCEPTION 'invalid post timestamp';
    END IF;
    instant := timestamptz 'epoch' + (milliseconds / 1000) * interval '1 second'
        + (milliseconds % 1000) * interval '1 millisecond';
    FOR attempt IN 1..16 LOOP
        candidate := (milliseconds << 16) | (nextval('fedis.status_suffix') & 65535);
        uri := actor || '/statuses/' || candidate;
        INSERT INTO fedis.posts (id, author_id, object_uri, url, published_at, received_at,
            source_text, content_html, spoiler_text, sensitive, language, audience)
        VALUES (candidate, author, uri, uri, instant, instant,
            source, html, warning, sensitive_flag, lang, visibility)
        ON CONFLICT (id) DO NOTHING;
        IF FOUND THEN
            INSERT INTO fedis.post_recipients
                SELECT candidate, unnest(recipients), unnest(mentions);
            RETURN candidate;
        END IF;
    END LOOP;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.insert_text_post(
    bigint,bigint,text,text,text,boolean,text,text,bigint[],boolean[]
) FROM PUBLIC, fedis_runtime, fedis_operator;

-- Match both complete identities. This does not authorize a mutation.
CREATE FUNCTION fedis.post_by_author(object text, actor text) RETURNS bigint
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT p.id FROM fedis.posts p JOIN fedis.account_ids a ON p.author_id = a.id
    WHERE p.object_uri = object AND a.actor_uri = actor;
END;
REVOKE ALL ON FUNCTION fedis.post_by_author(text,text) FROM PUBLIC, fedis_runtime, fedis_operator;
