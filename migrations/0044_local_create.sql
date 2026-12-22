-- Only collection addresses go on the wire. Explicit recipients of local
-- posts are silent and already have individual routes in expansion.
CREATE FUNCTION fedis.local_note(p fedis.posts, actor text) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp SET timezone = 'UTC'
BEGIN ATOMIC
    SELECT jsonb_strip_nulls(jsonb_build_object(
        '@context','https://www.w3.org/ns/activitystreams',
        'type','Note','id',p.object_uri,'url',p.url,'attributedTo',actor,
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
            ELSE ARRAY[]::text[] END));
END;
REVOKE ALL ON FUNCTION fedis.local_note(fedis.posts,text) FROM PUBLIC;

-- Freeze the first version in the same transaction as the event and
-- publication snapshot. Never reconstruct old pending sends on upgrade.
CREATE OR REPLACE FUNCTION fedis.capture_create() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF NEW.version > 1 THEN
        DELETE FROM fedis.jobs j USING fedis.post_events e
        WHERE e.post_id=NEW.post_id AND e.version=1 AND j.kind='expand' AND j.work_id=e.id;
        UPDATE fedis.outbound_creates SET explicit_ids='{}',complete=true,payload=NULL
        WHERE event=(SELECT id FROM fedis.post_events WHERE post_id=NEW.post_id AND version=1);
        RETURN NEW;
    END IF;
    INSERT INTO fedis.outbound_creates(event,uri,audience,explicit_ids,publication,last_follower,payload)
    SELECT NEW.id,p.object_uri || '/activity',p.audience,
        ARRAY(SELECT r.account_id FROM fedis.post_recipients r
              JOIN fedis.remote_actors USING(account_id) WHERE r.post_id=p.id),
        pg_current_snapshot(),
        CASE WHEN p.audience IN ('public','unlisted','followers') THEN (
            SELECT max(follower) FROM fedis.local_follows WHERE followed=p.author_id AND active
        ) END,
        jsonb_build_object('@context',note->'@context','type','Create',
            'id',p.object_uri || '/activity','actor',i.actor_uri,'object',note,
            'published',note->'published','to',note->'to','cc',note->'cc')
    FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
    JOIN fedis.account_ids i ON i.id=a.id
    CROSS JOIN LATERAL fedis.local_note(p,i.actor_uri) note
    WHERE p.id=NEW.post_id AND a.kind='local' AND p.deleted_at IS NULL;
    IF EXISTS (SELECT FROM fedis.outbound_creates WHERE event=NEW.id AND
               (last_follower IS NOT NULL OR cardinality(explicit_ids)>0)) THEN
        PERFORM fedis.enqueue('expand',NEW.id);
    ELSE
        UPDATE fedis.outbound_creates SET complete=true WHERE event=NEW.id;
    END IF;
    RETURN NEW;
END
$$;

-- The HTTP verifier supplies the full signer URI, never an inbox owner,
-- domain, or handle. Read the current grant and version in one snapshot.
CREATE FUNCTION fedis.read_note(object text, signer text) RETURNS text
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT fedis.local_note(p,author.actor_uri)::text
    FROM fedis.posts p
    JOIN fedis.account_ids author ON author.id=p.author_id
    JOIN fedis.accounts a ON a.id=p.author_id AND a.kind='local' AND NOT a.suspended
    LEFT JOIN fedis.account_ids reader ON reader.actor_uri=signer
    LEFT JOIN fedis.accounts b ON b.id=reader.id AND b.kind='remote' AND NOT b.suspended
    WHERE p.object_uri=object AND p.deleted_at IS NULL
      AND (reader.id IS NULL OR b.id IS NOT NULL)
      AND NOT EXISTS (SELECT FROM fedis.local_blocks
                      WHERE (blocker,blocked) IN ((a.id,b.id),(b.id,a.id)))
      AND (p.audience IN ('public','unlisted')
           OR (p.audience='followers' AND EXISTS (
               SELECT FROM fedis.local_follows WHERE follower=b.id AND followed=a.id AND active))
           OR (p.audience IN ('followers','direct') AND EXISTS (
               SELECT FROM fedis.post_recipients WHERE post_id=p.id AND account_id=b.id)));
END;
REVOKE ALL ON FUNCTION fedis.read_note(text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.read_note(text,text) TO fedis_runtime;
