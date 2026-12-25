-- Addresses, hashtags and mentioned people become links while the HTML of a
-- local post is written. The text stays the source of everything else, such as
-- search, hashtags and who is mentioned. Every other character is escaped.

CREATE FUNCTION fedis.escape_html(body text) RETURNS text
LANGUAGE sql IMMUTABLE STRICT SET search_path = pg_catalog, pg_temp
RETURN replace(replace(replace(replace(replace(body,
    '&','&amp;'),'<','&lt;'),'>','&gt;'),'"','&quot;'),'''','&#39;');

-- Same markup as in Mastodon. The whole address stays in the text, but clients
-- hide its beginning and everything after 30 characters.
CREATE FUNCTION fedis.short_link(address text) RETURNS text
LANGUAGE sql IMMUTABLE STRICT SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT '<a href="' || fedis.escape_html(address)
        || '" target="_blank" rel="nofollow noopener" translate="no"><span class="invisible">'
        || left(address,lead) || '</span><span class="' || CASE WHEN long THEN 'ellipsis' ELSE '' END || '">'
        || fedis.escape_html(CASE WHEN long THEN substr(address,lead+1,30) ELSE substr(address,lead+1) END)
        || '</span><span class="invisible">'
        || CASE WHEN long THEN fedis.escape_html(substr(address,lead+31)) ELSE '' END || '</span></a>'
    FROM (SELECT coalesce(length(substring(address FROM '^https?://(?:www[.])?')),0) AS lead) p
    CROSS JOIN LATERAL (SELECT length(address)>lead+31 AS long) c;
END;

-- People are those whom fedis.status_mentions returns for the target. A name
-- that means nobody, or somebody who may not read the post, stays plain.
CREATE FUNCTION fedis.text_html(body text, target bigint) RETURNS text
LANGUAGE plpgsql STABLE SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    -- Never part of an address. The code points are invisible, and some of
    -- them turn the direction of the text around.
    outside CONSTANT text := $re$[:space:][:cntrl:]<>"\\`“”„«»「」『』【】《》〈〉（）\u200B\u200E\u200F\u2028-\u202E\u2060-\u206F\uFEFF$re$;
    -- Part of an address only if more of it follows.
    stops CONSTANT text := $re$.,;:!?'’…。、，．！？；：$re$;
    letter CONSTANT text := '[^[:punct:]$+=|~^' || outside || ']';
    label CONSTANT text := format('%1$s+(?:-+%1$s+)*',letter);
    port CONSTANT text := '(?::(?:[1-9][0-9]{0,3}|[1-5][0-9]{4}|6[0-4][0-9]{3}|65[0-4][0-9]{2}|655[0-2][0-9]|6553[0-5]))?';
    -- A closing bracket needs its counterpart inside the address.
    piece CONSTANT text := format($re$[%1$s([{]*(?:[^][(){}%1$s%2$s]|\((?:[^()%2$s]|\([^()%2$s]*\))*\)|\[[^][%2$s]*\]|\{[^{}%2$s]*\})$re$,stops,outside);
    pattern CONSTANT text :=
        -- Nothing is a link if only a part of what looks like the host is one.
        '((?<![-a-zA-Z0-9_@./\u00C0-\u024F])[hH][tT][tT][pP][sS]?://(?:' || label || '[.])+(?![0-9])' || label || '(?:[.](?=/))?' || port
        || '(?![-_@%]|[.:]?' || letter || ')(?:/(?:' || piece || ')*|[?#](?:' || piece || ')+)?)'
        -- As in fedis.extract_tags, but before folding.
        || '|((?<![[:alnum:]_#&])[#＃][[:alnum:]_\u0300-\u036F]+)'
        -- As in fedis.local_handles and fedis.text_handles.
        || $re$|(?<![^[:space:]([{<"'“‘,;:!?])@([a-zA-Z0-9_]{1,30}|[a-zA-Z0-9_.-]{1,64}@[a-zA-Z0-9-]+(?:[.][a-zA-Z0-9-]+)*)(?=[.!?…]*(?:$|[[:space:])\]}>"'”’,;:!?]))$re$;
    home text;
    tags text[];
    people jsonb := '[]';
    html text;
BEGIN
    IF body !~ '://|[#＃@]' THEN
        html := fedis.escape_html(body);
    ELSE
        SELECT domain INTO STRICT home FROM fedis.instance;
        IF body ~ '[#＃]' THEN tags := ARRAY(SELECT fedis.extract_tags(body)); END IF;
        IF strpos(body,'@')>0 AND target IS NOT NULL THEN people := fedis.status_mentions(target,NULL); END IF;
        -- Text and matches alternate. The bound keeps a post full of tiny
        -- hashtags far below the size that other servers accept.
        SELECT string_agg(fedis.escape_html(gap) || coalesce(
            CASE WHEN n>256 THEN NULL
                WHEN length(m[1])<=4096 THEN fedis.short_link(m[1])
                WHEN m[2] IS NOT NULL THEN (
                    SELECT '<a href="https://' || home || '/tags/' || (
                            SELECT string_agg(CASE WHEN c<=U&'\007F' THEN c
                                ELSE regexp_replace(upper(encode(convert_to(c,'UTF8'),'hex')),'..','%\&','g') END,'' ORDER BY i)
                            FROM string_to_table(name COLLATE "C",NULL) WITH ORDINALITY s(c,i))
                        || '" class="mention hashtag" rel="tag">#<span>' || substr(m[2],2) || '</span></a>'
                    FROM fedis.tag_name(substr(m[2],2)) name WHERE name=ANY(tags))
                WHEN m[3] IS NOT NULL THEN (
                    SELECT '<span class="h-card" translate="no"><a href="' || fedis.escape_html(url)
                        || '" class="u-url mention">@<span>' || fedis.escape_html(shown) || '</span></a></span>'
                    FROM (SELECT p->>'url' AS url,p->>'acct' AS acct,
                            CASE WHEN count(*) OVER (PARTITION BY lower(p->>'username'))>1
                                THEN p->>'acct' ELSE p->>'username' END AS shown
                        FROM jsonb_array_elements(people) p) x
                    WHERE lower(m[3] COLLATE "C") IN (lower(acct COLLATE "C"),lower(acct COLLATE "C") || '@' || home)
                    LIMIT 1)
                END,fedis.escape_html(coalesce(m[1],m[2],'@' || m[3])),''),'' ORDER BY n) INTO html
        FROM regexp_split_to_table(body COLLATE pg_unicode_fast,pattern) WITH ORDINALITY s(gap,n)
        LEFT JOIN regexp_matches(body COLLATE pg_unicode_fast,pattern,'g') WITH ORDINALITY t(m,k) ON k=n;
    END IF;
    RETURN '<p>' || regexp_replace(html,E'\\r\\n?|\\n','<br>','g') || '</p>';
END
$$;
REVOKE ALL ON FUNCTION fedis.escape_html(text),fedis.short_link(text),fedis.text_html(text,bigint) FROM PUBLIC;

-- Mentions are only known once the post exists. Its row must be locked.
CREATE FUNCTION fedis.link_names(target bigint) RETURNS void
LANGUAGE sql STRICT SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    UPDATE fedis.posts p SET content_html=x.html
    FROM (SELECT fedis.text_html(source_text,id) AS html FROM fedis.posts
        WHERE id=target AND local AND source_text IS NOT NULL AND deleted_at IS NULL) x
    WHERE p.id=target AND p.content_html<>x.html;
END;
REVOKE ALL ON FUNCTION fedis.link_names(bigint) FROM PUBLIC;

-- Hashtags and search read the text of a local post, never its HTML.
CREATE OR REPLACE FUNCTION fedis.refresh_tags() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_OP='UPDATE' THEN
        IF NEW.deleted_at IS NOT DISTINCT FROM OLD.deleted_at AND coalesce(NEW.source_text,NEW.content_html)
            IS NOT DISTINCT FROM coalesce(OLD.source_text,OLD.content_html) THEN RETURN NULL; END IF;
        DELETE FROM fedis.post_tags WHERE post_id=NEW.id;
    END IF;
    IF NEW.deleted_at IS NULL THEN
        INSERT INTO fedis.post_tags
            SELECT NEW.id,fedis.extract_tags(coalesce(NEW.source_text,NEW.content_html));
    END IF;
    RETURN NULL;
END;
$$;

-- Older posts get their links in the background, the newest first. The cursor
-- is the last post done.
CREATE TABLE fedis.link_batches (
    author bigint PRIMARY KEY REFERENCES fedis.accounts,
    before_id bigint NOT NULL DEFAULT 9223372036854775807
);
REVOKE ALL ON fedis.link_batches FROM PUBLIC,fedis_runtime,fedis_operator;

-- Earlier versions never recorded whom they named. They link those of them
-- who are still mentioned. One post can add up to 64 earlier versions.
CREATE FUNCTION fedis.link_batch(job_id bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    batch fedis.link_batches;
    seen integer := 0;
    versions integer;
BEGIN
    IF NOT fedis.lock_job(job_id,token) THEN RAISE insufficient_privilege; END IF;
    SELECT b.* INTO STRICT batch FROM fedis.jobs j
        JOIN fedis.link_batches b ON b.author=j.work_id WHERE j.id=job_id AND j.kind='links';
    WHILE seen<64 LOOP
        -- An edit archives the version it finds. Let it finish first.
        SELECT id INTO batch.before_id FROM fedis.posts
        WHERE author_id=batch.author AND deleted_at IS NULL AND id<batch.before_id
        ORDER BY id DESC LIMIT 1 FOR NO KEY UPDATE;
        IF NOT FOUND THEN
            DELETE FROM fedis.link_batches WHERE author=batch.author;
            RETURN false;
        END IF;
        PERFORM fedis.link_names(batch.before_id);
        UPDATE fedis.post_revisions SET content_html=fedis.text_html(source_text,post_id)
        WHERE post_id=batch.before_id AND source_text IS NOT NULL;
        GET DIAGNOSTICS versions = ROW_COUNT;
        seen := seen+1+versions;
    END LOOP;
    UPDATE fedis.link_batches SET before_id=batch.before_id WHERE author=batch.author;
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION fedis.link_batch(bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.link_batch(bigint,bigint) TO fedis_runtime;

-- Everything else in these functions stays. An anchor that is missing or
-- not unique stops the migration.
DO $$
DECLARE
    edit record;
    definition text;
    plain CONSTANT text := $a$    html := replace(replace(replace(replace(replace(source,
        '&','&amp;'),'<','&lt;'),'>','&gt;'),'"','&quot;'),'''','&#39;');
    html := '<p>' || regexp_replace(html, E'\\r\\n?|\\n', '<br>', 'g') || '</p>';
$a$;
BEGIN
    FOR edit IN SELECT * FROM (VALUES
        ('publish(bytea,text,text,text,boolean,text,text,bigint[],bigint,bigint,text,jsonb,jsonb)',plain,
            E'    html := fedis.text_html(source,NULL);\n'),
        ('edit_text_status(bigint,bytea,text)',plain,E'    html := fedis.text_html(source,NULL);\n'),
        ('edit_text_status(bigint,bytea,text)',$a$'content',html,$a$,
            $a$'content',(SELECT content_html FROM fedis.posts WHERE id=target),$a$),
        ('capture_people()',$a$mentioned=true WHERE NOT post_recipients.mentioned;
$a$,$a$mentioned=true WHERE NOT post_recipients.mentioned;
    IF strpos(p.source_text,'@')>0 THEN PERFORM fedis.link_names(p.id); END IF;
$a$),
        ('address_handles(bigint)',$a$    SELECT fedis.local_note(post,i.actor_uri) INTO note$a$,
            $a$    PERFORM fedis.link_names(post.id);
    SELECT * INTO post FROM fedis.posts WHERE id=post.id;
    SELECT fedis.local_note(post,i.actor_uri) INTO note$a$),
        -- An edit locks the post before this job. Give way to it, because it
        -- replaces the event anyway.
        ('finish_mention(bigint,bigint,text)',E'BEGIN\n',$a$BEGIN
    PERFORM FROM fedis.posts p JOIN fedis.post_events e ON e.post_id=p.id
    JOIN fedis.jobs j ON j.work_id=e.id AND j.kind='expand'
    WHERE j.id=job FOR NO KEY UPDATE OF p NOWAIT;
$a$),
        -- Links alone change nothing that can be searched.
        ('search_post_change()',E'BEGIN\n',$a$BEGIN
    IF TG_OP='UPDATE' AND NEW.source_text IS NOT NULL
        AND ROW(NEW.author_id,NEW.boost_of_id,NEW.version,NEW.deleted_at,NEW.audience,NEW.source_text,NEW.spoiler_text)
        IS NOT DISTINCT FROM ROW(OLD.author_id,OLD.boost_of_id,OLD.version,OLD.deleted_at,OLD.audience,OLD.source_text,OLD.spoiler_text)
    THEN RETURN NULL; END IF;
$a$)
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

WITH backfill AS (
    INSERT INTO fedis.link_batches(author)
        SELECT id FROM fedis.accounts a WHERE kind='local'
            AND EXISTS (SELECT FROM fedis.posts WHERE author_id=a.id AND deleted_at IS NULL)
    RETURNING author
)
INSERT INTO fedis.jobs(kind,work_id) SELECT 'links',author FROM backfill;
