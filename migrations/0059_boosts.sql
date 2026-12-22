ALTER TABLE fedis.posts ADD COLUMN boost_of_id bigint REFERENCES fedis.posts,
    ADD CHECK (boost_of_id IS NULL OR (boost_of_id<>id AND (deleted_at IS NOT NULL OR
        (source_text IS NULL AND content_html='' AND edited_at IS NULL
         AND reply_to_uri IS NULL AND audience IN ('public','unlisted')))));
CREATE UNIQUE INDEX one_live_boost ON fedis.posts(boost_of_id,author_id)
    WHERE boost_of_id IS NOT NULL AND deleted_at IS NULL;
DROP TRIGGER check_post_source ON fedis.posts;
CREATE TRIGGER check_post_source BEFORE INSERT OR UPDATE ON fedis.posts
FOR EACH ROW WHEN (NEW.deleted_at IS NULL AND NEW.source_text IS NULL AND NEW.boost_of_id IS NULL)
EXECUTE FUNCTION fedis.check_post_source();

-- Wrappers are local interactions. Keep them out of Note delivery and dereferencing.
CREATE OR REPLACE FUNCTION fedis.capture_create() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    prior fedis.outbound_creates;
    suffix text := '/activity';
BEGIN
    IF EXISTS (SELECT FROM fedis.posts WHERE id=NEW.post_id AND boost_of_id IS NOT NULL)
    THEN
        -- The home writer shares publication metadata with expansion.
        -- Keep a completed snapshot without payload or delivery work.
        INSERT INTO fedis.outbound_creates(event,uri,audience,explicit_ids,publication,last_follower,complete)
        SELECT NEW.id,p.object_uri,p.audience,'{}',pg_current_snapshot(),
            (SELECT max(follower) FROM fedis.local_follows WHERE followed=p.author_id AND active),true
        FROM fedis.posts p WHERE p.id=NEW.post_id AND p.deleted_at IS NULL;
        RETURN NEW;
    END IF;
    IF NEW.version > 1 THEN
        SELECT c.* INTO prior FROM fedis.outbound_creates c JOIN fedis.post_events e ON e.id=c.event
        WHERE e.post_id=NEW.post_id AND e.version=NEW.version-1;
        IF NOT FOUND THEN RETURN NEW; END IF;
        DELETE FROM fedis.jobs WHERE kind='expand' AND work_id=prior.event;
        UPDATE fedis.outbound_creates SET explicit_ids='{}',complete=true,payload=NULL
        WHERE event=prior.event;
        suffix := '/updates/' || NEW.version;
    END IF;
    INSERT INTO fedis.outbound_creates(event,uri,audience,explicit_ids,publication,last_follower,payload)
    SELECT NEW.id,p.object_uri || suffix,p.audience,
        coalesce(prior.explicit_ids,ARRAY(SELECT r.account_id FROM fedis.post_recipients r
              JOIN fedis.remote_actors USING(account_id) WHERE r.post_id=p.id)),
        coalesce(prior.publication,pg_current_snapshot()),
        CASE WHEN NEW.version>1 THEN prior.last_follower
             WHEN p.audience IN ('public','unlisted','followers') THEN (
            SELECT max(follower) FROM fedis.local_follows WHERE followed=p.author_id AND active
        ) END,
        jsonb_build_object('@context',note->'@context',
            'type',CASE WHEN NEW.version=1 THEN 'Create' ELSE 'Update' END,
            'id',p.object_uri || suffix,'actor',i.actor_uri,'object',note,
            'published',coalesce(note->'updated',note->'published'),'to',note->'to','cc',note->'cc')
    FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
    JOIN fedis.account_ids i ON i.id=a.id
    CROSS JOIN LATERAL fedis.local_note(p,i.actor_uri) note
    WHERE p.id=NEW.post_id AND a.kind='local' AND p.deleted_at IS NULL
      AND (NEW.version=1 OR (p.edited_at IS NOT NULL AND p.audience=prior.audience));
    IF EXISTS (SELECT FROM fedis.outbound_creates WHERE event=NEW.id AND
               (last_follower IS NOT NULL OR cardinality(explicit_ids)>0)) THEN
        PERFORM fedis.enqueue('expand',NEW.id);
    ELSE
        UPDATE fedis.outbound_creates SET complete=true WHERE event=NEW.id;
    END IF;
    RETURN NEW;
END
$$;

CREATE OR REPLACE FUNCTION fedis.capture_delete() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF EXISTS (SELECT FROM fedis.posts WHERE id=NEW.post_id AND boost_of_id IS NOT NULL)
    THEN RETURN NEW; END IF;
    IF EXISTS (SELECT FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
               WHERE p.id=NEW.post_id AND p.deleted_at IS NOT NULL AND a.kind='local') THEN
        INSERT INTO fedis.outbound_deletes(event) VALUES(NEW.id);
        PERFORM fedis.enqueue('expand',NEW.id);
    END IF;
    RETURN NEW;
END
$$;

CREATE OR REPLACE FUNCTION fedis.read_note(object text, signer text) RETURNS text
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT fedis.local_note(p,author.actor_uri)::text
    FROM fedis.posts p
    JOIN fedis.account_ids author ON author.id=p.author_id
    JOIN fedis.accounts a ON a.id=p.author_id AND a.kind='local' AND NOT a.suspended
    LEFT JOIN fedis.account_ids reader ON reader.actor_uri=signer
    LEFT JOIN fedis.accounts b ON b.id=reader.id AND b.kind='remote' AND NOT b.suspended
    WHERE p.object_uri=object AND p.boost_of_id IS NULL AND p.deleted_at IS NULL
      AND (reader.id IS NULL OR b.id IS NOT NULL)
      AND NOT EXISTS (SELECT FROM fedis.local_blocks
                      WHERE (blocker,blocked) IN ((a.id,b.id),(b.id,a.id)))
      AND (p.audience IN ('public','unlisted')
           OR (p.audience='followers' AND EXISTS (
               SELECT FROM fedis.local_follows WHERE follower=b.id AND followed=a.id AND active))
           OR (p.audience IN ('followers','direct') AND EXISTS (
               SELECT FROM fedis.post_recipients WHERE post_id=p.id AND account_id=b.id)));
END;

ALTER FUNCTION fedis.edit_status(bigint,bytea,text) RENAME TO edit_text_status;
REVOKE EXECUTE ON FUNCTION fedis.edit_text_status(bigint,bytea,text) FROM fedis_runtime;
CREATE FUNCTION fedis.edit_status(target bigint, digest bytea, source text) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF EXISTS (SELECT FROM fedis.posts WHERE id=target AND boost_of_id IS NOT NULL)
    THEN RETURN NULL; END IF;
    RETURN fedis.edit_text_status(target,digest,source);
END
$$;
REVOKE ALL ON FUNCTION fedis.edit_status(bigint,bytea,text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.edit_status(bigint,bytea,text) TO fedis_runtime;

ALTER FUNCTION fedis.delete_status(bigint,bytea) RENAME TO delete_text_status;
REVOKE EXECUTE ON FUNCTION fedis.delete_text_status(bigint,bytea) FROM fedis_runtime;
CREATE FUNCTION fedis.delete_status(target bigint, digest bytea) RETURNS text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF EXISTS (SELECT FROM fedis.posts WHERE id=target AND boost_of_id IS NOT NULL)
    THEN RETURN NULL; END IF;
    RETURN fedis.delete_text_status(target,digest);
END
$$;
REVOKE ALL ON FUNCTION fedis.delete_status(bigint,bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.delete_status(bigint,bytea) TO fedis_runtime;

CREATE OR REPLACE FUNCTION fedis.visible_posts(targets bigint[], digest bytea)
RETURNS TABLE(post_id bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean,
    payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH reader AS (
        SELECT m.account_id AS actor,
            coalesce(f.allowed,f.role IN ('manager','owner')) AS followers_ok,
            coalesce(d.allowed,d.role IN ('manager','owner')) AS direct_ok
        FROM fedis.verify_token(digest) v
        JOIN fedis.user_tokens t ON t.token_digest=digest
        JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=v.account_id
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_followers_only') f
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_direct') d
        WHERE v.scopes && ARRAY['read','read:statuses']
        UNION ALL
        SELECT NULL::bigint,false,false WHERE digest IS NULL
    ), facts AS (
        SELECT p.*, a.username, r.*,
            EXISTS (SELECT FROM fedis.post_recipients
                    WHERE post_id=p.id AND account_id=r.actor) AS recipient,
            EXISTS (SELECT FROM fedis.local_follows
                    WHERE follower=r.actor AND followed=p.author_id AND active) AS follows,
            EXISTS (SELECT FROM fedis.local_blocks b
                    WHERE (b.blocker,b.blocked) IN ((r.actor,p.author_id),(p.author_id,r.actor))) AS denied
        FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
        CROSS JOIN reader r
        WHERE p.id=ANY(targets) AND p.deleted_at IS NULL AND NOT a.suspended
          AND (p.boost_of_id IS NULL OR EXISTS (
              SELECT FROM fedis.posts original JOIN fedis.accounts owner ON owner.id=original.author_id
              WHERE original.id=p.boost_of_id AND original.deleted_at IS NULL
                AND original.boost_of_id IS NULL AND NOT owner.suspended
                AND original.audience IN ('public','unlisted')
                AND NOT EXISTS (SELECT FROM fedis.local_blocks b WHERE (b.blocker,b.blocked)
                    IN ((r.actor,owner.id),(owner.id,r.actor)))))
    )
    SELECT id,author_id,audience,actor,recipient,follows,denied,followers_ok,direct_ok,
        json_build_object('id',id::text,'uri',object_uri,'url',url,
            'account',json_build_object('id',author_id::text,'username',username),
            'created_at',published_at,'edited_at',edited_at,'content',content_html,
            'spoiler_text',spoiler_text,'sensitive',sensitive,'language',language)::text
    FROM facts
    WHERE NOT denied AND CASE audience
        WHEN 'public' THEN true
        WHEN 'unlisted' THEN true
        WHEN 'followers' THEN followers_ok AND (actor=author_id OR recipient OR follows)
        WHEN 'direct' THEN direct_ok AND (actor=author_id OR recipient)
        WHEN 'limited' THEN direct_ok AND (actor=author_id OR recipient)
        ELSE false END;
END;

CREATE OR REPLACE FUNCTION fedis.status_batch(targets bigint[], digest bytea)
RETURNS TABLE(post_id bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean,
    payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH requested AS MATERIALIZED (
        SELECT id,boost_of_id FROM fedis.posts WHERE id=ANY(targets)
    ), items AS MATERIALIZED (
        SELECT v.*, p.reply_to_uri FROM fedis.visible_posts(targets || ARRAY(SELECT boost_of_id FROM requested WHERE boost_of_id IS NOT NULL),digest) v
        JOIN fedis.posts p ON p.id=v.post_id
    ), parents AS MATERIALIZED (
        SELECT p.id,p.object_uri FROM items i JOIN fedis.posts p ON p.object_uri=i.reply_to_uri
    ), decorated AS MATERIALIZED (
        SELECT i.post_id,i.author,i.audience_name,i.viewer,i.addressed,i.following,
            i.blocked,i.followers_access,i.direct_access,
            (i.payload::jsonb || jsonb_build_object(
                'reblog',NULL,
                'visibility',CASE WHEN i.audience_name IN ('followers','limited') THEN 'private'
                                  ELSE i.audience_name END,
                'reblogs_count',(SELECT count(*) FROM fedis.posts b
                    JOIN fedis.accounts a ON a.id=b.author_id AND NOT a.suspended
                    WHERE b.boost_of_id=i.post_id AND b.deleted_at IS NULL
                      AND NOT EXISTS (SELECT FROM fedis.local_blocks x WHERE (x.blocker,x.blocked)
                          IN ((i.viewer,a.id),(a.id,i.viewer)))),
                'in_reply_to_id',v.post_id::text,
                'in_reply_to_account_id',v.author::text,
                'favourites_count',(SELECT count(*) FROM fedis.interactions
                    WHERE post_id=i.post_id AND kind='favourite'))
             || CASE WHEN i.viewer=(SELECT fedis.interaction_reader(digest)) THEN
                jsonb_build_object(
                    'reblogged',EXISTS (SELECT FROM fedis.posts b WHERE b.author_id=i.viewer
                        AND b.boost_of_id=i.post_id AND b.deleted_at IS NULL),
                    'favourited',EXISTS (SELECT FROM fedis.interactions
                        WHERE (account_id,post_id,kind)=(i.viewer,i.post_id,'favourite')),
                    'bookmarked',EXISTS (SELECT FROM fedis.interactions
                        WHERE (account_id,post_id,kind)=(i.viewer,i.post_id,'bookmark')))
                ELSE '{}'::jsonb END) AS body
        FROM items i LEFT JOIN (
            SELECT DISTINCT p.object_uri,s.post_id,s.author FROM parents p
            JOIN fedis.visible_posts(ARRAY(SELECT id FROM parents),digest) s ON s.post_id=p.id
        ) v ON v.object_uri=i.reply_to_uri
    )
    SELECT w.post_id,w.author,w.audience_name,w.viewer,w.addressed,w.following,
        w.blocked,w.followers_access,w.direct_access,
        (w.body || jsonb_build_object('reblog',o.body))::text
    FROM requested r JOIN decorated w ON w.post_id=r.id
    LEFT JOIN decorated o ON o.post_id=r.boost_of_id
    WHERE r.boost_of_id IS NULL OR o.post_id IS NOT NULL;
END;

CREATE OR REPLACE FUNCTION fedis.feed_page(digest bytea, lo bigint, hi bigint, newer boolean,
    amount integer, target bigint, origin text, hashtag text)
RETURNS TABLE(candidate bigint, author bigint, audience_name text, viewer bigint, addressed boolean,
    following boolean, blocked boolean, followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET plan_cache_mode = force_custom_plan
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT v.account_id AS actor, coalesce(f.allowed,f.role IN ('manager','owner')) AS followers_ok
        FROM fedis.verify_token(digest) v
        JOIN fedis.user_tokens t ON t.token_digest=digest
        JOIN fedis.account_memberships m ON m.id=t.membership_id AND m.account_id=v.account_id
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,m.account_id,'read_followers_only') f
        WHERE v.scopes && ARRAY['read','read:statuses']
        UNION ALL SELECT NULL::bigint,false WHERE digest IS NULL
    ), batch AS MATERIALIZED (
        SELECT p.id FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id CROSS JOIN reader r
        WHERE p.deleted_at IS NULL AND p.id>lo AND (hi IS NULL OR p.id<hi)
          AND (hashtag IS NULL OR (p.audience='public' AND EXISTS (
              SELECT FROM fedis.post_tags t WHERE t.post_id=p.id AND t.tag=fedis.tag_name(hashtag))))
          AND NOT a.suspended AND a.kind IN ('local','remote') AND (origin IS NULL OR a.kind=origin)
          AND NOT EXISTS (SELECT FROM fedis.local_blocks b
              WHERE (b.blocker,b.blocked) IN ((r.actor,a.id),(a.id,r.actor)))
          AND ((target IS NULL AND p.audience='public') OR
               (p.author_id=target AND (p.audience IN ('public','unlisted') OR
                  (p.audience='followers' AND r.followers_ok AND
                     (r.actor=target OR EXISTS (SELECT FROM fedis.local_follows
                         WHERE follower=r.actor AND followed=target AND active)
                      OR EXISTS (SELECT FROM fedis.post_recipients
                         WHERE post_id=p.id AND account_id=r.actor))))))
        ORDER BY CASE WHEN newer THEN p.id END, p.id DESC
        LIMIT CASE WHEN amount BETWEEN 1 AND 40 THEN amount ELSE 0 END
    )
    SELECT b.id,s.author,s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
           s.followers_access,s.direct_access,s.payload
    FROM batch b LEFT JOIN fedis.status_batch(ARRAY(SELECT id FROM batch),digest) s
      ON b.id=s.post_id
    ORDER BY CASE WHEN newer THEN b.id END, b.id DESC;
END;

-- NULL denotes insufficient authority, zero an unavailable target.
CREATE FUNCTION fedis.change_boost(digest bytea, target bigint, adding boolean)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER STRICT
SET search_path = pg_catalog, pg_temp SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    person bigint;
    member bigint;
    original bigint;
    visibility text;
    wrapper bigint;
    instant timestamptz;
    uri text;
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
            SELECT actor_uri || '/statuses/' || wrapper || '/activity' INTO STRICT uri
            FROM fedis.account_ids WHERE id=actor;
            INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
                                    content_html,audience,boost_of_id)
            VALUES(wrapper,actor,uri,uri,instant,instant,'',visibility,original)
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
$$;
REVOKE ALL ON FUNCTION fedis.change_boost(bytea,bigint,boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.change_boost(bytea,bigint,boolean) TO fedis_runtime;

-- Treat a deleted original like a retired wrapper for receipt-backed removals.
CREATE OR REPLACE FUNCTION fedis.live_view(digest bytea, wanted bigint, target bigint, revision bigint)
RETURNS TABLE(member bigint, removed boolean, author bigint, audience_name text,
    viewer bigint, addressed boolean, following boolean, blocked boolean,
    followers_access boolean, direct_access boolean, payload text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    WITH reader AS MATERIALIZED (
        SELECT v.account_id, t.membership_id
        FROM fedis.verify_token(digest) v
        JOIN fedis.user_tokens t ON t.token_digest=digest
        WHERE v.scopes && ARRAY['read','read:statuses']
          AND (wanted IS NULL OR fedis.owns_list(digest,wanted))
    ), eligible AS (
        SELECT p.id,p.author_id,retired.gone
        FROM reader r JOIN fedis.posts p ON p.id=target AND p.version=revision
        LEFT JOIN fedis.posts original ON original.id=p.boost_of_id
        CROSS JOIN LATERAL (SELECT p.deleted_at IS NOT NULL OR original.deleted_at IS NOT NULL AS gone) retired
        JOIN fedis.accounts a ON a.id=p.author_id AND NOT a.suspended
        WHERE NOT EXISTS (SELECT FROM fedis.local_blocks b
            WHERE (b.blocker,b.blocked) IN ((r.account_id,p.author_id),(p.author_id,r.account_id)))
        AND (retired.gone OR fedis.include_reply(p,r.account_id,wanted,false,digest))
        AND CASE WHEN wanted IS NULL THEN
            p.author_id=r.account_id OR (
                NOT EXISTS (SELECT FROM fedis.list_members m JOIN fedis.lists l ON l.id=m.list_id
                    WHERE m.owner_id=r.account_id AND m.author_id=p.author_id AND l.exclusive)
                AND (EXISTS (SELECT FROM fedis.local_follows f WHERE f.follower=r.account_id
                            AND f.followed=p.author_id AND f.active)
                    OR (p.audience='public' AND EXISTS (SELECT FROM fedis.post_tags t
                        JOIN fedis.tag_follows h USING(tag)
                        WHERE t.post_id=p.id AND h.account_id=r.account_id))
                    -- Tags are erased on deletion. Require proof of actual
                    -- delivery on this subscription in the writer.
                    OR retired.gone))
        ELSE (retired.gone OR p.audience IN ('public','unlisted','followers'))
            AND EXISTS (SELECT FROM fedis.list_members m JOIN fedis.local_follows f
                ON f.follower=m.owner_id AND f.followed=m.author_id AND f.active
                WHERE m.owner_id=r.account_id AND m.list_id=wanted AND m.author_id=p.author_id)
        END
    )
    SELECT r.membership_id, coalesce(e.gone,false),
        CASE WHEN e.gone THEN e.author_id ELSE s.author END,
        s.audience_name,s.viewer,s.addressed,s.following,s.blocked,
        s.followers_access,s.direct_access,s.payload
    FROM reader r LEFT JOIN eligible e ON true
    LEFT JOIN LATERAL fedis.status_batch(ARRAY[e.id],digest) s ON e.id IS NOT NULL;
END;
