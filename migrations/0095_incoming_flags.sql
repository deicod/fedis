-- A first-contact HTTP signer need not have a cached profile or membership.
ALTER TABLE fedis.reports
    ALTER COLUMN membership_id DROP NOT NULL,
    ALTER COLUMN reporter DROP NOT NULL,
    ADD flag_uri text COLLATE "C",
    ADD flag_sender text COLLATE "C",
    ADD CHECK ((flag_uri IS NULL AND flag_sender IS NULL AND reporter IS NOT NULL AND membership_id IS NOT NULL)
        OR (flag_uri IS NOT NULL AND flag_sender IS NOT NULL AND reporter IS NULL AND membership_id IS NULL)),
    ADD UNIQUE (flag_uri,target);

-- Reuse destination validation, body capacity and durable enqueue. Only
-- promote this transaction's new envelope to the specialized queue.
CREATE FUNCTION fedis.accept_flag(sender_uri text, kid text, destination text, payload bytea)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF NOT fedis.accept_inbox(sender_uri,kid,destination,payload) THEN RETURN false; END IF;
    UPDATE fedis.jobs SET kind='incoming_flag'
        WHERE kind='inbox' AND work_id=currval('fedis.inbox_id_seq');
    IF NOT FOUND THEN RAISE EXCEPTION 'missing inbox job'; END IF;
    RETURN true;
END
$$;

CREATE FUNCTION fedis.flag_sender(job bigint, token bigint) RETURNS text
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT i.sender FROM fedis.jobs j JOIN fedis.inbox i ON i.id=j.work_id
    WHERE j.id=job AND j.generation=token AND j.kind='incoming_flag'
        AND j.lease_until>statement_timestamp()
$$;

-- Run inside Lease::finish. Even an ignored report consumes the envelope.
CREATE FUNCTION fedis.apply_flag(job bigint, token bigint, permitted boolean) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout='1s' AS $$
DECLARE
    receipt fedis.inbox;
    doc jsonb;
    objects jsonb;
    refs text[];
    subject record;
    evidence_ids bigint[];
    saved bigint;
BEGIN
    DELETE FROM fedis.inbox i USING fedis.jobs j
    WHERE j.id=job AND j.generation=token AND j.kind='incoming_flag'
        AND j.lease_until>statement_timestamp() AND i.id=j.work_id RETURNING i.* INTO STRICT receipt;
    IF permitted IS NOT TRUE THEN RETURN; END IF;
    BEGIN
        doc := convert_from(receipt.body,'UTF8')::jsonb;
    EXCEPTION WHEN data_exception THEN RETURN;
    END;
    IF doc->'type' IS DISTINCT FROM '"Flag"'::jsonb
       OR doc->'actor' IS DISTINCT FROM to_jsonb(receipt.sender)
       OR jsonb_typeof(doc->'id') IS DISTINCT FROM 'string'
       OR octet_length(doc->>'id') > 2048
       OR NOT starts_with(doc->>'id','https://'||split_part(receipt.sender,'/',3)||'/')
       OR EXISTS (SELECT FROM fedis.sender_key(receipt.sender) WHERE kid IS NULL)
    THEN RETURN; END IF;

    objects := doc->'object';
    IF jsonb_typeof(objects)<>'array' THEN objects := jsonb_build_array(objects); END IF;
    IF jsonb_array_length(objects)>21 THEN RETURN; END IF;
    SELECT array_agg(DISTINCT value) INTO refs FROM (
        SELECT CASE WHEN jsonb_typeof(v)='string' THEN v #>> '{}'
                    WHEN jsonb_typeof(v->'id')='string' THEN v->>'id' END AS value
        FROM jsonb_array_elements(objects) v
    ) items WHERE octet_length(value) BETWEEN 1 AND 2048;

    FOR subject IN
        SELECT a.id,a.kind FROM fedis.account_ids i JOIN fedis.accounts a USING(id)
        WHERE i.actor_uri=ANY(refs) AND NOT a.suspended AND (a.kind='local'
            OR EXISTS (SELECT FROM fedis.remote_actors r WHERE r.account_id=a.id))
        ORDER BY a.id FOR SHARE OF a
    LOOP
        -- Never treat a URI as permission to open a restricted post.
        evidence_ids := ARRAY(
            SELECT p.id FROM fedis.posts p
            WHERE p.object_uri=ANY(refs) AND p.author_id=subject.id
                AND p.deleted_at IS NULL AND p.audience IN ('public','unlisted')
            ORDER BY p.id LIMIT 20 FOR SHARE
        );
        IF subject.kind='remote' AND NOT EXISTS (
            SELECT FROM fedis.posts p JOIN fedis.posts parent ON parent.object_uri=p.reply_to_uri
            JOIN fedis.accounts a ON a.id=parent.author_id
            WHERE p.id=ANY(evidence_ids) AND parent.deleted_at IS NULL
                AND a.kind='local' AND NOT a.suspended
        ) THEN CONTINUE; END IF;

        INSERT INTO fedis.reports(flag_uri,flag_sender,target,comment,category,rules)
        VALUES(doc->>'id',receipt.sender,subject.id,CASE WHEN jsonb_typeof(doc->'content')='string'
            THEN left(doc->>'content',1000) ELSE '' END,'other','[]')
        ON CONFLICT (flag_uri,target) DO NOTHING RETURNING id INTO saved;
        IF NOT FOUND THEN CONTINUE; END IF;
        INSERT INTO fedis.report_posts
        SELECT saved,p.id,p.version,true,jsonb_build_object('uri',p.object_uri,'content',p.content_html,
            'warning',p.spoiler_text,'audience',p.audience,'poll',q.options,'documents',d.documents,
            'boost_of_id',p.boost_of_id)
        FROM fedis.posts p LEFT JOIN fedis.polls q ON q.post_id=p.id
        LEFT JOIN fedis.remote_documents d ON d.post_id=p.id AND d.revision=p.version
        WHERE p.id=ANY(evidence_ids);
        INSERT INTO fedis.report_media
        SELECT saved,m.post_id,m.position,m.media_id,m.file_version,m.description
        FROM fedis.post_media m JOIN fedis.report_posts e ON e.report_id=saved
            AND e.post_id=m.post_id AND e.revision=m.revision;
    END LOOP;
END
$$;
REVOKE ALL ON FUNCTION fedis.accept_flag(text,text,text,bytea), fedis.flag_sender(bigint,bigint),
    fedis.apply_flag(bigint,bigint,boolean) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.accept_flag(text,text,text,bytea), fedis.flag_sender(bigint,bigint),
    fedis.apply_flag(bigint,bigint,boolean) TO fedis_runtime;
