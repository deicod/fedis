-- A vote is a private Note to the author, not a status. Retain the delivery
-- and its stable ID, but cascade the actual selection with the ballot.
ALTER TABLE fedis.deliveries
    DROP CONSTRAINT deliveries_check,
    DROP CONSTRAINT deliveries_event_inbox_key,
    ADD COLUMN vote boolean CHECK (vote),
    ADD COLUMN tally bigint NOT NULL DEFAULT 0,
    ADD UNIQUE (event,inbox,tally),
    ADD CHECK (num_nonnulls(event,message,reply,retirement,like_message,quote_request,vote)=1);
CREATE TABLE fedis.vote_notes (
    delivery bigint PRIMARY KEY REFERENCES fedis.deliveries,
    poll_id bigint NOT NULL,
    voter bigint NOT NULL,
    choice integer NOT NULL,
    FOREIGN KEY (poll_id,voter) REFERENCES fedis.ballots ON DELETE CASCADE
);
CREATE INDEX vote_ballot ON fedis.vote_notes(poll_id,voter);
REVOKE ALL ON fedis.vote_notes FROM PUBLIC, fedis_runtime, fedis_operator;

-- A receipt already queued at replacement cannot belong to the new poll.
ALTER TABLE fedis.polls ADD COLUMN started_at timestamptz NOT NULL DEFAULT '-infinity';
ALTER TABLE fedis.polls ALTER COLUMN started_at SET DEFAULT clock_timestamp();

-- Coalesce tally refreshes behind the ordinary Create/Update expansion.
-- A NULL cursor means there is no tally work for the current version.
ALTER TABLE fedis.outbound_creates ADD COLUMN tally_after bigint;

-- Called under both the post and poll locks. Only the authority increments
-- counters, once per selection and once per distinct voter.
CREATE FUNCTION fedis.count_vote(q fedis.polls, selected integer[], first_vote boolean)
RETURNS void LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    source_event bigint;
BEGIN
    UPDATE fedis.polls SET voters=voters+first_vote::integer,votes=votes+cardinality(selected),
        counts=ARRAY(SELECT counts[i]+((i-1)=ANY(selected))::integer
                     FROM generate_subscripts(counts,1) i ORDER BY i)
    WHERE id=q.id;
    IF q.hidden THEN RETURN; END IF;
    SELECT e.id INTO STRICT source_event FROM fedis.posts p JOIN fedis.post_events e
        ON e.post_id=p.id AND e.version=p.version WHERE p.id=q.post_id;
    -- Serialize with the worker's final page and job removal, in lease order.
    INSERT INTO fedis.jobs AS j(kind,work_id) VALUES('expand',source_event)
        ON CONFLICT(kind,work_id) DO UPDATE SET run_at=j.run_at;
    UPDATE fedis.outbound_creates SET tally_after=0 WHERE event=source_event;
END
$$;
REVOKE ALL ON FUNCTION fedis.count_vote(fedis.polls,integer[],boolean) FROM PUBLIC;

CREATE FUNCTION fedis.record_vote(work bigint) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER STRICT SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    receipt fedis.inbox;
    doc jsonb;
    note jsonb;
    src bigint;
    target bigint;
    owner_uri text;
    q fedis.polls;
    choice integer;
    first_vote boolean;
BEGIN
    SELECT * INTO STRICT receipt FROM fedis.inbox WHERE id=work FOR SHARE;
    BEGIN
        doc := convert_from(receipt.body,'UTF8')::jsonb;
    EXCEPTION WHEN data_exception THEN RETURN false;
    END;
    note := doc->'object';
    IF note->'type' IS DISTINCT FROM '"Note"'::jsonb
       OR jsonb_typeof(note->'name') IS DISTINCT FROM 'string'
       OR jsonb_typeof(note->'inReplyTo') IS DISTINCT FROM 'string'
       OR doc ?| ARRAY['bto','bcc','audience']
       OR note ?| ARRAY['bto','bcc','audience','content','contentMap']
       OR fedis.addresses(doc->'cc') IS DISTINCT FROM '{}'::text[]
       OR fedis.addresses(note->'cc') IS DISTINCT FROM '{}'::text[]
    THEN RETURN false; END IF;
    SELECT i.id INTO src FROM fedis.account_ids i JOIN fedis.accounts a USING(id)
        JOIN fedis.remote_actors r ON r.account_id=i.id
        WHERE i.actor_uri=receipt.sender AND NOT a.suspended AND a.kind='remote' FOR SHARE OF a;
    IF NOT FOUND THEN RETURN false; END IF;
    SELECT p.id,i.actor_uri INTO target,owner_uri FROM fedis.posts p
        JOIN fedis.accounts a ON a.id=p.author_id AND a.kind='local' AND NOT a.suspended
        JOIN fedis.account_ids i ON i.id=a.id
        WHERE p.object_uri=note->>'inReplyTo' AND p.deleted_at IS NULL
        FOR UPDATE OF p FOR SHARE OF a;
    IF NOT FOUND OR doc->'to' IS DISTINCT FROM to_jsonb(owner_uri)
       OR note->'to' IS DISTINCT FROM to_jsonb(owner_uri)
       OR split_part(receipt.target,'?',1) NOT IN (owner_uri || '/inbox',
           (SELECT 'https://' || domain || '/inbox' FROM fedis.instance))
       OR fedis.read_note(note->>'inReplyTo',receipt.sender) IS NULL
    THEN RETURN false; END IF;
    SELECT * INTO q FROM fedis.polls WHERE post_id=target FOR UPDATE;
    IF NOT FOUND OR receipt.received_at<q.started_at THEN RETURN false; END IF;
    choice := array_position(q.options,note->>'name')-1;
    -- Mastodon's vote Note has no generation. A name from ANY incompatible
    -- revision (including a mode-only change) is unsafe even under a fresh ID.
    IF choice IS NULL OR EXISTS (
        SELECT FROM fedis.post_revisions r WHERE r.post_id=target
          AND r.poll->>'id'<>q.id::text
          AND r.poll->'options' @> jsonb_build_array(jsonb_build_object('title',note->>'name'))
    ) THEN RETURN false; END IF;
    -- Reuse the authenticated Create/Note origin, author, tombstone and
    -- immutable activity/object identity checks without importing a status.
    IF NOT fedis.record_create(work) OR q.expires_at<=clock_timestamp() THEN RETURN false; END IF;
    INSERT INTO fedis.ballots VALUES(q.id,src,ARRAY[choice]) ON CONFLICT DO NOTHING;
    first_vote := FOUND;
    IF NOT first_vote THEN
        IF NOT q.multiple THEN RETURN false; END IF;
        UPDATE fedis.ballots SET choices=array_append(choices,choice)
            WHERE poll_id=q.id AND voter=src AND NOT choice=ANY(choices);
        IF NOT FOUND THEN RETURN false; END IF;
    END IF;
    PERFORM fedis.count_vote(q,ARRAY[choice],first_vote);
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION fedis.record_vote(bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.record_vote(bigint) TO fedis_runtime;

CREATE OR REPLACE FUNCTION fedis.vote(digest bytea, poll bigint, selected integer[]) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER STRICT
SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    target bigint;
    current_poll fedis.polls%ROWTYPE;
    endpoint text;
    selection integer;
    item bigint;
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
    IF EXISTS (SELECT FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
               WHERE p.id=target AND a.kind='local') THEN
        PERFORM fedis.count_vote(current_poll,selected,true);
    ELSE
        -- Record own_votes immediately. Wait for the origin's authenticated
        -- Question before changing totals, even on a successful delivery.
        SELECT r.inbox INTO STRICT endpoint FROM fedis.posts p
            JOIN fedis.remote_actors r ON r.account_id=p.author_id WHERE p.id=target;
        FOREACH selection IN ARRAY selected LOOP
            INSERT INTO fedis.deliveries(vote,inbox) VALUES(true,endpoint) RETURNING id INTO item;
            INSERT INTO fedis.vote_notes VALUES(item,poll,actor,selection);
        END LOOP;
    END IF;
    RETURN target;
END
$$;

ALTER FUNCTION fedis.delivery_target(bigint,bigint,bigint) RENAME TO nonvote_target;
REVOKE EXECUTE ON FUNCTION fedis.nonvote_target(bigint,bigint,bigint) FROM fedis_runtime;
CREATE FUNCTION fedis.delivery_target(job bigint, token bigint, item bigint)
RETURNS TABLE(author text, actor text, inbox text, activity text, payload text, remaining bigint)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT * FROM fedis.nonvote_target(job,token,item)
    UNION ALL
    SELECT sender.actor_uri,recipient.actor_uri,d.inbox,uri || '/activity',
        jsonb_build_object('@context','https://www.w3.org/ns/activitystreams',
            'type','Create','id',uri || '/activity','actor',sender.actor_uri,'to',recipient.actor_uri,
            'object',jsonb_build_object('type','Note','id',uri,'attributedTo',sender.actor_uri,
                'to',recipient.actor_uri,'name',q.options[n.choice+1],'inReplyTo',p.object_uri))::text,
        floor(extract(epoch FROM j.lease_until-statement_timestamp())*1000)::bigint
    FROM fedis.jobs j
    JOIN fedis.delivery_origins o ON o.id=j.work_id
    JOIN fedis.deliveries d ON d.id=o.current_delivery AND d.origin=o.authority
    JOIN fedis.vote_notes n ON n.delivery=d.id
    JOIN fedis.polls q ON q.id=n.poll_id AND q.expires_at>statement_timestamp()
    JOIN fedis.posts p ON p.id=q.post_id AND p.deleted_at IS NULL
    JOIN fedis.remote_actors remote ON remote.account_id=p.author_id AND remote.inbox=d.inbox
    JOIN fedis.account_ids recipient ON recipient.id=p.author_id
    JOIN fedis.account_ids sender ON sender.id=n.voter
    JOIN fedis.accounts a ON a.id=n.voter AND a.kind='local' AND NOT a.suspended
    JOIN fedis.accounts b ON b.id=p.author_id AND NOT b.suspended
    CROSS JOIN LATERAL (SELECT sender.actor_uri || '#votes/' || d.id AS uri) note
    WHERE j.id=job AND j.kind='deliver' AND j.generation=token AND j.lease_until>statement_timestamp()
      AND d.id=item AND d.outcome='pending'
      AND NOT EXISTS (SELECT FROM fedis.local_blocks
                      WHERE (blocker,blocked) IN ((a.id,b.id),(b.id,a.id)))
      AND (p.audience IN ('public','unlisted')
          OR (p.audience='followers' AND EXISTS (
              SELECT FROM fedis.local_follows WHERE follower=a.id AND followed=b.id AND active))
          OR EXISTS (SELECT FROM fedis.post_recipients WHERE post_id=p.id AND account_id=a.id))
$$;
REVOKE ALL ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) FROM PUBLIC, fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.delivery_target(bigint,bigint,bigint) TO fedis_runtime;

-- Finish publication first. Each subsequent pass uses the same bounded
-- snapshot walk and Delete destinations, plus voters on public Questions.
-- With a new selection, start a new pass and suppress superseded sends.
CREATE OR REPLACE FUNCTION fedis.expand_content(job_id bigint, token bigint) RETURNS boolean
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    activity fedis.outbound_creates%ROWTYPE;
    author bigint;
    target bigint;
    page bigint[];
    poll bigint;
    total bigint := 0;
    cursor_id bigint;
BEGIN
    IF NOT fedis.lock_job(job_id,token) THEN RAISE insufficient_privilege; END IF;
    SELECT c.* INTO STRICT activity FROM fedis.jobs j
    JOIN fedis.outbound_creates c ON c.event=j.work_id
    WHERE j.id=job_id AND j.kind='expand' FOR UPDATE OF c;
    IF activity.complete AND activity.tally_after IS NULL THEN RETURN false; END IF;
    cursor_id := CASE WHEN activity.complete THEN activity.tally_after ELSE activity.after_id END;
    SELECT p.author_id,p.id INTO author,target FROM fedis.post_events e
    JOIN fedis.posts p ON p.id=e.post_id AND p.version=e.version
    JOIN fedis.accounts a ON a.id=p.author_id
    WHERE e.id=activity.event AND p.deleted_at IS NULL AND NOT a.suspended
      AND p.audience=activity.audience;
    IF FOUND THEN
        IF activity.complete THEN
            SELECT id,votes INTO STRICT poll,total FROM fedis.polls WHERE post_id=target;
        END IF;
        page := ARRAY(
            (SELECT follower FROM fedis.local_follows
             WHERE follower<=activity.last_follower
               AND followed=author AND active AND follower>cursor_id
             ORDER BY follower LIMIT 64)
            UNION
            SELECT id FROM unnest(activity.explicit_ids) id WHERE id>cursor_id
            UNION
            (SELECT voter FROM fedis.ballots WHERE poll_id=poll AND voter>cursor_id
               AND activity.audience IN ('public','unlisted') ORDER BY voter LIMIT 64)
            ORDER BY 1 LIMIT 64
        );
        WITH routes AS MATERIALIZED (
            SELECT r.account_id,
                CASE WHEN r.account_id=ANY(activity.explicit_ids) THEN r.inbox
                     ELSE coalesce(r.shared_inbox,r.inbox) END COLLATE "C" AS inbox,
                r.account_id=ANY(activity.explicit_ids) OR r.shared_inbox IS NULL AS personal
            FROM unnest(page) candidate
            JOIN fedis.remote_actors r ON r.account_id=candidate
            JOIN fedis.accounts a ON a.id=candidate
            WHERE NOT a.suspended AND NOT EXISTS (
                SELECT FROM fedis.local_blocks
                WHERE (blocker,blocked) IN ((author,candidate),(candidate,author)))
              AND CASE WHEN candidate=ANY(activity.explicit_ids) THEN EXISTS (
                  SELECT FROM fedis.post_recipients WHERE post_id=target AND account_id=candidate)
              WHEN activity.audience IN ('public','unlisted') AND EXISTS (
                  SELECT FROM fedis.ballots WHERE poll_id=poll AND voter=candidate) THEN true
              ELSE EXISTS (
                  SELECT FROM fedis.local_follows WHERE followed=author AND follower=candidate
                    AND active AND pg_visible_in_snapshot(activation,activity.publication))
              END
        ), destinations AS (
            INSERT INTO fedis.deliveries(event,inbox,tally)
            SELECT DISTINCT activity.event,inbox,total FROM routes ORDER BY inbox
            ON CONFLICT (event,inbox,tally) DO SELECT RETURNING id,inbox
        )
        INSERT INTO fedis.delivery_recipients
            SELECT d.id,r.account_id,r.personal FROM routes r JOIN destinations d USING(inbox)
            ON CONFLICT DO NOTHING;
    END IF;
    IF activity.complete THEN
        UPDATE fedis.outbound_creates SET tally_after=page[64] WHERE event=activity.event;
        RETURN page[64] IS NOT NULL;
    END IF;
    UPDATE fedis.outbound_creates SET after_id=coalesce(page[cardinality(page)],after_id),
        complete=page[64] IS NULL WHERE event=activity.event;
    RETURN page[64] IS NOT NULL OR activity.tally_after IS NOT NULL;
END
$$;

-- The event freezes all content except the counters. Do not add a dynamic
-- closed field to an already queued activity when the deadline passes.
CREATE OR REPLACE FUNCTION fedis.create_target(job bigint, token bigint, item bigint)
RETURNS TABLE(author text, actor text, inbox text, activity text, payload text, remaining bigint)
LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT sender.actor_uri, recipient.actor_uri, d.inbox,
           CASE WHEN d.tally=0 THEN c.uri ELSE tally_uri END,
           CASE WHEN d.tally=0 THEN c.payload ELSE
               c.payload || jsonb_build_object('type','Update','id',tally_uri,
                   'object',(c.payload->'object') || (fedis.question(p.id) - 'closed')) END::text,
           floor(extract(epoch FROM j.lease_until-statement_timestamp())*1000)::bigint
    FROM fedis.jobs j
    JOIN fedis.delivery_origins o ON o.id=j.work_id
    JOIN fedis.deliveries d ON d.id=o.current_delivery AND d.origin=o.authority
    JOIN fedis.outbound_creates c ON c.event=d.event
    JOIN fedis.post_events e ON e.id=c.event
    JOIN fedis.posts p ON p.id=e.post_id AND p.version=e.version AND p.audience=c.audience
    JOIN fedis.accounts a ON a.id=p.author_id AND a.kind='local' AND NOT a.suspended
    JOIN fedis.account_ids sender ON sender.id=a.id
    JOIN fedis.delivery_recipients r ON r.delivery=d.id
    JOIN fedis.remote_actors remote ON remote.account_id=r.recipient
    JOIN fedis.accounts b ON b.id=r.recipient AND NOT b.suspended
    JOIN fedis.account_ids recipient ON recipient.id=b.id
    LEFT JOIN fedis.polls q ON q.post_id=p.id AND d.tally>0
    CROSS JOIN LATERAL (SELECT c.uri || '/tallies/' || d.tally AS tally_uri) tally
    WHERE (d.tally=0 OR (q.votes=d.tally AND NOT q.hidden))
      AND j.id=job AND j.kind='deliver' AND j.generation=token AND j.lease_until>statement_timestamp()
      AND d.id=item AND d.outcome='pending' AND p.deleted_at IS NULL
      AND (p.boost_of_id IS NULL OR EXISTS (
          SELECT FROM fedis.posts original JOIN fedis.accounts owner ON owner.id=original.author_id
          WHERE original.id=p.boost_of_id AND original.deleted_at IS NULL
            AND original.audience IN ('public','unlisted') AND NOT owner.suspended
            AND NOT EXISTS (SELECT FROM fedis.local_blocks
                WHERE (blocker,blocked) IN ((a.id,owner.id),(owner.id,a.id),
                                            (b.id,owner.id),(owner.id,b.id)))))
      AND d.inbox=CASE WHEN r.personal THEN remote.inbox ELSE remote.shared_inbox END
      AND NOT EXISTS (SELECT FROM fedis.local_blocks
                      WHERE (blocker,blocked) IN ((a.id,b.id),(b.id,a.id)))
      AND CASE WHEN b.id=ANY(c.explicit_ids) THEN r.personal AND EXISTS (
          SELECT FROM fedis.post_recipients WHERE post_id=p.id AND account_id=b.id)
      WHEN p.audience IN ('public','unlisted') AND EXISTS (
          SELECT FROM fedis.ballots WHERE poll_id=q.id AND voter=b.id) THEN true
      ELSE b.id<=c.last_follower AND EXISTS (
          SELECT FROM fedis.local_follows WHERE follower=b.id AND followed=a.id AND active
            AND pg_visible_in_snapshot(activation,c.publication))
      END
    ORDER BY r.recipient LIMIT 1
$$;

-- An unedited Mastodon Question has no updated field, even when a signed
-- origin read confirms a new tally. Keep the known publication/edit bound
-- for the next edit rather than reverting to an unknown version.
CREATE FUNCTION fedis.keep_question_time() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF EXISTS (SELECT FROM fedis.posts p JOIN fedis.polls q ON q.post_id=p.id
               WHERE p.object_uri=OLD.uri) THEN
        NEW.latest := OLD.latest;
    END IF;
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION fedis.keep_question_time() FROM PUBLIC;
CREATE TRIGGER keep_question_time BEFORE UPDATE OF latest ON fedis.incoming_notes
    FOR EACH ROW WHEN (OLD.latest IS NOT NULL AND NEW.latest IS NULL)
    EXECUTE FUNCTION fedis.keep_question_time();

-- Mastodon's UpdatePollSerializer emits only "to" on the envelope, even
-- when the Question carries a nonempty cc. Never ignore an explicit list.
-- update_live_note still requires the complete original audience hash.
CREATE OR REPLACE FUNCTION fedis.note_addresses(doc jsonb) RETURNS bytea
LANGUAGE plpgsql IMMUTABLE SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    note jsonb := doc->'object';
    targets text[] := fedis.addresses(note->'to');
    copies text[] := fedis.addresses(note->'cc');
BEGIN
    IF NOT (note ?| ARRAY['to','cc']) THEN
        targets := fedis.addresses(doc->'to');
        copies := fedis.addresses(doc->'cc');
    ELSIF doc ?| ARRAY['to','cc'] AND (
        targets IS DISTINCT FROM fedis.addresses(doc->'to')
        OR (copies IS DISTINCT FROM fedis.addresses(doc->'cc')
            AND (doc ? 'cc' OR doc->>'type' IS DISTINCT FROM 'Update'
                 OR note->>'type' IS DISTINCT FROM 'Question'))
    ) THEN RETURN NULL; END IF;
    IF targets IS NULL OR copies IS NULL THEN RETURN NULL; END IF;
    RETURN sha256(convert_to(jsonb_build_array(targets,copies)::text,'UTF8'));
END
$$;
