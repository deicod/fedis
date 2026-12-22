CREATE TABLE fedis.post_revisions (
    post_id bigint NOT NULL REFERENCES fedis.posts,
    version bigint NOT NULL,
    started_at timestamptz NOT NULL,
    source_text text NOT NULL,
    content_html text NOT NULL,
    spoiler_text text NOT NULL,
    sensitive boolean NOT NULL,
    language text,
    PRIMARY KEY (post_id, version)
);
REVOKE ALL ON fedis.post_revisions FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.edit_status(target bigint, digest bytea, source text)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    old_post fedis.posts%ROWTYPE;
    actor bigint;
    person bigint;
    member bigint;
    member_role text;
    audience_name text;
    html text;
    event_id bigint;
    edited timestamptz;
BEGIN
    SELECT m.account_id, m.user_id, m.id, m.role INTO actor, person, member, member_role
    FROM fedis.user_tokens t
    JOIN fedis.oauth_applications a ON a.id = t.application_id
    JOIN fedis.account_memberships m ON m.id = t.membership_id
    JOIN fedis.users u ON u.id = m.user_id
    JOIN fedis.accounts p ON p.id = m.account_id
    WHERE t.token_digest = digest AND t.grant_generation = a.grant_generation
      AND u.state = 'active' AND NOT p.suspended AND t.scopes <@ a.scopes
      AND t.scopes && ARRAY['write','write:statuses']
    FOR SHARE;
    IF NOT FOUND THEN RAISE insufficient_privilege; END IF;

    SELECT * INTO old_post FROM fedis.posts
    WHERE id=target AND author_id=actor AND deleted_at IS NULL FOR UPDATE;
    IF NOT FOUND THEN RETURN NULL; END IF;
    audience_name := old_post.audience;
    -- Check edit permissions for the immutable audience.
    IF NOT (CASE audience_name
        WHEN 'public' THEN EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'edit_public')
                                   WHERE coalesce(allowed,true))
        WHEN 'unlisted' THEN EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'edit_unlisted')
                                     WHERE coalesce(allowed,true))
        WHEN 'followers' THEN member_role IN ('manager','owner') AND EXISTS (
            SELECT FROM fedis.permission_inputs(person,member,actor,'read_followers_only')
            WHERE coalesce(allowed,true))
        WHEN 'direct' THEN EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'send_direct')
                                  WHERE coalesce(allowed,role IN ('manager','owner')))
            AND EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'read_direct')
                        WHERE coalesce(allowed,role IN ('manager','owner')))
        ELSE false END) THEN
        RAISE insufficient_privilege;
    END IF;

    -- Bound the full-history response.
    IF old_post.version >= 64 OR octet_length(source) > 16384 OR btrim(source) = '' THEN
        RAISE invalid_parameter_value;
    END IF;
    INSERT INTO fedis.post_revisions VALUES (
        target, old_post.version, coalesce(old_post.edited_at,old_post.published_at),
        old_post.source_text, old_post.content_html, old_post.spoiler_text,
        old_post.sensitive, old_post.language
    );
    -- Never accept caller-rendered HTML through the runtime grant.
    html := replace(replace(replace(replace(replace(source,
        '&','&amp;'),'<','&lt;'),'>','&gt;'),'"','&quot;'),'''','&#39;');
    html := '<p>' || regexp_replace(html, E'\\r\\n?|\\n', '<br>', 'g') || '</p>';
    UPDATE fedis.posts SET source_text=source, content_html=html,
        edited_at=clock_timestamp(), version=version+1 WHERE id=target
    RETURNING edited_at INTO edited;
    event_id := fedis.record_post_event(target);
    PERFORM fedis.enqueue('home',event_id);
    PERFORM fedis.enqueue('notifications',event_id);
    RETURN json_build_object('id',target::text,'uri',old_post.object_uri,'url',old_post.url,
        'created_at',old_post.published_at,'edited_at',edited,'content',html,
        'visibility',CASE audience_name WHEN 'followers' THEN 'private' ELSE audience_name END)::text;
END
$$;
REVOKE ALL ON FUNCTION fedis.edit_status(bigint,bytea,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.edit_status(bigint,bytea,text) TO fedis_runtime;

-- Authorize once in the same snapshot as all versions, including the live one.
CREATE FUNCTION fedis.status_history(target bigint, digest bytea)
RETURNS TABLE(author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean,
    payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT s.author,s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
        s.followers_access,s.direct_access,
        (SELECT json_agg(json_build_object(
            'created_at',started_at,'content',content_html,'spoiler_text',spoiler_text,
            'sensitive',sensitive,'language',language,'account',s.payload::json->'account'
        ) ORDER BY version)::text
        FROM (
            SELECT version,started_at,content_html,spoiler_text,sensitive,language
            FROM fedis.post_revisions WHERE post_id=target
            UNION ALL
            SELECT version,coalesce(edited_at,published_at),content_html,spoiler_text,sensitive,language
            FROM fedis.posts WHERE id=target
        ) versions)
    FROM fedis.status_lookup(target,digest) s;
END;
REVOKE ALL ON FUNCTION fedis.status_history(bigint,bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.status_history(bigint,bytea) TO fedis_runtime;
