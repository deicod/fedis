-- Replacing poll options or deleting a post cascades to its ballots
-- before expansion. Preserve only routing IDs, never choices or counts.
CREATE TABLE fedis.public_poll_routes (
    post_id bigint REFERENCES fedis.posts ON DELETE CASCADE,
    account_id bigint REFERENCES fedis.remote_actors ON DELETE CASCADE,
    PRIMARY KEY (post_id,account_id)
);
REVOKE ALL ON fedis.public_poll_routes FROM PUBLIC,fedis_runtime,fedis_operator;
CREATE VIEW fedis.public_ballot_routes AS
    SELECT q.post_id,b.voter AS account_id,b.poll_id FROM fedis.ballots b
    JOIN fedis.polls q ON q.id=b.poll_id JOIN fedis.posts p ON p.id=q.post_id
    JOIN fedis.accounts a ON a.id=p.author_id AND a.kind='local'
    JOIN fedis.remote_actors r ON r.account_id=b.voter
    WHERE p.audience IN ('public','unlisted') AND p.deleted_at IS NULL;
REVOKE ALL ON fedis.public_ballot_routes FROM PUBLIC,fedis_runtime,fedis_operator;
INSERT INTO fedis.public_poll_routes SELECT post_id,account_id FROM fedis.public_ballot_routes;

CREATE FUNCTION fedis.capture_poll_route() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    INSERT INTO fedis.public_poll_routes SELECT post_id,account_id FROM fedis.public_ballot_routes
        WHERE poll_id=NEW.poll_id AND account_id=NEW.voter ON CONFLICT DO NOTHING;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.capture_poll_route() FROM PUBLIC;
CREATE TRIGGER capture_poll_route AFTER INSERT ON fedis.ballots
FOR EACH ROW EXECUTE FUNCTION fedis.capture_poll_route();

-- A remote interaction is evidence of a copy. It is never a grant.
-- Look up live relationships by post and account, including pre-upgrade
-- interactions, without replaying any old events or storing reaction history.
CREATE INDEX favourite_reach ON fedis.interactions(post_id,account_id) WHERE kind='favourite';
CREATE INDEX reply_reach ON fedis.posts(reply_to_uri,author_id)
    WHERE reply_to_uri IS NOT NULL AND deleted_at IS NULL;
CREATE INDEX quote_reach ON fedis.post_quotes(target_id,post_id) WHERE state='accepted';
CREATE VIEW fedis.public_contacts AS
    SELECT post_id,account_id FROM fedis.public_poll_routes
    UNION ALL
    SELECT post_id,account_id FROM fedis.interactions WHERE kind='favourite'
    UNION ALL
    SELECT boost_of_id,author_id FROM fedis.posts WHERE boost_of_id IS NOT NULL AND deleted_at IS NULL
    UNION ALL
    SELECT parent.id,reply.author_id FROM fedis.posts parent
    JOIN fedis.posts reply ON reply.reply_to_uri=parent.object_uri WHERE reply.deleted_at IS NULL
    UNION ALL
    SELECT q.target_id,p.author_id FROM fedis.post_quotes q JOIN fedis.posts p ON p.id=q.post_id
    WHERE q.state='accepted' AND p.deleted_at IS NULL
    UNION ALL
    SELECT q.post_id,p.author_id FROM fedis.post_quotes q JOIN fedis.posts p ON p.id=q.target_id
    WHERE q.state='accepted' AND p.deleted_at IS NULL;
REVOKE ALL ON fedis.public_contacts FROM PUBLIC,fedis_runtime,fedis_operator;

-- capture_create freezes the wire object and the original grants. Reopen
-- expansion for a public edit even when the publication had no audience
-- on other servers. A tally refresh never uses this additional audience.
CREATE FUNCTION fedis.capture_public_edit() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    UPDATE fedis.outbound_creates SET complete=false
    WHERE event=NEW.id AND complete AND audience IN ('public','unlisted')
      AND payload->>'type'='Update' AND EXISTS (
          SELECT FROM fedis.public_contacts c WHERE c.post_id=NEW.post_id);
    IF FOUND THEN PERFORM fedis.enqueue('expand',NEW.id); END IF;
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION fedis.capture_public_edit() FROM PUBLIC;
CREATE TRIGGER capture_public_edit AFTER INSERT ON fedis.post_events
FOR EACH ROW WHEN (NEW.version>1) EXECUTE FUNCTION fedis.capture_public_edit();

-- Extend the existing bounded merge, preserving personal routes, activation
-- snapshots, poll counters and live domain policy. Repeat the qualification
-- at send time, including on retries. Fail the migration if an anchor moved.
DO $$
DECLARE
    expand text := pg_get_functiondef('fedis.expand_content(bigint,bigint)'::regprocedure);
    send text := pg_get_functiondef('fedis.create_target(bigint,bigint,bigint)'::regprocedure);
    votes text := '(SELECT voter FROM fedis.ballots';
    eligible text := 'WHEN activity.audience IN (''public'',''unlisted'') AND EXISTS';
    recheck text := 'WHEN p.audience IN (''public'',''unlisted'') AND EXISTS';
BEGIN
    IF strpos(expand,votes)=0 OR strpos(expand,eligible)=0 OR strpos(send,recheck)=0
    THEN RAISE EXCEPTION 'missing public delivery predicate'; END IF;
    expand := replace(expand,votes,$page$(SELECT DISTINCT account_id FROM fedis.public_contacts
             WHERE post_id=target AND account_id>cursor_id AND NOT activity.complete
               AND activity.payload->>'type'='Update' AND activity.audience IN ('public','unlisted')
             ORDER BY account_id LIMIT 64)
            UNION
            $page$ || votes);
    EXECUTE replace(expand,eligible,$route$WHEN NOT activity.complete AND activity.payload->>'type'='Update'
                   AND activity.audience IN ('public','unlisted') AND EXISTS (
                  SELECT FROM fedis.public_contacts WHERE post_id=target AND account_id=candidate) THEN true
              $route$ || eligible);
    EXECUTE replace(send,recheck,$route$WHEN d.tally=0 AND c.payload->>'type'='Update'
           AND p.audience IN ('public','unlisted') AND EXISTS (
          SELECT FROM fedis.public_contacts WHERE post_id=p.id AND account_id=b.id) THEN true
      $route$ || recheck);
END
$$;

-- A peer may have obtained the object elsewhere, without any outbound
-- delivery to point at. Such Tombstones own their recipient rows. Keep
-- the prior delivery for all existing routes, including Announce Undo.
ALTER TABLE fedis.deliveries DROP CONSTRAINT deliveries_check1,
    ADD CHECK (previous IS NULL OR retirement IS NOT NULL);
ALTER TABLE fedis.outbound_deletes ADD COLUMN after_account bigint NOT NULL DEFAULT 0;

CREATE FUNCTION fedis.expand_public_delete(retired fedis.outbound_deletes) RETURNS boolean
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    target bigint;
    author bigint;
    page bigint[];
BEGIN
    -- Deletion clears the post's audience. Check the original immutable
    -- publication, and never widen a protected post or an Announce.
    SELECT p.id,p.author_id INTO target,author
    FROM fedis.post_events e JOIN fedis.posts p ON p.id=e.post_id
    JOIN fedis.post_events first_event ON first_event.post_id=e.post_id AND first_event.version=1
    JOIN fedis.outbound_creates c ON c.event=first_event.id
    WHERE e.id=retired.event AND p.deleted_at IS NOT NULL AND p.boost_of_id IS NULL
      AND c.audience IN ('public','unlisted');
    IF NOT FOUND THEN RETURN false; END IF;
    page := ARRAY(SELECT DISTINCT account_id FROM fedis.public_contacts
        WHERE post_id=target AND account_id>retired.after_account ORDER BY account_id LIMIT 64);
    WITH routes AS MATERIALIZED (
        SELECT r.account_id,coalesce(r.shared_inbox,r.inbox) COLLATE "C" AS inbox,
            r.shared_inbox IS NULL AS personal
        FROM unnest(page) candidate JOIN fedis.remote_actors r ON r.account_id=candidate
        JOIN fedis.effective_accounts a ON a.id=candidate AND NOT a.suspended
        WHERE NOT EXISTS (SELECT FROM fedis.local_blocks
            WHERE (blocker,blocked) IN ((author,candidate),(candidate,author)))
          AND NOT EXISTS (SELECT FROM fedis.deliveries d
            WHERE d.retirement=retired.event AND d.inbox=r.inbox AND d.previous IS NOT NULL)
    ), destinations AS (
        INSERT INTO fedis.deliveries(retirement,inbox)
        SELECT DISTINCT retired.event,inbox FROM routes ORDER BY inbox
        ON CONFLICT (retirement,inbox) DO SELECT RETURNING id,inbox,previous
    )
    INSERT INTO fedis.delivery_recipients(delivery,recipient,personal)
    SELECT d.id,r.account_id,r.personal FROM routes r JOIN destinations d USING(inbox)
    WHERE d.previous IS NULL ON CONFLICT DO NOTHING;
    DELETE FROM fedis.public_poll_routes WHERE post_id=target AND account_id=ANY(page);
    IF page[64] IS NULL THEN RETURN false; END IF;
    UPDATE fedis.outbound_deletes SET after_account=page[64] WHERE event=retired.event;
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION fedis.expand_public_delete(fedis.outbound_deletes) FROM PUBLIC;

-- Walk the existing route history first. Give additional contacts their
-- own 64-account pages under the same lease and per-inbox uniqueness key.
DO $$
DECLARE
    expand text := pg_get_functiondef('fedis.expand_create(bigint,bigint)'::regprocedure);
    send text := pg_get_functiondef('fedis.post_target(bigint,bigint,bigint)'::regprocedure);
    done text := 'IF NOT FOUND THEN RETURN false; END IF;';
    more text := 'RETURN cursor_row.source_version<final_version;';
    prior text := 'WHERE delivery=d.previous ORDER BY recipient LIMIT 1';
BEGIN
    IF strpos(expand,done)=0 OR strpos(expand,more)=0 OR strpos(send,prior)=0
    THEN RAISE EXCEPTION 'missing deletion predicate'; END IF;
    expand := replace(expand,done,
        'IF NOT FOUND THEN RETURN fedis.expand_public_delete(cursor_row); END IF;');
    EXECUTE replace(expand,more,$page$RETURN cursor_row.source_version<final_version OR EXISTS (
        SELECT FROM fedis.post_events e JOIN fedis.public_contacts c ON c.post_id=e.post_id
        WHERE e.id=cursor_row.event);$page$);
    EXECUTE replace(send,prior,$route$WHERE delivery=d.previous
                  UNION ALL
                  SELECT dst.recipient FROM fedis.delivery_recipients dst
                  JOIN fedis.remote_actors peer ON peer.account_id=dst.recipient
                  JOIN fedis.effective_accounts b ON b.id=dst.recipient AND NOT b.suspended
                  WHERE d.previous IS NULL AND dst.delivery=d.id
                    AND d.inbox=CASE WHEN dst.personal THEN peer.inbox ELSE peer.shared_inbox END
                    AND NOT EXISTS (SELECT FROM fedis.local_blocks
                        WHERE (blocker,blocked) IN ((p.author_id,b.id),(b.id,p.author_id)))
                  ORDER BY recipient LIMIT 1$route$);
END
$$;
