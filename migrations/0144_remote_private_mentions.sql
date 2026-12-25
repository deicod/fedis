-- Private and direct posts can have recipients on other servers. As before only
-- the addressing grants access. The text of a post supplies it in one case. A
-- new direct post without recipient_ids goes to everybody it names.

-- The names in a text, once each. A row without an account is a name nobody
-- has here. It carries a handle if its server could still know it. A row
-- without either stands for something that looks like a name but is none.
-- Leaving out a person must never go unnoticed.
CREATE FUNCTION fedis.private_names(body text) RETURNS TABLE(account_id bigint, handle text)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH found AS MATERIALIZED (
        SELECT lower(m[1] COLLATE "C") AS name,
            nullif(lower(m[2] COLLATE "C"),(SELECT domain FROM fedis.instance)) AS host
        FROM regexp_matches(body COLLATE "C",
            $re$(?:^|[[:space:]([{<"'“‘,;:!?])@([a-zA-Z0-9_]+(?:[.-]+[a-zA-Z0-9_]+)*)(?:@([a-zA-Z0-9-]+(?:[.][a-zA-Z0-9-]+)*))?(?=[.!?…]*($|[[:space:])\]}>"'”’,;:!?]))$re$,'g') m
    ), names AS (SELECT DISTINCT name,host,name || '@' || host AS address FROM found)
    SELECT a.id,NULL::text FROM names n
    LEFT JOIN fedis.accounts a ON a.kind='local' AND a.username=n.name WHERE n.host IS NULL
    UNION ALL
    SELECT r.account_id,CASE WHEN strpos(n.host,'.')>0 AND length(n.name)<=64
        AND length(n.address)<=318 THEN n.address END
    FROM names n LEFT JOIN fedis.remote_actors r ON r.handle=n.address WHERE n.host IS NOT NULL
    UNION ALL
    -- Addresses of mails and pages contain an @ as well, but not a name.
    SELECT NULL,NULL WHERE (SELECT count(*) FROM found)
        <> regexp_count(body COLLATE pg_c_utf8,$re$(?<![[:word:]=/])@[[:word:]]$re$);
END;
REVOKE ALL ON FUNCTION fedis.private_names(text) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.private_names(text) TO fedis_runtime;

-- Keep who else a protected Note named. A reply may name it as its parent to
-- those people only.
ALTER TABLE fedis.incoming_notes ADD COLUMN addressees text[];

-- Mentions on other servers, now for every audience. A direct post keeps
-- a recipient whose handle has moved to another account.
CREATE OR REPLACE FUNCTION fedis.remote_mentions(target bigint, viewer bigint)
RETURNS TABLE(account_id bigint, actor_uri text, handle text, username text)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT r.account_id,i.actor_uri,
        coalesce(r.handle,lower(a.username COLLATE "C") || '@' || fedis.origin_host(i.actor_uri)),a.username
    FROM fedis.post_recipients x JOIN fedis.posts p ON p.id=x.post_id
    JOIN fedis.accounts owner ON owner.id=p.author_id AND owner.kind='local'
    JOIN fedis.remote_actors r USING(account_id)
    JOIN fedis.effective_accounts a ON a.id=r.account_id AND NOT a.suspended
    JOIN fedis.account_ids i ON i.id=a.id
    WHERE x.post_id=target AND x.mentioned AND (r.handle IS NOT NULL OR p.audience='direct')
      AND p.deleted_at IS NULL
      AND NOT EXISTS (SELECT FROM fedis.local_blocks WHERE (blocker,blocked) IN
          ((p.author_id,a.id),(a.id,p.author_id),(viewer,a.id),(a.id,viewer)));
END;

-- An inbox alone does not tell Mastodon or Fedis for whom a followers-only post
-- is. Name its recipients in all copies for their own server, and nowhere else.
CREATE FUNCTION fedis.address_recipients(doc jsonb, target bigint, reader text) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT CASE WHEN own.uris IS NULL THEN doc
        WHEN jsonb_typeof(doc->'object')='object' THEN jsonb_set(jsonb_set(doc,'{cc}',own.uris),'{object,cc}',own.uris)
        ELSE jsonb_set(doc,'{cc}',own.uris) END
    FROM (
        SELECT jsonb_agg(i.actor_uri ORDER BY i.id) AS uris
        FROM fedis.post_recipients x JOIN fedis.posts p ON p.id=x.post_id AND p.audience='followers'
        JOIN fedis.remote_actors r USING(account_id) JOIN fedis.account_ids i ON i.id=r.account_id
        WHERE x.post_id=target AND fedis.origin_host(i.actor_uri)=fedis.origin_host(reader)
    ) own;
END;
REVOKE ALL ON FUNCTION fedis.address_recipients(jsonb,bigint,text) FROM PUBLIC;

-- Everybody a direct Note names. Its visible recipients know about each other,
-- wherever they are, and never change. A server may drop an edit with other
-- addresses. A silent recipient stays silent.
CREATE FUNCTION fedis.direct_people(target bigint) RETURNS TABLE(account_id bigint, actor_uri text, handle text)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT a.id,i.actor_uri,
        coalesce(r.handle,lower(a.username COLLATE "C") || '@' || fedis.origin_host(i.actor_uri))
    FROM fedis.post_recipients x JOIN fedis.accounts a ON a.id=x.account_id
    JOIN fedis.account_ids i ON i.id=a.id LEFT JOIN fedis.remote_actors r ON r.account_id=a.id
    WHERE x.post_id=target AND x.mentioned AND x.granted;
END;
REVOKE ALL ON FUNCTION fedis.direct_people(bigint) FROM PUBLIC;

-- Never send a protected parent's identifier to a wider audience. A direct
-- reply names it if all its recipients elsewhere wrote or received it.
CREATE FUNCTION fedis.note_parent(p fedis.posts) RETURNS text
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT parent.object_uri FROM fedis.posts parent
    WHERE parent.object_uri=p.reply_to_uri AND parent.deleted_at IS NULL
      AND (parent.audience IN ('public','unlisted') OR (p.audience='direct' AND NOT EXISTS (
          SELECT FROM fedis.post_recipients x JOIN fedis.remote_actors r USING(account_id)
          JOIN fedis.account_ids i ON i.id=r.account_id
          WHERE x.post_id=p.id AND x.granted AND i.id<>parent.author_id
            AND NOT EXISTS (SELECT FROM fedis.post_recipients y
                WHERE y.post_id=parent.id AND y.account_id=i.id AND y.granted)
            AND NOT EXISTS (SELECT FROM fedis.incoming_notes n
                WHERE n.uri=parent.object_uri AND i.actor_uri=ANY(n.addressees)))));
END;
REVOKE ALL ON FUNCTION fedis.note_parent(fedis.posts) FROM PUBLIC;

-- Every post passes through here. Call both helpers only when they matter.
CREATE OR REPLACE FUNCTION fedis.local_note(p fedis.posts, actor text) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp SET timezone = 'UTC'
BEGIN ATOMIC
    SELECT jsonb_strip_nulls(jsonb_build_object(
        '@context','https://www.w3.org/ns/activitystreams',
        'type','Note','id',p.object_uri,'url',p.url,'attributedTo',actor,
        'inReplyTo',CASE WHEN p.reply_to_uri IS NOT NULL THEN fedis.note_parent(p) END,
        'attachment',fedis.local_documents(p),
        'published',p.published_at,'updated',p.edited_at,'content',p.content_html,
        'summary',p.spoiler_text,'sensitive',p.sensitive OR fedis.media_sensitive(p.author_id,p.id,p.version),
        'contentMap',CASE WHEN p.language IS NOT NULL THEN jsonb_build_object(p.language,p.content_html) END,
        'to',CASE p.audience
            WHEN 'public' THEN ARRAY['https://www.w3.org/ns/activitystreams#Public']
            WHEN 'unlisted' THEN ARRAY[actor || '/followers']
            WHEN 'followers' THEN ARRAY[actor || '/followers']
            ELSE m.uris END,
        'tag',m.tags,
        'cc',CASE p.audience
            WHEN 'public' THEN ARRAY[actor || '/followers'] || m.uris
            WHEN 'unlisted' THEN ARRAY['https://www.w3.org/ns/activitystreams#Public'] || m.uris
            ELSE ARRAY[]::text[] END))
        || coalesce(fedis.question(p.id),'{}'::jsonb) || fedis.quote_fields(p.id)
    FROM (
        SELECT coalesce(array_agg(actor_uri ORDER BY account_id),'{}') AS uris,
            jsonb_agg(jsonb_build_object('type','Mention','href',actor_uri,'name','@'||handle)
                ORDER BY account_id) AS tags
        FROM (
            -- Only direct posts tag local people.
            SELECT account_id,actor_uri,handle FROM fedis.remote_mentions(p.id,NULL) WHERE p.audience<>'direct'
            UNION ALL
            SELECT account_id,actor_uri,handle FROM fedis.direct_people(p.id) WHERE p.audience='direct'
        ) people
    ) m;
END;

-- As in 0143. The text of a followers-only post also decides which of its
-- recipients elsewhere are visible. Handles in public posts still belong to
-- fedis.address_handles.
CREATE OR REPLACE FUNCTION fedis.capture_people() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    p fedis.posts;
    named bigint[];
BEGIN
    SELECT * INTO p FROM fedis.posts
    WHERE id=NEW.post_id AND local AND source_text IS NOT NULL AND deleted_at IS NULL;
    IF NOT FOUND THEN RETURN NEW; END IF;
    named := ARRAY(
        SELECT a.id FROM fedis.local_handles(p.source_text) h
        JOIN fedis.accounts a ON a.username=h AND a.kind='local' AND NOT a.suspended
        WHERE NOT EXISTS (SELECT FROM fedis.local_blocks
                WHERE (blocker,blocked) IN ((p.author_id,a.id),(a.id,p.author_id)))
          AND (p.audience IN ('public','unlisted') OR a.id=p.author_id
            OR EXISTS (SELECT FROM fedis.post_recipients
                WHERE post_id=p.id AND account_id=a.id AND granted)
            OR (p.audience='followers' AND EXISTS (SELECT FROM fedis.local_follows
                WHERE follower=a.id AND followed=p.author_id AND active)))
        ORDER BY a.id);
    IF p.audience='followers' THEN
        named := named || ARRAY(
            SELECT x.account_id FROM fedis.post_recipients x JOIN fedis.remote_actors r USING(account_id)
            WHERE x.post_id=p.id AND x.granted AND r.handle IN (SELECT fedis.text_handles(p.source_text)));
    END IF;
    IF NEW.version>1 THEN
        DELETE FROM fedis.post_recipients
        WHERE post_id=p.id AND NOT granted AND account_id<>ALL(named);
        -- Recipients keep their access. Those of a direct post also stay
        -- visible to each other, whatever the text says.
        UPDATE fedis.post_recipients x SET mentioned=false FROM fedis.accounts a
        WHERE x.post_id=p.id AND a.id=x.account_id AND (a.kind='local' OR p.audience='followers')
          AND x.mentioned AND x.granted AND x.account_id<>ALL(named) AND p.audience<>'direct';
    END IF;
    INSERT INTO fedis.post_recipients(post_id,account_id,mentioned,granted)
    SELECT p.id,id,true,false FROM unnest(named) id
    ON CONFLICT (post_id,account_id) DO UPDATE SET mentioned=true WHERE NOT post_recipients.mentioned;
    RETURN NEW;
END
$$;

-- Everything else in these functions stays. An anchor that is missing or
-- not unique stops the migration.
DO $$
DECLARE
    edit record;
    definition text;
BEGIN
    FOR edit IN SELECT * FROM (VALUES
        ('publish(bytea,text,text,text,boolean,text,text,bigint[],bigint,bigint,text,jsonb,jsonb)',
            E'    peer bigint;\nBEGIN\n',
            $a$    peer bigint;
    named boolean := visibility='direct' AND cardinality(recipients)=0;
BEGIN
    -- Every name needs an account. Otherwise recipients become NULL.
    IF named THEN
        SELECT CASE WHEN bool_and(n.account_id IS NOT NULL) AND count(*)<=16
            THEN array_agg(n.account_id) END INTO recipients FROM fedis.private_names(source) n;
    END IF;
$a$),
        ('publish(bytea,text,text,text,boolean,text,text,bigint[],bigint,bigint,text,jsonb,jsonb)',
            E'    IF target IS NOT NULL THEN RETURN target; END IF;\n',
            $a$    IF target IS NOT NULL THEN RETURN target; END IF;
    -- Authors can name themselves as well, but not alone. The caller may look
    -- up an unknown handle and try again.
    IF named THEN
        recipients := array_remove(recipients,actor);
        IF coalesce(cardinality(recipients),0)=0 THEN
            RAISE EXCEPTION 'unknown name' USING ERRCODE='FD003';
        END IF;
    END IF;
$a$),
        ('publish(bytea,text,text,text,boolean,text,text,bigint[],bigint,bigint,text,jsonb,jsonb)',
            $a$SELECT FROM fedis.effective_accounts WHERE id=peer AND kind='local' AND NOT suspended FOR SHARE$a$,
            $a$SELECT FROM fedis.effective_accounts WHERE id=peer AND NOT suspended AND (kind='local'
                OR EXISTS (SELECT FROM fedis.remote_actors WHERE account_id=peer AND handle IS NOT NULL)) FOR SHARE$a$),
        ('read_note(text,text)','(fedis.local_note(p.*, author.actor_uri))::text',
            $a$(CASE WHEN p.audience='followers'
                THEN fedis.address_recipients(fedis.local_note(p.*, author.actor_uri),p.id,signer)
                ELSE fedis.local_note(p.*, author.actor_uri) END)::text$a$),
        ('import_create(bigint)',$a$    THEN visibility := 'followers'; END IF;
$a$,$a$    THEN visibility := 'followers'; END IF;
    IF visibility NOT IN ('public','unlisted') THEN
        UPDATE fedis.incoming_notes SET addressees=addresses WHERE incoming_notes.uri=note_uri;
    END IF;
$a$),
        ('delete_note(bigint)',E'    DELETE FROM fedis.incoming_recipients WHERE note=note_uri;\n',
            $a$    DELETE FROM fedis.incoming_recipients WHERE note=note_uri;
    UPDATE fedis.incoming_notes SET addressees=NULL WHERE uri=note_uri;
$a$)
    ) AS edits(target,anchor,body)
    UNION ALL
    SELECT 'create_target(bigint,bigint,bigint)',payload,
        'fedis.address_recipients(' || payload || ',p.id,recipient.actor_uri)'
    FROM substring(pg_get_functiondef('fedis.create_target(bigint,bigint,bigint)'::regprocedure)
        FROM $a$(CASE WHEN p\.boost_of_id IS NOT NULL THEN c\.payload.*END)::text,$a$) payload
    LOOP
        definition := pg_get_functiondef(('fedis.' || edit.target)::regprocedure);
        IF array_length(string_to_array(definition,edit.anchor),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unknown body of %',edit.target;
        END IF;
        EXECUTE replace(definition,edit.anchor,edit.body);
    END LOOP;
END
$$;
