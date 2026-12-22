-- Only this synthetic fixture uses fixed users, memberships and timestamps.
SET ROLE fedis_migrator;
INSERT INTO fedis.account_ids VALUES (70000,'https://one.test/users/a');
INSERT INTO fedis.accounts(id,kind,username) VALUES (70000,'local','a');
INSERT INTO fedis.users(email,state) VALUES ('a@one.test','active'),('b@one.test','active');
INSERT INTO fedis.account_memberships(account_id,user_id,role)
VALUES (70000,1,'owner'),(70000,2,'manager');
INSERT INTO fedis.owner_proofs VALUES (sha256('owner'),1,now());
INSERT INTO fedis.oauth_applications(client_id,secret_digest,name,callbacks,scopes,confidential)
VALUES ('test',sha256('client'),'test','{https://client.test}','{read,write,push}',true);
INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,
    grant_generation,callback,scopes)
VALUES (sha256('revoked'),sha256('used'),1,1,0,'https://client.test','{read,write,push}');
INSERT INTO fedis.authorization_codes(digest,membership_id,application_id,grant_generation,
    callback,scopes,expires_at)
VALUES (sha256('unused'),1,1,0,'https://client.test','{read}',now()+interval '5 minutes');
UPDATE fedis.users SET recovery_link=sha256('link'), recovery_deadline=now()+interval '5 minutes',
    recovery_codes=ARRAY[sha256('code')] WHERE id=1;

SET ROLE fedis_runtime;
SELECT fedis.issue_app_token('test','{read}',sha256('app'));
SELECT fedis.start_session(sha256('start'));
SELECT owner_id FROM fedis.use_session(sha256('start'),sha256('session'),1,'passkey');
SELECT code FROM fedis.push_subscription(sha256('revoked'),'POST',repeat('x',64)::bytea,'{}');
SELECT fedis.cache_actor('https://peer.test/b','b','peer.test','key','synthetic',
    'https://peer.test/inbox',NULL) AS peer \gset

SET ROLE fedis_migrator;
SELECT fedis.record_post_event(fedis.insert_text_post(70000,10,'gone','gone','',false,
    NULL,'public',ARRAY[:peer]::bigint[],ARRAY[false]));
SET ROLE fedis_runtime;
SELECT fedis.publish_live_batch();

RESET ROLE;
DO $$
BEGIN
    ASSERT (SELECT count(*)=1 FROM fedis.push_subscriptions);
    ASSERT (SELECT count(*)=1 FROM fedis.live_batches);
    ASSERT (SELECT owner_id=1 FROM fedis.use_session(sha256('session')));
    ASSERT EXISTS (SELECT FROM fedis.verify_token(sha256('app')));
END $$;
