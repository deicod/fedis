CREATE TABLE fedis.lists (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    owner_id bigint NOT NULL REFERENCES fedis.accounts,
    title text NOT NULL CHECK (char_length(title) BETWEEN 1 AND 100),
    exclusive boolean NOT NULL,
    replies_policy text NOT NULL CHECK (replies_policy IN ('none','list','followed')),
    UNIQUE (owner_id,id)
);
CREATE TABLE fedis.list_members (
    owner_id bigint NOT NULL,
    list_id bigint NOT NULL,
    author_id bigint NOT NULL,
    PRIMARY KEY (owner_id,list_id,author_id),
    FOREIGN KEY (owner_id,list_id) REFERENCES fedis.lists(owner_id,id) ON DELETE CASCADE,
    FOREIGN KEY (owner_id,author_id) REFERENCES fedis.local_follows(follower,followed) ON DELETE CASCADE
);
CREATE INDEX member_lists ON fedis.list_members(owner_id,author_id);
REVOKE ALL ON fedis.lists, fedis.list_members FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.change_list(digest bytea, target bigint, label text, hide boolean,
    policy text, authors bigint[], adding boolean)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    person bigint;
    member bigint;
    matched bigint;
BEGIN
    SELECT m.account_id,m.user_id,m.id INTO actor,person,member
    FROM fedis.user_tokens t
    JOIN fedis.oauth_applications a ON a.id=t.application_id
    JOIN fedis.account_memberships m ON m.id=t.membership_id
    JOIN fedis.users u ON u.id=m.user_id
    JOIN fedis.accounts p ON p.id=m.account_id
    WHERE t.token_digest=digest AND t.grant_generation=a.grant_generation
      AND u.state='active' AND NOT p.suspended AND t.scopes <@ a.scopes
      AND 'write'=ANY(t.scopes)
    FOR SHARE;
    IF NOT FOUND OR NOT EXISTS (
        SELECT FROM fedis.permission_inputs(person,member,actor,'manage_follows')
        WHERE coalesce(allowed,role IN ('manager','owner'))
    ) THEN RETURN -1; END IF;
    IF target IS NULL THEN
        INSERT INTO fedis.lists(owner_id,title,exclusive,replies_policy)
        VALUES (actor,label,hide,policy) RETURNING id INTO target;
    ELSE
        PERFORM FROM fedis.lists WHERE owner_id=actor AND id=target FOR UPDATE;
        IF NOT FOUND THEN RETURN 0; END IF;
        IF cardinality(authors) NOT BETWEEN 1 AND 64 THEN RETURN -2; END IF;
        IF adding THEN
            PERFORM FROM fedis.local_follows WHERE follower=actor AND followed=ANY(authors)
                AND active ORDER BY followed FOR SHARE;
            GET DIAGNOSTICS matched = ROW_COUNT;
            IF matched <> cardinality(authors)
            THEN RETURN -2; END IF;
            INSERT INTO fedis.list_members SELECT actor,target,unnest(authors) ON CONFLICT DO NOTHING;
        ELSE
            DELETE FROM fedis.list_members WHERE owner_id=actor AND list_id=target AND author_id=ANY(authors);
        END IF;
    END IF;
    RETURN target;
END;
$$;
REVOKE ALL ON FUNCTION fedis.change_list(bytea,bigint,text,boolean,text,bigint[],boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.change_list(bytea,bigint,text,boolean,text,bigint[],boolean) TO fedis_runtime;

CREATE FUNCTION fedis.owns_list(digest bytea,target bigint) RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT EXISTS (SELECT FROM fedis.verify_token(digest) v JOIN fedis.lists l ON l.owner_id=v.account_id
        WHERE l.id=target AND v.scopes && ARRAY['read','read:statuses']);
END;
REVOKE ALL ON FUNCTION fedis.owns_list(bytea,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.owns_list(bytea,bigint) TO fedis_runtime;

CREATE FUNCTION fedis.list_page(digest bytea, lo bigint, hi bigint, newer boolean, amount integer, target bigint)
RETURNS TABLE(candidate bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH batch AS MATERIALIZED (
        SELECT recent.id FROM fedis.verify_token(digest) v
        JOIN fedis.list_members m ON m.owner_id=v.account_id AND m.list_id=target
        JOIN fedis.local_follows f ON f.follower=m.owner_id AND f.followed=m.author_id AND f.active
        CROSS JOIN LATERAL (
            SELECT p.id FROM fedis.posts p WHERE p.author_id=m.author_id AND p.deleted_at IS NULL
              AND p.audience IN ('public','unlisted','followers')
              AND p.id>lo AND (hi IS NULL OR p.id<hi)
            ORDER BY CASE WHEN newer THEN p.id END, p.id DESC LIMIT amount
        ) recent
        WHERE v.scopes && ARRAY['read','read:statuses'] AND amount BETWEEN 1 AND 40
        ORDER BY CASE WHEN newer THEN recent.id END, recent.id DESC LIMIT amount
    )
    SELECT b.id,s.author,s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
           s.followers_access,s.direct_access,s.payload
    FROM batch b LEFT JOIN fedis.status_batch(ARRAY(SELECT id FROM batch),digest) s
      ON s.post_id=b.id AND s.following
    ORDER BY CASE WHEN newer THEN b.id END, b.id DESC;
END;
REVOKE ALL ON FUNCTION fedis.list_page(bytea,bigint,bigint,boolean,integer,bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.list_page(bytea,bigint,bigint,boolean,integer,bigint) TO fedis_runtime;

CREATE OR REPLACE FUNCTION fedis.home_page(digest bytea, lo bigint, hi bigint, newer boolean, amount integer)
RETURNS TABLE(candidate bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT account_id FROM fedis.verify_token(digest)
        WHERE scopes && ARRAY['read','read:statuses'] AND amount BETWEEN 1 AND 40
    ), hidden AS MATERIALIZED (
        SELECT DISTINCT m.author_id FROM reader r JOIN fedis.list_members m ON m.owner_id=r.account_id
        JOIN fedis.lists l ON l.id=m.list_id AND l.exclusive
    ), authors AS (
        SELECT account_id AS id, NULL::bigint AS through_id FROM reader
        UNION ALL
        SELECT followed, CASE WHEN NOT a.pull AND f.home_generation=a.generation
                              THEN f.missing_through END
        FROM reader r JOIN fedis.local_follows f ON f.follower=r.account_id
        LEFT JOIN fedis.home_authors a ON a.author=f.followed
        WHERE f.active AND NOT EXISTS (SELECT FROM hidden WHERE author_id=f.followed)
    ), candidates AS (
        SELECT h.post_id AS id FROM reader r JOIN fedis.home_entries h USING(account_id)
        JOIN fedis.posts cached ON cached.id=h.post_id
        WHERE NOT EXISTS (SELECT FROM hidden WHERE author_id=cached.author_id)
          AND h.post_id>lo AND (hi IS NULL OR h.post_id<hi)
        UNION
        SELECT recent.id FROM authors a CROSS JOIN LATERAL (
            SELECT p.id FROM fedis.posts p
            WHERE (a.through_id IS NULL OR a.through_id>lo)
              AND p.id<=coalesce(a.through_id,9223372036854775807)
              AND p.author_id=a.id AND p.deleted_at IS NULL
              AND p.id>lo AND (hi IS NULL OR p.id<hi)
            ORDER BY CASE WHEN newer THEN p.id END, p.id DESC LIMIT amount
        ) recent
    ), batch AS MATERIALIZED (
        SELECT id FROM candidates
        ORDER BY CASE WHEN newer THEN id END, id DESC LIMIT amount
    )
    SELECT b.id,s.author,s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
           s.followers_access,s.direct_access,s.payload
    FROM batch b LEFT JOIN fedis.status_batch(ARRAY(SELECT id FROM batch),digest) s
      ON s.post_id=b.id AND (s.author=s.viewer OR s.following)
    ORDER BY CASE WHEN newer THEN b.id END, b.id DESC;
END;
REVOKE ALL ON FUNCTION fedis.home_page(bytea,bigint,bigint,boolean,integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.home_page(bytea,bigint,bigint,boolean,integer) TO fedis_runtime;
