-- Only a followed actor can cause an independent read of a missing
-- original. A personal inbox must name that follower. Repeat these checks
-- after network I/O, under the same lease and domain policy as inbox_step.
CREATE FUNCTION fedis.needs_original(receipt fedis.inbox, doc jsonb) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT jsonb_typeof(doc->'object')='string' AND jsonb_typeof(doc->'id')='string'
        AND octet_length(doc->>'object') BETWEEN 1 AND 2048
        AND octet_length(doc->>'id') BETWEEN 1 AND 2048
        AND doc->>'object'<>doc->>'id'
        AND starts_with(doc->>'id','https://'||fedis.origin_host(receipt.sender)||'/')
        AND NOT doc ?| ARRAY['bto','bcc']
        AND 'https://www.w3.org/ns/activitystreams#Public'=ANY(
            fedis.addresses(doc->'to') || fedis.addresses(doc->'cc'))
        AND fedis.permit_origins(receipt.sender,doc->>'object','federation')
        AND NOT EXISTS (SELECT FROM fedis.posts WHERE object_uri=doc->>'object')
        AND NOT EXISTS (SELECT FROM fedis.incoming_activities WHERE uri=doc->>'id')
        AND EXISTS (
            SELECT FROM fedis.account_ids sender JOIN fedis.effective_accounts a
                ON a.id=sender.id AND a.kind='remote' AND NOT a.suspended
            JOIN fedis.local_follows f ON f.followed=a.id AND f.active
            JOIN fedis.accounts b ON b.id=f.follower AND b.kind='local' AND NOT b.suspended
            JOIN fedis.account_ids reader ON reader.id=b.id CROSS JOIN fedis.instance d
            WHERE sender.actor_uri=receipt.sender
              AND split_part(receipt.target,'?',1) IN ('https://'||d.domain||'/inbox',reader.actor_uri||'/inbox')
              AND NOT EXISTS (SELECT FROM fedis.local_blocks
                  WHERE (blocker,blocked) IN ((a.id,b.id),(b.id,a.id)))
              AND NOT EXISTS (SELECT FROM fedis.early_reaction_undos u
                  WHERE u.actor=a.id AND u.uri=doc->>'id' AND (u.recipient IS NULL OR u.recipient=b.id)
                    AND (u.kind IS NULL OR (u.kind='Announce' AND u.target=doc->>'object'))));
END;
REVOKE ALL ON FUNCTION fedis.needs_original(fedis.inbox,jsonb) FROM PUBLIC;

-- The announcing server cannot attest to the original. The worker has
-- independently read its canonical Create and verified its author's actor
-- and handle. Bind both layers to this receipt and reuse the Note importer.
CREATE FUNCTION fedis.import_announced(receipt fedis.inbox, uri text, source text) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    doc jsonb;
    note jsonb;
    actor text;
    work bigint;
    result bigint;
    everyone constant text := 'https://www.w3.org/ns/activitystreams#Public';
BEGIN
    IF octet_length(source)>131072 THEN RETURN; END IF;
    doc := source::jsonb;
    note := doc->'object';
    actor := doc->>'actor';
    IF (doc->>'type'='Create' AND doc->>'id'=uri||'/activity' AND note->>'id'=uri
        AND note->>'type' IN ('Note','Question') AND note->>'attributedTo'=actor
        AND uri=actor||'/statuses/'||substring(uri FROM '/statuses/([1-9][0-9]*)$')
        AND everyone=ANY(fedis.addresses(note->'to') || fedis.addresses(note->'cc'))
        AND everyone=ANY(fedis.addresses(doc->'to') || fedis.addresses(doc->'cc'))) IS NOT TRUE
        OR doc ?| ARRAY['bto','bcc'] OR note ?| ARRAY['bto','bcc']
        OR NOT EXISTS (SELECT FROM fedis.account_ids i JOIN fedis.remote_actors r ON r.account_id=i.id
            JOIN fedis.effective_accounts a ON a.id=i.id AND NOT a.suspended
            WHERE i.actor_uri=actor AND r.handle IS NOT NULL)
        OR EXISTS (SELECT FROM fedis.account_ids i JOIN fedis.accounts a USING(id)
            WHERE a.kind='local' AND i.actor_uri=ANY(fedis.addresses(note->'to') || fedis.addresses(note->'cc')))
        THEN RETURN; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(uri,47));
    IF NOT EXISTS (SELECT FROM fedis.posts WHERE object_uri=uri) THEN
        INSERT INTO fedis.inbox(sender,key_id,target,body)
            SELECT actor,'boost','https://'||domain||'/inbox',convert_to(source,'UTF8')
            FROM fedis.instance WHERE singleton RETURNING id INTO STRICT work;
        result := fedis.import_note(work);
        DELETE FROM fedis.inbox WHERE id=work;
        -- Only the wrapper should generate a new live event and alerts.
        DELETE FROM fedis.jobs WHERE kind='remote_alert' AND work_id=result;
        DELETE FROM fedis.live_changes WHERE post_id=result AND event='create';
    END IF;
    IF NOT fedis.record_reaction(receipt.id) THEN RAISE SQLSTATE 'FD124'; END IF;
EXCEPTION WHEN SQLSTATE 'FD124' THEN
    -- Undo, deletion or a changed relationship may have won the race.
    -- Roll back an orphaned import together with the rejected wrapper.
    RETURN;
END
$$;
REVOKE ALL ON FUNCTION fedis.import_announced(fedis.inbox,text,text) FROM PUBLIC;

DO $$
DECLARE
    definition text := pg_get_functiondef('fedis.inbox_step(bigint,bigint,bigint,text)'::regprocedure);
    reactions text := 'ELSIF doc->>''type'' IN (''Like'',''Announce'') THEN';
BEGIN
    IF strpos(definition,reactions)=0 THEN RAISE EXCEPTION 'missing reaction dispatcher'; END IF;
    EXECUTE replace(definition,reactions,$step$ELSIF doc->>'type'='Announce' AND token<=6
              AND fedis.needs_original(receipt,doc) THEN
            IF fetched IS NULL THEN
                RETURN QUERY SELECT 'original'::text,doc->>'object',NULL::bigint,
                    'https://'||d.domain||'/actor' FROM fedis.instance d;
                RETURN;
            END IF;
            PERFORM fedis.import_announced(receipt,doc->>'object',fetched);
        $step$ || reactions);
END
$$;
