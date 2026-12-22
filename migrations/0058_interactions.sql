ALTER TABLE fedis.membership_permissions DROP CONSTRAINT membership_permissions_permission_check,
    ADD CHECK (permission IN (
        'upload_media', 'publish_public', 'publish_unlisted', 'edit_public', 'edit_unlisted',
        'edit_profile', 'manage_follows', 'manage_blocks', 'read_followers_only',
        'read_direct', 'send_direct', 'invite', 'manage_memberships',
        'transfer_ownership', 'delete_account', 'manage_interactions'
    ));

CREATE TABLE fedis.interactions (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    account_id bigint NOT NULL REFERENCES fedis.accounts ON DELETE CASCADE,
    post_id bigint NOT NULL REFERENCES fedis.posts ON DELETE CASCADE,
    kind text NOT NULL CHECK (kind IN ('favourite','bookmark')),
    UNIQUE (account_id,post_id,kind)
);
CREATE INDEX interaction_page ON fedis.interactions(account_id,kind,id);
CREATE INDEX interaction_counts ON fedis.interactions(post_id,kind);
REVOKE ALL ON fedis.interactions FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.interaction_reader(digest bytea) RETURNS bigint
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT v.account_id FROM fedis.verify_token(digest) v
    JOIN fedis.user_tokens t ON t.token_digest=digest
    JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=v.account_id
    CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'manage_interactions') p
    WHERE coalesce(p.allowed,p.role IN ('manager','owner'));
END;
REVOKE ALL ON FUNCTION fedis.interaction_reader(bytea) FROM PUBLIC;

CREATE OR REPLACE FUNCTION fedis.status_batch(targets bigint[], digest bytea)
RETURNS TABLE(post_id bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean,
    payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH items AS MATERIALIZED (
        SELECT v.*, p.reply_to_uri FROM fedis.visible_posts(targets,digest) v
        JOIN fedis.posts p ON p.id=v.post_id
    ), parents AS MATERIALIZED (
        SELECT p.id,p.object_uri FROM items i JOIN fedis.posts p ON p.object_uri=i.reply_to_uri
    )
    SELECT i.post_id,i.author,i.audience_name,i.viewer,i.addressed,i.following,
        i.blocked,i.followers_access,i.direct_access,
        (i.payload::jsonb || jsonb_build_object('in_reply_to_id',v.post_id::text,
            'in_reply_to_account_id',v.author::text,
            'favourites_count',(SELECT count(*) FROM fedis.interactions
                WHERE post_id=i.post_id AND kind='favourite'))
         || CASE WHEN i.viewer=(SELECT fedis.interaction_reader(digest)) THEN
            jsonb_build_object(
                'favourited',EXISTS (SELECT FROM fedis.interactions
                    WHERE (account_id,post_id,kind)=(i.viewer,i.post_id,'favourite')),
                'bookmarked',EXISTS (SELECT FROM fedis.interactions
                    WHERE (account_id,post_id,kind)=(i.viewer,i.post_id,'bookmark')))
            ELSE '{}'::jsonb END)::text
    FROM items i LEFT JOIN (
        SELECT DISTINCT p.object_uri,s.post_id,s.author FROM parents p
        JOIN fedis.visible_posts(ARRAY(SELECT id FROM parents),digest) s ON s.post_id=p.id
    ) v ON v.object_uri=i.reply_to_uri;
END;

CREATE FUNCTION fedis.change_interaction(digest bytea, target bigint, action text, adding boolean)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER STRICT
SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
BEGIN
    SELECT m.account_id INTO actor FROM fedis.user_tokens t
    JOIN fedis.account_memberships m ON m.id=t.membership_id
    JOIN fedis.oauth_applications a ON a.id=t.application_id
    JOIN fedis.users u ON u.id=m.user_id
    JOIN fedis.accounts p ON p.id=m.account_id
    WHERE t.token_digest=digest AND 'write'=ANY(t.scopes) FOR SHARE;
    IF actor IS NULL THEN RETURN NULL; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(actor::text || ':' || target::text, 2));
    IF actor IS DISTINCT FROM fedis.interaction_reader(digest) THEN RETURN NULL; END IF;
    IF NOT EXISTS (SELECT FROM fedis.visible_posts(ARRAY[target],digest) v
                   WHERE v.viewer=actor) THEN RETURN false; END IF;
    IF adding THEN
        INSERT INTO fedis.interactions(account_id,post_id,kind) VALUES(actor,target,action)
        ON CONFLICT (account_id,post_id,kind) DO NOTHING;
    ELSE
        DELETE FROM fedis.interactions WHERE (account_id,post_id,kind)=(actor,target,action);
    END IF;
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION fedis.change_interaction(bytea,bigint,text,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.change_interaction(bytea,bigint,text,boolean) TO fedis_runtime;

CREATE FUNCTION fedis.saved_page(digest bytea, lo bigint, hi bigint, newer boolean, amount integer, action text)
RETURNS TABLE(candidate bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH batch AS MATERIALIZED (
        SELECT id,post_id FROM fedis.interactions
        WHERE account_id=(SELECT fedis.interaction_reader(digest)) AND kind=action
          AND EXISTS (SELECT FROM fedis.verify_token(digest) WHERE 'read'=ANY(scopes))
          AND amount BETWEEN 1 AND 40 AND id>lo AND (hi IS NULL OR id<hi)
        ORDER BY CASE WHEN newer THEN id END, id DESC LIMIT amount
    )
    SELECT b.id,s.author,s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
           s.followers_access,s.direct_access,s.payload
    FROM batch b LEFT JOIN fedis.status_batch(ARRAY(SELECT post_id FROM batch),digest) s
      ON s.post_id=b.post_id
    ORDER BY CASE WHEN newer THEN b.id END, b.id DESC;
END;
REVOKE ALL ON FUNCTION fedis.saved_page(bytea,bigint,bigint,boolean,integer,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.saved_page(bytea,bigint,bigint,boolean,integer,text) TO fedis_runtime;
