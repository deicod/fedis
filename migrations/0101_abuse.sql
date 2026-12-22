-- Fixed-size partitions per counter class. Expired keys are reusable even
-- if their owner never returns. Never evict or alias a live counter.
CREATE TABLE fedis.abuse_counts (
    reason text NOT NULL,
    shard integer NOT NULL,
    subject bytea NOT NULL,
    fingerprint bytea NOT NULL,
    hits integer NOT NULL,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (reason,shard,subject,fingerprint)
);
REVOKE ALL ON fedis.abuse_counts FROM PUBLIC,fedis_runtime,fedis_operator;

CREATE FUNCTION fedis.charge(reason_code text, identity_key text, ceiling integer,
    cost integer DEFAULT 1, content_key bytea DEFAULT '')
RETURNS integer LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    who bytea := sha256(convert_to(identity_key,'UTF8'));
    bucket integer := get_byte(who,0)*16 + get_byte(who,1)/16;
    deadline timestamptz;
    instant timestamptz;
BEGIN
    -- Admission always takes classes in the same order. Serialize only
    -- one of 4096 partitions within each class, including reclamation.
    PERFORM pg_advisory_xact_lock(hashtext('fedis.abuse.'||reason_code),bucket);
    instant := clock_timestamp();
    DELETE FROM fedis.abuse_counts WHERE reason=reason_code AND shard=bucket AND expires_at<=instant;
    SELECT expires_at INTO deadline FROM fedis.abuse_counts
        WHERE reason=reason_code AND shard=bucket AND subject=who AND fingerprint=content_key;
    IF NOT FOUND AND (SELECT count(*) FROM fedis.abuse_counts
        WHERE reason=reason_code AND shard=bucket)>=128 THEN RETURN 60; END IF;
    IF cost>ceiling THEN RETURN 60; END IF;
    INSERT INTO fedis.abuse_counts AS c VALUES
        (reason_code,bucket,who,content_key,cost,instant+interval '60 seconds')
    ON CONFLICT (reason,shard,subject,fingerprint)
        DO UPDATE SET hits=c.hits+cost WHERE c.hits<=ceiling-cost;
    IF FOUND THEN RETURN 0; END IF;
    RETURN greatest(1,ceil(extract(epoch FROM deadline-instant))::integer);
END
$$;

CREATE FUNCTION fedis.admit(bearer bytea, sender text, origin_host text, action text,
    mentions integer, content_key bytea)
RETURNS integer LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
SET lock_timeout = '1s' AS $$
DECLARE
    person text;
    actor text;
    retry integer;
    quota integer := CASE action WHEN 'post' THEN 60 WHEN 'follow' THEN 40
        WHEN 'report' THEN 20 WHEN 'inbox' THEN 120 END;
BEGIN
    IF quota IS NULL OR mentions IS NULL OR mentions<0 OR length(content_key)<>32
        OR current_setting('transaction_isolation')<>'read committed' THEN
        RAISE EXCEPTION 'invalid admission';
    END IF;
    IF bearer IS NOT NULL THEN
        SELECT m.user_id::text,i.actor_uri INTO STRICT person,actor FROM fedis.user_tokens t
            JOIN fedis.account_memberships m ON m.id=t.membership_id
            JOIN fedis.account_ids i ON i.id=m.account_id WHERE t.token_digest=bearer;
        retry := fedis.charge('user_'||action,person,quota);
    ELSE
        IF sender IS NULL OR origin_host IS NULL THEN RAISE EXCEPTION 'missing origin'; END IF;
        actor := sender;
        retry := fedis.charge('origin_'||action,origin_host,quota*4);
    END IF;
    IF retry>0 THEN RETURN retry; END IF;
    retry := fedis.charge('actor_'||action,actor,quota);
    IF retry>0 THEN RETURN retry; END IF;
    IF mentions>0 THEN
        retry := CASE WHEN person IS NULL THEN fedis.charge('origin_mentions',origin_host,512,mentions)
            ELSE fedis.charge('user_mentions',person,128,mentions) END;
        IF retry>0 THEN RETURN retry; END IF;
        retry := fedis.charge('actor_mentions',actor,128,mentions);
        IF retry>0 THEN RETURN retry; END IF;
        -- A single large audience is not repeated outreach.
        retry := fedis.charge('mention_burst',actor,30);
        IF retry>0 THEN RETURN retry; END IF;
    END IF;
    IF content_key IS NOT NULL THEN
        RETURN fedis.charge('duplicate',actor,8,1,content_key);
    END IF;
    RETURN 0;
END
$$;
REVOKE ALL ON FUNCTION fedis.charge(text,text,integer,integer,bytea),
    fedis.admit(bytea,text,text,text,integer,bytea) FROM PUBLIC,fedis_operator,fedis_runtime;
GRANT EXECUTE ON FUNCTION fedis.admit(bytea,text,text,text,integer,bytea) TO fedis_runtime;

-- Private triage, never an enforcement input. Only show current signals
-- for the subject, never reporter activity or fingerprints.
CREATE VIEW fedis.review_priority AS
    SELECT r.id, c.reason, max(c.expires_at) AS expires_at
    FROM fedis.reports r JOIN fedis.account_ids i ON i.id=r.target
    JOIN fedis.abuse_counts c ON c.subject=sha256(convert_to(i.actor_uri,'UTF8'))
    WHERE r.resolved_at IS NULL AND c.expires_at>statement_timestamp()
        AND ((c.reason='duplicate' AND c.hits>=4)
          OR (c.reason='mention_burst' AND c.hits>=15))
    GROUP BY r.id,c.reason;
REVOKE ALL ON fedis.review_priority FROM PUBLIC,fedis_operator,fedis_runtime;

CREATE INDEX abuse_subject ON fedis.abuse_counts(subject);
ALTER FUNCTION fedis.review_report(bytea,bigint,text,bigint,bigint) RENAME TO review_case;
REVOKE ALL ON FUNCTION fedis.review_case(bytea,bigint,text,bigint,bigint) FROM fedis_runtime;
CREATE FUNCTION fedis.review_report(bearer bytea, report bigint, command text,
    expected bigint, item bigint)
RETURNS TABLE(code integer, payload text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    SELECT c.code,c.payload INTO STRICT code,payload
        FROM fedis.review_case(bearer,report,command,expected,item) c;
    IF code=200 AND command='read_report' THEN
        payload := (payload::jsonb || jsonb_build_object('priority_signals',coalesce(
            (SELECT jsonb_agg(jsonb_build_object('reason',reason,'expires_at',expires_at) ORDER BY reason)
             FROM fedis.review_priority WHERE id=report),'[]'::jsonb)))::text;
    END IF;
    RETURN NEXT;
END
$$;
REVOKE ALL ON FUNCTION fedis.review_report(bytea,bigint,text,bigint,bigint) FROM PUBLIC,fedis_operator;
GRANT EXECUTE ON FUNCTION fedis.review_report(bytea,bigint,text,bigint,bigint) TO fedis_runtime;

-- accept_inbox already holds SHARE ROW EXCLUSIVE while inserting.
CREATE INDEX inbox_host ON fedis.inbox(fedis.origin_host(sender));
CREATE FUNCTION fedis.reserve_inbox() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF (SELECT count(*) FROM fedis.inbox WHERE fedis.origin_host(sender)=fedis.origin_host(NEW.sender))>=512 THEN
        RAISE EXCEPTION 'origin inbox full' USING ERRCODE='P0429';
    END IF;
    RETURN NEW;
END
$$;
REVOKE ALL ON FUNCTION fedis.reserve_inbox() FROM PUBLIC,fedis_runtime,fedis_operator;
CREATE TRIGGER reserve_inbox BEFORE INSERT ON fedis.inbox
    FOR EACH ROW EXECUTE FUNCTION fedis.reserve_inbox();
