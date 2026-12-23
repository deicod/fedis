-- A quote stamp binds both status identities to the original author.
-- Keep it dereferenceable only while this approval is live.
CREATE FUNCTION fedis.quote_context() RETURNS jsonb
LANGUAGE sql IMMUTABLE SET search_path = pg_catalog, pg_temp
RETURN jsonb_build_array('https://www.w3.org/ns/activitystreams',
    '{"gts":"https://gotosocial.org/ns#",
      "QuoteRequest":"https://w3id.org/fep/044f#QuoteRequest",
      "QuoteAuthorization":"https://w3id.org/fep/044f#QuoteAuthorization",
      "quote":{"@id":"https://w3id.org/fep/044f#quote","@type":"@id"},
      "quoteAuthorization":{"@id":"https://w3id.org/fep/044f#quoteAuthorization","@type":"@id"},
      "interactionPolicy":"gts:interactionPolicy","canQuote":"gts:canQuote",
      "automaticApproval":{"@id":"gts:automaticApproval","@type":"@id"},
      "manualApproval":{"@id":"gts:manualApproval","@type":"@id"},
      "interactingObject":{"@id":"gts:interactingObject","@type":"@id"},
      "interactionTarget":{"@id":"gts:interactionTarget","@type":"@id"}}'::jsonb);
CREATE FUNCTION fedis.quote_stamp(proof text, author text, quoting text, quoted text) RETURNS jsonb
LANGUAGE sql IMMUTABLE STRICT SET search_path = pg_catalog, pg_temp
RETURN jsonb_build_object('type','QuoteAuthorization','id',proof,'attributedTo',author,
    'interactingObject',quoting,'interactionTarget',quoted);
REVOKE ALL ON FUNCTION fedis.quote_context(),fedis.quote_stamp(text,text,text,text) FROM PUBLIC;

ALTER TABLE fedis.post_quotes ADD COLUMN request_uri text COLLATE "C" UNIQUE;
CREATE INDEX quote_stamp_lookup ON fedis.post_quotes(authorization_uri) WHERE state='accepted';
CREATE FUNCTION fedis.read_quote_authorization(uri text, signer text) RETURNS text
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT (jsonb_build_object('@context',fedis.quote_context()) ||
        fedis.quote_stamp(uri,i.actor_uri,c.object_uri,p.object_uri))::text
    FROM fedis.post_quotes q JOIN fedis.posts p ON p.id=q.target_id
    JOIN fedis.posts c ON c.id=q.post_id JOIN fedis.account_ids i ON i.id=p.author_id
    JOIN fedis.effective_accounts a ON a.id=c.author_id AND NOT a.suspended
    LEFT JOIN fedis.account_ids r ON r.actor_uri=signer
    WHERE q.state='accepted' AND q.authorization_uri=uri
      AND c.audience IN ('public','unlisted') AND p.audience IN ('public','unlisted')
      AND c.deleted_at IS NULL AND p.deleted_at IS NULL AND fedis.read_note(p.object_uri,signer) IS NOT NULL
      AND NOT EXISTS (SELECT FROM fedis.local_blocks WHERE (blocker,blocked) IN
          ((a.id,p.author_id),(p.author_id,a.id),(a.id,r.id),(r.id,a.id)));
END;
REVOKE ALL ON FUNCTION fedis.read_quote_authorization(text,text) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.read_quote_authorization(text,text) TO fedis_runtime;

-- Store references only. Reconstruct the answer under a live delivery lease.
CREATE TABLE fedis.quote_messages (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind text NOT NULL CHECK (kind IN ('Accept','Reject','Delete')),
    target bigint NOT NULL REFERENCES fedis.posts,
    requester bigint NOT NULL REFERENCES fedis.accounts,
    instrument text NOT NULL,
    request_uri text,
    proof text,
    after_id bigint NOT NULL DEFAULT 0,
    UNIQUE(request_uri,kind)
);
REVOKE ALL ON fedis.quote_messages FROM PUBLIC,fedis_runtime,fedis_operator;
ALTER TABLE fedis.deliveries DROP CONSTRAINT deliveries_check,
    ADD COLUMN quote_message bigint REFERENCES fedis.quote_messages,
    ADD UNIQUE(quote_message,inbox),
    ADD CHECK (num_nonnulls(event,message,reply,retirement,like_message,quote_request,vote,flag,actor_update,quote_message)=1);

CREATE FUNCTION fedis.answer_quote(action text, original bigint, peer bigint, instrument_uri text,
                                   request text, stamp text) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    message_id bigint;
BEGIN
    INSERT INTO fedis.quote_messages(kind,target,requester,instrument,request_uri,proof)
        VALUES(action,original,peer,instrument_uri,request,stamp) ON CONFLICT DO NOTHING
        RETURNING id INTO message_id;
    IF NOT FOUND THEN RETURN; END IF;
    WITH queued AS (
        INSERT INTO fedis.deliveries(quote_message,inbox)
        SELECT message_id,r.inbox FROM fedis.remote_actors r WHERE r.account_id=peer RETURNING id
    )
    INSERT INTO fedis.delivery_recipients SELECT id,peer,true FROM queued;
    IF action='Delete' THEN PERFORM fedis.enqueue('quote_revoke',message_id); END IF;
END
$$;
REVOKE ALL ON FUNCTION fedis.answer_quote(text,bigint,bigint,text,text,text) FROM PUBLIC;

CREATE FUNCTION fedis.quote_decision() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    original fedis.posts;
    commentary fedis.posts;
BEGIN
    SELECT p.* INTO original FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
        WHERE p.id=NEW.target_id AND a.kind='local' AND p.audience IN ('public','unlisted');
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT * INTO commentary FROM fedis.posts WHERE id=NEW.post_id AND audience IN ('public','unlisted');
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF NEW.state='revoked' AND OLD.state='accepted' THEN
        PERFORM fedis.answer_quote('Delete',original.id,commentary.author_id,
            commentary.object_uri,NEW.request_uri,OLD.authorization_uri);
    ELSIF NEW.request_uri IS NOT NULL THEN
        IF NEW.state='pending' THEN
            PERFORM fedis.add_alert(original.author_id,commentary.author_id,'quote',commentary.id,original.id);
        ELSIF NEW.state IN ('accepted','denied') THEN
            PERFORM fedis.answer_quote(CASE WHEN NEW.state='accepted' THEN 'Accept' ELSE 'Reject' END,
                original.id,commentary.author_id,commentary.object_uri,NEW.request_uri,NEW.authorization_uri);
        END IF;
    END IF;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.quote_decision() FROM PUBLIC;
CREATE TRIGGER quote_decision AFTER INSERT OR UPDATE OF state ON fedis.post_quotes
FOR EACH ROW EXECUTE FUNCTION fedis.quote_decision();

-- HTTP admission already charged the envelope and the post. Reuse
-- exactly the same per-content counters for a deferred instrument without
-- charging either request quota again. Keep the helper private.
CREATE FUNCTION fedis.charge_content(actor text, origin_host text, person text,
    mentions integer, content_key bytea) RETURNS integer
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    retry integer;
BEGIN
    IF mentions>0 THEN
        retry := CASE WHEN person IS NULL THEN fedis.charge('origin_mentions',origin_host,512,mentions)
            ELSE fedis.charge('user_mentions',person,128,mentions) END;
        IF retry>0 THEN RETURN retry; END IF;
        retry := fedis.charge('actor_mentions',actor,128,mentions);
        IF retry>0 THEN RETURN retry; END IF;
        -- A single large audience is not repeated outreach.
        retry := fedis.charge('mention_burst',actor,30);
        IF retry>0 THEN RETURN retry; END IF;
    END IF;
    IF content_key IS NOT NULL THEN
        RETURN fedis.charge('duplicate',actor,8,1,content_key);
    END IF;
    RETURN 0;
END
$$;
REVOKE ALL ON FUNCTION fedis.charge_content(text,text,text,integer,bytea) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.admit(bearer bytea, sender text, origin_host text, action text,
    mentions integer, content_key bytea)
RETURNS integer LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    person text;
    actor text;
    retry integer;
    quota integer := CASE action WHEN 'post' THEN 60 WHEN 'follow' THEN 40
        WHEN 'report' THEN 20 WHEN 'inbox' THEN 120 END;
BEGIN
    IF quota IS NULL OR mentions IS NULL OR mentions<0 OR length(content_key)<>32
        OR current_setting('transaction_isolation')<>'read committed' THEN
        RAISE EXCEPTION 'invalid admission';
    END IF;
    IF bearer IS NOT NULL THEN
        SELECT m.user_id::text,i.actor_uri INTO STRICT person,actor FROM fedis.user_tokens t
            JOIN fedis.account_memberships m ON m.id=t.membership_id
            JOIN fedis.account_ids i ON i.id=m.account_id WHERE t.token_digest=bearer;
        retry := fedis.charge('user_'||action,person,quota);
    ELSE
        IF sender IS NULL OR origin_host IS NULL THEN RAISE EXCEPTION 'missing origin'; END IF;
        actor := sender;
        retry := fedis.charge('origin_'||action,origin_host,quota*4);
    END IF;
    IF retry>0 THEN RETURN retry; END IF;
    retry := fedis.charge('actor_'||action,actor,quota);
    IF retry>0 THEN RETURN retry; END IF;
    RETURN fedis.charge_content(actor,origin_host,person,mentions,content_key);
END
$$;

-- Match Attempt::post and explicit_recipients, including Unicode trimming
-- for the fingerprint and the larger of tags, addresses and literal @ signs.
CREATE FUNCTION fedis.admit_instrument(sender text, note jsonb) RETURNS boolean
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    body text := coalesce(note->>'content','');
    trimmed text := btrim(body,U&'\0009\000a\000b\000c\000d \0085\00a0\1680\2000\2001\2002\2003\2004\2005\2006\2007\2008\2009\200a\2028\2029\202f\205f\3000');
    tags jsonb := note->'tag';
    recipients integer;
    mentions integer;
BEGIN
    SELECT count(DISTINCT uri) INTO recipients
    FROM unnest(fedis.addresses(note->'to') || fedis.addresses(note->'cc')) uri
    WHERE uri NOT IN ('https://www.w3.org/ns/activitystreams#Public',sender||'/followers');
    SELECT count(*) INTO mentions FROM jsonb_array_elements(
        CASE WHEN jsonb_typeof(tags)='array' THEN tags ELSE jsonb_build_array(tags) END
    ) tag WHERE tag->>'type'='Mention';
    RETURN fedis.charge_content(sender,fedis.origin_host(sender),NULL,
        greatest(mentions,recipients,length(body)-length(replace(body,'@',''))),
        sha256(convert_to(nullif(trimmed,''),'UTF8')))=0;
END
$$;
REVOKE ALL ON FUNCTION fedis.admit_instrument(text,jsonb) FROM PUBLIC;

-- Require the authenticated requester, local target and exact instrument.
-- A URI-only instrument is read from the requester's origin outside the
-- transaction. Never accept a third party's embedded approval or content.
CREATE FUNCTION fedis.receive_quote(receipt fedis.inbox, doc jsonb, fetched text) RETURNS text
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    origin text := 'https://'||fedis.origin_host(receipt.sender)||'/';
    request text := doc->>'id';
    quoted text := doc->>'object';
    note jsonb := doc->'instrument';
    instrument text := CASE WHEN jsonb_typeof(note)='string' THEN doc->>'instrument' ELSE note->>'id' END;
    original fedis.posts;
    peer bigint;
    policy text;
    item bigint;
    work bigint;
    everyone constant text := 'https://www.w3.org/ns/activitystreams#Public';
BEGIN
    IF (doc->'actor'=to_jsonb(receipt.sender) AND jsonb_typeof(doc->'id')='string'
        AND jsonb_typeof(doc->'object')='string' AND starts_with(request,origin)
        AND starts_with(instrument,origin) AND instrument<>request
        AND octet_length(instrument) BETWEEN 1 AND 2048 AND octet_length(request) BETWEEN 1 AND 2048
        AND (request||instrument) COLLATE "C" !~ '[[:space:][:cntrl:]]') IS NOT TRUE
        OR doc ?| ARRAY['bto','bcc'] THEN RETURN NULL; END IF;
    SELECT i.id INTO peer FROM fedis.account_ids i JOIN fedis.effective_accounts a USING(id)
        WHERE i.actor_uri=receipt.sender AND a.kind='remote' AND NOT a.suspended;
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT p.* INTO original FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
    JOIN fedis.account_ids i ON i.id=a.id CROSS JOIN fedis.instance d
    WHERE p.object_uri=quoted AND p.deleted_at IS NULL AND p.boost_of_id IS NULL
      AND p.audience IN ('public','unlisted') AND a.kind='local' AND NOT a.suspended
      AND split_part(receipt.target,'?',1) IN ('https://'||d.domain||'/inbox',i.actor_uri||'/inbox')
      AND NOT EXISTS (SELECT FROM fedis.local_blocks WHERE (blocker,blocked) IN ((a.id,peer),(peer,a.id)))
      FOR SHARE OF p;
    IF NOT FOUND OR EXISTS (SELECT FROM fedis.incoming_activities WHERE uri=request) THEN RETURN NULL; END IF;
    IF jsonb_typeof(note)='string' THEN
        IF fetched IS NULL THEN RETURN instrument; END IF;
        note := fetched::jsonb;
    END IF;
    IF (note->>'type'='Note' AND note->'id'=to_jsonb(instrument)
        AND note->'attributedTo'=to_jsonb(receipt.sender)
        AND coalesce(note->>'quote',note->>'quoteUri',note->>'_misskey_quote',note->>'quoteUrl')=quoted
        AND everyone=ANY(fedis.addresses(note->'to')||fedis.addresses(note->'cc'))) IS NOT TRUE
        OR note ?| ARRAY['bto','bcc','audience']
        OR EXISTS (SELECT FROM unnest(ARRAY['quote','quoteUri','_misskey_quote','quoteUrl']) k
            WHERE note ? k AND note->k IS DISTINCT FROM to_jsonb(quoted))
        THEN RETURN NULL; END IF;
    IF jsonb_typeof(doc->'instrument')='string' AND NOT fedis.admit_instrument(receipt.sender,note)
        THEN RETURN NULL; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(instrument,47));
    INSERT INTO fedis.incoming_activities VALUES(request,NULL,sha256(convert_to(doc::text,'UTF8')))
        ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT quote_policy INTO policy FROM fedis.quote_policies WHERE post_id=original.id;
    IF policy='nobody' THEN
        PERFORM fedis.answer_quote('Reject',original.id,peer,instrument,request,NULL);
        RETURN NULL;
    END IF;
    SELECT id INTO item FROM fedis.posts WHERE object_uri=instrument AND author_id=peer
        AND boost_of_id IS NULL AND deleted_at IS NULL AND audience IN ('public','unlisted') FOR SHARE;
    IF NOT FOUND THEN
        IF EXISTS (SELECT FROM fedis.posts WHERE object_uri=instrument) THEN RETURN NULL; END IF;
        INSERT INTO fedis.inbox(sender,key_id,target,body)
            SELECT receipt.sender,receipt.key_id,'https://'||domain||'/inbox',
                convert_to(jsonb_build_object('type','Create','actor',receipt.sender,
                    'id',instrument||'#quote-instrument','object',note)::text,'UTF8')
            FROM fedis.instance WHERE singleton RETURNING id INTO STRICT work;
        item := fedis.import_note(work);
        DELETE FROM fedis.inbox WHERE id=work;
        IF item IS NULL THEN RETURN NULL; END IF;
    END IF;
    INSERT INTO fedis.post_quotes(post_id,target_uri,target_id,state,authorization_uri,request_uri)
        VALUES(item,quoted,original.id,CASE WHEN policy='public' THEN 'accepted' ELSE 'pending' END,
            CASE WHEN policy='public' THEN quoted||'/quotes/'||item END,request)
        ON CONFLICT DO NOTHING;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.receive_quote(fedis.inbox,jsonb,text) FROM PUBLIC;

ALTER FUNCTION fedis.inbox_queue(bytea) RENAME TO prior_inbox_queue;
CREATE FUNCTION fedis.inbox_queue(payload bytea) RETURNS text
LANGUAGE plpgsql STRICT SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF convert_from(payload,'UTF8')::jsonb->>'type'='QuoteRequest' THEN RETURN 'incoming_activity'; END IF;
    RETURN fedis.prior_inbox_queue(payload);
EXCEPTION WHEN data_exception THEN RETURN 'inbox';
END
$$;
REVOKE ALL ON FUNCTION fedis.inbox_queue(bytea) FROM PUBLIC;
UPDATE fedis.jobs j SET kind='incoming_activity' FROM fedis.inbox i
WHERE j.kind='inbox' AND i.id=j.work_id AND fedis.inbox_queue(i.body)='incoming_activity';

DO $$
DECLARE
    definition text := pg_get_functiondef('fedis.inbox_step(bigint,bigint,bigint,text)'::regprocedure);
    follow text := 'ELSIF doc->>''type''=''Follow'' THEN';
BEGIN
    IF strpos(definition,follow)=0 THEN RAISE EXCEPTION 'missing inbox dispatcher'; END IF;
    EXECUTE replace(definition,follow,$part$ELSIF doc->>'type'='QuoteRequest' THEN
            uri := fedis.receive_quote(receipt,doc,fetched);
            IF uri IS NOT NULL AND fetched IS NULL AND token<=6 THEN
                RETURN QUERY SELECT 'fetch'::text,uri,NULL::bigint,'https://'||d.domain||'/actor'
                    FROM fedis.instance d;
                RETURN;
            END IF;
        $part$ || follow);
END
$$;

-- Withdraw from the requester and the known copies of both statuses.
-- Keep prior attempts even if a follower left after publication.
CREATE FUNCTION fedis.expand_quote_revoke(job bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='1s' AS $$
DECLARE
    msg fedis.quote_messages;
    originals bigint[];
    issuer bigint;
    page bigint[];
BEGIN
    IF NOT fedis.lock_job(job,token) THEN RAISE insufficient_privilege; END IF;
    SELECT m.* INTO STRICT msg FROM fedis.jobs j JOIN fedis.quote_messages m ON m.id=j.work_id
        WHERE j.id=job AND j.kind='quote_revoke' AND m.kind='Delete' FOR UPDATE OF m;
    SELECT ARRAY[p.id,c.id],p.author_id INTO originals,issuer
        FROM fedis.posts p JOIN fedis.posts c ON c.object_uri=msg.instrument WHERE p.id=msg.target;
    page := ARRAY(
        SELECT r.recipient FROM fedis.post_events e JOIN fedis.deliveries d ON d.event=e.id
        JOIN fedis.delivery_recipients r ON r.delivery=d.id
        WHERE e.post_id=ANY(originals) AND r.recipient>msg.after_id
        UNION
        SELECT account_id FROM fedis.public_contacts
        WHERE post_id=ANY(originals) AND account_id>msg.after_id
        ORDER BY 1 LIMIT 64);
    WITH routes AS MATERIALIZED (
        SELECT r.account_id,coalesce(r.shared_inbox,r.inbox) COLLATE "C" AS inbox,
            r.shared_inbox IS NULL AS personal
        FROM unnest(page) candidate JOIN fedis.remote_actors r ON r.account_id=candidate
        JOIN fedis.effective_accounts a ON a.id=r.account_id AND NOT a.suspended
        WHERE candidate<>msg.requester AND NOT EXISTS (SELECT FROM fedis.local_blocks
            WHERE (blocker,blocked) IN ((issuer,candidate),(candidate,issuer)))
    ), destinations AS (
        INSERT INTO fedis.deliveries(quote_message,inbox)
        SELECT DISTINCT msg.id,inbox FROM routes ORDER BY inbox
        ON CONFLICT(quote_message,inbox) DO SELECT RETURNING id,inbox
    )
    INSERT INTO fedis.delivery_recipients SELECT d.id,r.account_id,r.personal
        FROM routes r JOIN destinations d USING(inbox) ON CONFLICT DO NOTHING;
    IF page[64] IS NULL THEN RETURN false; END IF;
    UPDATE fedis.quote_messages SET after_id=page[64] WHERE id=msg.id;
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION fedis.expand_quote_revoke(bigint,bigint) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.expand_quote_revoke(bigint,bigint) TO fedis_runtime;

ALTER FUNCTION fedis.delivery_target(bigint,bigint,bigint) RENAME TO before_quote_decisions;
REVOKE EXECUTE ON FUNCTION fedis.before_quote_decisions(bigint,bigint,bigint) FROM fedis_runtime;
CREATE FUNCTION fedis.delivery_target(job bigint, token bigint, item bigint)
RETURNS TABLE(author text, actor text, inbox text, activity text, payload text, remaining bigint)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT * FROM fedis.before_quote_decisions(job,token,item)
    UNION ALL
    SELECT sender.actor_uri,recipient.actor_uri,d.inbox,uri,
        (jsonb_build_object('@context',fedis.quote_context(),'type',m.kind,'id',uri,
            'actor',sender.actor_uri,'object',CASE WHEN m.kind='Delete' THEN
                fedis.quote_stamp(m.proof,sender.actor_uri,m.instrument,p.object_uri)
            ELSE jsonb_build_object('type','QuoteRequest','id',m.request_uri,'actor',requester.actor_uri,
                'instrument',m.instrument,'object',p.object_uri) END)
            || CASE WHEN m.kind='Accept' THEN jsonb_build_object('result',m.proof) ELSE '{}'::jsonb END)::text,
        floor(extract(epoch FROM j.lease_until-statement_timestamp())*1000)::bigint
    FROM fedis.jobs j JOIN fedis.delivery_origins o ON o.id=j.work_id
    JOIN fedis.deliveries d ON d.id=o.current_delivery AND d.origin=o.authority
    JOIN fedis.quote_messages m ON m.id=d.quote_message
    JOIN fedis.posts p ON p.id=m.target
    JOIN fedis.accounts a ON a.id=p.author_id AND a.kind='local' AND NOT a.suspended
    JOIN fedis.account_ids sender ON sender.id=a.id
    JOIN fedis.account_ids requester ON requester.id=m.requester
    JOIN fedis.delivery_recipients r ON r.delivery=d.id
    JOIN fedis.effective_accounts b ON b.id=r.recipient AND NOT b.suspended
    JOIN fedis.account_ids recipient ON recipient.id=b.id
    JOIN fedis.remote_actors remote ON remote.account_id=b.id
    CROSS JOIN LATERAL (SELECT sender.actor_uri||'#quote-decisions/'||m.id AS uri) activity_id
    WHERE j.id=job AND j.kind='deliver' AND j.generation=token AND j.lease_until>statement_timestamp()
      AND d.id=item AND d.outcome='pending'
      AND d.inbox=CASE WHEN r.personal THEN remote.inbox ELSE remote.shared_inbox END
      AND NOT EXISTS (SELECT FROM fedis.local_blocks WHERE (blocker,blocked) IN ((a.id,b.id),(b.id,a.id)))
      AND (m.kind='Delete' OR (r.recipient=m.requester AND r.personal AND p.deleted_at IS NULL
          AND p.audience IN ('public','unlisted') AND (m.kind='Reject'
            OR fedis.read_quote_authorization(m.proof,recipient.actor_uri) IS NOT NULL)))
    LIMIT 1
$$;
REVOKE ALL ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) TO fedis_runtime;

-- An approval changes the distributed representation without creating a
-- fictitious text edit or changing the publication's visibility. A separate
-- cursor lets concurrent votes, edits and the original Create finish safely.
ALTER TABLE fedis.outbound_creates ADD COLUMN quote_after bigint,
    ADD COLUMN quote_revision integer NOT NULL DEFAULT 0,
    ADD COLUMN quote_changed timestamptz;
ALTER TABLE fedis.deliveries DROP CONSTRAINT deliveries_event_inbox_tally_key,
    ADD COLUMN quote_revision integer NOT NULL DEFAULT 0,
    ADD UNIQUE(event,inbox,tally,quote_revision);
CREATE FUNCTION fedis.refresh_quote() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    event_id bigint;
BEGIN
    SELECT e.id INTO event_id FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
    JOIN fedis.post_events e ON e.post_id=p.id AND e.version=p.version
    JOIN fedis.posts t ON t.id=NEW.target_id
    WHERE p.id=NEW.post_id AND a.kind='local' AND p.deleted_at IS NULL
      AND p.audience IN ('public','unlisted') AND t.audience IN ('public','unlisted')
      AND t.deleted_at IS NULL FOR SHARE OF p;
    IF NOT FOUND THEN RETURN NULL; END IF;
    INSERT INTO fedis.jobs AS j(kind,work_id) VALUES('expand',event_id)
        ON CONFLICT(kind,work_id) DO UPDATE SET run_at=j.run_at;
    UPDATE fedis.outbound_creates SET quote_after=0,quote_revision=quote_revision+1,
        quote_changed=clock_timestamp() WHERE event=event_id;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.refresh_quote() FROM PUBLIC;
CREATE TRIGGER refresh_quote AFTER UPDATE OF state ON fedis.post_quotes
FOR EACH ROW WHEN (OLD.state IS DISTINCT FROM NEW.state) EXECUTE FUNCTION fedis.refresh_quote();

-- Only non-restricted local publications and targets can advertise a
-- relationship. Proofs and policy must not carry the target's text.
CREATE FUNCTION fedis.quote_fields(item bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp SET timezone='UTC'
BEGIN ATOMIC
    SELECT coalesce((
        SELECT jsonb_build_object('@context',fedis.quote_context(),
            'interactionPolicy',jsonb_build_object('canQuote',jsonb_build_object(
                'automaticApproval',CASE WHEN policy.quote_policy='public' THEN jsonb_build_array(public_uri)
                    ELSE jsonb_build_array(i.actor_uri) END,
                'manualApproval',CASE WHEN policy.quote_policy IS NULL THEN jsonb_build_array(public_uri)
                    ELSE '[]'::jsonb END))) ||
            CASE WHEN q.state='accepted' AND target.audience IN ('public','unlisted')
                    AND target.deleted_at IS NULL AND NOT owner.suspended
                    AND NOT EXISTS (SELECT FROM fedis.local_blocks
                        WHERE (blocker,blocked) IN ((p.author_id,owner.id),(owner.id,p.author_id)))
                THEN jsonb_build_object('quote',q.target_uri,'quoteAuthorization',q.authorization_uri)
                WHEN q.state IN ('denied','revoked') THEN
                    jsonb_build_object('quote',jsonb_build_object('type','Tombstone'))
                ELSE '{}'::jsonb END ||
            CASE WHEN c.quote_changed IS NOT NULL THEN jsonb_build_object('updated',c.quote_changed)
                ELSE '{}'::jsonb END
        FROM fedis.posts p JOIN fedis.account_ids i ON i.id=p.author_id
        LEFT JOIN fedis.quote_policies policy ON policy.post_id=p.id
        LEFT JOIN fedis.post_quotes q ON q.post_id=p.id
        LEFT JOIN fedis.posts target ON target.id=q.target_id
        LEFT JOIN fedis.effective_accounts owner ON owner.id=target.author_id
        LEFT JOIN fedis.post_events e ON e.post_id=p.id AND e.version=p.version
        LEFT JOIN fedis.outbound_creates c ON c.event=e.id
        CROSS JOIN LATERAL (SELECT 'https://www.w3.org/ns/activitystreams#Public'::text AS public_uri) ids
        WHERE p.id=item AND p.audience IN ('public','unlisted') AND p.boost_of_id IS NULL
    ),'{}'::jsonb);
END;
REVOKE ALL ON FUNCTION fedis.quote_fields(bigint) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.local_note(p fedis.posts, actor text) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp SET timezone = 'UTC'
BEGIN ATOMIC
    SELECT jsonb_strip_nulls(jsonb_build_object(
        '@context','https://www.w3.org/ns/activitystreams',
        'type','Note','id',p.object_uri,'url',p.url,'attributedTo',actor,
        -- Never send a protected parent's identifier to a wider audience.
        'inReplyTo',parent.object_uri,
        'attachment',fedis.local_documents(p),
        'published',p.published_at,'updated',p.edited_at,'content',p.content_html,
        'summary',p.spoiler_text,'sensitive',p.sensitive OR fedis.media_sensitive(p.author_id,p.id,p.version),
        'contentMap',CASE WHEN p.language IS NOT NULL THEN jsonb_build_object(p.language,p.content_html) END,
        'to',CASE p.audience
            WHEN 'public' THEN ARRAY['https://www.w3.org/ns/activitystreams#Public']
            WHEN 'unlisted' THEN ARRAY[actor || '/followers']
            WHEN 'followers' THEN ARRAY[actor || '/followers']
            ELSE ARRAY[]::text[] END,
        'tag',m.tags,
        'cc',CASE p.audience
            WHEN 'public' THEN ARRAY[actor || '/followers']
            WHEN 'unlisted' THEN ARRAY['https://www.w3.org/ns/activitystreams#Public']
            ELSE ARRAY[]::text[] END || coalesce(m.uris,'{}')))
        || coalesce(fedis.question(p.id),'{}'::jsonb) || fedis.quote_fields(p.id)
    FROM (SELECT p.reply_to_uri AS uri) link
    LEFT JOIN fedis.posts parent ON parent.object_uri=link.uri AND parent.deleted_at IS NULL
        AND parent.audience IN ('public','unlisted')
    CROSS JOIN LATERAL (
        SELECT array_agg(actor_uri ORDER BY account_id) AS uris,
            jsonb_agg(jsonb_build_object('type','Mention','href',actor_uri,'name','@'||handle)
                ORDER BY account_id) AS tags
        FROM fedis.remote_mentions(p.id,NULL)
    ) m;
END;

-- Expand the original activity before pending quote revisions and tallies.
CREATE OR REPLACE FUNCTION fedis.expand_content(job_id bigint, token bigint)
 RETURNS boolean
 LANGUAGE plpgsql
 STRICT SECURITY DEFINER
 SET search_path TO 'pg_catalog', 'pg_temp'
 SET lock_timeout TO '1s'
AS $$
DECLARE
    activity fedis.outbound_creates%ROWTYPE;
    author bigint;
    target bigint;
    page bigint[];
    poll bigint;
    total bigint := 0;
    cursor_id bigint;
    revision integer := 0;
    distribute boolean;
BEGIN
    IF NOT fedis.lock_job(job_id,token) THEN RAISE insufficient_privilege; END IF;
    SELECT c.* INTO STRICT activity FROM fedis.jobs j
    JOIN fedis.outbound_creates c ON c.event=j.work_id
    WHERE j.id=job_id AND j.kind='expand' FOR UPDATE OF c;
    IF activity.complete AND activity.tally_after IS NULL AND activity.quote_after IS NULL
        THEN RETURN false; END IF;
    cursor_id := CASE WHEN NOT activity.complete THEN activity.after_id
                      ELSE coalesce(activity.quote_after,activity.tally_after) END;
    IF activity.complete AND activity.quote_after IS NOT NULL THEN revision := activity.quote_revision; END IF;
    distribute := revision>0 OR (NOT activity.complete AND activity.payload->>'type'='Update');
    SELECT p.author_id,p.id INTO author,target FROM fedis.post_events e
    JOIN fedis.posts p ON p.id=e.post_id AND p.version=e.version
    JOIN fedis.effective_accounts a ON a.id=p.author_id
    WHERE e.id=activity.event AND p.deleted_at IS NULL AND NOT a.suspended
      AND p.audience=activity.audience;
    IF FOUND THEN
        IF activity.complete AND revision=0 THEN
            SELECT id,coalesce(-activity.final_poll,votes) INTO STRICT poll,total FROM fedis.polls WHERE post_id=target;
        END IF;
        page := ARRAY(
            (SELECT follower FROM fedis.local_follows
             WHERE follower<=activity.last_follower
               AND followed=author AND active AND follower>cursor_id
             ORDER BY follower LIMIT 64)
            UNION
            SELECT id FROM unnest(activity.explicit_ids) id WHERE id>cursor_id
            UNION
            (SELECT DISTINCT account_id FROM fedis.public_contacts
             WHERE post_id=target AND account_id>cursor_id AND distribute AND activity.audience IN ('public','unlisted')
             ORDER BY account_id LIMIT 64)
            UNION
            (SELECT voter FROM fedis.ballots WHERE poll_id=poll AND voter>cursor_id
               AND activity.audience IN ('public','unlisted') ORDER BY voter LIMIT 64)
            ORDER BY 1 LIMIT 64
        );
        WITH routes AS MATERIALIZED (
            SELECT r.account_id,
                CASE WHEN r.account_id=ANY(activity.explicit_ids) THEN r.inbox
                     ELSE coalesce(r.shared_inbox,r.inbox) END COLLATE "C" AS inbox,
                r.account_id=ANY(activity.explicit_ids) OR r.shared_inbox IS NULL AS personal
            FROM unnest(page) candidate
            JOIN fedis.remote_actors r ON r.account_id=candidate
            JOIN fedis.effective_accounts a ON a.id=candidate
            WHERE NOT a.suspended AND NOT EXISTS (
                SELECT FROM fedis.local_blocks
                WHERE (blocker,blocked) IN ((author,candidate),(candidate,author)))
              AND CASE WHEN candidate=ANY(activity.explicit_ids) THEN EXISTS (
                  SELECT FROM fedis.post_recipients WHERE post_id=target AND account_id=candidate)
              WHEN distribute
                   AND activity.audience IN ('public','unlisted') AND EXISTS (
                  SELECT FROM fedis.public_contacts WHERE post_id=target AND account_id=candidate) THEN true
              WHEN activity.audience IN ('public','unlisted') AND EXISTS (
                  SELECT FROM fedis.ballots WHERE poll_id=poll AND voter=candidate) THEN true
              ELSE EXISTS (
                  SELECT FROM fedis.local_follows WHERE followed=author AND follower=candidate
                    AND active AND pg_visible_in_snapshot(activation,activity.publication))
              END
        ), destinations AS (
            INSERT INTO fedis.deliveries(event,inbox,tally,quote_revision)
            SELECT DISTINCT activity.event,inbox,total,revision FROM routes ORDER BY inbox
            ON CONFLICT (event,inbox,tally,quote_revision) DO SELECT RETURNING id,inbox
        )
        INSERT INTO fedis.delivery_recipients
            SELECT d.id,r.account_id,r.personal FROM routes r JOIN destinations d USING(inbox)
            ON CONFLICT DO NOTHING;
    END IF;
    IF revision>0 THEN
        UPDATE fedis.outbound_creates SET quote_after=page[64] WHERE event=activity.event;
        RETURN page[64] IS NOT NULL OR activity.tally_after IS NOT NULL;
    END IF;
    IF activity.complete THEN
        UPDATE fedis.outbound_creates SET tally_after=page[64] WHERE event=activity.event;
        RETURN page[64] IS NOT NULL;
    END IF;
    UPDATE fedis.outbound_creates SET after_id=coalesce(page[cardinality(page)],after_id),
        complete=page[64] IS NULL WHERE event=activity.event;
    RETURN page[64] IS NOT NULL OR activity.tally_after IS NOT NULL OR activity.quote_after IS NOT NULL;
END
$$;
CREATE OR REPLACE FUNCTION fedis.create_target(job bigint, token bigint, item bigint)
 RETURNS TABLE(author text, actor text, inbox text, activity text, payload text, remaining bigint)
 LANGUAGE sql
 STABLE STRICT SECURITY DEFINER
 SET search_path TO 'pg_catalog', 'pg_temp'
AS $$
    SELECT sender.actor_uri, recipient.actor_uri, d.inbox,
           outgoing.uri,
           CASE WHEN p.boost_of_id IS NOT NULL THEN c.payload
           -- A delayed Create or ordinary edit keeps its original snapshot.
           -- Strip a withdrawn proof even when retrying that frozen activity.
           WHEN d.quote_revision=0 AND d.tally=0 THEN
               (CASE WHEN c.payload#>'{object,quoteAuthorization}' IS DISTINCT FROM fields->'quoteAuthorization'
                    THEN c.payload #- '{object,quote}' #- '{object,quoteAuthorization}'
                    ELSE c.payload END) || jsonb_build_object('@context',
                        coalesce(c.payload#>'{object,@context}',c.payload->'@context'))
           ELSE c.payload || jsonb_build_object(
               'type',CASE WHEN d.quote_revision>0 OR d.tally<>0 THEN 'Update' ELSE c.payload->>'type' END,
               'id',outgoing.uri,'@context',coalesce(fields->'@context',c.payload->'@context'),
               'object',((c.payload->'object') - 'quote' - 'quoteAuthorization') || fields ||
                   CASE WHEN d.tally<0 THEN fedis.question(p.id)
                        WHEN d.tally>0 THEN fedis.question(p.id) - 'closed'
                        WHEN d.quote_revision>0 THEN coalesce(fedis.question(p.id),'{}'::jsonb)
                        ELSE '{}'::jsonb END)
           END::text,
           floor(extract(epoch FROM j.lease_until-statement_timestamp())*1000)::bigint
    FROM fedis.jobs j
    JOIN fedis.delivery_origins o ON o.id=j.work_id
    JOIN fedis.deliveries d ON d.id=o.current_delivery AND d.origin=o.authority
    JOIN fedis.outbound_creates c ON c.event=d.event
    JOIN fedis.post_events e ON e.id=c.event
    JOIN fedis.posts p ON p.id=e.post_id AND p.version=e.version AND p.audience=c.audience
    JOIN fedis.effective_accounts a ON a.id=p.author_id AND a.kind='local' AND NOT a.suspended
    JOIN fedis.account_ids sender ON sender.id=a.id
    JOIN fedis.delivery_recipients r ON r.delivery=d.id
    JOIN fedis.remote_actors remote ON remote.account_id=r.recipient
    JOIN fedis.effective_accounts b ON b.id=r.recipient AND NOT b.suspended
    JOIN fedis.account_ids recipient ON recipient.id=b.id
    LEFT JOIN fedis.polls q ON q.post_id=p.id AND d.tally<>0
    CROSS JOIN LATERAL (SELECT c.uri || CASE
        WHEN d.quote_revision>0 THEN '/quotes/' || d.quote_revision
        WHEN d.tally<0 THEN '/closed/' || q.id
        WHEN d.tally>0 THEN '/tallies/' || d.tally ELSE '' END AS uri) outgoing
    CROSS JOIN LATERAL fedis.quote_fields(p.id) fields
    WHERE (d.tally=0 OR ((q.votes=d.tally AND NOT q.hidden AND q.expires_at>statement_timestamp())
          OR (d.tally=-q.id AND c.final_poll=q.id AND q.expires_at<=statement_timestamp())))
      AND (d.quote_revision=0 OR d.quote_revision=c.quote_revision)
      AND j.id=job AND j.kind='deliver' AND j.generation=token AND j.lease_until>statement_timestamp()
      AND d.id=item AND d.outcome='pending' AND p.deleted_at IS NULL
      AND (p.boost_of_id IS NULL OR EXISTS (
          SELECT FROM fedis.posts original JOIN fedis.effective_accounts owner ON owner.id=original.author_id
          WHERE original.id=p.boost_of_id AND original.deleted_at IS NULL
            AND original.audience IN ('public','unlisted') AND NOT owner.suspended
            AND NOT EXISTS (SELECT FROM fedis.local_blocks
                WHERE (blocker,blocked) IN ((a.id,owner.id),(owner.id,a.id),
                                            (b.id,owner.id),(owner.id,b.id)))))
      AND d.inbox=CASE WHEN r.personal THEN remote.inbox ELSE remote.shared_inbox END
      AND NOT EXISTS (SELECT FROM fedis.local_blocks
                      WHERE (blocker,blocked) IN ((a.id,b.id),(b.id,a.id)))
      AND CASE WHEN b.id=ANY(c.explicit_ids) THEN r.personal AND EXISTS (
          SELECT FROM fedis.post_recipients WHERE post_id=p.id AND account_id=b.id)
      WHEN d.tally=0 AND (d.quote_revision>0 OR c.payload->>'type'='Update')
           AND p.audience IN ('public','unlisted') AND EXISTS (
          SELECT FROM fedis.public_contacts WHERE post_id=p.id AND account_id=b.id) THEN true
      WHEN p.audience IN ('public','unlisted') AND EXISTS (
          SELECT FROM fedis.ballots WHERE poll_id=q.id AND voter=b.id) THEN true
      ELSE b.id<=c.last_follower AND EXISTS (
          SELECT FROM fedis.local_follows WHERE follower=b.id AND followed=a.id AND active
            AND pg_visible_in_snapshot(activation,c.publication))
      END
    ORDER BY r.recipient LIMIT 1
$$;
