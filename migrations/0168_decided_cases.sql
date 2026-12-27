-- A decision about a case is one of its changes. With the revision that somebody has read
-- it counts only for that state, and repeating it returns the first answer.
ALTER TABLE fedis.account_decisions ADD COLUMN case_revision bigint;
ALTER TABLE fedis.login_freezes ADD COLUMN case_revision bigint;
ALTER TABLE fedis.post_decisions ADD COLUMN case_revision bigint;

-- It returns whole rows and names every column.
CREATE OR REPLACE FUNCTION fedis.lasting_freezes(subject bigint) RETURNS SETOF fedis.login_freezes
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT f.* FROM fedis.login_freezes f WHERE f.ended_at IS NULL AND (f.account_id = subject
        OR f.user_id IN (SELECT m.user_id FROM fedis.account_memberships m WHERE m.account_id = subject));
END;

-- The functions answer with 0 if the case has changed since.
DO $edit$
DECLARE
    change record;
    definition text;
BEGIN
    FOR change IN SELECT * FROM (VALUES
        ('fedis.account_action(bytea,bigint,text,bigint,text,bigint)', ARRAY[
            'reversal bigint)', 'reversal bigint, expected bigint DEFAULT NULL)',
            '    kind_name text;', '    kind_name text;
    held bigint;',
            '            PERFORM FROM fedis.reports WHERE id=report AND target=subject FOR SHARE;
            IF NOT FOUND THEN RETURN NULL; END IF;
        END IF;', '            SELECT revision INTO held FROM fedis.reports WHERE id=report AND target=subject FOR NO KEY UPDATE;
            IF NOT FOUND THEN RETURN NULL; END IF;
            IF held<>expected THEN
                RETURN coalesce((SELECT d.id FROM fedis.account_decisions d WHERE d.account_id=subject
                    AND d.actor_id=actor AND d.report_id=report AND d.case_revision=expected
                    AND d.action=kind_name AND d.reason=explanation AND d.reversed_at IS NULL),0);
            END IF;
            UPDATE fedis.reports SET revision=revision+1,changed_at=clock_timestamp() WHERE id=report;
        END IF;',
            '(account_id,actor_id,report_id,action,reason)', '(account_id,actor_id,report_id,action,reason,case_revision)',
            'VALUES(subject,actor,report,kind_name,explanation)', 'VALUES(subject,actor,report,kind_name,explanation,held)'
        ]),
        ('fedis.post_action(bytea,bigint,text,bigint,text,bigint)', ARRAY[
            'reversal bigint)', 'reversal bigint, expected bigint DEFAULT NULL)',
            '    current_version bigint;', '    current_version bigint;
    held bigint;',
            '            PERFORM FROM fedis.reports r WHERE r.id=report AND r.target=subject FOR SHARE;
            IF NOT FOUND THEN RETURN NULL; END IF;
        END IF;', '            SELECT r.revision INTO held FROM fedis.reports r WHERE r.id=report AND r.target=subject FOR NO KEY UPDATE;
            IF NOT FOUND THEN RETURN NULL; END IF;
            IF held<>expected THEN
                RETURN coalesce((SELECT d.id FROM fedis.post_decisions d WHERE d.post_id=item
                    AND d.actor_id=actor AND d.report_id=report AND d.case_revision=expected
                    AND d.action=command AND d.reason=explanation AND d.reversed_at IS NULL),0);
            END IF;
        END IF;',
            '(post_id,actor_id,report_id,action,version,reason)', '(post_id,actor_id,report_id,action,version,reason,case_revision)',
            'VALUES(item,actor,report,command,current_version,explanation) RETURNING id INTO decision;',
            'VALUES(item,actor,report,command,current_version,explanation,held) RETURNING id INTO decision;
        UPDATE fedis.reports SET revision=revision+1,changed_at=clock_timestamp() WHERE id=report;'
        ]),
        ('fedis.freeze_login(bytea,bigint,bigint,bigint,text,bigint[])', ARRAY[
            'confirmed bigint[])', 'confirmed bigint[], expected bigint DEFAULT NULL)',
            '    previous text;', '    previous text;
    held bigint;',
            '    IF NOT FOUND THEN RETURN; END IF;
    -- Lock existing', '    IF NOT FOUND THEN
        SELECT f.id INTO decision FROM fedis.login_freezes f WHERE f.user_id=person AND f.account_id=subject
            AND f.actor_id=actor AND f.report_id=report AND f.case_revision=expected
            AND f.profiles=confirmed AND f.reason=explanation AND f.ended_at IS NULL;
        IF FOUND THEN RETURN NEXT; END IF;
        RETURN;
    END IF;
    -- Lock existing',
            '        PERFORM FROM fedis.reports WHERE id=report AND target=subject FOR SHARE;
        IF NOT FOUND THEN RETURN; END IF;', '        SELECT revision INTO held FROM fedis.reports WHERE id=report AND target=subject FOR NO KEY UPDATE;
        IF NOT FOUND THEN RETURN; END IF;
        IF held<>expected THEN decision := 0; RETURN NEXT; RETURN; END IF;',
            '    PERFORM fedis.disable_user(person);', '    UPDATE fedis.reports SET revision=revision+1,changed_at=clock_timestamp() WHERE id=report;
    PERFORM fedis.disable_user(person);',
            '(actor_id,user_id,account_id,profiles,report_id,reason)', '(actor_id,user_id,account_id,profiles,report_id,reason,case_revision)',
            'VALUES(actor,person,subject,profiles,report,explanation)', 'VALUES(actor,person,subject,profiles,report,explanation,held)'
        ])
    ) edits(target,texts) LOOP
        definition := pg_get_functiondef(change.target::regprocedure);
        FOR part IN 1..cardinality(change.texts) BY 2 LOOP
            IF length(definition)-length(replace(definition,change.texts[part],''))<>length(change.texts[part]) THEN
                RAISE EXCEPTION 'unexpected % at %',change.target,part;
            END IF;
            definition := replace(definition,change.texts[part],change.texts[part+1]);
        END LOOP;
        -- Another argument makes another function. Callers without it keep working.
        EXECUTE 'DROP FUNCTION ' || change.target;
        EXECUTE definition;
    END LOOP;
END
$edit$;
REVOKE ALL ON FUNCTION fedis.account_action(bytea,bigint,text,bigint,text,bigint,bigint),
    fedis.post_action(bytea,bigint,text,bigint,text,bigint,bigint),
    fedis.freeze_login(bytea,bigint,bigint,bigint,text,bigint[],bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION fedis.account_action(bytea,bigint,text,bigint,text,bigint,bigint),
    fedis.post_action(bytea,bigint,text,bigint,text,bigint,bigint),
    fedis.freeze_login(bytea,bigint,bigint,bigint,text,bigint[],bigint) TO fedis_runtime;
