CREATE TABLE fedis.post_tags (
    post_id bigint NOT NULL REFERENCES fedis.posts ON DELETE CASCADE,
    tag text COLLATE "C" NOT NULL,
    PRIMARY KEY (post_id,tag)
);
CREATE INDEX tag_feed ON fedis.post_tags(tag,post_id DESC);
CREATE TABLE fedis.tag_follows (
    account_id bigint NOT NULL REFERENCES fedis.accounts ON DELETE CASCADE,
    tag text COLLATE "C" NOT NULL,
    PRIMARY KEY (account_id,tag)
);
REVOKE ALL ON fedis.post_tags, fedis.tag_follows FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.fold_tag(body text) RETURNS text
LANGUAGE sql IMMUTABLE STRICT SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT normalize(casefold(normalize(body,NFKC) COLLATE pg_unicode_fast),NFC);
END;
REVOKE ALL ON FUNCTION fedis.fold_tag(text) FROM PUBLIC;

CREATE FUNCTION fedis.tag_name(raw text) RETURNS text
LANGUAGE sql IMMUTABLE STRICT SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT name FROM (SELECT fedis.fold_tag(raw) AS name) n
    WHERE name COLLATE pg_unicode_fast ~ '^[[:alnum:]_]{1,100}$'
      AND name COLLATE pg_unicode_fast ~ '[[:alpha:]]';
END;
REVOKE ALL ON FUNCTION fedis.tag_name(text) FROM PUBLIC;

CREATE FUNCTION fedis.extract_tags(body text) RETURNS SETOF text
LANGUAGE sql IMMUTABLE STRICT SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT DISTINCT m[1] COLLATE "C"
    FROM regexp_matches(fedis.fold_tag(body) COLLATE pg_unicode_fast,
        '(?<![[:alnum:]_#&])#([[:alnum:]_]+)', 'g') m
    WHERE fedis.tag_name(m[1]) IS NOT NULL;
END;
REVOKE ALL ON FUNCTION fedis.extract_tags(text) FROM PUBLIC;

INSERT INTO fedis.post_tags
    SELECT p.id,t FROM fedis.posts p
    CROSS JOIN LATERAL fedis.extract_tags(coalesce(p.source_text,p.content_html)) t
    WHERE p.deleted_at IS NULL;

CREATE FUNCTION fedis.refresh_tags() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_OP='UPDATE' THEN
        DELETE FROM fedis.post_tags WHERE post_id=NEW.id;
    END IF;
    IF NEW.deleted_at IS NULL THEN
        INSERT INTO fedis.post_tags
            SELECT NEW.id,fedis.extract_tags(coalesce(NEW.source_text,NEW.content_html));
    END IF;
    RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION fedis.refresh_tags() FROM PUBLIC;
CREATE TRIGGER refresh_tags AFTER INSERT OR UPDATE OF source_text,content_html,deleted_at
    ON fedis.posts FOR EACH ROW EXECUTE FUNCTION fedis.refresh_tags();

CREATE FUNCTION fedis.change_tag_follow(digest bytea, raw text, adding boolean)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    name text := fedis.tag_name(raw);
    actor bigint;
    person bigint;
    member bigint;
BEGIN
    SELECT m.account_id,m.user_id,m.id INTO actor,person,member
    FROM fedis.user_tokens t
    JOIN fedis.oauth_applications a ON a.id=t.application_id
    JOIN fedis.account_memberships m ON m.id=t.membership_id
    JOIN fedis.users u ON u.id=m.user_id
    JOIN fedis.accounts p ON p.id=m.account_id
    WHERE t.token_digest=digest AND t.grant_generation=a.grant_generation
      AND u.state='active' AND NOT p.suspended AND t.scopes <@ a.scopes
      AND t.scopes && ARRAY['write','write:follows','follow']
    FOR SHARE;
    IF NOT FOUND OR NOT EXISTS (
        SELECT FROM fedis.permission_inputs(person,member,actor,'manage_follows')
        WHERE coalesce(allowed,role IN ('manager','owner'))
    ) THEN RETURN NULL; END IF;
    IF name IS NULL THEN RETURN ''; END IF;
    IF adding THEN
        INSERT INTO fedis.tag_follows VALUES (actor,name) ON CONFLICT DO NOTHING;
    ELSE
        DELETE FROM fedis.tag_follows WHERE account_id=actor AND tag=name;
    END IF;
    RETURN name;
END;
$$;
REVOKE ALL ON FUNCTION fedis.change_tag_follow(bytea,text,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.change_tag_follow(bytea,text,boolean) TO fedis_runtime;

DROP FUNCTION fedis.feed_page(bytea,bigint,bigint,boolean,integer,bigint,text);
CREATE FUNCTION fedis.feed_page(digest bytea, lo bigint, hi bigint, newer boolean,
    amount integer, target bigint, origin text, hashtag text)
RETURNS TABLE(candidate bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT v.account_id AS actor, coalesce(f.allowed,f.role IN ('manager','owner')) AS followers_ok
        FROM fedis.verify_token(digest) v
        JOIN fedis.user_tokens t ON t.token_digest=digest
        JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=v.account_id
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_followers_only') f
        WHERE v.scopes && ARRAY['read','read:statuses']
        UNION ALL SELECT NULL::bigint,false WHERE digest IS NULL
    ), batch AS MATERIALIZED (
        SELECT p.id FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id CROSS JOIN reader r
        WHERE p.deleted_at IS NULL AND p.id>lo AND (hi IS NULL OR p.id<hi)
          AND (hashtag IS NULL OR (p.audience='public' AND EXISTS (
              SELECT FROM fedis.post_tags t WHERE t.post_id=p.id AND t.tag=fedis.tag_name(hashtag))))
          AND NOT a.suspended AND a.kind IN ('local','remote') AND (origin IS NULL OR a.kind=origin)
          AND NOT EXISTS (SELECT FROM fedis.local_blocks b
              WHERE (b.blocker,b.blocked) IN ((r.actor,a.id),(a.id,r.actor)))
          AND ((target IS NULL AND p.audience='public') OR
               (p.author_id=target AND (p.audience IN ('public','unlisted') OR
                  (p.audience='followers' AND r.followers_ok AND
                     (r.actor=target OR EXISTS (SELECT FROM fedis.local_follows
                         WHERE follower=r.actor AND followed=target AND active)
                      OR EXISTS (SELECT FROM fedis.post_recipients
                         WHERE post_id=p.id AND account_id=r.actor))))))
        ORDER BY CASE WHEN newer THEN p.id END, p.id DESC
        LIMIT CASE WHEN amount BETWEEN 1 AND 40 THEN amount ELSE 0 END
    )
    SELECT s.* FROM fedis.status_batch(ARRAY(SELECT id FROM batch),digest) s
    ORDER BY CASE WHEN newer THEN s.post_id END, s.post_id DESC;
END;
REVOKE ALL ON FUNCTION fedis.feed_page(bytea,bigint,bigint,boolean,integer,bigint,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.feed_page(bytea,bigint,bigint,boolean,integer,bigint,text,text) TO fedis_runtime;

CREATE OR REPLACE FUNCTION fedis.home_page(digest bytea, lo bigint, hi bigint, newer boolean, amount integer)
RETURNS TABLE(candidate bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT account_id FROM fedis.verify_token(digest)
        WHERE scopes && ARRAY['read','read:statuses'] AND amount BETWEEN 1 AND 40
    ), hidden AS MATERIALIZED (
        SELECT DISTINCT m.author_id FROM reader r JOIN fedis.list_members m ON m.owner_id=r.account_id
        JOIN fedis.lists l ON l.id=m.list_id AND l.exclusive
    ), authors AS (
        SELECT account_id AS id, NULL::bigint AS through_id FROM reader
        UNION ALL
        SELECT followed, CASE WHEN NOT a.pull AND f.home_generation=a.generation
                              THEN f.missing_through END
        FROM reader r JOIN fedis.local_follows f ON f.follower=r.account_id
        LEFT JOIN fedis.home_authors a ON a.author=f.followed
        WHERE f.active AND NOT EXISTS (SELECT FROM hidden WHERE author_id=f.followed)
    ), tagged AS MATERIALIZED (
        SELECT recent.id FROM reader r JOIN fedis.tag_follows f USING(account_id)
        CROSS JOIN LATERAL (
            SELECT p.id FROM fedis.post_tags t JOIN fedis.posts p ON p.id=t.post_id
            WHERE t.tag=f.tag AND p.audience='public' AND p.deleted_at IS NULL
              AND t.post_id>lo AND (hi IS NULL OR t.post_id<hi)
              AND NOT EXISTS (SELECT FROM hidden WHERE author_id=p.author_id)
            ORDER BY CASE WHEN newer THEN t.post_id END, t.post_id DESC LIMIT amount
        ) recent
    ), candidates AS (
        SELECT id FROM tagged
        UNION
        SELECT h.post_id AS id FROM reader r JOIN fedis.home_entries h USING(account_id)
        JOIN fedis.posts cached ON cached.id=h.post_id
        WHERE NOT EXISTS (SELECT FROM hidden WHERE author_id=cached.author_id)
          AND h.post_id>lo AND (hi IS NULL OR h.post_id<hi)
        UNION
        SELECT recent.id FROM authors a CROSS JOIN LATERAL (
            SELECT p.id FROM fedis.posts p
            WHERE (a.through_id IS NULL OR a.through_id>lo)
              AND p.id<=coalesce(a.through_id,9223372036854775807)
              AND p.author_id=a.id AND p.deleted_at IS NULL
              AND p.id>lo AND (hi IS NULL OR p.id<hi)
            ORDER BY CASE WHEN newer THEN p.id END, p.id DESC LIMIT amount
        ) recent
    ), batch AS MATERIALIZED (
        SELECT id FROM candidates
        ORDER BY CASE WHEN newer THEN id END, id DESC LIMIT amount
    )
    SELECT b.id,s.author,s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
           s.followers_access,s.direct_access,s.payload
    FROM batch b LEFT JOIN fedis.status_batch(ARRAY(SELECT id FROM batch),digest) s
      ON s.post_id=b.id AND (s.author=s.viewer OR s.following OR b.id IN (SELECT id FROM tagged))
    ORDER BY CASE WHEN newer THEN b.id END, b.id DESC;
END;
REVOKE ALL ON FUNCTION fedis.home_page(bytea,bigint,bigint,boolean,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.home_page(bytea,bigint,bigint,boolean,integer) TO fedis_runtime;
