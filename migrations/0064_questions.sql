-- Keep the post URI and publication grants. Never send ballot identities.
CREATE FUNCTION fedis.question(target bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp SET timezone = 'UTC'
BEGIN ATOMIC
    SELECT jsonb_strip_nulls(jsonb_build_object(
        'type','Question','endTime',expires_at,
        'closed',CASE WHEN expires_at<=statement_timestamp() THEN expires_at END,
        'votersCount',voters,
        CASE WHEN multiple THEN 'anyOf' ELSE 'oneOf' END,
        (SELECT jsonb_agg(jsonb_build_object('type','Note','name',options[i],
            'replies',jsonb_build_object('type','Collection','totalItems',
                CASE WHEN NOT hidden OR expires_at<=statement_timestamp() THEN counts[i] END))
            ORDER BY i) FROM generate_subscripts(options,1) i)))
    FROM fedis.polls WHERE post_id=target;
END;
REVOKE ALL ON FUNCTION fedis.question(bigint) FROM PUBLIC;

-- Parse before recording the activity. Limit each count to a signed int
-- so the sum and subsequent projections always fit bigint.
CREATE FUNCTION fedis.parse_question(note jsonb) RETURNS fedis.polls
LANGUAGE plpgsql STABLE SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    q fedis.polls;
    items jsonb;
    item jsonb;
    n jsonb;
BEGIN
    q.multiple := note ? 'anyOf';
    IF q.multiple=(note ? 'oneOf') THEN RETURN NULL; END IF;
    items := coalesce(note->'anyOf',note->'oneOf');
    IF jsonb_typeof(items)<>'array' THEN RETURN NULL; END IF;
    IF jsonb_array_length(items) NOT BETWEEN 2 AND 4 THEN RETURN NULL; END IF;
    q.expires_at := fedis.note_time(coalesce(note->>'closed',note->>'endTime'));
    IF q.expires_at IS NULL THEN RETURN NULL; END IF;
    q.hidden := false;
    q.votes := 0;
    FOR item IN SELECT jsonb_array_elements(items) LOOP
        IF item->'type' IS DISTINCT FROM '"Note"'::jsonb
           OR jsonb_typeof(item->'name') IS DISTINCT FROM 'string'
           OR length(item->>'name')>100 OR btrim(item->>'name')=''
        THEN RETURN NULL; END IF;
        q.options := array_append(q.options,item->>'name');
        n := item#>'{replies,totalItems}';
        IF n IS NULL OR n='null'::jsonb THEN
            q.hidden := true;
            n := '0'::jsonb;
        END IF;
        IF jsonb_typeof(n)<>'number' OR n::text !~ '^[0-9]+$' THEN RETURN NULL; END IF;
        q.counts := array_append(q.counts,n::integer::bigint);
        q.votes := q.votes+n::integer;
    END LOOP;
    IF (SELECT count(DISTINCT btrim(title)) FROM unnest(q.options) title)
        <> cardinality(q.options) THEN RETURN NULL; END IF;
    n := note->'votersCount';
    IF n IS NOT NULL AND (jsonb_typeof(n)<>'number' OR n::text !~ '^[0-9]+$')
    THEN RETURN NULL; END IF;
    q.voters := coalesce(n::integer,q.votes);
    RETURN q;
EXCEPTION WHEN data_exception THEN RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.parse_question(jsonb) FROM PUBLIC;

-- Called under the parent lock after author, audience and version checks.
CREATE FUNCTION fedis.save_question(target bigint, q fedis.polls) RETURNS void
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    DELETE FROM fedis.polls WHERE post_id=target
        AND (options,multiple) IS DISTINCT FROM (q.options,q.multiple);
    IF q.options IS NULL THEN RETURN; END IF;
    INSERT INTO fedis.polls(post_id,options,multiple,hidden,expires_at,voters,votes,counts)
    VALUES(target,q.options,q.multiple,q.hidden,q.expires_at,q.voters,q.votes,q.counts)
    ON CONFLICT (post_id) DO UPDATE SET hidden=q.hidden,expires_at=q.expires_at,
        voters=q.voters,votes=q.votes,counts=q.counts;
END
$$;
REVOKE ALL ON FUNCTION fedis.save_question(bigint,fedis.polls) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.local_note(p fedis.posts, actor text) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp SET timezone = 'UTC'
BEGIN ATOMIC
    SELECT jsonb_strip_nulls(jsonb_build_object(
        '@context','https://www.w3.org/ns/activitystreams',
        'type','Note','id',p.object_uri,'url',p.url,'attributedTo',actor,
        -- Never send a protected parent's identifier to a wider audience.
        'inReplyTo',(SELECT object_uri FROM fedis.posts WHERE object_uri=p.reply_to_uri
                     AND audience IN ('public','unlisted') AND deleted_at IS NULL),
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
            ELSE ARRAY[]::text[] END)) || coalesce(fedis.question(p.id),'{}'::jsonb);
END;

CREATE OR REPLACE FUNCTION fedis.edit_status(target bigint, digest bytea, source text, spec jsonb DEFAULT NULL)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    result text;
BEGIN
    IF EXISTS (SELECT FROM fedis.posts WHERE id=target AND boost_of_id IS NOT NULL)
    THEN RETURN NULL; END IF;
    result := fedis.edit_text_status(target,digest,source);
    IF result IS NULL THEN RETURN NULL; END IF;
    UPDATE fedis.post_revisions SET poll=fedis.poll_view(target,NULL)
    WHERE post_id=target AND version=(SELECT version-1 FROM fedis.posts WHERE id=target);
    PERFORM fedis.set_poll(target,spec);
    -- edit_text_status captured the Update before the replacement was set.
    IF spec IS NOT NULL THEN
        UPDATE fedis.outbound_creates c SET payload=jsonb_set(c.payload,'{object}',
            fedis.local_note(p,i.actor_uri))
        FROM fedis.posts p JOIN fedis.account_ids i ON i.id=p.author_id
        JOIN fedis.post_events e ON e.post_id=p.id AND e.version=p.version
        WHERE p.id=target AND c.event=e.id AND c.payload IS NOT NULL;
    END IF;
    -- Only return reader-specific data to a token with current read access.
    IF EXISTS (SELECT FROM fedis.polls WHERE post_id=target) THEN
        RETURN coalesce((SELECT payload FROM fedis.status_lookup(target,digest)),result);
    END IF;
    RETURN result;
END
$$;

-- Remote counts belong to the origin. Do not record a local-only vote.
CREATE OR REPLACE FUNCTION fedis.vote(digest bytea, poll bigint, selected integer[]) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER STRICT
SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    target bigint;
    current_poll fedis.polls%ROWTYPE;
BEGIN
    SELECT m.account_id INTO actor FROM fedis.user_tokens t
    JOIN fedis.account_memberships m ON m.id=t.membership_id
    JOIN fedis.oauth_applications a ON a.id=t.application_id
    JOIN fedis.users u ON u.id=m.user_id
    JOIN fedis.accounts p ON p.id=m.account_id
    WHERE t.token_digest=digest AND 'write'=ANY(t.scopes)
      AND t.scopes && ARRAY['read','read:statuses'] FOR SHARE;
    IF actor IS NULL THEN RAISE insufficient_privilege; END IF;

    SELECT p.id INTO target FROM fedis.polls q JOIN fedis.posts p ON p.id=q.post_id
    JOIN fedis.accounts a ON a.id=p.author_id AND a.kind='local'
    WHERE q.id=poll FOR UPDATE OF p;
    IF actor IS DISTINCT FROM fedis.interaction_reader(digest) THEN RAISE insufficient_privilege; END IF;
    SELECT q.* INTO current_poll FROM fedis.polls q
    JOIN fedis.visible_posts(ARRAY[target],digest) v ON v.post_id=q.post_id
    WHERE q.id=poll AND v.viewer=actor FOR UPDATE OF q;
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF cardinality(selected) NOT BETWEEN 1 AND 4 OR array_ndims(selected)<>1
        OR (NOT current_poll.multiple AND cardinality(selected)<>1)
        OR (SELECT count(DISTINCT choice) FROM unnest(selected) choice
            WHERE choice BETWEEN 0 AND cardinality(current_poll.options)-1)<>cardinality(selected)
        OR current_poll.expires_at<=clock_timestamp()
    THEN RAISE invalid_parameter_value; END IF;
    INSERT INTO fedis.ballots VALUES(poll,actor,selected) ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RAISE invalid_parameter_value; END IF;
    UPDATE fedis.polls SET voters=voters+1,votes=votes+cardinality(selected),
        counts=ARRAY(SELECT counts[i]+((i-1)=ANY(selected))::integer
                     FROM generate_subscripts(counts,1) i ORDER BY i)
    WHERE id=poll;
    RETURN target;
END
$$;

CREATE OR REPLACE FUNCTION fedis.record_live_create(work bigint) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    delivery fedis.inbox;
    doc jsonb;
    note jsonb;
    event_uri text;
    note_uri text;
    origin text;
    base text;
    personal text;
    author_id bigint;
    targets text[];
    copies text[];
    everyone constant text := 'https://www.w3.org/ns/activitystreams#Public';
    visibility text;
    note_hash bytea;
    event_hash bytea;
BEGIN
    SELECT * INTO STRICT delivery FROM fedis.inbox WHERE id = work;
    BEGIN
        doc := convert_from(delivery.body,'UTF8')::jsonb;
    EXCEPTION WHEN data_exception THEN
        RETURN false;
    END;
    note := doc->'object';
    IF doc->'type' IS DISTINCT FROM '"Create"'::jsonb
       OR (note->'type' IS DISTINCT FROM '"Note"'::jsonb
           AND (note->'type' IS DISTINCT FROM '"Question"'::jsonb
                OR fedis.parse_question(note) IS NULL))
       OR doc->'actor' IS DISTINCT FROM to_jsonb(delivery.sender)
       OR note->'attributedTo' IS DISTINCT FROM to_jsonb(delivery.sender)
       OR jsonb_typeof(doc->'id') IS DISTINCT FROM 'string'
       OR jsonb_typeof(note->'id') IS DISTINCT FROM 'string'
    THEN RETURN false; END IF;

    event_uri := doc->>'id';
    note_uri := note->>'id';
    SELECT 'https://' || domain INTO STRICT base FROM fedis.instance WHERE singleton;
    origin := substring(delivery.sender COLLATE "C" FROM '^(https://[a-z0-9.-]+)/');
    IF origin IS NULL OR origin = base OR event_uri = note_uri
       OR NOT starts_with(event_uri, origin || '/') OR NOT starts_with(note_uri, origin || '/')
       OR octet_length(event_uri) > 2048 OR octet_length(note_uri) > 2048
       OR (event_uri || note_uri) COLLATE "C" ~ '[[:space:][:cntrl:]]'
    THEN RETURN false; END IF;
    SELECT i.id INTO author_id FROM fedis.account_ids i WHERE i.actor_uri = delivery.sender;
    IF author_id IS NOT NULL AND NOT EXISTS (
        SELECT FROM fedis.accounts WHERE id = author_id AND kind = 'remote' AND NOT suspended
    ) THEN RETURN false; END IF;

    -- Accept addressing on either layer, but never combine contradictory lists.
    targets := fedis.addresses(note->'to');
    copies := fedis.addresses(note->'cc');
    IF NOT (note ?| ARRAY['to','cc']) THEN
        targets := fedis.addresses(doc->'to');
        copies := fedis.addresses(doc->'cc');
    ELSIF doc ?| ARRAY['to','cc'] AND (
        targets IS DISTINCT FROM fedis.addresses(doc->'to')
        OR copies IS DISTINCT FROM fedis.addresses(doc->'cc')
    ) THEN RETURN false; END IF;
    IF targets IS NULL OR copies IS NULL THEN RETURN false; END IF;
    IF split_part(delivery.target,'?',1) <> base || '/inbox' THEN
        personal := left(split_part(delivery.target,'?',1), -6);
    END IF;
    visibility := CASE
        WHEN everyone = ANY(targets) THEN 'public'
        WHEN everyone = ANY(copies) THEN 'unlisted'
        ELSE 'direct' END;
    note_hash := sha256(convert_to(jsonb_build_array(note,targets,copies)::text,'UTF8'));
    event_hash := sha256(convert_to(doc::text,'UTF8'));

    -- The exception block rolls back even a new note if the activity ID
    -- already belongs to a different document. Serialize on the note first.
    BEGIN
        INSERT INTO fedis.incoming_notes VALUES (note_uri,delivery.sender,note_hash,visibility)
            ON CONFLICT DO NOTHING;
        PERFORM FROM fedis.incoming_notes
            WHERE uri = note_uri AND author = delivery.sender AND fingerprint = note_hash FOR UPDATE;
        IF NOT FOUND THEN RETURN false; END IF;
        INSERT INTO fedis.incoming_activities VALUES (event_uri,note_uri,event_hash)
            ON CONFLICT DO NOTHING;
        IF NOT FOUND AND NOT EXISTS (
            SELECT FROM fedis.incoming_activities act
            WHERE uri = event_uri AND act.note = note_uri AND fingerprint = event_hash
        ) THEN RAISE EXCEPTION SQLSTATE 'FD001'; END IF;
    EXCEPTION WHEN SQLSTATE 'FD001' THEN RETURN false;
    END;

    WITH effects AS (
        INSERT INTO fedis.incoming_recipients
        SELECT note_uri, i.id, NOT (i.actor_uri = ANY(targets || copies))
        FROM fedis.account_ids i JOIN fedis.accounts a USING (id)
        WHERE i.actor_uri = ANY(CASE WHEN personal IS NULL THEN targets || copies
                                     ELSE ARRAY[personal] END)
          AND a.kind = 'local' AND fedis.webfinger(a.username) = i.actor_uri
          AND NOT EXISTS (SELECT FROM fedis.local_blocks
              WHERE (blocker,blocked) IN ((i.id,author_id),(author_id,i.id)))
        ON CONFLICT DO NOTHING RETURNING silent
    )
    UPDATE fedis.incoming_notes SET audience = 'limited'
        WHERE uri = note_uri AND audience = 'direct' AND EXISTS (SELECT FROM effects WHERE silent);
    RETURN true;
END
$$;

CREATE OR REPLACE FUNCTION fedis.import_note(work bigint) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp AS $$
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
    IF FOUND AND doc->'object'->>'type'='Question' THEN
        PERFORM fedis.save_question(target,fedis.parse_question(doc->'object'));
    END IF;
    -- Only the first accepted Create can establish the link.
    IF FOUND AND jsonb_typeof(doc->'object'->'inReplyTo')='string'
       AND octet_length(doc->'object'->>'inReplyTo') BETWEEN 1 AND 2048
       AND doc->'object'->>'inReplyTo' ~ '^https://[^[:space:]]+$' THEN
        UPDATE fedis.posts SET reply_to_uri=doc->'object'->>'inReplyTo' WHERE id=target;
    END IF;
    RETURN target;
END
$$;

CREATE OR REPLACE FUNCTION fedis.update_live_note(work bigint, expected bigint, fetched text)
RETURNS TABLE(action text, object_uri text, generation bigint)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    receipt fedis.inbox;
    doc jsonb;
    note jsonb;
    event_uri text;
    note_uri text;
    original fedis.incoming_notes;
    current_post fedis.posts;
    stamp timestamptz;
    html text;
    warning text;
    sensitive_flag boolean;
    event_id bigint;
    q fedis.polls;
    prior fedis.polls;
    unchanged boolean;
BEGIN
    SELECT * INTO STRICT receipt FROM fedis.inbox WHERE id=work FOR SHARE;
    BEGIN
        doc := convert_from(receipt.body,'UTF8')::jsonb;
    EXCEPTION WHEN data_exception THEN RETURN;
    END;
    note := doc->'object';
    note_uri := note->>'id';
    event_uri := doc->>'id';
    IF doc->'type' IS DISTINCT FROM '"Update"'::jsonb
       OR (note->'type' IS DISTINCT FROM '"Note"'::jsonb
           AND (note->'type' IS DISTINCT FROM '"Question"'::jsonb
                OR fedis.parse_question(note) IS NULL))
       OR doc->'actor' IS DISTINCT FROM to_jsonb(receipt.sender)
       OR note->'attributedTo' IS DISTINCT FROM to_jsonb(receipt.sender)
       OR jsonb_typeof(doc->'id') IS DISTINCT FROM 'string'
       OR jsonb_typeof(note->'id') IS DISTINCT FROM 'string'
       OR event_uri = note_uri OR octet_length(event_uri)>2048 OR octet_length(note_uri)>2048
       OR (event_uri || note_uri) COLLATE "C" ~ '[[:space:][:cntrl:]]'
       OR starts_with(event_uri,substring(receipt.sender COLLATE "C" FROM '^(https://[a-z0-9.-]+/)')) IS NOT TRUE
       OR jsonb_typeof(note->'content') IS DISTINCT FROM 'string'
       OR octet_length(note->>'content') NOT BETWEEN 1 AND 65536
       OR jsonb_typeof(note->'summary') NOT IN ('string','null')
       OR jsonb_typeof(note->'sensitive') <> 'boolean'
       OR doc ?| ARRAY['bto','bcc','audience'] OR note ?| ARRAY['bto','bcc','audience']
    THEN RETURN; END IF;
    SELECT * INTO original FROM fedis.incoming_notes WHERE uri=note_uri FOR UPDATE;
    IF FOUND AND original.author<>receipt.sender
    THEN RETURN; END IF;
    SELECT p.* INTO current_post FROM fedis.posts p WHERE p.object_uri=note_uri FOR UPDATE;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'wait'::text,NULL::text,NULL::bigint;
        RETURN;
    END IF;
    IF original.addressing IS NULL OR original.addressing IS DISTINCT FROM fedis.note_addresses(doc)
       OR current_post.deleted_at IS NOT NULL
       OR NOT EXISTS (SELECT FROM fedis.accounts a JOIN fedis.account_ids i USING(id)
            WHERE a.id=current_post.author_id AND i.actor_uri=receipt.sender
              AND a.kind='remote' AND NOT a.suspended FOR SHARE)
       OR EXISTS (SELECT FROM fedis.incoming_activities WHERE uri=event_uri)
    THEN RETURN; END IF;
    html := fedis.note_html(note->>'content');
    warning := coalesce(note->>'summary','');
    sensitive_flag := coalesce((note->>'sensitive')::boolean,false);
    IF html='<p></p>' THEN RETURN; END IF;
    SELECT * INTO prior FROM fedis.polls WHERE post_id=current_post.id;
    IF note->>'type'='Question' THEN q := fedis.parse_question(note); END IF;
    unchanged := (html,warning,sensitive_flag) =
       (current_post.content_html,current_post.spoiler_text,current_post.sensitive)
       AND (prior.options,prior.multiple,prior.expires_at,prior.hidden)
           IS NOT DISTINCT FROM (q.options,q.multiple,q.expires_at,q.hidden);
    IF NOT unchanged AND current_post.version>=64 THEN RETURN; END IF;
    stamp := fedis.note_time(note->>'updated');
    IF stamp<original.latest THEN RETURN; END IF;
    IF stamp IS NULL OR original.latest IS NULL OR stamp=original.latest THEN
        IF expected IS DISTINCT FROM original.generation OR fetched IS NULL THEN
            RETURN QUERY SELECT 'fetch'::text,note_uri,original.generation;
            RETURN;
        END IF;
        IF fetched::jsonb - '@context' IS DISTINCT FROM note - '@context' THEN RETURN; END IF;
    END IF;

    INSERT INTO fedis.incoming_activities VALUES(event_uri,note_uri,sha256(convert_to(doc::text,'UTF8')))
    ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN; END IF;
    UPDATE fedis.incoming_notes SET latest=stamp,generation=original.generation+1 WHERE uri=note_uri;
    IF unchanged THEN
        IF q.options IS NULL THEN RETURN; END IF;
        -- A tally refresh does not consume an edit history slot.
        PERFORM fedis.save_question(current_post.id,q);
        RETURN QUERY SELECT 'applied'::text,note_uri,original.generation+1;
        RETURN;
    END IF;
    INSERT INTO fedis.post_revisions VALUES(
        current_post.id,current_post.version,coalesce(current_post.edited_at,current_post.published_at),
        NULL,current_post.content_html,current_post.spoiler_text,current_post.sensitive,current_post.language,
        fedis.poll_view(current_post.id,NULL));
    PERFORM fedis.save_question(current_post.id,q);
    UPDATE fedis.posts SET content_html=html,spoiler_text=warning,sensitive=sensitive_flag,
        edited_at=greatest(stamp,coalesce(current_post.edited_at,current_post.published_at)),
        version=version+1 WHERE id=current_post.id;
    event_id := fedis.record_post_event(current_post.id);
    PERFORM fedis.enqueue('home',event_id);
    PERFORM fedis.enqueue('notifications',event_id);
    RETURN QUERY SELECT 'applied'::text,note_uri,original.generation+1;
END
$$;
