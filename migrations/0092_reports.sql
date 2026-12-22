ALTER TABLE fedis.membership_permissions DROP CONSTRAINT membership_permissions_permission_check,
    ADD CHECK (permission IN (
        'upload_media', 'publish_public', 'publish_unlisted', 'edit_public', 'edit_unlisted',
        'edit_profile', 'manage_follows', 'manage_blocks', 'read_followers_only',
        'read_direct', 'send_direct', 'invite', 'manage_memberships',
        'transfer_ownership', 'delete_account', 'manage_interactions','manage_notifications','submit_reports'
    ));

-- Maintenance supplies the current rules. Each case keeps its own version snapshot.
CREATE TABLE fedis.report_rules (
    id bigint PRIMARY KEY CHECK (id>0),
    revision bigint NOT NULL CHECK (revision>0),
    description text NOT NULL CHECK (length(description) BETWEEN 1 AND 1000)
);
CREATE TABLE fedis.reports (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    reporter bigint NOT NULL,
    membership_id bigint NOT NULL,
    target bigint NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    comment text NOT NULL CHECK (length(comment)<=1000),
    category text NOT NULL CHECK (category IN ('other','legal','spam','violation')),
    rules jsonb NOT NULL
);
CREATE INDEX reports_target ON fedis.reports(target,id);
CREATE TABLE fedis.report_posts (
    report_id bigint REFERENCES fedis.reports,
    post_id bigint,
    revision bigint NOT NULL,
    selected boolean NOT NULL,
    evidence jsonb NOT NULL,
    PRIMARY KEY (report_id,post_id)
);
CREATE TABLE fedis.report_media (
    report_id bigint,
    post_id bigint,
    FOREIGN KEY (report_id,post_id) REFERENCES fedis.report_posts ON DELETE CASCADE,
    position smallint,
    media_id bigint NOT NULL,
    file_version bigint NOT NULL,
    description text,
    PRIMARY KEY (report_id,post_id,position)
);
CREATE INDEX report_media_hold ON fedis.report_media(media_id,file_version);
REVOKE ALL ON fedis.report_rules, fedis.reports, fedis.report_posts, fedis.report_media
    FROM PUBLIC, fedis_operator, fedis_runtime;

CREATE FUNCTION fedis.submit_report(digest bytea, subject bigint, statuses bigint[],
    reason text, kind text, rules_requested bigint[])
RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout='1s' AS $$
DECLARE
    member bigint;
    visible_count bigint;
    evidence_ids bigint[];
    report_scope text;
    actor bigint;
    saved fedis.reports;
    selected_rules jsonb;
BEGIN
    SELECT m.id,m.account_id INTO member,actor FROM fedis.user_tokens t
    JOIN fedis.oauth_applications a ON a.id=t.application_id
    JOIN fedis.account_memberships m ON m.id=t.membership_id
    JOIN fedis.users u ON u.id=m.user_id
    JOIN fedis.accounts p ON p.id=m.account_id
    WHERE t.token_digest=digest FOR SHARE;
    SELECT CASE WHEN 'write'=ANY(v.scopes) THEN 'write' ELSE 'write:reports' END
        INTO report_scope FROM fedis.verify_token(digest) v
        JOIN fedis.account_memberships m ON m.account_id=v.account_id AND m.id=member
        CROSS JOIN LATERAL fedis.permission_inputs(m.user_id,m.id,actor,'submit_reports') perm
        WHERE v.scopes && ARRAY['write','write:reports']
          AND coalesce(perm.allowed,perm.role IN ('manager','owner'));
    IF NOT FOUND THEN RETURN QUERY SELECT 403,NULL::text; RETURN; END IF;

    IF (cardinality(statuses)<=20 AND cardinality(rules_requested)<=20
        AND length(reason)<=1000 AND kind IN ('other','legal','spam','violation')) IS NOT TRUE
    THEN RETURN QUERY SELECT 422,NULL::text; RETURN; END IF;
    SELECT coalesce(jsonb_agg(to_jsonb(r)),'[]') INTO selected_rules
    FROM fedis.report_rules r WHERE r.id=ANY(rules_requested);
    IF jsonb_array_length(selected_rules)<>cardinality(rules_requested)
    THEN RETURN QUERY SELECT 422,NULL::text; RETURN; END IF;
    IF cardinality(rules_requested)>0 THEN kind:='violation'; END IF;

    PERFORM FROM fedis.accounts a WHERE a.id=subject AND NOT a.suspended
        AND (a.kind='local' OR EXISTS (SELECT FROM fedis.remote_actors r WHERE r.account_id=a.id))
        AND NOT EXISTS (SELECT FROM fedis.local_blocks b
            WHERE (b.blocker,b.blocked) IN ((actor,subject),(subject,actor))) FOR SHARE;
    IF NOT FOUND THEN RETURN QUERY SELECT 404,NULL::text; RETURN; END IF;

    -- Check before locking to avoid waiting on inaccessible posts. Recheck
    -- with a fresh snapshot once edits and deletion are excluded.
    -- visible_posts also authorizes the public or unlisted original of a
    -- boost. Lock both together in ID order, keeping target checks on wrappers.
    SELECT count(*), statuses || array_agg(p.boost_of_id) FILTER (WHERE p.boost_of_id IS NOT NULL)
    INTO visible_count,evidence_ids
    FROM fedis.posts p JOIN fedis.visible_posts(statuses,digest,report_scope) v
        ON p.id=v.post_id WHERE v.author=subject;
    IF visible_count<>cardinality(statuses)
    THEN RETURN QUERY SELECT 404,NULL::text; RETURN; END IF;
    PERFORM FROM fedis.posts WHERE id=ANY(evidence_ids) ORDER BY id FOR SHARE;
    IF (SELECT count(*) FROM fedis.visible_posts(statuses,digest,report_scope)
        WHERE author=subject)<>cardinality(statuses)
    THEN RETURN QUERY SELECT 404,NULL::text; RETURN; END IF;

    INSERT INTO fedis.reports(reporter,membership_id,target,comment,category,rules)
    VALUES(actor,member,subject,reason,kind,selected_rules) RETURNING * INTO saved;
    INSERT INTO fedis.report_posts
    SELECT saved.id,p.id,p.version,p.id=ANY(statuses),jsonb_build_object('uri',p.object_uri,'content',p.content_html,
        'warning',p.spoiler_text,'audience',p.audience,'poll',q.options,'documents',d.documents,
        'boost_of_id',p.boost_of_id)
    FROM fedis.posts p LEFT JOIN fedis.polls q ON q.post_id=p.id
    LEFT JOIN fedis.remote_documents d ON d.post_id=p.id AND d.revision=p.version
    WHERE p.id=ANY(evidence_ids);
    INSERT INTO fedis.report_media
    SELECT saved.id,m.post_id,m.position,m.media_id,m.file_version,m.description
    FROM fedis.post_media m JOIN fedis.report_posts e ON e.report_id=saved.id
        AND e.post_id=m.post_id AND e.revision=m.revision;

    RETURN QUERY SELECT 200,jsonb_build_object('id',saved.id::text,'created_at',saved.created_at,
        'action_taken',false,'action_taken_at',NULL,'category',kind,'comment',reason,
        'forwarded',false,'status_ids',statuses::text[],'collection_ids','[]'::jsonb,
        'rule_ids',rules_requested::text[],'target_account',fedis.alert_account(subject,false))::text;
END
$$;
REVOKE ALL ON FUNCTION fedis.submit_report(bytea,bigint,bigint[],text,text,bigint[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.submit_report(bytea,bigint,bigint[],text,text,bigint[]) TO fedis_runtime;

-- Preserve only durable renditions for the selected file version.
CREATE OR REPLACE FUNCTION fedis.retire_media() RETURNS SETOF text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
BEGIN
    WITH expired AS (
        SELECT id FROM fedis.media
        WHERE post_id IS NULL AND state<>'retired'
            AND created_at<=statement_timestamp()-interval '24 hours'
            AND NOT EXISTS (SELECT FROM fedis.jobs WHERE kind='media' AND work_id=media.id)
        ORDER BY created_at,id LIMIT 32 FOR UPDATE SKIP LOCKED
    )
    UPDATE fedis.media SET state='retired' FROM expired WHERE media.id=expired.id;

    RETURN QUERY WITH unused AS (
        SELECT f.object_key FROM fedis.media_files f JOIN fedis.media m ON m.id=f.media_id
        WHERE (m.state='retired' OR f.version<>m.version)
            AND NOT m.evidence_hold AND NOT m.backup_hold
            AND NOT EXISTS (SELECT FROM fedis.jobs WHERE kind='media' AND work_id=m.id)
            AND NOT EXISTS (SELECT FROM fedis.report_media h WHERE h.media_id=m.id
                AND h.file_version=f.version AND left(f.object_key,1)='d')
            AND NOT EXISTS (SELECT FROM fedis.post_media a
                WHERE a.media_id=m.id AND a.file_version=f.version)
        LIMIT 32 FOR UPDATE OF m,f SKIP LOCKED
    ), removed AS (
        DELETE FROM fedis.media_files f USING unused u WHERE f.object_key=u.object_key
        RETURNING f.object_key
    )
    SELECT object_key FROM removed WHERE left(object_key,1)='s';

    RETURN QUERY WITH available AS (
        SELECT d.object_key FROM fedis.detached_media d JOIN fedis.media m ON m.id=d.media_id
        WHERE NOT m.evidence_hold AND NOT m.backup_hold
            AND NOT EXISTS (SELECT FROM fedis.jobs WHERE kind='media' AND work_id=m.id)
            AND NOT EXISTS (SELECT FROM fedis.media_files f WHERE f.object_key=d.object_key)
        LIMIT 64 FOR UPDATE OF m,d SKIP LOCKED
    )
    DELETE FROM fedis.detached_media d USING available a
        WHERE d.object_key=a.object_key RETURNING d.object_key;
END
$$;
