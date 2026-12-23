-- Keep specialized queues and unsupported objects separate. Never claim a
-- raw receipt until its activity has a production handler.
CREATE OR REPLACE FUNCTION fedis.inbox_queue(payload bytea) RETURNS text
LANGUAGE plpgsql STRICT SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    doc jsonb;
BEGIN
    doc := convert_from(payload,'UTF8')::jsonb;
    IF doc->>'type' IN ('Accept','Reject','Delete') THEN RETURN 'incoming_response'; END IF;
    IF doc->>'type'='Create' AND fedis.is_note_create(payload) THEN RETURN 'incoming_note'; END IF;
    IF doc->>'type' IN ('Follow','Undo','Like','Announce')
        OR (doc->>'type'='Update' AND doc#>>'{object,type}' IN ('Note','Question'))
        OR (doc->>'type'='Create' AND (doc#>>'{object,type}'='Question'
            OR (doc#>>'{object,type}'='Note' AND doc->'object' ? 'name'))) THEN
        RETURN 'incoming_activity';
    END IF;
    RETURN 'inbox';
EXCEPTION WHEN data_exception THEN RETURN 'inbox';
END
$$;
UPDATE fedis.jobs j SET kind='incoming_activity' FROM fedis.inbox i
WHERE j.kind='inbox' AND i.id=j.work_id AND fedis.inbox_queue(i.body)='incoming_activity';

-- A URI-only Undo doesn't identify the activity type. Serialize against
-- both importers. An early cancellation must cover either possible type
-- without reserving the target URI or relaxing the personal inbox check.
CREATE FUNCTION fedis.undo_incoming(receipt fedis.inbox, doc jsonb) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    target_uri text := doc->>'object';
    dst bigint;
BEGIN
    IF jsonb_typeof(doc->'object')='string' THEN
        PERFORM pg_advisory_xact_lock(hashtextextended(target_uri,1));
        PERFORM pg_advisory_xact_lock(hashtextextended(target_uri,47));
        IF EXISTS (SELECT FROM fedis.incoming_follows f WHERE f.uri=target_uri) THEN
            PERFORM fedis.record_follow(receipt.id);
        ELSIF fedis.record_reaction(receipt.id) AND NOT EXISTS (
            SELECT FROM fedis.incoming_activities a WHERE a.uri=target_uri) THEN
            -- record_reaction validated the sender, URI and endpoint.
            SELECT id INTO dst FROM fedis.account_ids
                WHERE actor_uri=left(split_part(receipt.target,'?',1),-6);
            INSERT INTO fedis.early_follow_undos
                SELECT target_uri,id,dst FROM fedis.account_ids WHERE actor_uri=receipt.sender
                ON CONFLICT DO NOTHING;
        END IF;
    ELSIF doc#>>'{object,type}'='Follow' THEN
        PERFORM fedis.record_follow(receipt.id);
    ELSE
        PERFORM fedis.record_reaction(receipt.id);
    END IF;
END
$$;
REVOKE ALL ON FUNCTION fedis.undo_incoming(fedis.inbox,jsonb) FROM PUBLIC;

-- One short transaction per step. A network step returns a verified URI
-- without consuming the lease. Re-enter with the same fence after I/O.
CREATE FUNCTION fedis.inbox_step(job bigint, token bigint, expected bigint, fetched text)
RETURNS TABLE(operation text, uri text, revision bigint, signer text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    receipt fedis.inbox;
    doc jsonb;
    result record;
    delay integer;
BEGIN
    IF NOT fedis.lock_job(job,token) THEN RETURN; END IF;
    SELECT i.* INTO STRICT receipt FROM fedis.jobs j JOIN fedis.inbox i ON i.id=j.work_id
        WHERE j.id=job AND j.kind IN ('incoming_activity','incoming_note');
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
    doc := convert_from(receipt.body,'UTF8')::jsonb;
    IF doc->'actor'=to_jsonb(receipt.sender)
       AND fedis.permit_origins(receipt.sender,receipt.sender,'federation') THEN
        IF doc->>'type'='Update' THEN
            SELECT * INTO result FROM fedis.update_note(receipt.id,expected,fetched);
            IF result.action='fetch' AND expected IS NULL AND token<=6 THEN
                -- A server key cannot read a followers-only poll. For a
                -- protected object select a currently authorized local reader
                -- of that stored post, never an identity from the Update.
                SELECT CASE WHEN p.audience IN ('public','unlisted')
                    THEN 'https://'||d.domain||'/actor'
                    ELSE (
                        SELECT i.actor_uri FROM (
                            (SELECT account_id AS reader FROM fedis.post_recipients
                             WHERE post_id=p.id ORDER BY account_id LIMIT 64)
                            UNION ALL
                            (SELECT follower FROM fedis.local_follows
                             WHERE p.audience='followers' AND followed=p.author_id AND active
                             ORDER BY follower LIMIT 64)
                        ) candidates JOIN fedis.accounts a ON a.id=reader
                        JOIN fedis.account_ids i ON i.id=reader
                        WHERE a.kind='local' AND NOT a.suspended
                            AND NOT EXISTS (SELECT FROM fedis.local_blocks
                                WHERE (blocker,blocked) IN ((a.id,p.author_id),(p.author_id,a.id)))
                        LIMIT 1
                    ) END INTO signer
                FROM fedis.posts p CROSS JOIN fedis.instance d
                WHERE p.object_uri=result.object_uri
                  AND fedis.origin_host(result.object_uri)=fedis.origin_host(receipt.sender);
                IF signer IS NOT NULL THEN
                    RETURN QUERY SELECT 'fetch'::text,result.object_uri,result.generation,signer;
                    RETURN;
                END IF;
            ELSIF result.action IN ('wait','fetch') AND token<=6 THEN
                delay := 1 << token::integer;
            END IF;
        ELSIF NOT EXISTS (SELECT FROM fedis.account_ids WHERE actor_uri=receipt.sender) THEN
            IF token<=6 THEN
                RETURN QUERY SELECT 'discover'::text,receipt.sender,NULL::bigint,
                    'https://'||d.domain||'/actor' FROM fedis.instance d;
                RETURN;
            END IF;
        ELSIF doc->>'type'='Follow' THEN
            PERFORM fedis.record_follow(receipt.id);
        ELSIF doc->>'type'='Undo' THEN
            PERFORM fedis.undo_incoming(receipt,doc);
        ELSIF doc->>'type' IN ('Like','Announce') THEN
            PERFORM fedis.record_reaction(receipt.id);
        ELSIF doc#>>'{object,type}'='Note' AND NOT (doc->'object' ? 'content') THEN
            PERFORM fedis.record_vote(receipt.id);
        ELSE
            PERFORM fedis.import_note(receipt.id);
        END IF;
    END IF;
    IF delay IS NULL THEN DELETE FROM fedis.inbox WHERE id=receipt.id; END IF;
    IF NOT fedis.finish_job(job,token,delay) THEN RAISE insufficient_privilege; END IF;
END
$$;
REVOKE ALL ON FUNCTION fedis.inbox_step(bigint,bigint,bigint,text) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.inbox_step(bigint,bigint,bigint,text) TO fedis_runtime;
