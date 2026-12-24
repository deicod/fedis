-- Fill home, lists and public feeds from a window of candidates. So far a feed
-- looked at as many candidates as the page has posts. After eight such batches
-- without a visible one the page was empty and seemed to be the end.

-- Few posts of one origin can hide among many of the other. NULL is remote,
-- because functions use the row type and PostgreSQL accepts no default here.
ALTER TABLE fedis.posts ADD COLUMN local boolean;
UPDATE fedis.posts p SET local=true FROM fedis.accounts a WHERE a.id=p.author_id AND a.kind='local';
CREATE FUNCTION fedis.mark_local() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    NEW.local := EXISTS (SELECT FROM fedis.accounts WHERE id=NEW.author_id AND kind='local');
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION fedis.mark_local() FROM PUBLIC;
CREATE TRIGGER mark_local BEFORE INSERT ON fedis.posts
FOR EACH ROW EXECUTE FUNCTION fedis.mark_local();
CREATE INDEX local_posts ON fedis.posts(id DESC)
    WHERE deleted_at IS NULL AND audience='public' AND local;
CREATE INDEX remote_posts ON fedis.posts(id DESC)
    WHERE deleted_at IS NULL AND audience='public' AND local IS NOT TRUE;
ANALYZE fedis.posts(local);

-- Who may read which of these posts, without building any JSON. A discoverable
-- post may appear in front of people who do not follow its author.
CREATE FUNCTION fedis.readable_posts(targets bigint[], digest bytea, required_scope text)
RETURNS TABLE(post_id bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean,
    discoverable boolean)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        -- There is one reader. Without LIMIT the planner expects a million.
        SELECT m.account_id AS actor,
            coalesce(f.allowed,f.role IN ('manager','owner')) AS followers_ok,
            coalesce(d.allowed,d.role IN ('manager','owner')) AS direct_ok
        FROM fedis.verify_token(digest) v
        JOIN fedis.user_tokens t ON t.token_digest=digest
        JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=v.account_id
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_followers_only') f
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_direct') d
        WHERE v.scopes && ARRAY['read',required_scope]
        UNION ALL
        SELECT NULL::bigint,false,false WHERE digest IS NULL
        LIMIT 1
    ), authors AS MATERIALIZED (
        SELECT DISTINCT a.id,
            CASE WHEN a.kind='remote' THEN fedis.origin_host(i.actor_uri) END AS host
        FROM fedis.posts p LEFT JOIN fedis.posts original ON original.id=p.boost_of_id
        JOIN fedis.accounts a ON a.id IN (p.author_id,original.author_id)
        JOIN fedis.account_ids i ON i.id=a.id
        WHERE p.id=ANY(targets) AND NOT a.suspended
    ), origins AS MATERIALIZED (
        SELECT host,r.suspended,r.silenced FROM (SELECT DISTINCT host FROM authors WHERE host IS NOT NULL) h
        CROSS JOIN LATERAL fedis.domain_limits(host) r
    ), known AS MATERIALIZED (
        SELECT a.id,r.*,
            EXISTS (SELECT FROM fedis.local_follows
                    WHERE follower=r.actor AND followed=a.id AND active) AS follows,
            EXISTS (SELECT FROM fedis.local_blocks b
                    WHERE (b.blocker,b.blocked) IN ((r.actor,a.id),(a.id,r.actor))) AS denied,
            coalesce(o.silenced,false) OR EXISTS (SELECT FROM fedis.account_decisions d
                WHERE d.account_id=a.id AND d.action='silence' AND d.reversed_at IS NULL) AS silenced
        FROM authors a CROSS JOIN reader r LEFT JOIN origins o USING(host)
        WHERE o.suspended IS NOT TRUE
    ), allowed AS MATERIALIZED (
        SELECT k.*, NOT k.silenced OR k.follows OR k.id IS NOT DISTINCT FROM k.actor AS discoverable
        FROM known k WHERE NOT k.denied
    ), facts AS (
        SELECT p.id,p.author_id,p.audience,a.actor,a.follows,a.denied,a.followers_ok,a.direct_ok,
            EXISTS (SELECT FROM fedis.post_recipients
                    WHERE post_id=p.id AND account_id=a.actor) AS recipient,
            a.discoverable AS own_reach,
            a.discoverable AND (p.boost_of_id IS NULL OR owner.discoverable) AS reach
        FROM fedis.posts p JOIN allowed a ON a.id=p.author_id
        LEFT JOIN fedis.posts original ON original.id=p.boost_of_id AND original.deleted_at IS NULL
            AND original.boost_of_id IS NULL AND original.audience IN ('public','unlisted')
        LEFT JOIN allowed owner ON owner.id=original.author_id
        WHERE p.id=ANY(targets) AND p.deleted_at IS NULL
          AND (p.boost_of_id IS NULL OR owner.id IS NOT NULL)
    )
    SELECT id,author_id,audience,actor,recipient,follows,denied,followers_ok,direct_ok,reach
    FROM facts
    WHERE (required_scope<>'read:search' OR own_reach) AND CASE audience
        WHEN 'public' THEN true
        WHEN 'unlisted' THEN true
        WHEN 'followers' THEN followers_ok AND (actor=author_id OR recipient OR follows)
        WHEN 'direct' THEN direct_ok AND (actor=author_id OR recipient)
        WHEN 'limited' THEN direct_ok AND (actor=author_id OR recipient)
        ELSE false END;
END;
REVOKE ALL ON FUNCTION fedis.readable_posts(bigint[],bytea,text) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.visible_posts(targets bigint[], digest bytea, required_scope text)
RETURNS TABLE(post_id bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean,
    payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT r.post_id,r.author,r.audience_name,r.viewer,r.addressed,r.following,r.blocked,
        r.followers_access,r.direct_access,
        json_build_object('id',p.id::text,'uri',p.object_uri,'url',p.url,
            'account',json_build_object('id',p.author_id::text,'username',a.username),
            'created_at',p.published_at,'edited_at',p.edited_at,'content',p.content_html,
            'spoiler_text',p.spoiler_text,
            'sensitive',p.sensitive OR fedis.media_sensitive(p.author_id,p.id,p.version),
            'language',p.language)::text
    FROM fedis.readable_posts(targets,digest,required_scope) r
    JOIN fedis.posts p ON p.id=r.post_id JOIN fedis.accounts a ON a.id=p.author_id;
END;

-- Every post that answers nobody and each reply that belongs in home or, with
-- a list given, in that list
CREATE FUNCTION fedis.wanted_replies(targets bigint[], reader bigint, wanted bigint, skip boolean,
    digest bytea)
RETURNS SETOF bigint LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH items AS MATERIALIZED (
        SELECT p.id,p.reply_to_uri,p.reply_to_uri IS NULL OR (NOT skip AND wanted IS NULL AND (
            p.author_id=reader OR EXISTS (SELECT FROM fedis.post_recipients
                WHERE post_id=p.id AND account_id=reader))) AS welcome
        FROM fedis.posts p WHERE p.id=ANY(targets)
    ), parents AS MATERIALIZED (
        -- Look up the author first. Most replies in a row answer strangers.
        SELECT parent.id,parent.object_uri
        FROM (SELECT DISTINCT reply_to_uri FROM items WHERE NOT welcome AND NOT skip) i
        JOIN fedis.posts parent ON parent.object_uri=i.reply_to_uri
        LEFT JOIN fedis.lists l ON l.id=wanted AND l.owner_id=reader
        WHERE CASE
            WHEN wanted IS NOT NULL AND l.replies_policy='list' THEN EXISTS (
                SELECT FROM fedis.list_members m
                WHERE m.owner_id=reader AND m.list_id=wanted AND m.author_id=parent.author_id)
            WHEN wanted IS NULL OR l.replies_policy='followed' THEN
                (wanted IS NULL AND parent.author_id=reader) OR EXISTS (
                    SELECT FROM fedis.local_follows
                    WHERE follower=reader AND followed=parent.author_id AND active)
            ELSE false END
    )
    SELECT id FROM items WHERE welcome OR reply_to_uri IN (
        SELECT parent.object_uri FROM parents parent
        JOIN fedis.readable_posts(ARRAY(SELECT id FROM parents),digest,'read:statuses') r
          ON r.post_id=parent.id);
END;
REVOKE ALL ON FUNCTION fedis.wanted_replies(bigint[],bigint,bigint,boolean,bytea) FROM PUBLIC;

-- Live events ask for one post at a time.
CREATE OR REPLACE FUNCTION fedis.include_reply(p fedis.posts, reader bigint, wanted bigint, skip boolean, digest bytea)
RETURNS boolean LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN p.reply_to_uri IS NULL
    OR EXISTS (SELECT FROM fedis.wanted_replies(ARRAY[p.id],reader,wanted,skip,digest));

-- Take the first posts of a window that belong in a feed. The window lists its
-- candidates in reading order. If it is full and the page is not, the last row
-- names its last candidate, so that the next window begins there. Boosts of the
-- originals in seen are already on the page.
CREATE FUNCTION fedis.fill_page(targets bigint[], span integer, digest bytea, amount integer, feed text,
    list bigint, skip boolean, no_boosts boolean, no_quotes boolean, seen bigint[])
RETURNS TABLE(candidate bigint, order_id bigint, author bigint, audience_name text, viewer bigint,
    addressed boolean, following boolean, blocked boolean, followers_access boolean,
    direct_access boolean, payload text, more boolean)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH fitting AS MATERIALIZED (
        SELECT p.id,p.boost_of_id,c.place,r.viewer
        FROM fedis.readable_posts(targets,digest,'read:statuses') r
        JOIN unnest(targets) WITH ORDINALITY c(id,place) ON c.id=r.post_id
        JOIN fedis.posts p ON p.id=r.post_id
        WHERE CASE feed
            WHEN 'public' THEN r.discoverable
            WHEN 'list' THEN r.following
            WHEN 'home' THEN r.author=r.viewer OR r.following OR (
                p.audience='public' AND r.discoverable AND EXISTS (
                    SELECT FROM fedis.post_tags t JOIN fedis.tag_follows f USING(tag)
                    WHERE t.post_id=p.id AND f.account_id=r.viewer))
            ELSE feed='profile' END
          AND (p.boost_of_id IS NULL OR NOT (no_boosts OR p.boost_of_id=ANY(seen)))
          AND NOT (no_quotes AND EXISTS (
              SELECT FROM fedis.post_quotes q WHERE q.post_id IN (p.id,p.boost_of_id)))
    ), page AS MATERIALIZED (
        SELECT id,place FROM (
            -- Keep the first boost of each original.
            SELECT DISTINCT ON (coalesce(boost_of_id,-id)) id,place FROM fitting
            WHERE feed NOT IN ('home','list') OR id IN (SELECT fedis.wanted_replies(
                ARRAY(SELECT id FROM fitting),(SELECT min(viewer) FROM fitting),list,skip,digest))
            ORDER BY coalesce(boost_of_id,-id),place
        ) once ORDER BY place LIMIT amount
    ), marked AS (
        SELECT id,place FROM page
        UNION
        SELECT targets[span],span WHERE cardinality(targets)=span AND (SELECT count(*) FROM page)<amount
    )
    SELECT m.id,coalesce(p.boost_of_id,p.id),s.author,s.audience_name,s.viewer,s.addressed,
        s.following,s.blocked,s.followers_access,s.direct_access,s.payload,
        cardinality(targets)=span OR (SELECT count(*) FROM page)=amount
    FROM marked m JOIN fedis.posts p ON p.id=m.id
    LEFT JOIN fedis.status_batch(ARRAY(SELECT id FROM page),digest) s ON s.post_id=m.id
    ORDER BY m.place;
END;
REVOKE ALL ON FUNCTION fedis.fill_page(bigint[],integer,bytea,integer,text,bigint,boolean,boolean,boolean,bigint[])
    FROM PUBLIC;

DROP FUNCTION fedis.feed_page(bytea,bigint,bigint,boolean,integer,bigint,text,text,boolean,boolean,boolean,boolean);
CREATE FUNCTION fedis.feed_page(digest bytea, lo bigint, hi bigint, newer boolean, amount integer,
    span integer, seen bigint[], target bigint, origin text, hashtag text,
    no_replies boolean, only_media boolean, no_boosts boolean, no_quotes boolean)
RETURNS TABLE(candidate bigint, order_id bigint, author bigint, audience_name text, viewer bigint,
    addressed boolean, following boolean, blocked boolean, followers_access boolean,
    direct_access boolean, payload text, more boolean)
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
        LIMIT 1
    ), batch AS MATERIALIZED (
        (SELECT p.id FROM fedis.posts p
        WHERE hashtag IS NULL AND p.deleted_at IS NULL AND p.id>lo AND (hi IS NULL OR p.id<hi)
          AND (origin IS NULL OR origin<>'local' OR p.local)
          AND (origin IS NULL OR origin<>'remote' OR p.local IS NOT TRUE)
          AND (NOT no_replies OR p.answers_others IS NOT TRUE) AND (NOT only_media OR p.has_media)
          AND (NOT no_boosts OR p.boost_of_id IS NULL)
          AND (NOT no_quotes OR NOT EXISTS (
              SELECT FROM fedis.post_quotes q WHERE q.post_id IN (p.id,p.boost_of_id)))
          AND (target IS NOT NULL OR p.audience='public')
          AND (target IS NULL OR (p.author_id=target AND (p.audience IN ('public','unlisted') OR
              (p.audience='followers' AND EXISTS (SELECT FROM reader r WHERE r.followers_ok AND
                  (r.actor=target OR EXISTS (SELECT FROM fedis.local_follows
                      WHERE follower=r.actor AND followed=target AND active)
                   OR EXISTS (SELECT FROM fedis.post_recipients
                      WHERE post_id=p.id AND account_id=r.actor)))))))
        ORDER BY CASE WHEN newer THEN p.id END, p.id DESC
        LIMIT CASE WHEN amount BETWEEN 1 AND 40 THEN span ELSE 0 END)
        UNION ALL
        -- Begin with the tag, or a rare one would cost a walk through all posts.
        -- Boosts have no tags.
        (SELECT t.post_id FROM fedis.post_tags t JOIN fedis.posts p ON p.id=t.post_id
        WHERE t.tag=fedis.tag_name(hashtag) AND t.post_id>lo AND (hi IS NULL OR t.post_id<hi)
          AND p.deleted_at IS NULL AND p.audience='public'
          AND (origin IS NULL OR p.local IS TRUE=(origin='local'))
          AND (NOT no_quotes OR NOT EXISTS (
              SELECT FROM fedis.post_quotes q WHERE q.post_id=p.id))
        ORDER BY CASE WHEN newer THEN t.post_id END, t.post_id DESC
        LIMIT CASE WHEN amount BETWEEN 1 AND 40 THEN span ELSE 0 END)
    )
    SELECT * FROM fedis.fill_page(
        ARRAY(SELECT id FROM batch ORDER BY CASE WHEN newer THEN id END,id DESC),span,digest,amount,
        CASE WHEN target IS NULL THEN 'public' ELSE 'profile' END,NULL,false,false,false,seen);
END;
REVOKE ALL ON FUNCTION fedis.feed_page(bytea,bigint,bigint,boolean,integer,integer,bigint[],bigint,text,text,boolean,boolean,boolean,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.feed_page(bytea,bigint,bigint,boolean,integer,integer,bigint[],bigint,text,text,boolean,boolean,boolean,boolean) TO fedis_runtime;

DROP FUNCTION fedis.list_page(bytea,bigint,bigint,boolean,integer,bigint);
CREATE FUNCTION fedis.list_page(digest bytea, lo bigint, hi bigint, newer boolean, amount integer,
    span integer, seen bigint[], no_boosts boolean, no_quotes boolean, target bigint)
RETURNS TABLE(candidate bigint, order_id bigint, author bigint, audience_name text, viewer bigint,
    addressed boolean, following boolean, blocked boolean, followers_access boolean,
    direct_access boolean, payload text, more boolean)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH batch AS MATERIALIZED (
        SELECT recent.id FROM fedis.verify_token(digest) v
        JOIN fedis.list_members m ON m.owner_id=v.account_id AND m.list_id=target
        JOIN fedis.local_follows f ON f.follower=m.owner_id AND f.followed=m.author_id AND f.active
        CROSS JOIN LATERAL (
            SELECT p.id FROM fedis.posts p WHERE p.author_id=m.author_id AND p.deleted_at IS NULL
              AND p.audience IN ('public','unlisted','followers')
              AND p.id>lo AND (hi IS NULL OR p.id<hi)
            ORDER BY CASE WHEN newer THEN p.id END, p.id DESC LIMIT span
        ) recent
        WHERE v.scopes && ARRAY['read','read:statuses'] AND amount BETWEEN 1 AND 40
        ORDER BY CASE WHEN newer THEN recent.id END, recent.id DESC LIMIT span
    )
    SELECT * FROM fedis.fill_page(
        ARRAY(SELECT id FROM batch ORDER BY CASE WHEN newer THEN id END,id DESC),span,digest,amount,
        'list',target,false,no_boosts,no_quotes,seen);
END;
REVOKE ALL ON FUNCTION fedis.list_page(bytea,bigint,bigint,boolean,integer,integer,bigint[],boolean,boolean,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.list_page(bytea,bigint,bigint,boolean,integer,integer,bigint[],boolean,boolean,bigint) TO fedis_runtime;

DROP FUNCTION fedis.home_page(bytea,bigint,bigint,boolean,integer,boolean);
CREATE FUNCTION fedis.home_page(digest bytea, lo bigint, hi bigint, newer boolean, amount integer,
    span integer, seen bigint[], no_boosts boolean, no_quotes boolean, skip boolean)
RETURNS TABLE(candidate bigint, order_id bigint, author bigint, audience_name text, viewer bigint,
    addressed boolean, following boolean, blocked boolean, followers_access boolean,
    direct_access boolean, payload text, more boolean)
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
    ), candidates AS (
        SELECT recent.id FROM reader r JOIN fedis.tag_follows f USING(account_id)
        CROSS JOIN LATERAL (
            SELECT p.id FROM fedis.post_tags t JOIN fedis.posts p ON p.id=t.post_id
            WHERE t.tag=f.tag AND p.audience='public' AND p.deleted_at IS NULL
              AND t.post_id>lo AND (hi IS NULL OR t.post_id<hi)
              AND NOT EXISTS (SELECT FROM hidden WHERE author_id=p.author_id)
            ORDER BY CASE WHEN newer THEN t.post_id END, t.post_id DESC LIMIT span
        ) recent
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
            ORDER BY CASE WHEN newer THEN p.id END, p.id DESC LIMIT span
        ) recent
    ), batch AS MATERIALIZED (
        SELECT id FROM candidates
        ORDER BY CASE WHEN newer THEN id END, id DESC LIMIT span
    )
    SELECT * FROM fedis.fill_page(
        ARRAY(SELECT id FROM batch ORDER BY CASE WHEN newer THEN id END,id DESC),span,digest,amount,
        'home',NULL,skip,no_boosts,no_quotes,seen);
END;
REVOKE ALL ON FUNCTION fedis.home_page(bytea,bigint,bigint,boolean,integer,integer,bigint[],boolean,boolean,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.home_page(bytea,bigint,bigint,boolean,integer,integer,bigint[],boolean,boolean,boolean) TO fedis_runtime;

DROP FUNCTION fedis.home_original_page(bytea,bigint,bigint,boolean,integer,boolean,bigint,bigint);
CREATE FUNCTION fedis.home_original_page(digest bytea, lo bigint, hi bigint, newer boolean, amount integer,
    span integer, seen bigint[], no_boosts boolean, no_quotes boolean, skip boolean, lo_order bigint, hi_order bigint)
RETURNS TABLE(candidate bigint, order_id bigint, author bigint, audience_name text, viewer bigint,
    addressed boolean, following boolean, blocked boolean, followers_access boolean,
    direct_access boolean, payload text, more boolean)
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
    ), candidates AS (
        -- Tags belong to the Note itself, never to an Announce wrapper.
        SELECT recent.id,recent.id AS position FROM reader r JOIN fedis.tag_follows f USING(account_id)
        CROSS JOIN LATERAL (
            SELECT p.id FROM fedis.post_tags t JOIN fedis.posts p ON p.id=t.post_id
            WHERE t.tag=f.tag AND p.audience='public' AND p.deleted_at IS NULL
              AND (t.post_id,t.post_id)>(lo_order,lo) AND (hi IS NULL OR (t.post_id,t.post_id)<(hi_order,hi))
              AND NOT EXISTS (SELECT FROM hidden WHERE author_id=p.author_id)
            ORDER BY CASE WHEN newer THEN t.post_id END, t.post_id DESC LIMIT span
        ) recent
        UNION
        SELECT p.id,coalesce(p.boost_of_id,p.id) FROM reader r JOIN fedis.home_entries h USING(account_id)
        JOIN fedis.posts p ON p.id=h.post_id
        WHERE NOT EXISTS (SELECT FROM hidden WHERE author_id=p.author_id)
          AND (coalesce(p.boost_of_id,p.id),p.id)>(lo_order,lo)
          AND (hi IS NULL OR (coalesce(p.boost_of_id,p.id),p.id)<(hi_order,hi))
        UNION
        SELECT recent.id,recent.position FROM authors a CROSS JOIN LATERAL (
            SELECT p.id,coalesce(p.boost_of_id,p.id) AS position FROM fedis.posts p
            -- Coverage and evictions still use storage IDs. Apply the
            -- timeline bounds independently before limiting each source.
            WHERE a.through_id IS DISTINCT FROM 0 AND p.id<=coalesce(a.through_id,9223372036854775807)
              AND p.author_id=a.id AND p.deleted_at IS NULL
              AND (coalesce(p.boost_of_id,p.id),p.id)>(lo_order,lo)
              AND (hi IS NULL OR (coalesce(p.boost_of_id,p.id),p.id)<(hi_order,hi))
            ORDER BY CASE WHEN newer THEN coalesce(p.boost_of_id,p.id) END,
                     CASE WHEN newer THEN p.id END, coalesce(p.boost_of_id,p.id) DESC,p.id DESC LIMIT span
        ) recent
    ), batch AS MATERIALIZED (
        SELECT id,position FROM candidates
        ORDER BY CASE WHEN newer THEN position END, CASE WHEN newer THEN id END,
                 position DESC,id DESC LIMIT span
    )
    SELECT * FROM fedis.fill_page(
        ARRAY(SELECT id FROM batch ORDER BY CASE WHEN newer THEN position END,
            CASE WHEN newer THEN id END,position DESC,id DESC),span,digest,amount,
        'home',NULL,skip,no_boosts,no_quotes,seen);
END;
REVOKE ALL ON FUNCTION fedis.home_original_page(bytea,bigint,bigint,boolean,integer,integer,bigint[],boolean,boolean,boolean,bigint,bigint) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.home_original_page(bytea,bigint,bigint,boolean,integer,integer,bigint[],boolean,boolean,boolean,bigint,bigint) TO fedis_runtime;
