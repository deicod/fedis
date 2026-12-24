-- Decide from the log who learns that a post is gone. A client loads most posts
-- over REST, so what a connection has carried says little about what it shows.
ALTER TABLE fedis.live_changes ADD COLUMN previous_tags text[];

CREATE OR REPLACE FUNCTION fedis.live_size(c fedis.live_changes) RETURNS bigint
LANGUAGE sql IMMUTABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT 128::bigint + octet_length(c.event) + coalesce(octet_length(c.previous_audience),0)
        + 8::bigint * coalesce(cardinality(c.previous_recipients),0)
        + (SELECT coalesce(sum(octet_length(tag)),0)::bigint FROM unnest(c.previous_tags) tag)
$$;

-- Triggers run in the order of their names. This one still finds the tags that
-- refresh_tags is about to erase. Only public posts reach home through a tag.
CREATE OR REPLACE FUNCTION fedis.capture_live_change() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_OP='UPDATE' AND NEW.version=OLD.version THEN RETURN NULL; END IF;
    IF NEW.deleted_at IS NOT NULL THEN
        IF TG_OP='INSERT' THEN RETURN NULL; END IF;
        INSERT INTO fedis.live_changes(post_id,version,event,previous_audience,previous_recipients,previous_tags)
        VALUES (NEW.id,NEW.version,'delete',OLD.audience,
            ARRAY(SELECT account_id FROM fedis.post_recipients WHERE post_id=NEW.id ORDER BY account_id),
            ARRAY(SELECT tag FROM fedis.post_tags WHERE post_id=NEW.id AND OLD.audience='public' ORDER BY tag));
    ELSE
        INSERT INTO fedis.live_changes(post_id,version,event)
        VALUES (NEW.id,NEW.version,CASE WHEN TG_OP='INSERT' THEN 'create' ELSE 'edit' END);
    END IF;
    RETURN NULL;
END;
$$;

-- The IDs that a deletion takes away from a subscription. The post comes first,
-- then its boosts, which stay in the table and keep their audience. An empty
-- array suppresses the event. A missing row closes the subscription, because
-- the access has ended or the log no longer holds the change.
CREATE FUNCTION fedis.live_removals(digest bytea, wanted bigint, target bigint, revision bigint)
RETURNS TABLE(ids bigint[])
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT v.account_id AS actor,
            coalesce(f.allowed,f.role IN ('manager','owner')) AS followers_ok,
            coalesce(d.allowed,d.role IN ('manager','owner')) AS direct_ok
        FROM fedis.verify_token(digest) v
        JOIN fedis.user_tokens t ON t.token_digest=digest
        JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=v.account_id
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_followers_only') f
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_direct') d
        WHERE v.scopes && ARRAY['read','read:statuses']
          AND (wanted IS NULL OR fedis.owns_list(digest,wanted))
        LIMIT 1
    ), change AS MATERIALIZED (
        SELECT c.post_id,c.previous_audience,c.previous_recipients,c.previous_tags
        FROM fedis.live_changes c
        WHERE c.post_id=target AND c.version=revision AND c.event='delete'
    ), gone AS (
        SELECT p.id,p.author_id,p.boost_of_id,c.previous_audience AS audience,
            c.previous_recipients AS recipients,c.previous_tags AS tags
        FROM change c JOIN fedis.posts p ON p.id=c.post_id
        UNION ALL
        -- Look up the few accounts the reader follows, not every boost.
        SELECT b.id,near.author_id,target,b.audience,NULL,NULL
        FROM change c
        CROSS JOIN (SELECT actor AS author_id FROM reader
              UNION ALL SELECT f.followed FROM reader r
              JOIN fedis.local_follows f ON f.follower=r.actor AND f.active) near
        CROSS JOIN LATERAL (SELECT p.id,p.audience FROM fedis.posts p
              WHERE p.boost_of_id=target AND p.author_id=near.author_id AND p.deleted_at IS NULL
              LIMIT 1) b
        WHERE EXISTS (SELECT FROM fedis.posts WHERE boost_of_id=target AND deleted_at IS NULL)
    ), eligible AS (
        SELECT g.id FROM gone g CROSS JOIN reader r
        CROSS JOIN LATERAL (SELECT
            g.author_id=r.actor AS own,
            r.actor=ANY(g.recipients) IS TRUE AS addressed,
            EXISTS (SELECT FROM fedis.local_follows
                WHERE follower=r.actor AND followed=g.author_id AND active) AS follows) x
        WHERE CASE g.audience
                WHEN 'public' THEN true
                WHEN 'unlisted' THEN true
                WHEN 'followers' THEN r.followers_ok AND (x.own OR x.addressed OR x.follows)
                WHEN 'direct' THEN r.direct_ok AND (x.own OR x.addressed) AND wanted IS NULL
                WHEN 'limited' THEN r.direct_ok AND (x.own OR x.addressed) AND wanted IS NULL
                ELSE false END
          AND CASE WHEN wanted IS NULL THEN x.own OR x.addressed OR (
                NOT EXISTS (SELECT FROM fedis.list_members m JOIN fedis.lists l ON l.id=m.list_id
                    WHERE m.owner_id=r.actor AND m.author_id=g.author_id AND l.exclusive)
                AND (x.follows OR (fedis.discoverable_by(g.author_id,r.actor)
                    AND EXISTS (SELECT FROM fedis.tag_follows h
                        WHERE h.account_id=r.actor AND h.tag=ANY(g.tags)))))
              ELSE x.follows AND EXISTS (SELECT FROM fedis.list_members m
                    WHERE m.owner_id=r.actor AND m.list_id=wanted AND m.author_id=g.author_id) END
          -- Neither side of a boost may have hidden the post from the reader.
          AND NOT EXISTS (
              SELECT FROM (SELECT g.author_id AS id UNION ALL
                  SELECT o.author_id FROM fedis.posts o WHERE o.id=g.boost_of_id) party
              WHERE NOT EXISTS (SELECT FROM fedis.effective_accounts a WHERE a.id=party.id AND NOT a.suspended)
                 OR EXISTS (SELECT FROM fedis.local_blocks b
                     WHERE (b.blocker,b.blocked) IN ((r.actor,party.id),(party.id,r.actor))))
    )
    SELECT ARRAY(SELECT e.id FROM eligible e ORDER BY e.id<>target,e.id)
    FROM reader r CROSS JOIN change c;
END;
REVOKE ALL ON FUNCTION fedis.live_removals(bytea,bigint,bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.live_removals(bytea,bigint,bigint,bigint) TO fedis_runtime;

-- Only creates and edits still ask here, so nothing about deletions remains.
DROP FUNCTION fedis.live_view(bytea,bigint,bigint,bigint);
CREATE FUNCTION fedis.live_view(digest bytea, wanted bigint, target bigint, revision bigint)
RETURNS TABLE(member bigint, author bigint, audience_name text,
    viewer bigint, addressed boolean, following boolean, blocked boolean,
    followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT v.account_id, t.membership_id
        FROM fedis.verify_token(digest) v
        JOIN fedis.user_tokens t ON t.token_digest=digest
        WHERE v.scopes && ARRAY['read','read:statuses']
          AND (wanted IS NULL OR fedis.owns_list(digest,wanted))
    ), eligible AS (
        SELECT p.id
        FROM reader r JOIN fedis.posts p ON p.id=target AND p.version=revision AND p.deleted_at IS NULL
        JOIN fedis.effective_accounts a ON a.id=p.author_id AND NOT a.suspended
        WHERE NOT EXISTS (SELECT FROM fedis.local_blocks b
            WHERE (b.blocker,b.blocked) IN ((r.account_id,p.author_id),(p.author_id,r.account_id)))
        AND fedis.include_reply(p,r.account_id,wanted,false,digest)
        AND CASE WHEN wanted IS NULL THEN
            p.author_id=r.account_id OR (
                NOT EXISTS (SELECT FROM fedis.list_members m JOIN fedis.lists l ON l.id=m.list_id
                    WHERE m.owner_id=r.account_id AND m.author_id=p.author_id AND l.exclusive)
                AND (EXISTS (SELECT FROM fedis.local_follows f WHERE f.follower=r.account_id
                            AND f.followed=p.author_id AND f.active)
                    OR (fedis.discoverable_by(p.author_id,r.account_id) AND p.audience='public'
                        AND EXISTS (SELECT FROM fedis.post_tags t JOIN fedis.tag_follows h USING(tag)
                            WHERE t.post_id=p.id AND h.account_id=r.account_id))))
        ELSE p.audience IN ('public','unlisted','followers')
            AND EXISTS (SELECT FROM fedis.list_members m JOIN fedis.local_follows f
                ON f.follower=m.owner_id AND f.followed=m.author_id AND f.active
                WHERE m.owner_id=r.account_id AND m.list_id=wanted AND m.author_id=p.author_id)
        END
    )
    SELECT r.membership_id,s.author,s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
        s.followers_access,s.direct_access,s.payload
    FROM reader r LEFT JOIN eligible e ON true
    LEFT JOIN LATERAL fedis.status_batch(ARRAY[e.id],digest) s ON e.id IS NOT NULL;
END;
REVOKE ALL ON FUNCTION fedis.live_view(bytea,bigint,bigint,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.live_view(bytea,bigint,bigint,bigint) TO fedis_runtime;

-- A process need not load the former recipients any more. It only learns what
-- has changed and asks above who may hear of it.
DROP FUNCTION fedis.read_live_batch(bigint);
CREATE FUNCTION fedis.read_live_batch(cursor_position bigint)
RETURNS TABLE(head bigint, change_id bigint, target bigint, version bigint, event text, recipient_id bigint)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT last_position,c.id,coalesce(c.post_id,c.inbox_id),c.version,c.event,c.recipient_id
    FROM fedis.live_counter LEFT JOIN fedis.live_changes c ON c.batch_position=cursor_position+1
$$;
REVOKE ALL ON FUNCTION fedis.read_live_batch(bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.read_live_batch(bigint) TO fedis_runtime;
