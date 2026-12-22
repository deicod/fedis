-- Mastodon serializes published with second precision. Recover only the
-- milliseconds within that same second from the status URI. Keep the
-- published value, signed document and existing IDs intact.
CREATE FUNCTION fedis.profile_millis(uri text, fallback bigint, received timestamptz)
RETURNS bigint LANGUAGE plpgsql IMMUTABLE STRICT SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    remote_ms bigint;
BEGIN
    remote_ms := substring(uri FROM '/statuses/([1-9][0-9]{0,17})(?:/activity)?$')::bigint >> 16;
    IF fallback%1000=0 AND remote_ms/1000=fallback/1000
        AND remote_ms<=floor(extract(epoch FROM received)*1000)
        THEN RETURN remote_ms; END IF;
    RETURN fallback;
END
$$;
REVOKE ALL ON FUNCTION fedis.profile_millis(text,bigint,timestamptz) FROM PUBLIC;

-- Inbox and outbox delivery must use the same ordering for both kinds
-- of status. Old inbox IDs can still have a whole-second timestamp even
-- when the source ID contains milliseconds. Leave them in place and cap
-- older IDs below them so the client's exclusive max_id remains valid.
CREATE FUNCTION fedis.remote_post_id(owner_id bigint, uri text, stamp bigint, received timestamptz, attempt integer)
RETURNS bigint LANGUAGE plpgsql VOLATILE STRICT SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    milliseconds bigint := fedis.profile_millis(uri,stamp,received);
    candidate bigint := (milliseconds << 16) | (nextval('fedis.status_suffix') & 65535);
    source_id bigint := substring(uri FROM '/statuses/([1-9][0-9]{0,17})(?:/activity)?$')::bigint;
    boundary bigint;
BEGIN
    IF source_id IS NULL OR source_id >> 16 <> milliseconds THEN RETURN candidate; END IF;
    -- Use posts_by_author over just this second and one millisecond of
    -- spill space. Leave room between older entries fetched out of order
    -- (64 suffix slots per millisecond fit in one local millisecond).
    SELECT min(p.id - (((p.remote_id >> 16) - milliseconds) << 6)) INTO boundary
    FROM (
        SELECT id, substring(object_uri FROM '/statuses/([1-9][0-9]{0,17})(?:/activity)?$')::bigint AS remote_id
        FROM fedis.posts
        WHERE author_id=owner_id AND deleted_at IS NULL
          AND id BETWEEN ((milliseconds - milliseconds%1000 - 1) << 16) AND candidate
    ) p
    WHERE p.remote_id>source_id AND (p.remote_id >> 16)/1000=milliseconds/1000;
    RETURN least(candidate,boundary-attempt);
END
$$;
REVOKE ALL ON FUNCTION fedis.remote_post_id(bigint,text,bigint,timestamptz,integer) FROM PUBLIC;

-- Keep the existing importers' authorization, replay and collision loops.
DO $$
DECLARE
    definition text := pg_get_functiondef('fedis.import_create(bigint)'::regprocedure);
    note_id constant text := $pattern$(milliseconds << 16) | (nextval('fedis.status_suffix') & 65535)$pattern$;
    boost_id constant text := $pattern$(floor(extract(epoch FROM published)*1000)::bigint << 16)
                     | (nextval('fedis.status_suffix') & 65535)$pattern$;
BEGIN
    IF strpos(definition,note_id)=0 THEN RAISE EXCEPTION 'unknown Note importer'; END IF;
    EXECUTE replace(definition,note_id,
        'fedis.remote_post_id(author,note_uri,milliseconds,receipt.received_at,attempt)');
    definition := pg_get_functiondef('fedis.record_reaction(bigint)'::regprocedure);
    IF strpos(definition,boost_id)=0 THEN RAISE EXCEPTION 'unknown Announce importer'; END IF;
    EXECUTE replace(definition,boost_id,
        'fedis.remote_post_id(src,activity_uri,floor(extract(epoch FROM published)*1000)::bigint,receipt.received_at,attempt)');
END
$$;

-- A history request must start at a readable status of this account.
-- The client supplies only a local key. Never sign a URL supplied by a
-- client or follow a pagination link from a peer.
CREATE TABLE fedis.profile_history (
    subject bigint REFERENCES fedis.remote_actors,
    anchor bigint NOT NULL,
    originals boolean NOT NULL,
    media boolean NOT NULL,
    exclude_quotes boolean NOT NULL,
    expires timestamptz NOT NULL,
    PRIMARY KEY(subject,anchor,originals,media,exclude_quotes)
);
REVOKE ALL ON fedis.profile_history FROM PUBLIC,fedis_runtime,fedis_operator;

CREATE FUNCTION fedis.claim_history(target bigint, digest bytea, before_id bigint, notes_only boolean,
                                    media_only boolean, no_quotes boolean)
RETURNS TABLE(actor text, object_uri text)
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='500ms' AS $$
BEGIN
    IF NOT fedis.profile_visible(target,digest) THEN RETURN; END IF;
    SELECT i.actor_uri INTO actor FROM fedis.account_ids i JOIN fedis.remote_actors r ON r.account_id=i.id
        WHERE i.id=target AND r.handle IS NOT NULL;
    IF NOT FOUND THEN RETURN; END IF;
    IF before_id<>0 THEN
        SELECT p.object_uri INTO object_uri FROM fedis.posts p
        JOIN fedis.status_batch(ARRAY[before_id],digest,'read:statuses') v ON v.post_id=p.id
        WHERE p.id=before_id AND p.author_id=target AND p.audience='public' AND p.deleted_at IS NULL;
        IF NOT FOUND THEN RETURN; END IF;
    END IF;
    DELETE FROM fedis.profile_history h WHERE h.subject=target AND h.expires<=now();
    -- A page usable for one filter may contain no matches for another.
    INSERT INTO fedis.profile_history VALUES(target,before_id,notes_only,media_only,no_quotes,now()+interval '2 minutes')
        ON CONFLICT DO NOTHING;
    IF FOUND THEN RETURN NEXT; END IF;
END
$$;
REVOKE ALL ON FUNCTION fedis.claim_history(bigint,bytea,bigint,boolean,boolean,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.claim_history(bigint,bytea,bigint,boolean,boolean,boolean) TO fedis_runtime;

-- Check this remote page with the same status representation as feed_page.
-- Include cached entries and enforce both the local cursor and visibility.
CREATE FUNCTION fedis.history_candidates(target bigint, digest bytea, before_id bigint, objects text[])
RETURNS TABLE(candidate bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT s.* FROM fedis.status_batch(ARRAY(
        SELECT p.id FROM fedis.posts p
        WHERE p.object_uri=ANY(objects) AND p.author_id=target AND p.audience='public'
          AND p.deleted_at IS NULL AND (before_id=0 OR p.id<before_id)
          AND cardinality(objects)<=20 AND fedis.profile_visible(target,digest)
    ),digest,'read:statuses') s WHERE NOT s.blocked ORDER BY s.post_id DESC;
END;
REVOKE ALL ON FUNCTION fedis.history_candidates(bigint,bytea,bigint,text[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.history_candidates(bigint,bytea,bigint,text[]) TO fedis_runtime;

-- Public profile history has an authenticated reader instead of an inbox
-- recipient. Preserve the Announce identity used by record_reaction and
-- Undo. Only an independently fetched Create can supply a missing original.
CREATE FUNCTION fedis.profile_announce(target bigint, digest bytea, actor text, payload text, source text)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='500ms' AS $$
DECLARE
    doc jsonb;
    activity text;
    uri text;
    original fedis.posts;
    owner_id bigint;
    stamp timestamptz;
    candidate bigint;
    milliseconds bigint;
    fetched jsonb;
    everyone constant text := 'https://www.w3.org/ns/activitystreams#Public';
BEGIN
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
    IF digest IS NULL OR NOT fedis.profile_visible(target,digest)
        OR octet_length(payload)>131072 OR octet_length(source)>131072
        OR NOT EXISTS (SELECT FROM fedis.remote_actors r JOIN fedis.account_ids i ON i.id=r.account_id
            WHERE i.id=target AND i.actor_uri=actor AND r.handle IS NOT NULL)
        THEN RETURN NULL; END IF;
    doc := payload::jsonb;
    activity := doc->>'id';
    uri := doc->>'object';
    IF (doc->>'type'='Announce' AND doc->>'actor'=actor AND jsonb_typeof(doc->'object')='string'
        AND octet_length(uri) BETWEEN 1 AND 2048 AND octet_length(activity) BETWEEN 1 AND 2048
        AND starts_with(activity,actor||'/statuses/') AND activity<>uri
        AND everyone=ANY(fedis.addresses(doc->'to')) AND fedis.addresses(doc->'cc') IS NOT NULL)
        IS NOT TRUE OR doc ?| ARRAY['bto','bcc'] THEN RETURN NULL; END IF;
    stamp := fedis.note_time(doc->>'published');
    IF stamp IS NULL OR stamp<timestamptz 'epoch' + interval '1 millisecond'
        OR stamp>clock_timestamp()+interval '5 minutes' THEN RETURN NULL; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(activity,47));
    IF EXISTS (SELECT FROM fedis.posts p
               JOIN fedis.visible_posts(ARRAY[p.id],digest,'read:statuses') v ON v.post_id=p.id
               WHERE p.object_uri=activity AND p.author_id=target AND p.audience='public'
               AND p.boost_of_id IS NOT NULL AND NOT v.blocked) THEN RETURN 'stored'; END IF;
    IF EXISTS (SELECT FROM fedis.incoming_activities a WHERE a.uri=activity)
        OR EXISTS (SELECT FROM fedis.incoming_notes n WHERE n.uri=activity)
        OR EXISTS (SELECT FROM fedis.posts p WHERE p.object_uri=activity)
        OR EXISTS (SELECT FROM fedis.deleted_notes d WHERE d.author=target AND d.uri=activity)
        OR EXISTS (SELECT FROM fedis.early_reaction_undos u WHERE u.actor=$1 AND u.uri=activity
                   AND (u.kind IS NULL OR (u.kind='Announce' AND u.target=doc->>'object')))
        THEN RETURN NULL; END IF;
    SELECT * INTO original FROM fedis.posts p WHERE p.object_uri=uri FOR SHARE;
    IF NOT FOUND THEN
        IF source IS NULL THEN RETURN 'fetch'; END IF;
        fetched := source::jsonb;
        IF fetched#>>'{object,id}' IS DISTINCT FROM uri OR fetched->>'id' IS DISTINCT FROM uri||'/activity'
            THEN RETURN NULL; END IF;
        SELECT i.id INTO owner_id FROM fedis.account_ids i JOIN fedis.remote_actors r ON r.account_id=i.id
        WHERE i.actor_uri=fetched->>'actor' AND r.handle IS NOT NULL;
        IF NOT FOUND OR NOT fedis.profile_visible(owner_id,digest)
            OR EXISTS (SELECT FROM fedis.local_blocks WHERE (blocker,blocked)
                IN ((target,owner_id),(owner_id,target))) THEN RETURN NULL; END IF;
        PERFORM fedis.profile_create(owner_id,digest,fetched->>'actor',source);
        SELECT * INTO original FROM fedis.posts p WHERE p.object_uri=uri FOR SHARE;
        IF NOT FOUND THEN RETURN NULL; END IF;
    END IF;
    IF original.deleted_at IS NOT NULL OR original.boost_of_id IS NOT NULL OR original.audience<>'public'
       OR NOT fedis.profile_visible(original.author_id,digest)
       OR EXISTS (SELECT FROM fedis.local_blocks WHERE (blocker,blocked)
               IN ((target,original.author_id),(original.author_id,target)))
       THEN RETURN NULL; END IF;
    INSERT INTO fedis.incoming_activities VALUES(activity,NULL,sha256(convert_to(doc::text,'UTF8')))
        ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN NULL; END IF;
    milliseconds := floor(extract(epoch FROM stamp)*1000);
    FOR attempt IN 1..16 LOOP
        candidate := fedis.remote_post_id(target,activity,milliseconds,clock_timestamp(),attempt);
        INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
                                content_html,audience,boost_of_id)
        VALUES(candidate,target,activity,activity,stamp,clock_timestamp(),'','public',original.id)
        ON CONFLICT DO NOTHING;
        IF FOUND THEN
            DELETE FROM fedis.jobs WHERE kind='remote_alert' AND work_id=candidate;
            DELETE FROM fedis.live_changes WHERE post_id=candidate AND event='create';
            RETURN 'stored';
        END IF;
        IF EXISTS (SELECT FROM fedis.posts WHERE author_id=target AND boost_of_id=original.id
                   AND deleted_at IS NULL) THEN RETURN NULL; END IF;
    END LOOP;
    RAISE EXCEPTION 'profile Announce ID exhaustion';
END
$$;
REVOKE ALL ON FUNCTION fedis.profile_announce(bigint,bytea,text,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.profile_announce(bigint,bytea,text,text,text) TO fedis_runtime;
