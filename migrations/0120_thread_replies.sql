-- Keep the 0118 visibility and side-effect checks for historical replies.
-- The normal Note importer enforces identical addressing on both layers
-- and stores Public in cc as unlisted, never as public.
CREATE OR REPLACE FUNCTION fedis.thread_create(target bigint, digest bytea, actor text, payload text)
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
        OR jsonb_typeof(note->'inReplyTo') IS DISTINCT FROM 'string'
        OR NOT EXISTS (SELECT FROM fedis.posts parent
            JOIN fedis.visible_posts(ARRAY[parent.id],digest) v ON v.post_id=parent.id
            WHERE parent.object_uri=note->>'inReplyTo' AND parent.audience IN ('public','unlisted'))
        OR EXISTS (SELECT FROM fedis.posts WHERE object_uri=note->>'id')
        OR EXISTS (SELECT FROM fedis.account_ids i JOIN fedis.accounts a USING(id)
            WHERE a.kind='local' AND i.actor_uri=ANY(fedis.addresses(note->'to') || fedis.addresses(note->'cc')))
        THEN RETURN NULL; END IF;
    INSERT INTO fedis.inbox(sender,key_id,target,body)
        SELECT actor,'thread','https://'||domain||'/inbox',convert_to(payload,'UTF8')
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
