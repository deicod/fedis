-- A local post gets a web address next to its permanent identity. It uses the
-- handle in the actor URI, so it stays the same as well.
CREATE OR REPLACE FUNCTION fedis.insert_text_post(author bigint, milliseconds bigint, source text, html text, warning text, sensitive_flag boolean, lang text, visibility text, recipients bigint[], mentions boolean[])
 RETURNS bigint
 LANGUAGE plpgsql
 SET search_path TO 'pg_catalog', 'pg_temp'
 SET lock_timeout TO '1s'
AS $function$
DECLARE
    actor text;
    instant timestamptz;
    candidate bigint;
    uri text;
BEGIN
    SELECT r.actor_uri INTO STRICT actor
    FROM fedis.effective_accounts a JOIN fedis.account_ids r USING (id)
    WHERE a.id = author AND a.kind = 'local' AND NOT a.suspended FOR SHARE;
    IF milliseconds IS NULL OR milliseconds NOT BETWEEN 1 AND 140737488355327 THEN
        RAISE EXCEPTION 'invalid post timestamp';
    END IF;
    instant := timestamptz 'epoch' + (milliseconds / 1000) * interval '1 second'
        + (milliseconds % 1000) * interval '1 millisecond';
    FOR attempt IN 1..16 LOOP
        candidate := (milliseconds << 16) | (nextval('fedis.status_suffix') & 65535);
        uri := actor || '/statuses/' || candidate;
        INSERT INTO fedis.posts (id, author_id, object_uri, url, published_at, received_at,
            source_text, content_html, spoiler_text, sensitive, language, audience)
        VALUES (candidate, author, uri, replace(actor, '/users/', '/@') || '/' || candidate,
            instant, instant,
            source, html, warning, sensitive_flag, lang, visibility)
        ON CONFLICT (id) DO NOTHING;
        IF FOUND THEN
            INSERT INTO fedis.post_recipients
                SELECT candidate, unnest(recipients), unnest(mentions);
            RETURN candidate;
        END IF;
    END LOOP;
    RETURN NULL;
END
$function$;

CREATE OR REPLACE FUNCTION fedis.change_boost(digest bytea, target bigint, adding boolean)
 RETURNS bigint
 LANGUAGE plpgsql
 STRICT SECURITY DEFINER
 SET search_path TO 'pg_catalog', 'pg_temp'
 SET lock_timeout TO '1s'
AS $function$
DECLARE
    actor bigint;
    person bigint;
    member bigint;
    original bigint;
    visibility text;
    wrapper bigint;
    instant timestamptz;
    uri text;
    address text;
    event_id bigint;
BEGIN
    SELECT m.account_id,m.user_id,m.id INTO actor,person,member FROM fedis.user_tokens t
    JOIN fedis.account_memberships m ON m.id=t.membership_id
    JOIN fedis.oauth_applications a ON a.id=t.application_id
    JOIN fedis.users u ON u.id=m.user_id
    JOIN fedis.accounts p ON p.id=m.account_id
    WHERE t.token_digest=digest AND 'write'=ANY(t.scopes) FOR SHARE;
    IF actor IS NULL OR actor IS DISTINCT FROM fedis.interaction_reader(digest)
    THEN RETURN NULL; END IF;
    SELECT coalesce(p.boost_of_id,p.id) INTO original FROM fedis.posts p
    JOIN fedis.visible_posts(ARRAY[target],digest) v ON v.post_id=p.id
    WHERE p.id=target AND v.viewer=actor;
    IF original IS NULL THEN RETURN 0; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(actor::text || ':' || original::text, 3));
    SELECT p.audience INTO visibility FROM fedis.posts p
    JOIN fedis.visible_posts(ARRAY[original],digest) v ON v.post_id=p.id
    WHERE p.id=original AND p.boost_of_id IS NULL AND p.deleted_at IS NULL
      AND p.audience IN ('public','unlisted') AND v.viewer=actor FOR SHARE OF p;
    IF NOT FOUND OR NOT EXISTS (SELECT FROM fedis.visible_posts(ARRAY[target],digest))
    THEN RETURN 0; END IF;
    SELECT id INTO wrapper FROM fedis.posts
    WHERE author_id=actor AND boost_of_id=original AND deleted_at IS NULL FOR UPDATE;
    IF adding THEN
        IF NOT EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'publish_' || visibility)
                       WHERE coalesce(allowed,true)) THEN RETURN NULL; END IF;
        IF wrapper IS NOT NULL THEN RETURN wrapper; END IF;
        instant := date_trunc('milliseconds',clock_timestamp());
        FOR attempt IN 1..16 LOOP
            wrapper := ((extract(epoch FROM instant)*1000)::bigint << 16)
                       | (nextval('fedis.status_suffix') & 65535);
            SELECT actor_uri || '/statuses/' || wrapper || '/activity',
                replace(actor_uri, '/users/', '/@') || '/' || wrapper INTO STRICT uri, address
            FROM fedis.account_ids WHERE id=actor;
            INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
                                    content_html,audience,boost_of_id)
            VALUES(wrapper,actor,uri,address,instant,instant,'',visibility,original)
            ON CONFLICT (id) DO NOTHING;
            EXIT WHEN FOUND;
            IF attempt=16 THEN RAISE EXCEPTION 'status IDs exhausted'; END IF;
        END LOOP;
    ELSE
        IF wrapper IS NULL THEN RETURN original; END IF;
        UPDATE fedis.posts SET deleted_at=clock_timestamp(),version=version+1,
            url=NULL,published_at=NULL,received_at=NULL,content_html=NULL,
            spoiler_text=NULL,sensitive=NULL,audience=NULL WHERE id=wrapper;
        DELETE FROM fedis.jobs j USING fedis.post_events e
        WHERE e.post_id=wrapper AND j.work_id=e.id AND j.kind IN ('home','notifications');
    END IF;
    event_id := fedis.record_post_event(wrapper);
    PERFORM fedis.enqueue('home',event_id);
    PERFORM fedis.enqueue('notifications',event_id);
    RETURN CASE WHEN adding THEN wrapper ELSE original END;
END
$function$;

UPDATE fedis.posts p SET url=replace(i.actor_uri,'/users/','/@') || '/' || p.id
FROM fedis.account_ids i WHERE i.id=p.author_id AND p.local AND p.deleted_at IS NULL;
