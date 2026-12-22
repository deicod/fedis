-- The bad edit must disappear, but the following restrictions must survive.
SET ROLE fedis_migrator;
UPDATE fedis.accounts SET username='corrupt' WHERE id=70000;

SET ROLE fedis_runtime;
SELECT fedis.delete_status(655361,sha256('revoked'));
SELECT fedis.revoke_app_token('test',sha256('revoked'));
SET ROLE fedis_operator;
SELECT * FROM fedis.reserve_account_id('https://one.test/users/retired',11);

-- A second object URI was issued and retired entirely after the target.
SET ROLE fedis_migrator;
SELECT fedis.insert_text_post(70000,11,'later','later','',false,NULL,'public','{}','{}')
    AS later \gset
UPDATE fedis.posts SET deleted_at=now(),version=2,url=NULL,published_at=NULL,received_at=NULL,
    source_text=NULL,content_html=NULL,spoiler_text=NULL,sensitive=NULL,audience=NULL
WHERE id=:later;
