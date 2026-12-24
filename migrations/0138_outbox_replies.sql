-- Mastodon sends replies and unlisted posts on the same outbox pages as public
-- posts. Accept all of them, whichever part of the profile asks.

-- These rows only prevent repeated requests to a peer, so start again without
-- them. Replies can fill a page that has nothing for the posts, so both parts
-- have a lookup of their own.
DROP FUNCTION fedis.claim_history(bigint,bytea,bigint,boolean,boolean,boolean);
DROP TABLE fedis.profile_history;
CREATE TABLE fedis.profile_history (
    subject bigint REFERENCES fedis.remote_actors,
    anchor bigint NOT NULL,
    originals boolean NOT NULL,
    media boolean NOT NULL,
    exclude_quotes boolean NOT NULL,
    exclude_replies boolean NOT NULL,
    -- The oldest status of a search that found nothing and can go on from there
    reached bigint,
    expires timestamptz NOT NULL,
    PRIMARY KEY(subject,anchor,originals,media,exclude_quotes,exclude_replies)
);
REVOKE ALL ON fedis.profile_history FROM PUBLIC,fedis_runtime,fedis_operator;

-- Return an actor to search, or how far the last search came.
CREATE FUNCTION fedis.claim_history(target bigint, digest bytea, before_id bigint, notes_only boolean,
                                    media_only boolean, no_quotes boolean, no_replies boolean)
RETURNS TABLE(actor text, object_uri text, reached bigint)
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='500ms' AS $$
DECLARE
    owner_uri text;
BEGIN
    IF NOT fedis.profile_visible(target,digest) THEN RETURN; END IF;
    SELECT i.actor_uri INTO owner_uri FROM fedis.account_ids i JOIN fedis.remote_actors r ON r.account_id=i.id
        WHERE i.id=target AND r.handle IS NOT NULL;
    IF NOT FOUND THEN RETURN; END IF;
    IF before_id<>0 THEN
        SELECT p.object_uri INTO object_uri FROM fedis.posts p
        JOIN fedis.status_batch(ARRAY[before_id],digest,'read:statuses') v ON v.post_id=p.id
        WHERE p.id=before_id AND p.author_id=target AND p.audience IN ('public','unlisted')
          AND p.deleted_at IS NULL;
        IF NOT FOUND THEN RETURN; END IF;
    END IF;
    DELETE FROM fedis.profile_history h WHERE h.subject=target AND h.expires<=now();
    -- A page usable for one filter may contain no matches for another.
    INSERT INTO fedis.profile_history
        VALUES(target,before_id,notes_only,media_only,no_quotes,no_replies,NULL,now()+interval '2 minutes')
        ON CONFLICT DO NOTHING;
    IF FOUND THEN
        actor := owner_uri;
    ELSE
        SELECT h.reached INTO reached FROM fedis.profile_history h
        WHERE (h.subject,h.anchor,h.originals,h.media,h.exclude_quotes,h.exclude_replies)
            = (target,before_id,notes_only,media_only,no_quotes,no_replies);
    END IF;
    RETURN NEXT;
END
$$;

-- Keep the end of a search for everybody who asks within the same two minutes.
CREATE FUNCTION fedis.save_history(target bigint, before_id bigint, notes_only boolean,
                                   media_only boolean, no_quotes boolean, no_replies boolean, oldest bigint)
RETURNS void LANGUAGE sql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    UPDATE fedis.profile_history SET reached=oldest
    WHERE (subject,anchor,originals,media,exclude_quotes,exclude_replies)
        = (target,before_id,notes_only,media_only,no_quotes,no_replies);
END;

-- As in 0109, but with unlisted posts and whether a post leaves with the replies.
DROP FUNCTION fedis.history_candidates(bigint,bytea,bigint,text[]);
CREATE FUNCTION fedis.history_candidates(target bigint, digest bytea, before_id bigint, objects text[])
RETURNS TABLE(candidate bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean, payload text,
    reply boolean)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT s.*,p.answers_others IS TRUE FROM fedis.status_batch(ARRAY(
        SELECT p.id FROM fedis.posts p
        WHERE p.object_uri=ANY(objects) AND p.author_id=target AND p.audience IN ('public','unlisted')
          AND p.deleted_at IS NULL AND (before_id=0 OR p.id<before_id)
          AND cardinality(objects)<=20 AND fedis.profile_visible(target,digest)
    ),digest,'read:statuses') s JOIN fedis.posts p ON p.id=s.post_id
    WHERE NOT s.blocked ORDER BY s.post_id DESC;
END;

-- As in 0108, but with replies and with Public in cc. The Note importer requires
-- the same audience on both layers and stores Public in cc as unlisted. It keeps
-- the address of a parent and fetches nothing.
CREATE OR REPLACE FUNCTION fedis.profile_create(target bigint, digest bytea, actor text, payload text)
RETURNS bigint LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='500ms' AS $$
DECLARE
    doc jsonb;
    note jsonb;
    work bigint;
    result bigint;
    everyone constant text := 'https://www.w3.org/ns/activitystreams#Public';
BEGIN
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
    IF octet_length(payload)>131072 OR NOT fedis.profile_visible(target,digest)
        OR NOT EXISTS (SELECT FROM fedis.remote_actors r JOIN fedis.account_ids i ON i.id=r.account_id
            WHERE i.id=target AND i.actor_uri=actor AND r.handle IS NOT NULL)
        THEN RETURN NULL; END IF;
    doc := payload::jsonb;
    note := doc->'object';
    PERFORM pg_advisory_xact_lock(hashtextextended(note->>'id',47));
    IF (doc->>'type'='Create' AND doc->>'actor'=actor AND note->>'type'='Note'
        AND note->>'attributedTo'=actor
        AND everyone=ANY(fedis.addresses(note->'to') || fedis.addresses(note->'cc'))
        AND everyone=ANY(fedis.addresses(doc->'to') || fedis.addresses(doc->'cc'))) IS NOT TRUE
        OR doc ?| ARRAY['bto','bcc'] OR note ?| ARRAY['bto','bcc']
        -- The importer would take a reply with any other address for a new post.
        OR NOT (coalesce(note->'inReplyTo','null')='null' OR (jsonb_typeof(note->'inReplyTo')='string'
            AND octet_length(note->>'inReplyTo')<=2048 AND note->>'inReplyTo' ~ '^https://[^[:space:]]+$'))
        OR EXISTS (SELECT FROM fedis.posts WHERE object_uri=note->>'id')
        OR EXISTS (SELECT FROM fedis.account_ids i JOIN fedis.accounts a USING(id)
            WHERE a.kind='local' AND i.actor_uri=ANY(fedis.addresses(note->'to') || fedis.addresses(note->'cc')))
        THEN RETURN NULL; END IF;
    INSERT INTO fedis.inbox(sender,key_id,target,body)
        SELECT actor,'outbox','https://'||domain||'/inbox',convert_to(payload,'UTF8')
        FROM fedis.instance WHERE singleton RETURNING id INTO STRICT work;
    result := fedis.import_note(work);
    DELETE FROM fedis.inbox WHERE id=work;
    -- The object lock and existence check above ensure these are the
    -- insert triggers of this new historical Note, never another delivery.
    DELETE FROM fedis.jobs WHERE kind='remote_alert' AND work_id=result;
    DELETE FROM fedis.live_changes WHERE post_id=result AND event='create';
    RETURN result;
END
$$;

REVOKE ALL ON FUNCTION fedis.claim_history(bigint,bytea,bigint,boolean,boolean,boolean,boolean),
    fedis.save_history(bigint,bigint,boolean,boolean,boolean,boolean,bigint),
    fedis.history_candidates(bigint,bytea,bigint,text[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.claim_history(bigint,bytea,bigint,boolean,boolean,boolean,boolean),
    fedis.save_history(bigint,bigint,boolean,boolean,boolean,boolean,bigint),
    fedis.history_candidates(bigint,bytea,bigint,text[]) TO fedis_runtime;
