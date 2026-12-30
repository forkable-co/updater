//! Gate the updater's admin endpoints on a real Keycloak token.
//!
//! The suite admin console (served by the gateway at `/admin`) signs in against the
//! realm and forwards the caller's access token. The updater validates it against the
//! realm's JWKS (RS256 + issuer) and requires the suite admin realm role — the same
//! gate `id0` uses, so the whole admin plane is one role. The updater issues no
//! tokens.
//!
//! This is deliberately a near-verbatim copy of id0's verifier: when a third admin
//! service appears, lift it into a shared `zero-*` crate rather than copy it again.

use std::collections::HashMap;

use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use serde::Deserialize;

use crate::error::AppError;

/// The authenticated admin caller.
#[derive(Clone)]
pub struct Admin {
    pub sub: String,
}

pub struct Verifier {
    keys: HashMap<String, DecodingKey>,
    issuer: String,
    admin_role: String,
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    #[serde(default)]
    realm_access: RealmAccess,
}

#[derive(Deserialize, Default)]
struct RealmAccess {
    #[serde(default)]
    roles: Vec<String>,
}

#[derive(Deserialize)]
struct Jwks {
    keys: Vec<Jwk>,
}

#[derive(Deserialize)]
struct Jwk {
    kid: String,
    #[serde(default)]
    n: Option<String>,
    #[serde(default)]
    e: Option<String>,
}

impl Verifier {
    /// Fetch the realm's JWKS and build a verifier. Called once at startup; a key
    /// rotation surfaces as a 401 the operator restarts on (dynamic refresh is a
    /// later refinement, as in id0 and the apps).
    pub async fn fetch(issuer: &str, admin_role: String) -> Result<Self, AppError> {
        let url = format!("{issuer}/protocol/openid-connect/certs");
        let http = reqwest::Client::builder()
            .build()
            .map_err(|e| AppError::Internal(anyhow::anyhow!("http client: {e}")))?;
        let jwks: Jwks = http
            .get(&url)
            .send()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("fetch JWKS: {e}")))?
            .json()
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!("decode JWKS: {e}")))?;
        let mut keys = HashMap::new();
        for k in jwks.keys {
            if let (Some(n), Some(e)) = (k.n, k.e)
                && let Ok(dk) = DecodingKey::from_rsa_components(&n, &e)
            {
                keys.insert(k.kid, dk);
            }
        }
        if keys.is_empty() {
            return Err(AppError::Internal(anyhow::anyhow!("no usable RSA keys in realm JWKS")));
        }
        Ok(Self { keys, issuer: issuer.to_string(), admin_role })
    }

    /// Validate an `Authorization: Bearer <jwt>` value and require the admin role.
    pub fn authorize(&self, header: &str) -> Result<Admin, AppError> {
        let token = header
            .strip_prefix("Bearer ")
            .or_else(|| header.strip_prefix("bearer "))
            .ok_or(AppError::Unauthorized)?
            .trim();
        let kid = decode_header(token)
            .map_err(|_| AppError::Unauthorized)?
            .kid
            .ok_or(AppError::Unauthorized)?;
        let key = self.keys.get(&kid).ok_or(AppError::Unauthorized)?;
        let mut v = Validation::new(Algorithm::RS256);
        v.set_issuer(&[&self.issuer]);
        // A Keycloak access token's `aud` varies by client; authorize on the realm
        // role instead, so don't reject on audience.
        v.validate_aud = false;
        let data = decode::<Claims>(token, key, &v).map_err(|_| AppError::Unauthorized)?;
        if !data.claims.realm_access.roles.iter().any(|r| r == &self.admin_role) {
            return Err(AppError::Forbidden);
        }
        Ok(Admin { sub: data.claims.sub })
    }
}
