ALTER TABLE fedis.posts
    ALTER COLUMN url DROP NOT NULL,
    ALTER COLUMN published_at DROP NOT NULL,
    ALTER COLUMN received_at DROP NOT NULL,
    ALTER COLUMN source_text DROP NOT NULL,
    ALTER COLUMN content_html DROP NOT NULL,
    ALTER COLUMN spoiler_text DROP NOT NULL,
    ALTER COLUMN sensitive DROP NOT NULL,
    ALTER COLUMN audience DROP NOT NULL,
    ADD CONSTRAINT post_shape CHECK (
        CASE WHEN deleted_at IS NULL THEN
            num_nulls(url,published_at,received_at,source_text,content_html,
                      spoiler_text,sensitive,audience) = 0
        ELSE
            num_nonnulls(url,published_at,received_at,edited_at,source_text,
                         content_html,spoiler_text,sensitive,language,audience) = 0
        END
    );

CREATE FUNCTION fedis.delete_status(target bigint, digest bytea)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    person bigint;
    member bigint;
    member_role text;
    audience_name text;
    event_id bigint;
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

    SELECT audience INTO audience_name FROM fedis.posts
    WHERE id=target AND author_id=actor AND deleted_at IS NULL FOR UPDATE;
    IF NOT FOUND THEN RETURN NULL; END IF;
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
    RETURN json_build_object('id',target::text)::text;
END
$$;
REVOKE ALL ON FUNCTION fedis.delete_status(bigint,bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.delete_status(bigint,bytea) TO fedis_runtime;
