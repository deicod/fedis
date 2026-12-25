-- What the author of a remote post allows, in the words of quote_approval.
-- NULL allows nothing. That is also true for posts from before this migration
-- until their next edit.
ALTER TABLE fedis.incoming_notes ADD COLUMN quoting jsonb;

-- Mastodon calls everybody it cannot place an unsupported policy.
CREATE FUNCTION fedis.quote_groups(allowed jsonb, actor text) RETURNS jsonb
LANGUAGE sql IMMUTABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT coalesce(jsonb_agg(DISTINCT CASE
        WHEN item IN ('"https://www.w3.org/ns/activitystreams#Public"','"as:Public"','"Public"') THEN 'public'
        WHEN item=to_jsonb(actor || '/followers') THEN 'followers'
        WHEN item=to_jsonb(actor || '/following') THEN 'following'
        ELSE 'unsupported_policy' END),'[]')
    FROM jsonb_array_elements(CASE jsonb_typeof(allowed) WHEN 'array' THEN allowed
        WHEN 'null' THEN '[]' ELSE coalesce(jsonb_build_array(allowed) - 'null','[]') END) item
    WHERE allowed IS NOT NULL AND item<>to_jsonb(actor);
END;
REVOKE ALL ON FUNCTION fedis.quote_groups(jsonb,text) FROM PUBLIC;

CREATE FUNCTION fedis.note_quoting(note jsonb) RETURNS jsonb
LANGUAGE sql IMMUTABLE SET search_path = pg_catalog, pg_temp
RETURN jsonb_build_object(
    'automatic',fedis.quote_groups(note#>'{interactionPolicy,canQuote,automaticApproval}',note->>'attributedTo'),
    'manual',fedis.quote_groups(note#>'{interactionPolicy,canQuote,manualApproval}',note->>'attributedTo'));
REVOKE ALL ON FUNCTION fedis.note_quoting(jsonb) FROM PUBLIC;

CREATE FUNCTION fedis.in_groups(groups jsonb, author bigint, reader bigint) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN groups ? 'public'
    OR (groups ? 'followers' AND EXISTS (SELECT FROM fedis.local_follows
        WHERE follower=reader AND followed=author AND active))
    OR (groups ? 'following' AND EXISTS (SELECT FROM fedis.local_follows
        WHERE follower=author AND followed=reader AND active));
REVOKE ALL ON FUNCTION fedis.in_groups(jsonb,bigint,bigint) FROM PUBLIC;

-- Who may quote a post and what that means for one reader. A boost answers for
-- its original. Only authors can quote a post with a limited audience, and
-- nobody can quote a private mention.
CREATE FUNCTION fedis.quote_approval(target bigint, viewer bigint) RETURNS jsonb
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT groups || jsonb_build_object('current_user',CASE
        WHEN viewer IS NULL OR p.audience IN ('direct','limited') THEN 'denied'
        WHEN viewer=p.author_id THEN 'automatic'
        WHEN groups='{"automatic":[],"manual":[]}' THEN 'denied'
        WHEN fedis.in_groups(groups->'automatic',p.author_id,viewer) THEN 'automatic'
        WHEN fedis.in_groups(groups->'manual',p.author_id,viewer) THEN 'manual'
        WHEN groups->'automatic' ? 'unsupported_policy' OR groups->'manual' ? 'unsupported_policy' THEN 'unknown'
        ELSE 'denied' END)
    FROM fedis.posts wrapper
    JOIN fedis.posts p ON p.id=coalesce(wrapper.boost_of_id,wrapper.id)
    CROSS JOIN LATERAL (SELECT coalesce(CASE WHEN p.audience IN ('public','unlisted') THEN CASE
        WHEN EXISTS (SELECT FROM fedis.accounts WHERE id=p.author_id AND kind='remote')
            THEN (SELECT quoting FROM fedis.incoming_notes WHERE uri=p.object_uri)
        ELSE coalesce((SELECT CASE quote_policy WHEN 'public' THEN '{"automatic":["public"],"manual":[]}'::jsonb
                WHEN 'nobody' THEN '{"automatic":[],"manual":[]}' END
            FROM fedis.quote_policies WHERE post_id=p.id),'{"automatic":[],"manual":["public"]}') END END,
        '{"automatic":[],"manual":[]}') AS groups) policy
    WHERE wrapper.id=target;
END;
REVOKE ALL ON FUNCTION fedis.quote_approval(bigint,bigint) FROM PUBLIC;

-- Whether a member may decide about a quote. That takes the same permission as
-- an edit of the quoted post.
CREATE FUNCTION fedis.decides_quote(quoting bigint, digest bytea) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN EXISTS (
    SELECT FROM fedis.post_quotes q JOIN fedis.posts p ON p.id=q.target_id
    JOIN fedis.user_tokens t ON t.token_digest=digest
    JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=p.author_id
    CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,
        CASE p.audience WHEN 'public' THEN 'edit_public' WHEN 'unlisted' THEN 'edit_unlisted'
            WHEN 'followers' THEN 'read_followers_only' ELSE 'send_direct' END) r
    WHERE q.post_id=quoting AND q.state IN ('pending','accepted')
      AND coalesce(r.allowed,r.role IN ('manager','owner') OR p.audience IN ('public','unlisted'))
      AND (p.audience<>'followers' OR r.role IN ('manager','owner')));
REVOKE ALL ON FUNCTION fedis.decides_quote(bigint,bytea) FROM PUBLIC;

-- A request alerts the author like an accepted quote. An approval later brings
-- no second alert, because the quoting post is the source of both.
CREATE OR REPLACE FUNCTION fedis.quote_alert() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF NEW.state IN ('pending','accepted') THEN
        PERFORM fedis.enqueue('quote',NEW.post_id);
    ELSE
        DELETE FROM fedis.notifications WHERE kind='quote' AND source_event_id=NEW.post_id;
    END IF;
    RETURN NULL;
END
$$;

DO $$
DECLARE
    edit record;
    definition text;
BEGIN
    FOR edit IN SELECT * FROM (VALUES
        ('import_allowed_note(bigint)','named=fedis.note_people(doc->''object''),',
            'named=fedis.note_people(doc->''object''),quoting=fedis.note_quoting(doc->''object''),'),
        ('update_live_note(bigint,bigint,text)','named=fedis.note_people(note),',
            'named=fedis.note_people(note),quoting=fedis.note_quoting(note),'),
        -- Mastodon dates a change of the policy only in the activity. A fetch
        -- would not confirm it, because it serves old copies for minutes.
        ('update_live_note(bigint,bigint,text)',$a$    stamp := fedis.note_time(note->>'updated');
$a$,$a$    stamp := fedis.note_time(note->>'updated');
    IF fedis.note_time(doc->>'published')>greatest(stamp,original.latest) THEN
        stamp := fedis.note_time(doc->>'published');
    END IF;
$a$),
        ('notification_batch(bigint,bigint)','q.state=''accepted''','q.state IN (''pending'',''accepted'')'),
        -- The worker alerts for requests from here and from elsewhere.
        ('quote_decision()',$a$        IF NEW.state='pending' THEN
            PERFORM fedis.add_alert(original.author_id,commentary.author_id,'quote',commentary.id,original.id);
        ELSIF NEW.state$a$,'        IF NEW.state'),
        ('decide_quote(bytea,bigint,text)',$a$    IF NOT EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,
        CASE audience_name WHEN 'public' THEN 'edit_public' WHEN 'unlisted' THEN 'edit_unlisted'
            WHEN 'followers' THEN 'read_followers_only' ELSE 'send_direct' END)
        WHERE coalesce(allowed,role IN ('manager','owner') OR audience_name IN ('public','unlisted'))
          AND (audience_name<>'followers' OR role IN ('manager','owner')))
    THEN$a$,'    IF NOT fedis.decides_quote(quoting,digest) THEN'),
        -- Quiet posts take part in quotes across servers as well.
        ('nonvote_target(bigint,bigint,bigint)','c.audience=''public''','c.audience IN (''public'',''unlisted'')'),
        ('nonvote_target(bigint,bigint,bigint)','p.audience=''public''','p.audience IN (''public'',''unlisted'')'),
        ('record_quote_response(bigint)','c.audience=''public'' AND p.audience=''public''',
            'c.audience IN (''public'',''unlisted'') AND p.audience IN (''public'',''unlisted'')'),
        -- Authors quote themselves at any time, as in Mastodon.
        ('publish(bytea,text,text,text,boolean,text,text,bigint[],bigint,bigint,text,jsonb,jsonb)',
            $a$            CASE WHEN q.quote_policy='public' THEN p.object_uri || '/quotes/' || target END,
            CASE WHEN q.quote_policy='public' THEN 'accepted' ELSE 'pending' END
        FROM fedis.posts p JOIN fedis.effective_accounts a ON a.id=p.author_id
        JOIN fedis.visible_posts(ARRAY[quoted],digest) v ON v.post_id=p.id
        LEFT JOIN fedis.quote_policies q ON q.post_id=p.id
        WHERE p.id=quoted AND (a.kind='local' OR
            (a.kind='remote' AND visibility='public' AND p.audience='public'
             AND q.quote_policy IS NULL AND EXISTS (
                 SELECT FROM fedis.remote_actors WHERE account_id=a.id)))
          AND p.boost_of_id IS NULL AND q.quote_policy IS DISTINCT FROM 'nobody'$a$,
            $a$            CASE WHEN q.at_once THEN p.object_uri || '/quotes/' || target END,
            CASE WHEN q.at_once THEN 'accepted' ELSE 'pending' END
        FROM fedis.posts p JOIN fedis.effective_accounts a ON a.id=p.author_id
        JOIN fedis.visible_posts(ARRAY[quoted],digest) v ON v.post_id=p.id
        CROSS JOIN LATERAL (SELECT answer<>'denied' AS allowed,a.kind='local' AND answer='automatic' AS at_once
            FROM (SELECT fedis.quote_approval(p.id,actor)->>'current_user' AS answer) approval) q
        WHERE p.id=quoted AND (a.kind='local' OR
            (a.kind='remote' AND visibility IN ('public','unlisted') AND p.audience IN ('public','unlisted')
             AND EXISTS (SELECT FROM fedis.remote_actors WHERE account_id=a.id)))
          AND p.boost_of_id IS NULL AND q.allowed$a$),
        ('status_batch(bigint[],bytea,text)',$a$'mentions', fedis.status_mentions(i.post_id, i.viewer), $a$,
            $a$'mentions', fedis.status_mentions(i.post_id, i.viewer), 'quote_approval', fedis.quote_approval(i.post_id, i.viewer), $a$),
        -- Only somebody who may decide learns what a pending quote is about.
        ('status_batch(bigint[],bytea,text)',$a$             q.request_uri
            FROM (roots r_1$a$,$a$             fedis.decides_quote(q.post_id, digest) AS deciding
            FROM (roots r_1$a$),
        ('status_batch(bigint[],bytea,text)',$a$                   WHERE (quotes.state = 'accepted'::text)$a$,
            $a$                   WHERE (quotes.state = 'accepted'::text OR quotes.deciding)$a$),
        ('status_batch(bigint[],bytea,text)',$a$((t.post_id = q.target_id) AND (q.state = 'accepted'::text))$a$,
            $a$((t.post_id = q.target_id) AND (q.state = 'accepted'::text OR q.deciding))$a$),
        ('status_batch(bigint[],bytea,text)',$a$                         ELSE q.state
                     END, 'quoted_status', t.body))$a$,$a$                         WHEN q.state='denied' THEN 'rejected'
                         ELSE q.state
                     END, 'quoted_status', t.body) || CASE
                         WHEN t.post_id IS NULL OR NOT q.deciding THEN '{}'
                         WHEN q.state='pending' THEN '{"decisions":["approve","deny"]}'::jsonb
                         ELSE '{"decisions":["revoke"]}' END)$a$)
    ) AS edits(target,anchor,body)
    LOOP
        definition := pg_get_functiondef(('fedis.' || edit.target)::regprocedure);
        IF array_length(string_to_array(definition,edit.anchor),1) IS DISTINCT FROM 2 THEN
            RAISE EXCEPTION 'unknown body of % at %',edit.target,edit.anchor;
        END IF;
        EXECUTE replace(definition,edit.anchor,edit.body);
    END LOOP;
END
$$;

-- Authors have not heard about the requests that wait for them so far.
SELECT fedis.enqueue('quote',q.post_id) FROM fedis.post_quotes q
JOIN fedis.posts p ON p.id=q.target_id JOIN fedis.accounts a ON a.id=p.author_id
WHERE q.state='pending' AND a.kind='local' AND p.deleted_at IS NULL;
