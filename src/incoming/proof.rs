//! Accept a single unambiguous signature over the original HTTP request.
use super::{BUSY, DENIED};
use crate::{actors, outbound::discovery};
use actpub_httpsig::{
    CavageHeaderParams, VerifyPolicy, VerifyingKey, content_digest_header, parse_signature_dict,
    parse_signature_input_dict, serialise_signature_dict, serialise_signature_input_dict,
    sha256_digest_header, verify_with_policy,
};
use axum::{
    body::Bytes,
    http::{Method, Request, StatusCode},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::time::SystemTime;
use url::Url;

pub(super) struct Proof {
    pub actor: Url,
    pub(super) key_id: String,
    pub(super) key_stub: Option<Url>,
    policy: VerifyPolicy,
}

fn covered(names: &[&str], required: &[&str]) -> bool {
    names.len() <= 16
        && names
            .iter()
            .enumerate()
            .all(|(i, name)| !names[..i].contains(name))
        && required.iter().all(|name| names.contains(name))
}

impl Proof {
    /// Check coverage, freshness and the actual bytes before any remote work.
    pub fn parse(request: &Request<Bytes>, local: &str) -> Option<Self> {
        let headers = request.headers();
        let post = request.method() == Method::POST;
        let field = |name| headers.get(name)?.to_str().ok();
        let signature = field("signature")?;
        let mut policy = VerifyPolicy::strict();
        let now = SystemTime::now().into();
        let key_id = if headers.contains_key("signature-input") {
            let raw = field("signature-input")?;
            let inputs = parse_signature_input_dict(raw).ok()?;
            let signatures = parse_signature_dict(signature).ok()?;
            let ([(label, input)], [(signed_label, bytes)]) =
                (inputs.as_slice(), signatures.as_slice())
            else {
                return None;
            };
            // Require the same canonical parameters the verifier signs. This
            // also rejects collapsed duplicate parameters and dictionary keys.
            if label != signed_label
                || !(256..=1024).contains(&bytes.len())
                || raw != serialise_signature_input_dict(&inputs)
                || signature != serialise_signature_dict(&signatures)
                || headers.contains_key("digest")
            {
                return None;
            }
            if !post {
                policy.rfc9421_required_components = &["@method", "@target-uri"];
            } else if field("content-digest")? != content_digest_header(request.body()) {
                return None;
            }
            let names: Vec<_> = input.components.iter().map(|c| c.identifier()).collect();
            if !covered(&names, policy.rfc9421_required_components) {
                return None;
            }
            // Date need not be covered in this format. Never fall back to it.
            policy.check(input.created, input.expires, None, now).ok()?;
            input.keyid.clone()?
        } else {
            let params = CavageHeaderParams::parse(signature).ok()?;
            if params.created.is_some()
                || params.expires.is_some()
                || signature != params.to_header_value()
                || headers.contains_key("content-digest")
                || !(256..=1024).contains(&STANDARD.decode(&params.signature).ok()?.len())
            {
                return None;
            }
            if post {
                policy.cavage_required_headers = &["(request-target)", "host", "date", "digest"];
                if field("digest")? != sha256_digest_header(request.body()) {
                    return None;
                }
            }
            let names: Vec<_> = params.headers.iter().map(String::as_str).collect();
            if !covered(&names, policy.cavage_required_headers) {
                return None;
            }
            policy.check(None, None, field("date"), now).ok()?;
            params.key_id
        };
        let (actor, key_stub) = if let Some((raw, fragment)) = key_id.split_once('#') {
            if fragment.is_empty() {
                return None;
            }
            (discovery::endpoint(raw).ok()?, None)
        } else {
            // A GoToSocial peer needs our instance key before it can serve
            // the full actor. Its short key document can authorize only this GET.
            if request.method() != Method::GET || request.uri().path() != "/actor" {
                return None;
            }
            let stub = discovery::endpoint(&key_id).ok()?;
            let actor = discovery::endpoint(key_id.strip_suffix("/main-key")?).ok()?;
            let name = actor.path().strip_prefix("/users/")?;
            if actor.query().is_some() || !discovery::valid_username(name) {
                return None;
            }
            (actor, Some(stub))
        };
        if key_id.len() > 2304
            || Url::parse(&key_id).ok()?.as_str() != key_id
            || actor.domain()? == local
            || actor.port().is_some()
        {
            return None;
        }
        Some(Self {
            actor,
            key_id,
            key_stub,
            policy,
        })
    }

    pub async fn matches(
        &self,
        request: &Request<Bytes>,
        key: &(String, String),
    ) -> Result<bool, StatusCode> {
        if key.0 != self.key_id {
            return Ok(false);
        }
        let request = request.clone();
        let policy = self.policy;
        let (kid, pem) = key.clone();
        actors::blocking(move || {
            let Ok(key @ VerifyingKey::Rsa(_)) = VerifyingKey::from_pem(&pem) else {
                return Some(Err(DENIED));
            };
            Some(Ok(verify_with_policy(
                &request,
                &policy,
                SystemTime::now().into(),
                |_| Ok(key.clone()),
            )
            .is_ok_and(|report| report.key_id() == kid)))
        })
        .await
        .map_err(|_| BUSY)?
    }
}
