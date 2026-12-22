-- Only public, validated presentation fields. Never change the local ID,
-- handle, key, follow policy or search eligibility from a REST response.
CREATE TABLE fedis.remote_profiles (
    subject bigint PRIMARY KEY REFERENCES fedis.remote_actors,
    handle text NOT NULL,
    details jsonb,
    refreshed timestamptz,
    next_lookup timestamptz,
    next_outbox timestamptz
);
REVOKE ALL ON fedis.remote_profiles FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.profile_card(subject bigint, digest bytea, scope text)
RETURNS text LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT (fedis.alert_account(a.id,false) || jsonb_build_object(
        'note',replace(replace(replace(a.bio,'&','&amp;'),'<','&lt;'),'>','&gt;'),
        'followers_count',(SELECT count(*) FROM fedis.local_follows WHERE followed=a.id AND active),
        'following_count',(SELECT count(*) FROM fedis.local_follows WHERE follower=a.id AND active),
        'statuses_count',(SELECT count(*) FROM fedis.posts WHERE author_id=a.id
                          AND deleted_at IS NULL AND audience='public')))::text
    FROM fedis.effective_accounts a
    WHERE a.id=subject AND NOT a.suspended AND (a.kind='local' OR EXISTS (
        SELECT FROM fedis.remote_actors r WHERE r.account_id=a.id AND r.handle IS NOT NULL))
      AND (digest IS NULL OR EXISTS (
          SELECT FROM fedis.verify_token(digest) v WHERE v.account_id IS NOT NULL
            AND scope IN ('read:accounts','read:statuses') AND v.scopes && ARRAY['read',scope]
            AND NOT EXISTS (SELECT FROM fedis.local_blocks
                WHERE (blocker,blocked) IN ((v.account_id,a.id),(a.id,v.account_id)))
      ));
END;

-- A short lease per known account coalesces misses without keeping a
-- database session during network I/O. Failed attempts also back off.
CREATE FUNCTION fedis.claim_profile(target bigint, digest bytea, timeline boolean)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='500ms' AS $$
DECLARE
    address text;
    actor text;
BEGIN
    SELECT r.handle,i.actor_uri INTO address,actor FROM fedis.remote_actors r
    JOIN fedis.effective_accounts a ON a.id=r.account_id AND NOT a.suspended
    JOIN fedis.account_ids i ON i.id=a.id
    WHERE r.account_id=target AND r.handle IS NOT NULL AND
        (NOT timeline OR (digest IS NOT NULL AND fedis.profile_visible(target,digest)));
    IF NOT FOUND THEN RETURN NULL; END IF;
    INSERT INTO fedis.remote_profiles AS p(subject,handle,next_lookup,next_outbox)
        VALUES(target,address,
            CASE WHEN NOT timeline THEN now()+interval '30 seconds' END,
            CASE WHEN timeline THEN now()+interval '2 minutes' END)
        ON CONFLICT(subject) DO UPDATE SET
            handle=address,
            details=CASE WHEN p.handle=address THEN p.details END,
            next_lookup=CASE WHEN NOT timeline THEN excluded.next_lookup
                             WHEN p.handle=address THEN p.next_lookup END,
            next_outbox=CASE WHEN timeline THEN excluded.next_outbox
                             WHEN p.handle=address THEN p.next_outbox END
        WHERE p.handle<>address OR coalesce(
            CASE WHEN timeline THEN p.next_outbox ELSE p.next_lookup END <= now(), true);
    IF FOUND THEN RETURN actor; END IF;
    RETURN NULL;
END
$$;

CREATE FUNCTION fedis.save_profile(target bigint, actor text, address text, payload text)
RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    data jsonb;
BEGIN
    IF octet_length(payload)>65536 THEN RETURN; END IF;
    data := payload::jsonb;
    UPDATE fedis.remote_profiles p SET refreshed=now(),next_lookup=now()+interval '5 minutes',
        details=CASE WHEN data IS NOT NULL THEN jsonb_build_object('display_name',data->>'display_name','note',fedis.note_html(data->>'note'),
            'created_at',data->>'created_at','url',data->>'url','bot',data->'bot','locked',data->'locked',
            'avatar',data->>'avatar','header',data->>'header','followers_count',data->'followers_count',
            'following_count',data->'following_count','statuses_count',data->'statuses_count') END
    FROM fedis.remote_actors r JOIN fedis.account_ids i ON i.id=r.account_id
        JOIN fedis.effective_accounts a ON a.id=i.id AND NOT a.suspended
    WHERE p.subject=target AND i.id=target AND i.actor_uri=actor AND r.handle=address AND p.handle=address;
END
$$;

CREATE FUNCTION fedis.profile_details(targets bigint[])
RETURNS TABLE(subject bigint,actor text,handle text,details text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT p.subject,i.actor_uri,p.handle,
        (CASE WHEN fedis.restricted(i.id,'sensitive') THEN p.details-'avatar'-'header'
            ELSE p.details END)::text
    FROM fedis.remote_profiles p
    JOIN fedis.remote_actors r ON r.account_id=p.subject AND r.handle=p.handle
    JOIN fedis.account_ids i ON i.id=p.subject
    JOIN fedis.effective_accounts a ON a.id=i.id AND NOT a.suspended
    WHERE p.subject=ANY(targets) AND cardinality(targets)<=80 AND p.details IS NOT NULL
        AND p.refreshed>now()-interval '1 day';
END;

CREATE FUNCTION fedis.read_relationships(digest bytea, peers bigint[], with_suspended boolean)
RETURNS SETOF text LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT jsonb_build_object('id',p.id::text,'following',o.active IS TRUE,'requested',o.active IS FALSE,
        'showing_reblogs',o.active IS NOT NULL,'followed_by',i.active IS TRUE,'requested_by',i.active IS FALSE,
        'blocking',EXISTS(SELECT FROM fedis.local_blocks WHERE blocker=v.account_id AND blocked=p.id),
        'blocked_by',EXISTS(SELECT FROM fedis.local_blocks WHERE blocker=p.id AND blocked=v.account_id),
        'notifying',coalesce(o.notify,false),'languages',null,'muting',false,'muting_notifications',false,
        'domain_blocking',false,'endorsed',false,'note','')::text
    FROM fedis.verify_token(digest) v CROSS JOIN unnest(peers) WITH ORDINALITY p(id,n)
    JOIN fedis.effective_accounts a ON a.id=p.id AND (with_suspended OR NOT a.suspended)
    LEFT JOIN fedis.local_follows o ON o.follower=v.account_id AND o.followed=p.id
    LEFT JOIN fedis.local_follows i ON i.follower=p.id AND i.followed=v.account_id
    WHERE v.account_id IS NOT NULL AND v.scopes && ARRAY['read','read:follows','follow']
      AND cardinality(peers)<=80 AND a.kind IN ('local','remote') ORDER BY n;
END;

-- Only the origin's own public Creates from its authenticated HTTPS outbox.
-- Use a transaction-local envelope for the normal author, deduplication,
-- tombstone, sanitization and attachment checks. Never enqueue a delivery.
CREATE FUNCTION fedis.profile_create(target bigint, digest bytea, actor text, payload text)
RETURNS bigint LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout='500ms' AS $$
DECLARE
    doc jsonb;
    note jsonb;
    work bigint;
    result bigint;
    everyone constant text := 'https://www.w3.org/ns/activitystreams#Public';
BEGIN
    PERFORM pg_advisory_xact_lock_shared(1178944585,100);
    IF octet_length(payload)>131072 OR NOT fedis.profile_visible(target,digest)
        OR NOT EXISTS (SELECT FROM fedis.remote_actors r JOIN fedis.account_ids i ON i.id=r.account_id
            WHERE i.id=target AND i.actor_uri=actor AND r.handle IS NOT NULL)
        THEN RETURN NULL; END IF;
    doc := payload::jsonb;
    note := doc->'object';
    PERFORM pg_advisory_xact_lock(hashtextextended(note->>'id',47));
    IF (doc->>'type'='Create' AND doc->>'actor'=actor AND note->>'type'='Note'
        AND note->>'attributedTo'=actor AND everyone=ANY(fedis.addresses(note->'to'))
        AND everyone=ANY(fedis.addresses(doc->'to'))) IS NOT TRUE
        OR doc ?| ARRAY['bto','bcc'] OR note ?| ARRAY['bto','bcc']
        OR coalesce(note->'inReplyTo','null') <> 'null'::jsonb
        OR EXISTS (SELECT FROM fedis.posts WHERE object_uri=note->>'id')
        OR EXISTS (SELECT FROM fedis.account_ids i JOIN fedis.accounts a USING(id)
            WHERE a.kind='local' AND i.actor_uri=ANY(fedis.addresses(note->'to') || fedis.addresses(note->'cc')))
        THEN RETURN NULL; END IF;
    INSERT INTO fedis.inbox(sender,key_id,target,body)
        SELECT actor,'outbox','https://'||domain||'/inbox',convert_to(payload,'UTF8')
        FROM fedis.instance WHERE singleton RETURNING id INTO STRICT work;
    result := fedis.import_note(work);
    DELETE FROM fedis.inbox WHERE id=work;
    -- The object lock and existence check above ensure these are the
    -- insert triggers of this new historical Note, never another delivery.
    DELETE FROM fedis.jobs WHERE kind='remote_alert' AND work_id=result;
    DELETE FROM fedis.live_changes WHERE post_id=result AND event='create';
    RETURN result;
END
$$;

REVOKE ALL ON FUNCTION fedis.profile_card(bigint,bytea,text), fedis.claim_profile(bigint,bytea,boolean),
    fedis.save_profile(bigint,text,text,text), fedis.profile_details(bigint[]),
    fedis.read_relationships(bytea,bigint[],boolean), fedis.profile_create(bigint,bytea,text,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.profile_card(bigint,bytea,text), fedis.claim_profile(bigint,bytea,boolean),
    fedis.save_profile(bigint,text,text,text), fedis.profile_details(bigint[]),
    fedis.read_relationships(bytea,bigint[],boolean), fedis.profile_create(bigint,bytea,text,text) TO fedis_runtime;
