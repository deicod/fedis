-- Posts from other servers name people in their Mention tags. Keep those names
-- away from post_recipients. They grant no access, alert nobody and stay out of
-- the search. NULL is a post from before this migration.
ALTER TABLE fedis.incoming_notes ADD COLUMN named text[];

-- The first people in the tags of a Note, as many as fedis.text_handles takes.
-- Only href tells who is meant, if it is the identity of an account. The author
-- chooses the name next to it freely.
CREATE FUNCTION fedis.note_people(note jsonb) RETURNS text[]
LANGUAGE sql IMMUTABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT coalesce(array_agg(uri),'{}') FROM (
        SELECT (tag->>'href') COLLATE "C" AS uri,min(n) AS n
        FROM jsonb_array_elements(CASE jsonb_typeof(note->'tag') WHEN 'array' THEN note->'tag'
            WHEN 'object' THEN jsonb_build_array(note->'tag') ELSE '[]' END) WITH ORDINALITY t(tag,n)
        WHERE tag->'type' @> '"Mention"' AND jsonb_typeof(tag->'href')='string'
          AND octet_length(tag->>'href')<=2048
        GROUP BY 1 ORDER BY 2 LIMIT 16
    ) people;
END;
REVOKE ALL ON FUNCTION fedis.note_people(jsonb) FROM PUBLIC;

-- The part of an activity with the addresses, as in fedis.note_addresses.
CREATE FUNCTION fedis.addressed_part(doc jsonb) RETURNS jsonb
LANGUAGE sql IMMUTABLE SET search_path = pg_catalog, pg_temp
RETURN CASE WHEN doc->'object' ?| ARRAY['to','cc'] THEN doc->'object' ELSE doc END;
REVOKE ALL ON FUNCTION fedis.addressed_part(jsonb) FROM PUBLIC;

-- Mastodon addresses everybody a post names, so an edit with other names comes
-- with other addresses. It counts if the audience is still the same. Nobody
-- gains access. Somebody here whom a protected post no longer addresses must
-- not see its new text either, so such an edit does not count.
CREATE FUNCTION fedis.same_readers(doc jsonb, p fedis.posts) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT fedis.note_addresses(doc) IS NOT NULL
        AND CASE WHEN p.audience='limited' THEN 'direct' ELSE p.audience END IS NOT DISTINCT FROM
            CASE WHEN 'https://www.w3.org/ns/activitystreams#Public'=ANY(targets) THEN 'public'
                WHEN 'https://www.w3.org/ns/activitystreams#Public'=ANY(copies) THEN 'unlisted'
                WHEN (doc->>'actor') || '/followers'=ANY(targets || copies) THEN 'followers'
                ELSE 'direct' END
        AND (p.audience IN ('public','unlisted') OR NOT EXISTS (
            SELECT FROM fedis.post_recipients x JOIN fedis.account_ids i ON i.id=x.account_id
            WHERE x.post_id=p.id AND x.mentioned AND i.actor_uri<>ALL(targets || copies)))
    FROM (SELECT fedis.addresses(part->'to') AS targets,fedis.addresses(part->'cc') AS copies
        FROM fedis.addressed_part(doc) part) a;
END;
REVOKE ALL ON FUNCTION fedis.same_readers(jsonb,fedis.posts) FROM PUBLIC;

-- The people a post names, for one reader. An account that becomes known later
-- appears then. A name without a confirmed handle could lead an answer to
-- somebody else.
CREATE OR REPLACE FUNCTION fedis.status_mentions(target bigint, viewer bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT coalesce(jsonb_agg(jsonb_build_object('id',m.account_id::text,'username',m.username,
        'acct',m.handle,'url',m.url) ORDER BY m.account_id),'[]'::jsonb)
    FROM (
        SELECT account_id,username,handle,actor_uri AS url FROM fedis.remote_mentions(target,viewer)
        UNION ALL
        SELECT a.id,a.username,a.username,
            'https://' || (SELECT domain FROM fedis.instance) || '/@' || a.username
        FROM fedis.post_recipients x JOIN fedis.posts p ON p.id=x.post_id AND p.local
        JOIN fedis.accounts a ON a.id=x.account_id AND a.kind='local' AND NOT a.suspended
        WHERE x.post_id=target AND x.mentioned
          AND NOT EXISTS (SELECT FROM fedis.local_blocks WHERE (blocker,blocked) IN
              ((p.author_id,a.id),(a.id,p.author_id),(viewer,a.id),(a.id,viewer)))
        UNION ALL
        SELECT a.id,a.username,coalesce(r.handle,a.username),CASE WHEN a.kind='local'
            THEN 'https://' || (SELECT domain FROM fedis.instance) || '/@' || a.username
            ELSE i.actor_uri END
        FROM fedis.posts p JOIN fedis.incoming_notes n ON n.uri=p.object_uri
        JOIN fedis.account_ids i ON i.actor_uri=ANY(n.named)
        JOIN fedis.effective_accounts a ON a.id=i.id AND NOT a.suspended
        LEFT JOIN fedis.remote_actors r ON r.account_id=a.id
        WHERE p.id=target AND NOT p.local AND p.deleted_at IS NULL
          AND (a.kind='local' OR r.handle IS NOT NULL)
          AND NOT EXISTS (SELECT FROM fedis.local_blocks WHERE (blocker,blocked) IN
              ((p.author_id,a.id),(a.id,p.author_id),(viewer,a.id),(a.id,viewer)))
    ) m;
END;

-- Everything else in these functions stays. An anchor that is missing or
-- not unique stops the migration.
DO $$
DECLARE
    edit record;
    definition text;
BEGIN
    FOR edit IN SELECT * FROM (VALUES
        ('import_allowed_note(bigint)','SET addressing=fedis.note_addresses(doc),',
            $a$SET addressing=fedis.note_addresses(doc),named=fedis.note_people(doc->'object'),$a$),
        -- The same Create can arrive again after an edit that kept the text.
        ('import_create(bigint)','SET addressees=addresses WHERE incoming_notes.uri=note_uri;',
            'SET addressees=addresses WHERE incoming_notes.uri=note_uri AND addressees IS NULL;'),
        ('update_live_note(bigint,bigint,text)','original.addressing IS DISTINCT FROM fedis.note_addresses(doc)',
            '(original.addressing IS DISTINCT FROM fedis.note_addresses(doc)
           AND NOT fedis.same_readers(doc,current_post))'),
        -- Other names under the same text do not make a new version. An answer
        -- may tell the people of the current version what it answers.
        ('update_live_note(bigint,bigint,text)','SET latest=stamp,',
            $a$SET latest=stamp,named=fedis.note_people(note),
        addressees=CASE WHEN current_post.audience NOT IN ('public','unlisted') THEN (
            SELECT fedis.addresses(part->'to') || fedis.addresses(part->'cc') FROM fedis.addressed_part(doc) part) END,$a$),
        ('delete_note(bigint)','SET addressees=NULL','SET addressees=NULL,named=NULL')
    ) AS edits(target,anchor,body)
    LOOP
        definition := pg_get_functiondef(('fedis.' || edit.target)::regprocedure);
        IF array_length(string_to_array(definition,edit.anchor),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unknown body of %',edit.target;
        END IF;
        EXECUTE replace(definition,edit.anchor,edit.body);
    END LOOP;
END
$$;
