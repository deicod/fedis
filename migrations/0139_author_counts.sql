-- A card used to count every follower, follow and public post of a local author
-- again. Keep the three totals with the account, as Mastodon does in
-- account_stats. An index alone still reads one entry for each of them. Remote
-- people have no row, because their own server counts. No row means zero.
CREATE TABLE fedis.account_counts (
    account_id bigint PRIMARY KEY REFERENCES fedis.accounts(id),
    followers bigint NOT NULL DEFAULT 0,
    following bigint NOT NULL DEFAULT 0,
    statuses bigint NOT NULL DEFAULT 0
);

-- Both run when the transaction commits. The totals are then the last rows it
-- locks, so a reply to a post cannot deadlock with the deletion of that post.
-- The owner runs them, because the login that commits may not write here.
CREATE FUNCTION fedis.count_status() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    -- A deleted post has no audience.
    change integer := (NEW.audience IS NOT DISTINCT FROM 'public')::integer
        - (OLD.audience IS NOT DISTINCT FROM 'public')::integer;
BEGIN
    IF change<>0 THEN
        INSERT INTO fedis.account_counts AS c(account_id,statuses)
        SELECT id,change FROM fedis.accounts
        WHERE id=coalesce(NEW.author_id,OLD.author_id) AND kind='local'
        ON CONFLICT (account_id) DO UPDATE SET statuses=c.statuses+excluded.statuses;
    END IF;
    RETURN NULL;
END
$$;

-- Only an active follow counts. Lock both ends in ID order.
CREATE FUNCTION fedis.count_follow() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    change integer := (NEW.active IS TRUE)::integer - (OLD.active IS TRUE)::integer;
    source bigint := coalesce(NEW.follower,OLD.follower);
BEGIN
    IF change<>0 THEN
        INSERT INTO fedis.account_counts AS c(account_id,followers,following)
        SELECT id,CASE WHEN id=source THEN 0 ELSE change END,CASE WHEN id=source THEN change ELSE 0 END
        FROM fedis.accounts WHERE id IN (source,coalesce(NEW.followed,OLD.followed)) AND kind='local'
        ORDER BY id
        ON CONFLICT (account_id) DO UPDATE SET followers=c.followers+excluded.followers,
            following=c.following+excluded.following;
    END IF;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.count_status(), fedis.count_follow() FROM PUBLIC;

-- Creating the triggers keeps writers out until the existing rows are counted.
CREATE CONSTRAINT TRIGGER count_status AFTER INSERT OR DELETE OR UPDATE OF audience ON fedis.posts
DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION fedis.count_status();
CREATE CONSTRAINT TRIGGER count_follow AFTER INSERT OR DELETE OR UPDATE OF active ON fedis.local_follows
DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION fedis.count_follow();
INSERT INTO fedis.account_counts
SELECT a.id,(SELECT count(*) FROM fedis.local_follows WHERE followed=a.id AND active),
    (SELECT count(*) FROM fedis.local_follows WHERE follower=a.id AND active),
    (SELECT count(*) FROM fedis.posts WHERE author_id=a.id AND deleted_at IS NULL AND audience='public')
FROM fedis.accounts a WHERE a.kind='local';

CREATE OR REPLACE FUNCTION fedis.profile_card(subject bigint, digest bytea, scope text)
RETURNS text LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT (fedis.alert_account(a.id,false) || jsonb_build_object(
        'note',replace(replace(replace(a.bio,'&','&amp;'),'<','&lt;'),'>','&gt;'),
        'fields',fedis.account_fields(a.id,false))
        || CASE WHEN a.kind='local' THEN jsonb_build_object(
            'followers_count',coalesce(c.followers,0),'following_count',coalesce(c.following,0),
            'statuses_count',coalesce(c.statuses,0)) ELSE '{}'::jsonb END
        || CASE WHEN fedis.restricted(a.id,'silence') THEN '{"limited":true}'::jsonb
            ELSE '{}'::jsonb END)::text
    FROM fedis.effective_accounts a LEFT JOIN fedis.account_counts c ON c.account_id=a.id
    WHERE a.id=subject AND NOT a.suspended AND (a.kind='local' OR EXISTS (
        SELECT FROM fedis.remote_actors r WHERE r.account_id=a.id AND r.handle IS NOT NULL))
      AND (digest IS NULL OR EXISTS (
          SELECT FROM fedis.verify_token(digest) v WHERE v.account_id IS NOT NULL
            AND scope IN ('read:accounts','read:statuses') AND v.scopes && ARRAY['read',scope]
            AND NOT EXISTS (SELECT FROM fedis.local_blocks
                WHERE (blocker,blocked) IN ((v.account_id,a.id),(a.id,v.account_id)))
      ));
END;

-- As in 0127, but with one card for each author.
CREATE OR REPLACE FUNCTION fedis.status_batch(targets bigint[], digest bytea, required_scope text)
RETURNS TABLE(post_id bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean,
    payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH requested AS MATERIALIZED (
        SELECT id,boost_of_id FROM fedis.posts WHERE id=ANY(targets)
    ), roots AS MATERIALIZED (
        SELECT id FROM requested UNION SELECT boost_of_id FROM requested WHERE boost_of_id IS NOT NULL
    ), quotes AS MATERIALIZED (
        SELECT q.* FROM roots r JOIN fedis.post_quotes q ON q.post_id=r.id
    ), items AS MATERIALIZED (
        SELECT v.*, p.reply_to_uri,p.version FROM fedis.visible_posts(ARRAY(
            SELECT id FROM roots UNION ALL SELECT target_id FROM quotes WHERE state='accepted'
        ),digest,required_scope) v
        JOIN fedis.posts p ON p.id=v.post_id
    ), cards AS MATERIALIZED (
        -- Build the card once, however many posts, originals and quotes show it.
        SELECT a.author,fedis.restricted(a.author,'sensitive') AS sensitive,
            jsonb_build_object(
                'created_at',to_char(to_timestamp((a.author >> 16)/1000.0) AT TIME ZONE 'UTC',
                                     'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
                'note','','header','','header_static','','emojis','[]'::jsonb,'fields','[]'::jsonb)
                || fedis.alert_account(a.author,false) || fedis.status_profile(a.author) AS card
        FROM (SELECT DISTINCT author FROM items) a
    ), parents AS MATERIALIZED (
        SELECT p.id,p.object_uri FROM items i JOIN fedis.posts p ON p.object_uri=i.reply_to_uri
    ), decorated AS MATERIALIZED (
        SELECT i.post_id,i.author,i.audience_name,i.viewer,i.addressed,i.following,
            i.blocked,i.followers_access,i.direct_access,
            (i.payload::jsonb || jsonb_build_object(
                'account',c.card,
                'mentions',coalesce((
                    SELECT jsonb_agg(jsonb_build_object('id',m.account_id::text,'username',m.username,
                        'acct',m.handle,'url',m.actor_uri) ORDER BY m.account_id)
                    FROM fedis.remote_mentions(i.post_id,i.viewer) m
                ),'[]'::jsonb),'emojis','[]'::jsonb,
                -- Bound repeated URLs even for a status full of short tags.
                'tags',coalesce((SELECT jsonb_agg(jsonb_build_object(
                    'name',t.tag,'url','https://' || (SELECT domain FROM fedis.instance) || '/tags/' || t.tag
                ) ORDER BY t.tag) FROM (
                    SELECT tag FROM fedis.post_tags WHERE post_id=i.post_id ORDER BY tag LIMIT 40
                ) t),'[]'::jsonb),
                'reblog',NULL,
                'media_attachments',fedis.attachment_view(i.post_id,i.version),
                'poll',fedis.poll_view(i.post_id,CASE WHEN i.viewer=(SELECT fedis.interaction_reader(digest))
                    THEN i.viewer END),
                'visibility',CASE WHEN i.audience_name IN ('followers','limited') THEN 'private'
                                  ELSE i.audience_name END,
                'replies_count',fedis.public_responses(i.post_id,i.viewer,false),
                'quotes_count',fedis.public_responses(i.post_id,i.viewer,true),
                'reblogs_count',(SELECT count(*) FROM fedis.posts b
                    JOIN fedis.accounts a ON a.id=b.author_id AND NOT a.suspended
                    WHERE b.boost_of_id=i.post_id AND b.deleted_at IS NULL
                      AND NOT EXISTS (SELECT FROM fedis.local_blocks x WHERE (x.blocker,x.blocked)
                          IN ((i.viewer,a.id),(a.id,i.viewer)))),
                'in_reply_to_id',v.post_id::text,
                'in_reply_to_account_id',v.author::text,
                'favourites_count',(SELECT count(*) FROM fedis.interactions
                    WHERE post_id=i.post_id AND kind='favourite'))
             -- A present null card prohibits adding a cached link preview.
             || CASE WHEN c.sensitive THEN '{"card":null}'::jsonb ELSE '{}'::jsonb END
             || CASE WHEN i.viewer=(SELECT fedis.interaction_reader(digest)) THEN
                jsonb_build_object(
                    'reblogged',EXISTS (SELECT FROM fedis.posts b WHERE b.author_id=i.viewer
                        AND b.boost_of_id=i.post_id AND b.deleted_at IS NULL),
                    'favourited',EXISTS (SELECT FROM fedis.interactions
                        WHERE (account_id,post_id,kind)=(i.viewer,i.post_id,'favourite')),
                    'bookmarked',EXISTS (SELECT FROM fedis.interactions
                        WHERE (account_id,post_id,kind)=(i.viewer,i.post_id,'bookmark')))
                ELSE '{}'::jsonb END) AS body
        FROM items i JOIN cards c ON c.author=i.author LEFT JOIN (
            SELECT DISTINCT p.object_uri,s.post_id,s.author FROM parents p
            JOIN fedis.visible_posts(ARRAY(SELECT id FROM parents),digest,required_scope) s ON s.post_id=p.id
        ) v ON v.object_uri=i.reply_to_uri
    ), embedded AS (
        -- Join only shallow targets. Even a boost of a chain has bounded depth.
        SELECT d.*, d.body || CASE WHEN q.post_id IS NULL THEN '{}'::jsonb
            ELSE jsonb_build_object('quote',jsonb_build_object(
                'state',CASE WHEN q.state='accepted' AND t.post_id IS NULL
                             THEN 'unauthorized' ELSE q.state END,
                'quoted_status',t.body)) END AS status
        FROM decorated d LEFT JOIN quotes q ON q.post_id=d.post_id
        LEFT JOIN decorated t ON t.post_id=q.target_id AND q.state='accepted'
    )
    SELECT w.post_id,w.author,w.audience_name,w.viewer,w.addressed,w.following,
        w.blocked,w.followers_access,w.direct_access,
        (w.status || jsonb_build_object('reblog',o.status))::text
    FROM requested r JOIN embedded w ON w.post_id=r.id
    LEFT JOIN embedded o ON o.post_id=r.boost_of_id
    WHERE r.boost_of_id IS NULL OR o.post_id IS NOT NULL;
END;
