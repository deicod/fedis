-- Only public commentary on a public remote Note can leave as a request.
CREATE OR REPLACE FUNCTION fedis.publish(digest bytea, retry text, source text, warning text,
    sensitive_flag boolean, lang text, visibility text, recipients bigint[], parent bigint DEFAULT NULL,
    quoted bigint DEFAULT NULL, policy text DEFAULT 'manual')
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    person bigint;
    member bigint;
    member_role text;
    target bigint;
    audience_name text;
    html text;
    event_id bigint;
    peer bigint;
BEGIN
    SELECT m.account_id, m.user_id, m.id, m.role INTO actor, person, member, member_role
    FROM fedis.user_tokens t
    JOIN fedis.oauth_applications a ON a.id = t.application_id
    JOIN fedis.account_memberships m ON m.id = t.membership_id
    JOIN fedis.users u ON u.id = m.user_id
    JOIN fedis.accounts p ON p.id = m.account_id
    WHERE t.token_digest = digest AND t.grant_generation = a.grant_generation
      AND u.state = 'active' AND NOT p.suspended AND t.scopes <@ a.scopes
      AND t.scopes && ARRAY['write','write:statuses']
    FOR SHARE;
    IF NOT FOUND THEN RAISE insufficient_privilege; END IF;

    -- Serialize only matching retries. Read committed refreshes the snapshot
    -- after waiting for the first publisher to commit.
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'publication requires read committed';
    END IF;
    IF retry IS NOT NULL THEN
        PERFORM pg_advisory_xact_lock(hashtextextended(actor::text || ':' || retry, 1));
        SELECT p.id, p.audience INTO target, audience_name
        FROM fedis.publish_keys k JOIN fedis.posts p ON p.id=k.post_id
        WHERE k.author=actor AND k.retry_key=retry AND k.expires_at > clock_timestamp()
        FOR SHARE OF p;
        IF FOUND AND NOT EXISTS (SELECT FROM fedis.posts WHERE id=target AND deleted_at IS NULL)
        THEN RAISE insufficient_privilege; END IF;
    END IF;

    -- Check the stored audience on retries, even when the new payload differs.
    audience_name := coalesce(audience_name, visibility);
    IF NOT (CASE audience_name
        WHEN 'public' THEN EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'publish_public')
                                   WHERE coalesce(allowed,true))
        WHEN 'unlisted' THEN EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'publish_unlisted')
                                     WHERE coalesce(allowed,true))
        WHEN 'followers' THEN member_role IN ('manager','owner') AND EXISTS (
            SELECT FROM fedis.permission_inputs(person,member,actor,'read_followers_only')
            WHERE coalesce(allowed,true))
        WHEN 'direct' THEN EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'send_direct')
                                  WHERE coalesce(allowed,role IN ('manager','owner')))
            AND EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'read_direct')
                        WHERE coalesce(allowed,role IN ('manager','owner')))
        ELSE false END) THEN
        RAISE insufficient_privilege;
    END IF;
    IF target IS NOT NULL THEN RETURN target; END IF;

    IF cardinality(recipients)>64 OR (visibility='direct' AND cardinality(recipients)=0)
       OR (visibility IN ('public','unlisted') AND cardinality(recipients)>0) THEN
        RAISE invalid_parameter_value;
    END IF;
    FOR peer IN SELECT unnest(recipients) ORDER BY 1 LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended(
            least(actor,peer)::text || ':' || greatest(actor,peer)::text, 0));
        IF peer = actor OR NOT EXISTS (
            SELECT FROM fedis.accounts WHERE id=peer AND kind='local' AND NOT suspended FOR SHARE
        ) OR EXISTS (SELECT FROM fedis.local_blocks
                     WHERE (blocker,blocked) IN ((actor,peer),(peer,actor))) THEN
            RAISE invalid_parameter_value;
        END IF;
    END LOOP;

    -- Never accept caller-rendered HTML through the runtime grant.
    html := replace(replace(replace(replace(replace(source,
        '&','&amp;'),'<','&lt;'),'>','&gt;'),'"','&quot;'),'''','&#39;');
    html := '<p>' || regexp_replace(html, E'\\r\\n?|\\n', '<br>', 'g') || '</p>';
    target := fedis.insert_text_post(actor, floor(extract(epoch FROM clock_timestamp())*1000)::bigint,
        source,html,warning,sensitive_flag,lang,visibility,recipients,
        array_fill(false, ARRAY[cardinality(recipients)]));
    IF target IS NULL THEN RAISE EXCEPTION 'status IDs exhausted'; END IF;
    IF parent IS NOT NULL THEN
        UPDATE fedis.posts SET reply_to_uri=(
            SELECT p.object_uri FROM fedis.posts p JOIN fedis.visible_posts(ARRAY[parent],digest) v
            ON v.post_id=p.id WHERE p.id=parent FOR SHARE OF p
        ) WHERE id=target;
        IF NOT EXISTS (SELECT FROM fedis.posts WHERE id=target AND reply_to_uri IS NOT NULL)
        THEN RAISE invalid_parameter_value; END IF;
    END IF;
    IF policy IS NULL OR policy NOT IN ('manual','public','nobody') THEN
        RAISE invalid_parameter_value;
    END IF;
    IF policy <> 'manual' THEN INSERT INTO fedis.quote_policies VALUES(target,policy); END IF;
    IF quoted IS NOT NULL THEN
        INSERT INTO fedis.post_quotes(post_id,target_uri,target_id,authorization_uri,state)
        SELECT target,p.object_uri,p.id,
            CASE WHEN q.quote_policy='public' THEN p.object_uri || '/quotes/' || target END,
            CASE WHEN q.quote_policy='public' THEN 'accepted' ELSE 'pending' END
        FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
        JOIN fedis.visible_posts(ARRAY[quoted],digest) v ON v.post_id=p.id
        LEFT JOIN fedis.quote_policies q ON q.post_id=p.id
        WHERE p.id=quoted AND (a.kind='local' OR
            (a.kind='remote' AND visibility='public' AND p.audience='public'
             AND q.quote_policy IS NULL AND EXISTS (
                 SELECT FROM fedis.remote_actors WHERE account_id=a.id)))
          AND p.boost_of_id IS NULL AND q.quote_policy IS DISTINCT FROM 'nobody'
          AND p.deleted_at IS NULL FOR SHARE OF p,a;
        IF NOT FOUND THEN RAISE invalid_parameter_value; END IF;
    END IF;
    event_id := fedis.record_post_event(target);
    PERFORM fedis.enqueue('home',event_id);
    PERFORM fedis.enqueue('notifications',event_id);
    IF retry IS NOT NULL THEN
        DELETE FROM fedis.publish_keys WHERE (author,retry_key) IN (
            SELECT author,retry_key FROM fedis.publish_keys WHERE expires_at <= statement_timestamp()
            ORDER BY expires_at LIMIT 16 FOR UPDATE SKIP LOCKED
        );
        INSERT INTO fedis.publish_keys VALUES (actor,retry,target,clock_timestamp()+interval '1 hour')
        ON CONFLICT (author,retry_key) DO UPDATE SET post_id=excluded.post_id,expires_at=excluded.expires_at;
    END IF;
    RETURN target;
END
$$;
ALTER TABLE fedis.deliveries
    DROP CONSTRAINT deliveries_check,
    ADD COLUMN quote_request bigint UNIQUE REFERENCES fedis.post_quotes,
    ADD CHECK (num_nonnulls(event,message,reply,retirement,like_message,quote_request)=1);

CREATE FUNCTION fedis.request_quote() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    WITH queued AS (
        INSERT INTO fedis.deliveries(quote_request,inbox)
        SELECT NEW.post_id,r.inbox FROM fedis.posts p
        JOIN fedis.remote_actors r ON r.account_id=p.author_id WHERE p.id=NEW.target_id
        RETURNING id
    )
    INSERT INTO fedis.delivery_recipients(delivery,recipient,personal)
    SELECT queued.id,p.author_id,true FROM queued CROSS JOIN fedis.posts p WHERE p.id=NEW.target_id;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.request_quote() FROM PUBLIC;
CREATE TRIGGER request_quote AFTER INSERT ON fedis.post_quotes
FOR EACH ROW WHEN (NEW.state='pending') EXECUTE FUNCTION fedis.request_quote();

-- The inline instrument is a copy even when the recipient never followed
-- its author. Remember that route for the ordinary Tombstone delivery.
CREATE FUNCTION fedis.retire_instrument() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    INSERT INTO fedis.deliveries(retirement,inbox,previous)
    SELECT NEW.event,d.inbox,d.id FROM fedis.post_events e
    JOIN fedis.deliveries d ON d.quote_request=e.post_id
    WHERE e.id=NEW.event;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.retire_instrument() FROM PUBLIC;
CREATE TRIGGER retire_instrument AFTER INSERT ON fedis.outbound_deletes
FOR EACH ROW EXECUTE FUNCTION fedis.retire_instrument();

ALTER FUNCTION fedis.delivery_target(bigint,bigint,bigint) RENAME TO reaction_target;
REVOKE EXECUTE ON FUNCTION fedis.reaction_target(bigint,bigint,bigint) FROM fedis_runtime;
CREATE FUNCTION fedis.delivery_target(job bigint, token bigint, item bigint)
RETURNS TABLE(author text, actor text, inbox text, activity text, payload text, remaining bigint)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT * FROM fedis.reaction_target(job,token,item)
    UNION ALL
    SELECT sender.actor_uri,recipient.actor_uri,d.inbox,c.object_uri || '/quote-request',
        jsonb_build_object('@context',jsonb_build_array('https://www.w3.org/ns/activitystreams',
            '{"QuoteRequest":"https://w3id.org/fep/044f#QuoteRequest",
              "quote":{"@id":"https://w3id.org/fep/044f#quote","@type":"@id"}}'::jsonb),
            'type','QuoteRequest','id',c.object_uri || '/quote-request',
            'actor',sender.actor_uri,'object',q.target_uri,
            'instrument',(fedis.local_note(c,sender.actor_uri) - '@context')
                || jsonb_build_object('quote',q.target_uri))::text,
        floor(extract(epoch FROM j.lease_until-statement_timestamp())*1000)::bigint
    FROM fedis.jobs j
    JOIN fedis.delivery_origins o ON o.id=j.work_id
    JOIN fedis.deliveries d ON d.id=o.current_delivery AND d.origin=o.authority
    JOIN fedis.post_quotes q ON q.post_id=d.quote_request AND q.state='pending'
    JOIN fedis.posts c ON c.id=q.post_id AND c.deleted_at IS NULL AND c.audience='public'
    JOIN fedis.posts p ON p.id=q.target_id AND p.deleted_at IS NULL AND p.audience='public'
    JOIN fedis.remote_actors remote ON remote.account_id=p.author_id AND remote.inbox=d.inbox
    JOIN fedis.account_ids recipient ON recipient.id=p.author_id
    JOIN fedis.account_ids sender ON sender.id=c.author_id
    JOIN fedis.accounts a ON a.id=c.author_id AND a.kind='local' AND NOT a.suspended
    JOIN fedis.accounts b ON b.id=p.author_id AND NOT b.suspended
    WHERE j.id=job AND j.kind='deliver' AND j.generation=token AND j.lease_until>statement_timestamp()
      AND d.id=item AND d.outcome='pending'
      AND NOT EXISTS (SELECT FROM fedis.local_blocks
                      WHERE (blocker,blocked) IN ((a.id,b.id),(b.id,a.id)))
$$;
REVOKE ALL ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) FROM PUBLIC, fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) TO fedis_runtime;

-- A signed withdrawal may overtake acceptance. Remember it only for its
-- specific pending pair, never for another request on the same target.
CREATE TABLE fedis.withdrawn_proofs (
    post_id bigint REFERENCES fedis.post_quotes,
    uri text COLLATE "C",
    PRIMARY KEY (post_id,uri)
);
REVOKE ALL ON fedis.withdrawn_proofs FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.record_quote_response(work bigint) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    receipt fedis.inbox;
    doc jsonb;
    ref jsonb;
    origin text;
    base text;
    action text;
    proof text;
    quoting text;
    quoted text;
    item bigint;
BEGIN
    SELECT * INTO STRICT receipt FROM fedis.inbox WHERE id=work FOR SHARE;
    BEGIN
        doc := convert_from(receipt.body,'UTF8')::jsonb;
    EXCEPTION WHEN data_exception THEN RETURN false;
    END;
    SELECT 'https://' || domain INTO STRICT base FROM fedis.instance WHERE singleton;
    origin := substring(receipt.sender COLLATE "C" FROM '^(https://[a-z0-9.-]+/)');
    action := doc->>'type';
    ref := doc->'object';
    IF origin IS NULL OR origin=base || '/' OR doc->'actor' IS DISTINCT FROM to_jsonb(receipt.sender)
       OR jsonb_typeof(doc->'id') IS DISTINCT FROM 'string'
       OR NOT starts_with(doc->>'id',origin) OR octet_length(doc->>'id')>2048
       OR (doc->>'id') COLLATE "C" ~ '[[:space:][:cntrl:]]'
    THEN RETURN false; END IF;
    IF action='Delete' AND ref->>'type'='QuoteAuthorization'
       AND ref->'attributedTo'=doc->'actor' AND jsonb_typeof(ref->'id')='string' THEN
        proof := ref->>'id';
        quoting := ref->>'interactingObject';
        quoted := ref->>'interactionTarget';
    ELSIF action IN ('Accept','Reject') AND ref->>'type'='QuoteRequest'
          AND (action='Reject' OR jsonb_typeof(doc->'result')='string') THEN
        IF action='Accept' THEN proof := doc->>'result'; END IF;
        quoting := ref->>'instrument';
        quoted := ref->>'object';
        IF ref->'id' IS DISTINCT FROM to_jsonb(quoting || '/quote-request') THEN RETURN false; END IF;
    ELSE RETURN false;
    END IF;
    IF proof IS NOT NULL AND (NOT starts_with(proof,origin) OR octet_length(proof)>2048
        OR proof IN (quoted,doc->>'id') OR proof COLLATE "C" ~ '[[:space:][:cntrl:]]')
    THEN RETURN false; END IF;

    SELECT q.post_id INTO item FROM fedis.posts c
    JOIN fedis.account_ids sender ON sender.id=c.author_id
    JOIN fedis.accounts a ON a.id=c.author_id AND a.kind='local'
    JOIN fedis.post_quotes q ON q.post_id=c.id AND q.target_uri=quoted
    JOIN fedis.posts p ON p.id=q.target_id AND p.object_uri=quoted
    JOIN fedis.account_ids owner_id ON owner_id.id=p.author_id AND owner_id.actor_uri=receipt.sender
    JOIN fedis.accounts b ON b.id=p.author_id AND b.kind='remote'
    WHERE c.object_uri=quoting AND split_part(receipt.target,'?',1)
        IN (base || '/inbox',sender.actor_uri || '/inbox')
      AND CASE WHEN action='Delete' THEN q.state='pending' OR q.authorization_uri=proof
          ELSE q.state='pending' AND ref->'actor'=to_jsonb(sender.actor_uri)
            AND c.deleted_at IS NULL AND p.deleted_at IS NULL
            AND c.audience='public' AND p.audience='public' AND NOT a.suspended AND NOT b.suspended
            AND NOT EXISTS (SELECT FROM fedis.local_blocks
                            WHERE (blocker,blocked) IN ((a.id,b.id),(b.id,a.id))) END
    FOR UPDATE OF q FOR SHARE OF c,p,a,b;
    IF NOT FOUND THEN RETURN false; END IF;
    INSERT INTO fedis.incoming_activities VALUES(doc->>'id',NULL,sha256(convert_to(doc::text,'UTF8')))
    ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN false; END IF;

    IF action='Delete' THEN
        UPDATE fedis.post_quotes SET state='revoked',authorization_uri=NULL WHERE post_id=item
            AND authorization_uri=proof;
        IF NOT FOUND THEN
            INSERT INTO fedis.withdrawn_proofs VALUES(item,proof) ON CONFLICT DO NOTHING;
        END IF;
    ELSIF action='Reject' THEN
        UPDATE fedis.post_quotes SET state='denied' WHERE post_id=item;
    ELSIF EXISTS (SELECT FROM fedis.withdrawn_proofs WHERE post_id=item AND uri=proof) THEN
        UPDATE fedis.post_quotes SET state='revoked' WHERE post_id=item;
    ELSE
        UPDATE fedis.post_quotes SET state='accepted',authorization_uri=proof WHERE post_id=item;
    END IF;
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION fedis.record_quote_response(bigint) FROM PUBLIC, fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.record_quote_response(bigint) TO fedis_runtime;
