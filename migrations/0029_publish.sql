CREATE TABLE fedis.publish_keys (
    author bigint NOT NULL REFERENCES fedis.accounts,
    retry_key text COLLATE "C" NOT NULL CHECK (octet_length(retry_key) BETWEEN 1 AND 255),
    post_id bigint NOT NULL REFERENCES fedis.posts,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (author, retry_key)
);
CREATE INDEX publish_key_expiry ON fedis.publish_keys (expires_at);
REVOKE ALL ON fedis.publish_keys FROM PUBLIC, fedis_runtime, fedis_operator;

CREATE FUNCTION fedis.publish(digest bytea, retry text, source text, warning text,
    sensitive_flag boolean, lang text, visibility text, recipients bigint[])
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    actor bigint;
    person bigint;
    member bigint;
    member_role text;
    target bigint;
    audience_name text;
    html text;
    event_id bigint;
    peer bigint;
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

    -- Serialize only matching retries. Read committed refreshes the snapshot
    -- after waiting for the first publisher to commit.
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'publication requires read committed';
    END IF;
    IF retry IS NOT NULL THEN
        PERFORM pg_advisory_xact_lock(hashtextextended(actor::text || ':' || retry, 1));
        SELECT p.id, p.audience INTO target, audience_name
        FROM fedis.publish_keys k JOIN fedis.posts p ON p.id=k.post_id
        WHERE k.author=actor AND k.retry_key=retry AND k.expires_at > clock_timestamp()
        FOR SHARE OF p;
        IF FOUND AND NOT EXISTS (SELECT FROM fedis.posts WHERE id=target AND deleted_at IS NULL)
        THEN RAISE insufficient_privilege; END IF;
    END IF;

    -- Check the stored audience on retries, even when the new payload differs.
    audience_name := coalesce(audience_name, visibility);
    IF NOT (CASE audience_name
        WHEN 'public' THEN EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'publish_public')
                                   WHERE coalesce(allowed,true))
        WHEN 'unlisted' THEN EXISTS (SELECT FROM fedis.permission_inputs(person,member,actor,'publish_unlisted')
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
    IF target IS NOT NULL THEN RETURN target; END IF;

    IF cardinality(recipients)>64 OR (visibility='direct' AND cardinality(recipients)=0)
       OR (visibility IN ('public','unlisted') AND cardinality(recipients)>0) THEN
        RAISE invalid_parameter_value;
    END IF;
    FOR peer IN SELECT unnest(recipients) ORDER BY 1 LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended(
            least(actor,peer)::text || ':' || greatest(actor,peer)::text, 0));
        IF peer = actor OR NOT EXISTS (
            SELECT FROM fedis.accounts WHERE id=peer AND kind='local' AND NOT suspended FOR SHARE
        ) OR EXISTS (SELECT FROM fedis.local_blocks
                     WHERE (blocker,blocked) IN ((actor,peer),(peer,actor))) THEN
            RAISE invalid_parameter_value;
        END IF;
    END LOOP;

    -- Never accept caller-rendered HTML through the runtime grant.
    html := replace(replace(replace(replace(replace(source,
        '&','&amp;'),'<','&lt;'),'>','&gt;'),'"','&quot;'),'''','&#39;');
    html := '<p>' || regexp_replace(html, E'\\r\\n?|\\n', '<br>', 'g') || '</p>';
    target := fedis.insert_text_post(actor, floor(extract(epoch FROM clock_timestamp())*1000)::bigint,
        source,html,warning,sensitive_flag,lang,visibility,recipients,
        array_fill(false, ARRAY[cardinality(recipients)]));
    IF target IS NULL THEN RAISE EXCEPTION 'status IDs exhausted'; END IF;
    event_id := fedis.record_post_event(target);
    PERFORM fedis.enqueue('home',event_id);
    PERFORM fedis.enqueue('notifications',event_id);
    IF retry IS NOT NULL THEN
        DELETE FROM fedis.publish_keys WHERE (author,retry_key) IN (
            SELECT author,retry_key FROM fedis.publish_keys WHERE expires_at <= statement_timestamp()
            ORDER BY expires_at LIMIT 16 FOR UPDATE SKIP LOCKED
        );
        INSERT INTO fedis.publish_keys VALUES (actor,retry,target,clock_timestamp()+interval '1 hour')
        ON CONFLICT (author,retry_key) DO UPDATE SET post_id=excluded.post_id,expires_at=excluded.expires_at;
    END IF;
    RETURN target;
END
$$;
REVOKE ALL ON FUNCTION fedis.publish(bytea,text,text,text,boolean,text,text,bigint[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.publish(bytea,text,text,text,boolean,text,text,bigint[]) TO fedis_runtime;
