// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! One-time pairing contracts and the identity binding shared by hosts and clients.
//!
//! A displayed code has five groups: four secret groups and one identity check group,
//! `XXXX-XXXX-XXXX-XXXX-CCCC`. The check group is derived from the daemon's instance id
//! and, when TLS is on, the SHA-256 fingerprint of its certificate. A pairing link
//! (`FSKPAIR1:<code>:<instance id>[:<fingerprint>]`, also shown as a QR code) carries the full
//! identity. Clients compare the binding with the daemon they reach before they send the
//! code, so a code typed into the wrong or an impersonated daemon is not disclosed.

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{Scope, Timestamp};

/// Characters of pairing codes and their identity check (Crockford-like, no 0/1/I/O).
pub const PAIRING_ALPHABET: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
/// Number of secret characters in a pairing code.
pub const PAIRING_SECRET_LEN: usize = 16;
/// Number of identity check characters appended to a displayed code.
pub const PAIRING_CHECK_LEN: usize = 4;
/// Prefix of a pairing link. Upper case keeps it in the QR alphanumeric mode.
pub const PAIRING_LINK_PREFIX: &str = "FSKPAIR1:";

/// JSON body for creating a pairing code.
#[derive(Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PairingCodeRequest {}

/// A short-lived code entered or scanned on a second device.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairingCodeDto {
    /// Secret presented on the host, followed by the identity check group. A new code
    /// invalidates the previous one.
    pub code: String,
    /// UTC expiration for display.
    pub expires_at: Timestamp,
    /// Instance the code is bound to.
    pub instance_id: Uuid,
    /// Lowercase hex SHA-256 of the API TLS certificate (DER), when TLS is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_fingerprint: Option<String>,
    /// Pairing link with the full identity, suitable for a QR code.
    pub link: String,
}

/// Request from a client with the one-time pairing code.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairingRedeemRequest {
    /// Code shown by the host, with or without its identity check group.
    pub code: String,
    /// Client label shown in the daemon's token inventory (1–25 UTF-8 bytes).
    pub client_name: String,
}

/// A scoped credential delivered once to the paired client.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PairedClientDto {
    /// Bearer token. Store it privately on the client.
    pub token: String,
    /// Name used to identify and revoke the credential.
    pub token_name: String,
    /// Scope granted to the paired client.
    pub scope: Scope,
    /// Expiry of the token, when the daemon limits paired tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
}

/// An access token without its secret.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TokenDto {
    /// Unique name; identifies the token for revocation.
    pub name: String,
    /// Granted scope.
    pub scope: Scope,
    /// First characters of the token, to recognise a stored copy.
    pub prefix: String,
    /// Creation time.
    pub created_at: Timestamp,
    /// Expiry, when the token is limited. An expired token stays listed until it is revoked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
}

/// Request for a new access token.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TokenCreateRequest {
    /// Unique name (1 to 64 UTF-8 bytes).
    pub name: String,
    /// Granted scope.
    pub scope: Scope,
    /// Days until the token expires (1 to 3650). Unlimited when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in_days: Option<u32>,
}

/// Lowercase hex SHA-256 of a DER certificate.
#[must_use]
pub fn tls_fingerprint(der: &[u8]) -> String {
    hex::encode(Sha256::digest(der))
}

/// Identity check group for an instance and optional TLS fingerprint.
#[must_use]
pub fn identity_check(instance_id: Uuid, tls_fingerprint: Option<&str>) -> String {
    let mut hash = Sha256::new();
    hash.update(b"ferrosky-pairing-v1\0");
    hash.update(instance_id.as_bytes());
    if let Some(fingerprint) = tls_fingerprint {
        hash.update(b"\0");
        hash.update(fingerprint.to_ascii_lowercase().as_bytes());
    }
    let digest = hash.finalize();
    let bits = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
    (0..PAIRING_CHECK_LEN)
        .map(|index| {
            let value = (bits >> (27 - 5 * index)) & 0x1f;
            char::from(PAIRING_ALPHABET[value as usize])
        })
        .collect()
}

/// Format a secret and its identity as the displayed `XXXX-XXXX-XXXX-XXXX-CCCC` code.
#[must_use]
pub fn display_code(secret: &str, instance_id: Uuid, tls_fingerprint: Option<&str>) -> String {
    let mut groups: Vec<&str> = secret
        .as_bytes()
        .chunks(4)
        .filter_map(|chunk| std::str::from_utf8(chunk).ok())
        .collect();
    let check = identity_check(instance_id, tls_fingerprint);
    groups.push(&check);
    groups.join("-")
}

/// Pairing link with the full identity.
#[must_use]
pub fn pairing_link(code: &str, instance_id: Uuid, tls_fingerprint: Option<&str>) -> String {
    let mut link = format!(
        "{PAIRING_LINK_PREFIX}{code}:{}",
        instance_id.simple().to_string().to_ascii_uppercase()
    );
    if let Some(fingerprint) = tls_fingerprint {
        link.push(':');
        link.push_str(&fingerprint.to_ascii_uppercase());
    }
    link
}

/// Split normalized code characters into the secret and an optional check group.
///
/// Accepts `-` and spaces as separators and any letter case. Returns `None` for anything
/// that is not 16 or 20 code characters.
#[must_use]
pub fn split_code(code: &str) -> Option<(String, Option<String>)> {
    if code.len() > 40 {
        return None;
    }
    let mut chars: String = code
        .bytes()
        .filter(|b| !matches!(b, b'-' | b' '))
        .map(|b| char::from(b.to_ascii_uppercase()))
        .collect();
    if !chars.bytes().all(|b| PAIRING_ALPHABET.contains(&b)) {
        return None;
    }
    match chars.len() {
        PAIRING_SECRET_LEN => Some((chars, None)),
        len if len == PAIRING_SECRET_LEN + PAIRING_CHECK_LEN => {
            let check = chars.split_off(PAIRING_SECRET_LEN);
            Some((chars, Some(check)))
        }
        _ => None,
    }
}

/// What a client entered: a displayed code or a pairing link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingInput {
    /// Code to send for redemption (secret plus check group).
    pub code: String,
    /// Identity check group of the code.
    pub check: Option<String>,
    /// Full instance id from a pairing link.
    pub instance_id: Option<Uuid>,
    /// Full TLS fingerprint (lowercase hex) from a pairing link.
    pub tls_fingerprint: Option<String>,
}

/// Why a pairing binding does not match the daemon that was reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindingError {
    /// The entered code has no identity check group.
    Unbound,
    /// The daemon did not report its instance id.
    UnknownInstance,
    /// The full instance id of a pairing link names another daemon.
    WrongDaemon,
    /// The check group matches neither this daemon nor its certificate.
    Mismatch,
    /// The code was issued for TLS, but the connection is not TLS or uses another certificate.
    WrongCertificate,
}

impl std::fmt::Display for BindingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unbound => {
                "enter the complete pairing code including its last group, or the pairing link"
            }
            Self::UnknownInstance => "the daemon did not report its identity",
            Self::WrongDaemon => "the pairing code belongs to a different daemon",
            Self::Mismatch => "the pairing code belongs to a different daemon or TLS certificate",
            Self::WrongCertificate => {
                "the daemon's TLS certificate does not match the pairing code"
            }
        })
    }
}

impl std::error::Error for BindingError {}

impl PairingInput {
    /// Parse a displayed code or a pairing link.
    #[must_use]
    pub fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        let upper = input.to_ascii_uppercase();
        if let Some(rest) = upper.strip_prefix(PAIRING_LINK_PREFIX) {
            let mut parts = rest.split(':');
            let code = parts.next()?;
            let instance_id = Uuid::try_parse(parts.next()?).ok()?;
            let tls_fingerprint = match parts.next() {
                Some(fp) if fp.len() == 64 && fp.bytes().all(|b| b.is_ascii_hexdigit()) => {
                    Some(fp.to_ascii_lowercase())
                }
                Some(_) => return None,
                None => None,
            };
            if parts.next().is_some() {
                return None;
            }
            let (_, check) = split_code(code)?;
            return Some(Self {
                code: code.to_owned(),
                check,
                instance_id: Some(instance_id),
                tls_fingerprint,
            });
        }
        let (_, check) = split_code(input)?;
        Some(Self {
            code: input.to_owned(),
            check,
            instance_id: None,
            tls_fingerprint: None,
        })
    }

    /// Compare the binding with the daemon reached: its reported instance id and the
    /// fingerprint of the certificate the client observed (`None` for plain HTTP).
    ///
    /// # Errors
    /// The input carries no binding, or the binding names another daemon or certificate.
    pub fn verify(
        &self,
        instance_id: Option<Uuid>,
        observed_fingerprint: Option<&str>,
    ) -> Result<(), BindingError> {
        let check = self.check.as_deref().ok_or(BindingError::Unbound)?;
        let instance_id = instance_id.ok_or(BindingError::UnknownInstance)?;
        if self
            .instance_id
            .is_some_and(|expected| expected != instance_id)
        {
            return Err(BindingError::WrongDaemon);
        }
        let observed = observed_fingerprint.map(str::to_ascii_lowercase);
        if let Some(expected) = &self.tls_fingerprint
            && observed.as_ref() != Some(expected)
        {
            return Err(BindingError::WrongCertificate);
        }
        if identity_check(instance_id, observed.as_deref()) == check {
            Ok(())
        } else {
            Err(BindingError::Mismatch)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    #[test]
    fn displayed_codes_and_links_round_trip_and_bind_the_daemon() {
        let id = Uuid::now_v7();
        let other = Uuid::now_v7();
        let code = display_code("2345ABCDEFGHJKLM", id, Some(FP));
        assert_eq!(code.len(), 24);
        assert_eq!(split_code(&code).unwrap().0, "2345ABCDEFGHJKLM");
        let typed = PairingInput::parse(&code.to_ascii_lowercase()).unwrap();
        assert_eq!(typed.verify(Some(id), Some(FP)), Ok(()));
        assert_eq!(typed.verify(Some(id), None), Err(BindingError::Mismatch));
        assert_eq!(
            typed.verify(Some(other), Some(FP)),
            Err(BindingError::Mismatch)
        );
        assert_eq!(
            typed.verify(None, Some(FP)),
            Err(BindingError::UnknownInstance)
        );

        let link = pairing_link(&code, id, Some(FP));
        assert!(link.bytes().all(|b| !b.is_ascii_lowercase()));
        let scanned = PairingInput::parse(&link).unwrap();
        assert_eq!(scanned.instance_id, Some(id));
        assert_eq!(scanned.tls_fingerprint.as_deref(), Some(FP));
        assert_eq!(scanned.verify(Some(id), Some(FP)), Ok(()));
        assert_eq!(
            scanned.verify(Some(other), Some(FP)),
            Err(BindingError::WrongDaemon)
        );
        let mut certificate = FP.to_owned();
        certificate.replace_range(0..2, "ff");
        assert_eq!(
            scanned.verify(Some(id), Some(&certificate)),
            Err(BindingError::WrongCertificate)
        );
        assert_eq!(
            scanned.verify(Some(id), None),
            Err(BindingError::WrongCertificate)
        );

        let plain = display_code("2345ABCDEFGHJKLM", id, None);
        let typed = PairingInput::parse(&plain).unwrap();
        assert_eq!(typed.verify(Some(id), None), Ok(()));
        assert_eq!(typed.verify(Some(other), None), Err(BindingError::Mismatch));
        let bare = PairingInput::parse("2345-ABCD-EFGH-JKLM").unwrap();
        assert_eq!(bare.verify(Some(id), None), Err(BindingError::Unbound));
        assert!(PairingInput::parse("2345-ABCD").is_none());
        assert!(PairingInput::parse("FSKPAIR1:2345-ABCD-EFGH-JKLM:nope").is_none());
    }
}
