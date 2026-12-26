-- Home and lists leave out what names a blocked person, as the reference does
-- and as they do for a mute. The posts of that person are out of reach anyway.
CREATE OR REPLACE FUNCTION fedis.muted_posts(targets bigint[], reader bigint, place text) RETURNS SETOF bigint
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH quiet AS MATERIALIZED (
        SELECT muted FROM fedis.active_mutes WHERE muter=reader AND (hide_alerts OR place<>'mention')
        UNION ALL
        SELECT blocked FROM fedis.local_blocks WHERE blocker=reader
    ), parts AS MATERIALIZED (
        SELECT p.id AS entry,s.id,s.author_id,s.object_uri,s.reply_to_uri
        FROM fedis.posts p JOIN fedis.posts s ON s.id IN (p.id,p.boost_of_id)
        WHERE p.id=ANY(targets) AND p.author_id<>reader AND EXISTS (SELECT FROM quiet)
    ), names AS (
        SELECT entry,author_id AS person FROM parts WHERE place<>'profile' OR id<>entry
        UNION ALL
        SELECT p.entry,x.account_id FROM parts p JOIN fedis.post_recipients x ON x.post_id=p.id
        WHERE x.mentioned AND place IN ('home','list','mention')
        UNION ALL
        SELECT p.entry,i.id FROM parts p JOIN fedis.incoming_notes n ON n.uri=p.object_uri
        JOIN fedis.account_ids i ON i.actor_uri=ANY(n.named) WHERE place IN ('home','list','mention')
        UNION ALL
        SELECT p.entry,a.author_id FROM parts p JOIN fedis.posts a ON a.object_uri=p.reply_to_uri
        WHERE place='mention'
    )
    SELECT DISTINCT n.entry FROM names n JOIN quiet q ON q.muted=n.person;
END;

CREATE OR REPLACE FUNCTION fedis.muted_alert(dst bigint, action text, event bigint, target bigint) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN fedis.thread_muted(dst,CASE action WHEN 'quote' THEN event ELSE target END)
    OR CASE WHEN action IN ('mention','status') AND (
            EXISTS (SELECT FROM fedis.active_mutes WHERE muter=dst)
            OR EXISTS (SELECT FROM fedis.local_blocks WHERE blocker=dst))
        THEN EXISTS (SELECT FROM fedis.muted_posts(ARRAY[target],dst,
            CASE action WHEN 'status' THEN 'home' ELSE action END))
        ELSE false END;
