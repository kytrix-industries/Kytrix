use std::{
    fmt, io,
    time::{SystemTime, UNIX_EPOCH},
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use kytrix_model::error::KytrixError;
use p256::{
    ecdsa::{Signature, SigningKey, signature::Signer},
    elliptic_curve::Generate,
};
use rand::Rng;
use serde::Serialize;
use sha2::{Digest, Sha256};
use smol_str::SmolStr;
use zeroize::Zeroizing;

pub const B64URL_32_LEN: usize = 43;
const B64URL_64_LEN: usize = 86;

#[derive(Serialize)]
struct ThumbprintJwk<'a> {
    crv: &'static str,
    kty: &'static str,
    x: &'a str,
    y: &'a str,
}

#[derive(Serialize)]
struct DpopJwk<'a> {
    kty: &'static str,
    crv: &'static str,
    x: &'a str,
    y: &'a str,
}

#[derive(Serialize)]
struct DpopHeader<'a> {
    typ: &'static str,
    alg: &'static str,
    jwk: DpopJwk<'a>,
}

#[derive(Serialize)]
struct DpopClaims<'a> {
    jti: &'a str,
    htm: &'a str,
    htu: &'a str,
    iat: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    ath: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nonce: Option<&'a str>,
}

enum ClaimsScratch {
    Stack { buf: [u8; 320], len: usize },
    Heap(Vec<u8>),
}

impl ClaimsScratch {
    const fn new() -> Self {
        Self::Stack {
            buf: [0u8; 320],
            len: 0,
        }
    }

    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Stack { buf, len } => &buf[..*len],
            Self::Heap(vec) => vec.as_slice(),
        }
    }
}

impl io::Write for ClaimsScratch {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        match self {
            Self::Stack { buf, len } => {
                let next = *len + data.len();
                if next <= buf.len() {
                    buf[*len..next].copy_from_slice(data);
                    *len = next;
                } else {
                    let mut vec = Vec::with_capacity(next.max(512));
                    vec.extend_from_slice(&buf[..*len]);
                    vec.extend_from_slice(data);
                    *self = Self::Heap(vec);
                }
            }
            Self::Heap(vec) => vec.extend_from_slice(data),
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone)]
pub struct DpopKey {
    signing_key: SigningKey,
    jwk_x: SmolStr,
    jwk_y: SmolStr,
    thumbprint: SmolStr,
    header_b64: SmolStr,
}

impl DpopKey {
    pub fn generate() -> Self {
        Self::from_signing_key(SigningKey::generate())
    }

    pub fn from_scalar_b64(encoded: &str) -> Result<Self, KytrixError> {
        if encoded.len() != B64URL_32_LEN {
            return Err(KytrixError::Authentication);
        }
        let mut decoded = Zeroizing::new([0u8; 33]);
        let len = URL_SAFE_NO_PAD
            .decode_slice(encoded, decoded.as_mut())
            .map_err(|_| KytrixError::Authentication)?;
        if len != 32 {
            return Err(KytrixError::Authentication);
        }
        let raw: Zeroizing<[u8; 32]> =
            Zeroizing::new(decoded[..32].try_into().expect("verified 32-byte scalar"));
        let signing_key =
            SigningKey::from_bytes(&(*raw).into()).map_err(|_| KytrixError::Authentication)?;
        Ok(Self::from_signing_key(signing_key))
    }

    fn from_signing_key(signing_key: SigningKey) -> Self {
        let sec1 = signing_key.verifying_key().to_sec1_point(false);
        let bytes = sec1.as_bytes();
        let mut x_buf = [0u8; B64URL_32_LEN];
        let mut y_buf = [0u8; B64URL_32_LEN];
        let jwk_x = SmolStr::new(encode_b64url_slice(&bytes[1..33], &mut x_buf));
        let jwk_y = SmolStr::new(encode_b64url_slice(&bytes[33..65], &mut y_buf));
        let thumbprint = compute_thumbprint(jwk_x.as_str(), jwk_y.as_str());
        let header = DpopHeader {
            typ: "dpop+jwt",
            alg: "ES256",
            jwk: DpopJwk {
                kty: "EC",
                crv: "P-256",
                x: jwk_x.as_str(),
                y: jwk_y.as_str(),
            },
        };
        let mut header_json = ClaimsScratch::new();
        serde_json::to_writer(&mut header_json, &header).expect("valid dpop header json");
        let header_b64 = SmolStr::new(URL_SAFE_NO_PAD.encode(header_json.as_slice()));
        Self {
            signing_key,
            jwk_x,
            jwk_y,
            thumbprint,
            header_b64,
        }
    }

    pub fn export_scalar_b64(&self) -> Zeroizing<String> {
        let raw = Zeroizing::new(self.signing_key.to_bytes());
        Zeroizing::new(URL_SAFE_NO_PAD.encode(raw.as_slice()))
    }

    pub fn jwk_x(&self) -> &str {
        self.jwk_x.as_str()
    }

    pub fn jwk_y(&self) -> &str {
        self.jwk_y.as_str()
    }

    pub fn thumbprint(&self) -> &str {
        self.thumbprint.as_str()
    }

    pub fn sign_proof(
        &self,
        htm: &str,
        htu: &str,
        access_token: Option<&str>,
        nonce: Option<&str>,
        now_secs: i64,
    ) -> String {
        let mut jti_raw = Zeroizing::new([0u8; 32]);
        rand::rng().fill_bytes(jti_raw.as_mut());
        let mut jti_buf = Zeroizing::new([0u8; B64URL_32_LEN]);
        let jti = encode_b64url_slice(jti_raw.as_slice(), &mut jti_buf);

        let mut ath_buf = [0u8; B64URL_32_LEN];
        let ath = access_token.map(|tok| {
            let digest = Sha256::digest(tok.as_bytes());
            encode_b64url_slice(digest.as_slice(), &mut ath_buf)
        });

        let clean_htu = sanitize_dpop_htu(htu);
        let claims = DpopClaims {
            jti,
            htm,
            htu: clean_htu,
            iat: now_secs,
            ath,
            nonce,
        };
        let mut claims_json = ClaimsScratch::new();
        serde_json::to_writer(&mut claims_json, &claims).expect("valid dpop claims json");
        let claims_slice = claims_json.as_slice();
        let claims_b64_len =
            base64::encoded_len(claims_slice.len(), false).unwrap_or(claims_slice.len() * 2);

        let mut jwt =
            String::with_capacity(self.header_b64.len() + 1 + claims_b64_len + 1 + B64URL_64_LEN);
        jwt.push_str(self.header_b64.as_str());
        jwt.push('.');
        URL_SAFE_NO_PAD.encode_string(claims_slice, &mut jwt);
        let signature: Signature = self.signing_key.sign(jwt.as_bytes());
        jwt.push('.');
        URL_SAFE_NO_PAD.encode_string(signature.to_bytes().as_slice(), &mut jwt);
        jwt
    }
}

impl PartialEq for DpopKey {
    fn eq(&self, other: &Self) -> bool {
        self.thumbprint == other.thumbprint
    }
}

impl Eq for DpopKey {}

impl fmt::Debug for DpopKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DpopKey")
            .field("thumbprint", &self.thumbprint)
            .finish()
    }
}

pub(crate) fn sanitize_dpop_htu(htu: &str) -> &str {
    htu.split(['?', '#']).next().unwrap_or(htu)
}

fn encode_b64url_slice<'a>(input: &[u8], out: &'a mut [u8; B64URL_32_LEN]) -> &'a str {
    let len = URL_SAFE_NO_PAD
        .encode_slice(input, out)
        .expect("32 bytes encode to 43 base64url chars");
    std::str::from_utf8(&out[..len]).expect("base64url is ascii")
}

fn compute_thumbprint(x: &str, y: &str) -> SmolStr {
    let canonical = ThumbprintJwk {
        crv: "P-256",
        kty: "EC",
        x,
        y,
    };
    let mut json = ClaimsScratch::new();
    serde_json::to_writer(&mut json, &canonical).expect("valid thumbprint json");
    let digest = Sha256::digest(json.as_slice());
    let mut out = [0u8; B64URL_32_LEN];
    SmolStr::new(encode_b64url_slice(digest.as_slice(), &mut out))
}

pub struct PkceChallenge {
    pub code_verifier: Zeroizing<String>,
    pub code_challenge: SmolStr,
    pub state: SmolStr,
}

impl PkceChallenge {
    pub fn generate() -> Self {
        let code_verifier = Zeroizing::new(random_b64url_32());
        let digest = Sha256::digest(code_verifier.as_bytes());
        let mut challenge_buf = [0u8; B64URL_32_LEN];
        let code_challenge =
            SmolStr::new(encode_b64url_slice(digest.as_slice(), &mut challenge_buf));
        let state = SmolStr::new(random_b64url_32());
        Self {
            code_verifier,
            code_challenge,
            state,
        }
    }
}

impl fmt::Debug for PkceChallenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PkceChallenge")
            .field("code_verifier", &"<redacted>")
            .field("code_challenge", &self.code_challenge)
            .field("state", &self.state)
            .finish()
    }
}

pub(crate) fn random_b64url_32() -> String {
    let mut bytes = Zeroizing::new([0u8; 32]);
    rand::rng().fill_bytes(bytes.as_mut());
    URL_SAFE_NO_PAD.encode(bytes.as_slice())
}

pub(crate) fn is_canonical_b64url_32(value: &str) -> bool {
    if value.len() != B64URL_32_LEN {
        return false;
    }
    let mut decoded = [0u8; 33];
    let Ok(len) = URL_SAFE_NO_PAD.decode_slice(value, &mut decoded) else {
        return false;
    };
    if len != 32 {
        return false;
    }
    let mut reencoded = [0u8; B64URL_32_LEN];
    let Ok(enc_len) = URL_SAFE_NO_PAD.encode_slice(&decoded[..32], &mut reencoded) else {
        return false;
    };
    enc_len == B64URL_32_LEN && reencoded.as_slice() == value.as_bytes()
}

pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = std::hint::black_box(0u8);
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff = std::hint::black_box(diff | (x ^ y));
    }
    diff == 0
}

pub(crate) fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
