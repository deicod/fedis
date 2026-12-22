//! Operator commands. Use a separate login inheriting fedis_operator.
use fedis::database::{self, accounts};
use sqlx::{Connection, PgConnection};
use std::ffi::OsString;

pub const HELP: &str = "admin create --username NAME --email EMAIL
admin list
admin reissue|disable|grant|revoke USER_ID";

pub enum Action {
    Create(String, String),
    List,
    Reissue(i64),
    Disable(i64),
    Access(i64, bool),
}

pub fn parse(args: impl Iterator<Item = OsString>) -> Result<Action, &'static str> {
    let bad = "Usage: fedis admin create --username NAME --email EMAIL | list | reissue|disable|grant|revoke USER_ID";
    let args = args
        .take(6)
        .map(|arg| arg.into_string().map_err(|_| bad))
        .collect::<Result<Vec<_>, _>>()?;
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    match args.as_slice() {
        ["create", "--username", name, "--email", email]
        | ["create", "--email", email, "--username", name] => {
            Ok(Action::Create(name.to_string(), email.to_string()))
        }
        ["list"] => Ok(Action::List),
        [operation, id] => {
            let id = id.parse::<i64>().ok().filter(|n| *n > 0).ok_or(bad)?;
            match *operation {
                "reissue" => Ok(Action::Reissue(id)),
                "disable" => Ok(Action::Disable(id)),
                "grant" | "revoke" => Ok(Action::Access(id, *operation == "grant")),
                _ => Err(bad),
            }
        }
        _ => Err(bad),
    }
}

async fn access(db: &mut PgConnection, id: i64, grant: bool) -> Result<(), &'static str> {
    sqlx::query("SELECT fedis.admin_access($1,$2)")
        .bind(id)
        .bind(grant)
        .execute(db)
        .await
        .map_err(|_| "administrator change failed")?;
    Ok(())
}

pub async fn run(mut db: PgConnection, domain: &str, action: Action) -> Result<(), &'static str> {
    database::check_operator(&mut db, domain).await?;
    let provisioned = match action {
        Action::Create(username, email) => {
            let mut tx = db
                .begin()
                .await
                .map_err(|_| "could not begin provisioning")?;
            let owner = accounts::provision(&mut tx, &email, &username).await?;
            access(&mut tx, owner.user_id, true).await?;
            tx.commit()
                .await
                .map_err(|_| "could not commit provisioning")?;
            owner
        }
        Action::Reissue(id) => accounts::reissue(&mut db, id).await?,
        Action::Disable(id) => return accounts::disable(&mut db, id).await,
        Action::Access(id, grant) => return access(&mut db, id, grant).await,
        Action::List => {
            println!("ID\tEMAIL\tSTATE\tPROFILE\tADMIN");
            let mut after = 0_i64;
            loop {
                let rows: Vec<(i64, String, String, Option<String>, bool)> =
                    sqlx::query_as("SELECT * FROM fedis.admin_users($1) ORDER BY person")
                        .bind(after)
                        .fetch_all(&mut db)
                        .await
                        .map_err(|_| "could not list users")?;
                if rows.is_empty() {
                    return Ok(());
                }
                for (id, email, state, profile, admin) in rows {
                    println!(
                        "{id}\t{email}\t{state}\t{}\t{admin}",
                        profile.as_deref().unwrap_or("-")
                    );
                    after = id;
                }
            }
        }
    };
    println!(
        "User {}\nhttps://{domain}/enroll\nPrivate handoff (15 minutes)\n{}",
        provisioned.user_id, provisioned.handoff
    );
    Ok(())
}
