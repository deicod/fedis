//! Only a redeemed recovery interaction can start or advance these ceremonies.
//! Prove possession and user verification before destroying working credentials.
use super::*;

#[derive(Serialize, Deserialize)]
enum Replacement {
    Register(PasskeyRegistration),
    Confirm(DiscoverableAuthentication, Box<Passkey>),
}

#[derive(Serialize, Deserialize)]
struct Ceremony {
    handle: Uuid,
    step: Replacement,
}

impl Ceremony {
    fn encode(&self) -> Result<String, StatusCode> {
        Ok(format!("replace:{}", serialized(self)?))
    }
}

pub(super) async fn start(
    db: &mut PgConnection,
    service: &Service,
    digest: &[u8],
) -> Result<(Value, Option<i64>, String), StatusCode> {
    let (person, email, handle, exclude): (i64, String, String, Vec<Vec<u8>>) =
        sqlx::query_as("SELECT * FROM fedis.recovery_target($1)")
            .bind(digest)
            .fetch_optional(db)
            .await
            .map_err(|_| UNAVAILABLE)?
            .ok_or(DENIED)?;
    service.starts.admit(&person.to_string())?;
    let handle = handle.parse().map_err(|_| DENIED)?;
    let (options, registration) = registration_options(service, handle, &email, exclude)?;
    let state = Ceremony {
        handle,
        step: Replacement::Register(registration),
    };
    Ok((options, Some(person), state.encode()?))
}

pub(super) struct Notice {
    email: String,
    handle: String,
}

impl Notice {
    pub(super) async fn deliver(self, instance: &Instance) {
        let crate::mail::Mail::Test(mail) = &instance.passkeys.mail else {
            return;
        };
        mail.deliver(self.email, crate::mail::NOTICE.into());
        // A failed acknowledgement leaves the notice pending. Never report a
        // committed reset as failed or clear a later replacement's notice.
        let _ = sqlx::query("SELECT fedis.ack_recovery_notice($1)")
            .bind(self.handle)
            .execute(&instance.pool)
            .await;
    }
}

pub(super) async fn finish(
    db: &mut PgConnection,
    instance: &Instance,
    digest: &[u8],
    user: i64,
    state: &str,
    credential: Value,
) -> Result<(Response, Option<Notice>), StatusCode> {
    let service = &instance.passkeys;
    let Ceremony { handle, step } = serde_json::from_str(state).map_err(|_| DENIED)?;
    match step {
        Replacement::Register(registration) => {
            let key = verified_registration(service, &registration, credential)?;
            let (options, auth) = service
                .rp
                .start_discoverable_authentication()
                .map_err(|_| DENIED)?;
            let state = Ceremony {
                handle,
                step: Replacement::Confirm(auth, Box::new(key)),
            };
            sqlx::query("SELECT fedis.start_ceremony($1,$2,$3,$4)")
                .bind(digest)
                .bind(user)
                .bind(&instance.domain)
                .bind(state.encode()?)
                .execute(db)
                .await
                .map_err(|_| UNAVAILABLE)?;
            Ok((
                ([(header::CACHE_CONTROL, "no-store")], Json(options)).into_response(),
                None,
            ))
        }
        Replacement::Confirm(auth, mut key) => {
            let response = assertion(credential)?;
            let (returned, id) = service
                .rp
                .identify_discoverable_authentication(&response)
                .map_err(|_| DENIED)?;
            if returned != handle || id != key.cred_id() {
                return Err(DENIED);
            }
            verify_assertion(service, &response, auth, &mut key)?;
            let handle = handle.to_string();
            let email: String = sqlx::query_scalar("SELECT fedis.replace_passkey($1,$2,$3,$4,$5)")
                .bind(digest)
                .bind(user)
                .bind(&handle)
                .bind(id)
                .bind(serialized(&key)?)
                .fetch_one(&mut *db)
                .await
                .map_err(|_| DENIED)?;
            service
                .mail
                .stage(db, "notice", &email, &handle, None)
                .await?;
            Ok((session::clear(DONE), Some(Notice { email, handle })))
        }
    }
}
