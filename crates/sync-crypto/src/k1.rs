// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
//! K1 signer: Schnorr signatures over secp256k1 per BIP340 (suite 0x03,
//! [`crate::SigAlg::SchnorrSecp256k1`]) — the signature scheme Bitcoin uses
//! since Taproot (operator 2026-12-05: "use the same crypto as bitcoin").
//!
//! Backend: libsecp256k1 (bitcoin-core, vendored by `secp256k1-sys`) through
//! the `secp256k1` crate, `default-features = false` (no std, alloc or rand:
//! the crate never draws randomness itself). Only [`crate::fips::FipsProvider`]
//! uses this module, so sync-core / sync-server never see the crate.
//!
//! NOT FIPS-APPROVED: secp256k1 / BIP340 is not an approved algorithm (FIPS
//! 186-5 and SP 800-186 do not list it) and libsecp256k1 is not a validated
//! module. With suite 0x03 signatures come from here; AEAD, HKDF, HMAC,
//! SHA-256 and the DRBG still come from the OpenSSL FIPS provider
//! (docs/sync/cmvp.md §7).
//!
//! BIP340 conventions, all handled by libsecp256k1 and documented here:
//! - public keys are x-only (32 bytes, the x coordinate of P = d·G);
//! - a secret d whose point has odd Y signs as n - d (the "even Y" rule of
//!   BIP340 §Default Signing), so d and n - d have the same public key —
//!   the key tree only has to produce 1 <= d <= n - 1;
//! - signatures are 64 bytes R.x || s over the raw message (any length, no
//!   pre-hash; BIP340 tagged hashes are internal);
//! - `aux_rand` (32 bytes) is fresh from the FIPS provider DRBG on every
//!   signature (BIP340 recommends it against fault/side-channel attacks;
//!   signatures stay valid and verifiable without it).

use secp256k1::schnorr::{self, Signature};
use secp256k1::{Keypair, XOnlyPublicKey};
use zeroize::Zeroizing;

use crate::CryptoError;

/// x-only public key length (BIP340).
pub const K1_PUBLIC_KEY_LEN: usize = 32;
/// Schnorr signature length (BIP340).
pub const K1_SIG_LEN: usize = 64;
/// BIP340 auxiliary randomness length.
pub const K1_AUX_LEN: usize = 32;

/// secp256k1 group order n (SEC 2 §2.4.1), big-endian.
pub const K1_N: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfe,
    0xba, 0xae, 0xdc, 0xe6, 0xaf, 0x48, 0xa0, 0x3b, 0xbf, 0xd2, 0x5e, 0x8c, 0xd0, 0x36, 0x41, 0x41,
];

/// PKCS#8 PrivateKeyInfo prefix for a secp256k1 scalar (RFC 5208 + RFC 5915,
/// id-ecPublicKey with namedCurve secp256k1 1.3.132.0.10, no public key):
/// `30 3e | 02 01 00 | 30 10 06 07 <id-ecPublicKey> 06 05 <secp256k1> |
/// 04 27 30 25 02 01 01 04 20 <d>`. Used for the OS keystore only.
const K1_PKCS8_PREFIX: [u8; 32] = [
    0x30, 0x3e, 0x02, 0x01, 0x00, 0x30, 0x10, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01,
    0x06, 0x05, 0x2b, 0x81, 0x04, 0x00, 0x0a, 0x04, 0x27, 0x30, 0x25, 0x02, 0x01, 0x01, 0x04, 0x20,
];

/// A BIP340 signing key. The secret is held twice (libsecp256k1 keypair
/// + our copy for export); both are wiped on drop.
pub struct K1Key {
    kp: Keypair,
    d: Zeroizing<[u8; 32]>,
    xonly: [u8; K1_PUBLIC_KEY_LEN],
}

impl Drop for K1Key {
    fn drop(&mut self) {
        self.kp.non_secure_erase();
    }
}

impl std::fmt::Debug for K1Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("K1Key(<secret>)")
    }
}

/// Constant-time check `1 <= d <= n - 1`.
pub fn k1_scalar_in_range(d: &[u8; 32]) -> bool {
    let zero = [0u8; 32];
    let mut n_minus_1 = K1_N;
    n_minus_1[31] -= 1; // n ends in 0x41, no borrow
    let nonzero = !crate::keytree::ct_le(d, &zero);
    let below_n = crate::keytree::ct_le(d, &n_minus_1);
    nonzero & below_n
}

impl K1Key {
    /// Import a secret scalar `d` (big-endian, `1 <= d <= n - 1`; anything
    /// else is [`CryptoError::Invalid`]).
    pub fn from_scalar(d: &[u8; 32]) -> Result<Self, CryptoError> {
        if !k1_scalar_in_range(d) {
            return Err(CryptoError::Invalid);
        }
        let kp = Keypair::from_secret_bytes(*d).map_err(|_| CryptoError::Invalid)?;
        let (x, _parity) = kp.x_only_public_key();
        Ok(K1Key { kp, d: Zeroizing::new(*d), xonly: x.to_byte_array() })
    }

    /// 32-byte x-only public key.
    pub fn public_key(&self) -> [u8; K1_PUBLIC_KEY_LEN] {
        self.xonly
    }

    /// Sign `msg` (raw bytes, any length) with the given BIP340 aux_rand.
    pub fn sign(&self, msg: &[u8], aux_rand: &[u8; K1_AUX_LEN]) -> [u8; K1_SIG_LEN] {
        schnorr::sign_with_aux_rand(msg, &self.kp, aux_rand).to_byte_array()
    }

    /// PKCS#8 DER (secp256k1 ECPrivateKey without public key). Wiped on drop.
    pub fn to_pkcs8(&self) -> Zeroizing<Vec<u8>> {
        let mut der = Zeroizing::new(Vec::with_capacity(K1_PKCS8_PREFIX.len() + 32));
        der.extend_from_slice(&K1_PKCS8_PREFIX);
        der.extend_from_slice(&*self.d);
        der
    }

    /// Parse the exact encoding written by [`K1Key::to_pkcs8`]; `None` if
    /// `der` is not a secp256k1 PKCS#8 key of that shape.
    pub fn from_pkcs8(der: &[u8]) -> Option<Result<Self, CryptoError>> {
        let rest = der.strip_prefix(&K1_PKCS8_PREFIX[..])?;
        let d: [u8; 32] = match rest.try_into() {
            Ok(d) => d,
            Err(_) => return Some(Err(CryptoError::Invalid)),
        };
        let d = Zeroizing::new(d);
        Some(Self::from_scalar(&d))
    }
}

/// BIP340 verification. Any malformed input (length, x not on the curve,
/// r >= p, s >= n) is [`CryptoError::Verify`].
pub fn k1_verify(public_key: &[u8], msg: &[u8], sig: &[u8]) -> Result<(), CryptoError> {
    let pk: [u8; K1_PUBLIC_KEY_LEN] = public_key.try_into().map_err(|_| CryptoError::Verify)?;
    let sig: [u8; K1_SIG_LEN] = sig.try_into().map_err(|_| CryptoError::Verify)?;
    let pk = XOnlyPublicKey::from_byte_array(pk).map_err(|_| CryptoError::Verify)?;
    schnorr::verify(&Signature::from_byte_array(sig), msg, &pk).map_err(|_| CryptoError::Verify)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkcs8_prefix_shape() {
        // SEQUENCE length covers version(3) + AlgorithmIdentifier(18) + OCTET STRING(41)
        assert_eq!(usize::from(K1_PKCS8_PREFIX[1]), 3 + 18 + 41);
        assert_eq!(K1_PKCS8_PREFIX.len() + 32, 2 + 3 + 18 + 41);
        assert_eq!(&K1_PKCS8_PREFIX[K1_PKCS8_PREFIX.len() - 2..], &[0x04, 0x20]);
    }

    #[test]
    fn range_boundaries() {
        let mut one = [0u8; 32];
        one[31] = 1;
        let mut n1 = K1_N;
        n1[31] -= 1;
        assert!(k1_scalar_in_range(&one));
        assert!(k1_scalar_in_range(&n1));
        assert!(!k1_scalar_in_range(&[0u8; 32]));
        assert!(!k1_scalar_in_range(&K1_N));
        assert!(!k1_scalar_in_range(&[0xffu8; 32]));
    }
}
