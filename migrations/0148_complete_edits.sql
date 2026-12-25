-- What an edit, a deletion and the source of a post take. The audience of a
-- post never changes.
CREATE FUNCTION fedis.may_edit(person bigint, member bigint, actor bigint, audience_name text) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN audience_name IN ('public','unlisted','followers','direct')
    AND EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,CASE audience_name
            WHEN 'public' THEN 'edit_public' WHEN 'unlisted' THEN 'edit_unlisted'
            WHEN 'followers' THEN 'read_followers_only' ELSE 'send_direct' END)
        WHERE coalesce(allowed,audience_name<>'direct' OR role IN ('manager','owner'))
          AND (audience_name<>'followers' OR role IN ('manager','owner')))
    AND (audience_name<>'direct' OR EXISTS (
        SELECT FROM fedis.permission_inputs(person,member,actor,'read_direct')
        WHERE coalesce(allowed,role IN ('manager','owner'))));
REVOKE ALL ON FUNCTION fedis.may_edit(bigint,bigint,bigint,text) FROM PUBLIC;

-- Lock a post for a change by its author. Without a post the ID is NULL.
CREATE FUNCTION fedis.hold_own_post(target bigint, digest bytea) RETURNS fedis.posts
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    post fedis.posts;
    actor bigint;
    person bigint;
    member bigint;
BEGIN
    SELECT m.account_id, m.user_id, m.id INTO actor, person, member
    FROM fedis.user_tokens t
    JOIN fedis.oauth_applications a ON a.id = t.application_id
    JOIN fedis.account_memberships m ON m.id = t.membership_id
    JOIN fedis.users u ON u.id = m.user_id
    JOIN fedis.effective_accounts p ON p.id = m.account_id
    WHERE t.token_digest = digest AND t.grant_generation = a.grant_generation
      AND u.state = 'active' AND NOT p.suspended AND t.scopes <@ a.scopes
      AND t.scopes && ARRAY['write','write:statuses']
    FOR SHARE;
    IF NOT FOUND THEN RAISE insufficient_privilege; END IF;

    SELECT * INTO post FROM fedis.posts
    WHERE id=target AND author_id=actor AND deleted_at IS NULL AND boost_of_id IS NULL FOR UPDATE;
    IF FOUND AND NOT fedis.may_edit(person,member,actor,post.audience) THEN
        RAISE insufficient_privilege;
    END IF;
    RETURN post;
END
$$;
REVOKE ALL ON FUNCTION fedis.hold_own_post(bigint,bytea) FROM PUBLIC;

DROP FUNCTION fedis.edit_status(bigint,bytea,text,jsonb,jsonb);
DROP FUNCTION fedis.edit_text_status(bigint,bytea,text);
DROP FUNCTION fedis.delete_status(bigint,bytea);
DROP FUNCTION fedis.delete_text_status(bigint,bytea);

-- NULL keeps a value. An empty warning or language, the JSON null as a poll
-- and an empty list of files remove one. The last four arguments are facts
-- that clients repeat. An edit cannot change them.
CREATE FUNCTION fedis.edit_status(target bigint, digest bytea, source text DEFAULT NULL,
    spec jsonb DEFAULT NULL, attachments jsonb DEFAULT NULL, warning text DEFAULT NULL,
    sensitive_flag boolean DEFAULT NULL, lang text DEFAULT NULL, visibility text DEFAULT NULL,
    parent bigint DEFAULT NULL, quoted bigint DEFAULT NULL, policy text DEFAULT NULL) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    old fedis.posts;
    old_poll jsonb;
    event_id bigint;
BEGIN
    old := fedis.hold_own_post(target,digest);
    IF old.id IS NULL THEN RETURN false; END IF;
    IF visibility<>(CASE old.audience WHEN 'followers' THEN 'private' ELSE old.audience END)
       OR (parent IS NOT NULL AND NOT EXISTS (
           SELECT FROM fedis.posts WHERE id=parent AND object_uri=old.reply_to_uri))
       OR (quoted IS NOT NULL AND NOT EXISTS (
           SELECT FROM fedis.post_quotes WHERE post_id=target AND target_id=quoted))
       -- Nobody else can quote a post with a limited audience anyway.
       OR (old.audience IN ('public','unlisted') AND policy<>coalesce(
           (SELECT quote_policy FROM fedis.quote_policies WHERE post_id=target),'manual'))
    THEN RAISE invalid_parameter_value; END IF;

    source := coalesce(source,old.source_text);
    warning := coalesce(warning,old.spoiler_text);
    sensitive_flag := coalesce(sensitive_flag,old.sensitive);
    lang := nullif(coalesce(lang,old.language),'');
    IF octet_length(source) > 20000 OR btrim(source) = '' THEN RAISE invalid_parameter_value; END IF;

    old_poll := fedis.poll_view(target,NULL);
    BEGIN
        INSERT INTO fedis.post_revisions VALUES (
            target, old.version, coalesce(old.edited_at,old.published_at), old.source_text,
            old.content_html, old.spoiler_text, old.sensitive, old.language, old_poll);
        -- Never accept caller-rendered HTML through the runtime grant.
        UPDATE fedis.posts SET source_text=source, content_html=fedis.text_html(source,NULL),
            spoiler_text=warning, sensitive=sensitive_flag, language=lang,
            edited_at=clock_timestamp(), version=version+1 WHERE id=target;
        IF spec='null' THEN
            DELETE FROM fedis.polls WHERE post_id=target;
        ELSE
            PERFORM fedis.set_poll(target,spec);
        END IF;
        PERFORM fedis.attach_media(target,digest,attachments);

        -- An edit without a change leaves no trace. A poll sent again ends at
        -- another time, so it always counts as a change.
        IF (source,warning,sensitive_flag,lang) IS NOT DISTINCT FROM
               (old.source_text,old.spoiler_text,old.sensitive,old.language)
           AND (spec IS NULL OR (spec='null' AND old_poll IS NULL))
           AND (SELECT count(DISTINCT files) FROM (
                SELECT array_agg((m.position,m.media_id,m.file_version,m.description,m.x,m.y)::text
                    ORDER BY m.position)::text AS files
                FROM (VALUES (old.version),(old.version+1)) v(revision)
                LEFT JOIN fedis.post_media m ON m.post_id=target AND m.revision=v.revision
                GROUP BY v.revision) lists)=1
        THEN RAISE EXCEPTION SQLSTATE 'FD004'; END IF;
        -- Bound the full-history response.
        IF old.version >= 64 THEN RAISE invalid_parameter_value; END IF;

        event_id := fedis.record_post_event(target);
        PERFORM fedis.enqueue('home',event_id);
        PERFORM fedis.enqueue('notifications',event_id);
    EXCEPTION WHEN SQLSTATE 'FD004' THEN NULL;
    END;
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION fedis.edit_status(bigint,bytea,text,jsonb,jsonb,text,boolean,text,text,bigint,bigint,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.edit_status(bigint,bytea,text,jsonb,jsonb,text,boolean,text,text,bigint,bigint,text) TO fedis_runtime;

-- Return the status like a lookup with the same token did just before, with
-- its source in place of the HTML. Without read access only NULLs remain.
CREATE FUNCTION fedis.delete_status(target bigint, digest bytea)
RETURNS TABLE(author bigint, audience_name text, viewer bigint, addressed boolean, following boolean,
    blocked boolean, followers_access boolean, direct_access boolean, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    old fedis.posts;
    event_id bigint;
BEGIN
    old := fedis.hold_own_post(target,digest);
    IF old.id IS NULL THEN RETURN; END IF;
    RETURN QUERY SELECT v.author,v.audience_name,v.viewer,v.addressed,v.following,v.blocked,
            v.followers_access,v.direct_access,
            (v.payload::jsonb - 'content' || jsonb_build_object('text',old.source_text))::text
        FROM (VALUES (true)) one LEFT JOIN fedis.status_lookup(target,digest) v ON v.viewer IS NOT NULL;

    UPDATE fedis.posts SET deleted_at=clock_timestamp(), version=version+1,
        url=NULL, published_at=NULL, received_at=NULL, edited_at=NULL,
        source_text=NULL, content_html=NULL, spoiler_text=NULL, sensitive=NULL,
        language=NULL, audience=NULL WHERE id=target;
    DELETE FROM fedis.post_revisions WHERE post_id=target;
    DELETE FROM fedis.post_recipients WHERE post_id=target;

    -- Removing leased rows fences their completion and retry. Work IDs
    -- are only post event IDs within these two queues.
    DELETE FROM fedis.jobs j USING fedis.post_events e
    WHERE e.post_id=target AND j.work_id=e.id AND j.kind IN ('home','notifications');
    event_id := fedis.record_post_event(target);
    PERFORM fedis.enqueue('home',event_id);
    PERFORM fedis.enqueue('notifications',event_id);
END
$$;
REVOKE ALL ON FUNCTION fedis.delete_status(bigint,bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.delete_status(bigint,bytea) TO fedis_runtime;

-- Only for the author's profile. The payload is null for a member who can read
-- the post but not edit it.
CREATE FUNCTION fedis.status_source(target bigint, digest bytea)
RETURNS TABLE(author bigint, audience_name text, viewer bigint, addressed boolean, following boolean,
    blocked boolean, followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT v.author,v.audience_name,v.viewer,v.addressed,v.following,v.blocked,
        v.followers_access,v.direct_access,
        CASE WHEN fedis.may_edit(m.user_id,m.id,m.account_id,p.audience)
            THEN json_build_object('id',p.id::text,'text',p.source_text,'spoiler_text',p.spoiler_text)::text
            ELSE 'null' END
    FROM fedis.visible_posts(ARRAY[target],digest) v
    JOIN fedis.posts p ON p.id=v.post_id AND p.boost_of_id IS NULL
    JOIN fedis.user_tokens t ON t.token_digest=digest
    JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=p.author_id;
END;
REVOKE ALL ON FUNCTION fedis.status_source(bigint,bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.status_source(bigint,bytea) TO fedis_runtime;
