-- Fill the parts of a profile before the page limit. A reply to somebody else
-- or to an unknown post stays out of the posts. A reply that continues one's
-- own thread stays in, unless that thread itself answers somebody else. This is
-- how Mastodon carries in_reply_to_account_id over. Following a long thread
-- for each candidate would cost too much, so keep the answer with the post.
-- Functions use the row type, so PostgreSQL accepts no default here. NULL is no.
ALTER TABLE fedis.posts ADD COLUMN answers_others boolean, ADD COLUMN has_media boolean;

-- Neither fact can be searched. Before this, any update wrote the search entry
-- again under a lock of its own, too many for a transaction with a long thread.
DROP TRIGGER search_post ON fedis.posts;
CREATE TRIGGER search_post AFTER INSERT OR UPDATE OF author_id,boost_of_id,version,deleted_at,
    audience,source_text,content_html,spoiler_text ON fedis.posts
    FOR EACH ROW EXECUTE FUNCTION fedis.search_post_change();

-- A deleted post no longer says whether it was a reply. Do not guess, so that
-- replies to it stay replies.
UPDATE fedis.posts SET answers_others=true WHERE reply_to_uri IS NOT NULL OR deleted_at IS NOT NULL;
WITH RECURSIVE thread AS (
    SELECT c.id,c.author_id,c.object_uri FROM fedis.posts c
    JOIN fedis.posts p ON p.object_uri=c.reply_to_uri AND p.author_id=c.author_id
    WHERE p.boost_of_id IS NULL AND p.answers_others IS NOT TRUE
    UNION
    SELECT c.* FROM thread t CROSS JOIN LATERAL (
        -- OFFSET 0 keeps one index lookup for each post. Any other join reads
        -- all replies again for every level of a thread.
        SELECT id,author_id,object_uri FROM fedis.posts
        WHERE reply_to_uri=t.object_uri AND author_id=t.author_id AND deleted_at IS NULL OFFSET 0
    ) c
)
UPDATE fedis.posts p SET answers_others=false FROM thread t WHERE p.id=t.id;
UPDATE fedis.posts p SET has_media=true WHERE deleted_at IS NULL AND (
    EXISTS (SELECT FROM fedis.post_media m WHERE m.post_id=p.id AND m.revision=p.version)
    OR EXISTS (SELECT FROM fedis.remote_documents d
        WHERE d.post_id=p.id AND d.revision=p.version AND d.documents<>'[]'));

CREATE INDEX profile_posts ON fedis.posts(author_id,id DESC)
    WHERE deleted_at IS NULL AND answers_others IS NOT TRUE;
CREATE INDEX profile_media ON fedis.posts(author_id,id DESC)
    WHERE deleted_at IS NULL AND has_media;
-- Without statistics on the new columns the planner prefers a walk through the
-- posts of the whole instance.
ANALYZE fedis.posts(answers_others,has_media);

-- The link is set once. Deleting a post clears the link and keeps the answer,
-- so the rest of a thread stays where it was.
CREATE FUNCTION fedis.place_reply() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    NEW.answers_others := NOT EXISTS (SELECT FROM fedis.posts p
        WHERE p.object_uri=NEW.reply_to_uri AND p.author_id=NEW.author_id AND p.id<>NEW.id
          AND p.boost_of_id IS NULL AND p.answers_others IS NOT TRUE);
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION fedis.place_reply() FROM PUBLIC;
CREATE TRIGGER place_reply BEFORE INSERT OR UPDATE OF reply_to_uri ON fedis.posts
FOR EACH ROW WHEN (NEW.reply_to_uri IS NOT NULL) EXECUTE FUNCTION fedis.place_reply();

-- A peer can deliver a thread in any order. Once its beginning is here, take
-- the later posts along. Each post moves at most once and costs far less than
-- its own delivery did, so this needs no limit. home_publication already holds a
-- row lock on the author, so imports of both ends of a link cannot miss each other.
CREATE FUNCTION fedis.join_thread(target bigint) RETURNS void
LANGUAGE sql SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH RECURSIVE thread AS (
        SELECT id,author_id,object_uri FROM fedis.posts WHERE id=target AND answers_others IS NOT TRUE
        UNION
        SELECT c.* FROM thread t CROSS JOIN LATERAL (
            SELECT id,author_id,object_uri FROM fedis.posts
            WHERE reply_to_uri=t.object_uri AND author_id=t.author_id
              AND answers_others AND deleted_at IS NULL OFFSET 0
        ) c
    )
    UPDATE fedis.posts p SET answers_others=false FROM thread t WHERE p.id=t.id AND p.answers_others;
END;
REVOKE ALL ON FUNCTION fedis.join_thread(bigint) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.import_allowed_note(work bigint) RETURNS bigint
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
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
    PERFORM fedis.join_thread(target);
    RETURN target;
END
$$;

-- Each revision brings its own files after the version has changed.
CREATE FUNCTION fedis.forget_media() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    NEW.has_media := false;
    RETURN NEW;
END
$$;
CREATE TRIGGER forget_media BEFORE UPDATE OF version ON fedis.posts
FOR EACH ROW WHEN (OLD.has_media AND NEW.version<>OLD.version) EXECUTE FUNCTION fedis.forget_media();
CREATE FUNCTION fedis.note_media() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    UPDATE fedis.posts SET has_media=true
        WHERE id=NEW.post_id AND version=NEW.revision AND has_media IS NOT TRUE;
    RETURN NULL;
END
$$;
CREATE TRIGGER note_media AFTER INSERT ON fedis.post_media
FOR EACH ROW EXECUTE FUNCTION fedis.note_media();
CREATE TRIGGER note_media AFTER INSERT ON fedis.remote_documents
FOR EACH ROW WHEN (NEW.documents<>'[]') EXECUTE FUNCTION fedis.note_media();
REVOKE ALL ON FUNCTION fedis.forget_media(),fedis.note_media() FROM PUBLIC;

DROP FUNCTION fedis.feed_page(bytea,bigint,bigint,boolean,integer,bigint,text,text);
CREATE FUNCTION fedis.feed_page(digest bytea, lo bigint, hi bigint, newer boolean,
    amount integer, target bigint, origin text, hashtag text,
    no_replies boolean, only_media boolean, no_boosts boolean, no_quotes boolean)
RETURNS TABLE(candidate bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT v.account_id AS actor, coalesce(f.allowed,f.role IN ('manager','owner')) AS followers_ok
        FROM fedis.verify_token(digest) v
        JOIN fedis.user_tokens t ON t.token_digest=digest
        JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=v.account_id
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_followers_only') f
        WHERE v.scopes && ARRAY['read','read:statuses']
        UNION ALL SELECT NULL::bigint,false WHERE digest IS NULL
    ), batch AS MATERIALIZED (
        SELECT p.id FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id CROSS JOIN reader r
        WHERE p.deleted_at IS NULL AND p.id>lo AND (hi IS NULL OR p.id<hi)
          AND (NOT no_replies OR p.answers_others IS NOT TRUE) AND (NOT only_media OR p.has_media)
          AND (NOT no_boosts OR p.boost_of_id IS NULL)
          AND (NOT no_quotes OR NOT EXISTS (
              SELECT FROM fedis.post_quotes q WHERE q.post_id IN (p.id,p.boost_of_id)))
          AND (hashtag IS NULL OR (p.audience='public' AND EXISTS (
              SELECT FROM fedis.post_tags t WHERE t.post_id=p.id AND t.tag=fedis.tag_name(hashtag))))
          AND NOT a.suspended AND a.kind IN ('local','remote') AND (origin IS NULL OR a.kind=origin)
          AND NOT EXISTS (SELECT FROM fedis.local_blocks b
              WHERE (b.blocker,b.blocked) IN ((r.actor,a.id),(a.id,r.actor)))
          AND ((target IS NULL AND p.audience='public' AND fedis.discoverable_by(a.id,r.actor)
                 AND NOT EXISTS (SELECT FROM fedis.posts o WHERE o.id=p.boost_of_id
                    AND NOT fedis.discoverable_by(o.author_id,r.actor))) OR
               (p.author_id=target AND (p.audience IN ('public','unlisted') OR
                  (p.audience='followers' AND r.followers_ok AND
                     (r.actor=target OR EXISTS (SELECT FROM fedis.local_follows
                         WHERE follower=r.actor AND followed=target AND active)
                      OR EXISTS (SELECT FROM fedis.post_recipients
                         WHERE post_id=p.id AND account_id=r.actor))))))
        ORDER BY CASE WHEN newer THEN p.id END, p.id DESC
        LIMIT CASE WHEN amount BETWEEN 1 AND 40 THEN amount ELSE 0 END
    )
    SELECT b.id,s.author,s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
           s.followers_access,s.direct_access,s.payload
    FROM batch b LEFT JOIN fedis.status_batch(ARRAY(SELECT id FROM batch),digest) s
      ON b.id=s.post_id
    ORDER BY CASE WHEN newer THEN b.id END, b.id DESC;
END;
REVOKE ALL ON FUNCTION fedis.feed_page(bytea,bigint,bigint,boolean,integer,bigint,text,text,boolean,boolean,boolean,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.feed_page(bytea,bigint,bigint,boolean,integer,bigint,text,text,boolean,boolean,boolean,boolean) TO fedis_runtime;
