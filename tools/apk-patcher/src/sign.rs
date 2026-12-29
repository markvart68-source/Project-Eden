//! Vlastní podpis APK v čistém Rustu, bez Android SDK, Javy,
//! keytool a externích nástrojů.
//!
//! Implementuje APK Signature Scheme v1 (JAR signing), v2 a v3
//! včetně zarovnání položek jako zipalign, načítání a ukládání
//! PKCS12 keystore a generování nového RSA klíče se
//! samopodepsaným certifikátem. Uživatel tak nemusí nic shánět:
//! když vlastní klíč nemá, patcher mu ho vygeneruje a uloží pro
//! další verze, aby aktualizace šly instalovat přes sebe.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use aes::Aes128;
use aes::Aes192;
use aes::Aes256;
use cbc::Decryptor;
use cbc::Encryptor;
use cipher::BlockDecryptMut as _;
use cipher::BlockEncryptMut as _;
use cipher::KeyIvInit as _;
use cipher::block_padding::Pkcs7;
use hmac::Hmac;
use hmac::Mac as _;
use rsa::Pkcs1v15Sign;
use rsa::RsaPrivateKey;
use rsa::RsaPublicKey;
use rsa::pkcs8::DecodePrivateKey as _;
use rsa::traits::PublicKeyParts as _;
use sha1::Digest as _;

use crate::Entry;
use crate::is_signature_file;

/// Podpisový klíč: RSA soukromý klíč a certifikát v DER.
#[derive(Clone)]
pub struct SigningKey {
    private: RsaPrivateKey,
    certificate_der: Vec<u8>,
}

impl std::fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SigningKey")
            .field("certificate_sha256", &self.certificate_sha256())
            .finish_non_exhaustive()
    }
}

/// Výsledek zajištění keystore: klíč a kde leží, aby uživatel
/// věděl, co si má zálohovat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnsuredKeystore {
    pub keystore_path: PathBuf,
    pub password_path: PathBuf,
    /// true = klíč byl právě vygenerován, false = načten existující.
    pub created: bool,
    pub certificate_sha256: String,
}

const KEY_ALIAS_DEFAULT: &str = "project-eden";
const PBKDF2_ITERATIONS: u32 = 10_000;
const MAC_ITERATIONS: u32 = 10_000;

fn random_bytes(len: usize) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; len];
    getrandom::fill(&mut buf).map_err(|err| format!("nelze získat náhodná data: {err}"))?;
    Ok(buf)
}

fn sha256(data: &[u8]) -> [u8; 32] {
    sha2::Sha256::digest(data).into()
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(TABLE[(b[0] >> 2) as usize] as char);
        out.push(TABLE[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b[1] & 0xf) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b[2] & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Minimální DER kódování a čtení (X.509, PKCS7, PKCS12)
// ---------------------------------------------------------------------------

fn der_len(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let first = bytes.iter().position(|b| *b != 0).unwrap();
        out.push(0x80 | (bytes.len() - first) as u8);
        out.extend_from_slice(&bytes[first..]);
    }
}

fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    der_len(&mut out, content.len());
    out.extend_from_slice(content);
    out
}

fn der_seq(parts: &[Vec<u8>]) -> Vec<u8> {
    der_tlv(0x30, &parts.concat())
}

fn der_set(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut sorted = parts.to_vec();
    sorted.sort();
    der_tlv(0x31, &sorted.concat())
}

fn der_oid(arcs: &[u32]) -> Vec<u8> {
    let mut content = vec![(arcs[0] * 40 + arcs[1]) as u8];
    for arc in &arcs[2..] {
        let mut stack = vec![(arc & 0x7f) as u8];
        let mut rest = arc >> 7;
        while rest > 0 {
            stack.push(0x80 | (rest & 0x7f) as u8);
            rest >>= 7;
        }
        content.extend(stack.iter().rev());
    }
    der_tlv(0x06, &content)
}

fn der_int(bytes: &[u8]) -> Vec<u8> {
    let mut content = bytes.to_vec();
    while content.len() > 1 && content[0] == 0 && content[1] & 0x80 == 0 {
        content.remove(0);
    }
    if content.first().is_some_and(|b| b & 0x80 != 0) {
        content.insert(0, 0);
    }
    if content.is_empty() {
        content.push(0);
    }
    der_tlv(0x02, &content)
}

fn der_octet_string(data: &[u8]) -> Vec<u8> {
    der_tlv(0x04, data)
}

fn der_null() -> Vec<u8> {
    vec![0x05, 0x00]
}

fn der_explicit(tag: u8, inner: &[u8]) -> Vec<u8> {
    der_tlv(0xa0 | tag, inner)
}

#[derive(Clone, Copy)]
struct Tlv<'a> {
    tag: u8,
    content: &'a [u8],
    full: &'a [u8],
}

fn parse_tlv(data: &[u8]) -> Result<(Tlv<'_>, usize), String> {
    if data.len() < 2 {
        return Err("poškozená DER data (krátká hlavička)".to_owned());
    }
    let tag = data[0];
    if tag & 0x1f == 0x1f {
        return Err("nepodporovaný DER tag".to_owned());
    }
    let (len, header) = if data[1] & 0x80 == 0 {
        (data[1] as usize, 2)
    } else {
        let count = (data[1] & 0x7f) as usize;
        if count == 0 || count > 4 || data.len() < 2 + count {
            return Err("poškozená DER délka".to_owned());
        }
        let mut len = 0usize;
        for byte in &data[2..2 + count] {
            len = (len << 8) | *byte as usize;
        }
        (len, 2 + count)
    };
    if data.len() < header + len {
        return Err("poškozená DER data (přesah délky)".to_owned());
    }
    Ok((
        Tlv {
            tag,
            content: &data[header..header + len],
            full: &data[..header + len],
        },
        header + len,
    ))
}

fn parse_children(content: &[u8]) -> Result<Vec<Tlv<'_>>, String> {
    let mut out = Vec::new();
    let mut rest = content;
    while !rest.is_empty() {
        let (tlv, used) = parse_tlv(rest)?;
        out.push(tlv);
        rest = &rest[used..];
    }
    Ok(out)
}

fn oid_arcs(content: &[u8]) -> Result<Vec<u32>, String> {
    let first = *content.first().ok_or("prázdné OID")?;
    let mut arcs = vec![u32::from(first / 40).min(2), 0];
    arcs[1] = if arcs[0] < 2 {
        u32::from(first % 40)
    } else {
        u32::from(first) - 80
    };
    let mut value: u64 = 0;
    for byte in &content[1..] {
        value = (value << 7) | u64::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            arcs.push(u32::try_from(value).map_err(|_| "OID mimo rozsah")?);
            value = 0;
        }
    }
    Ok(arcs)
}

fn expect<'a>(tlv: Tlv<'a>, tag: u8, what: &str) -> Result<Tlv<'a>, String> {
    if tlv.tag == tag {
        Ok(tlv)
    } else {
        Err(format!("neočekávaný DER tag u {what}"))
    }
}

// OID konstanty
const OID_DATA: &[u32] = &[1, 2, 840, 113549, 1, 7, 1];
const OID_SIGNED_DATA: &[u32] = &[1, 2, 840, 113549, 1, 7, 2];
const OID_ENCRYPTED_DATA: &[u32] = &[1, 2, 840, 113549, 1, 7, 6];
const OID_RSA_ENCRYPTION: &[u32] = &[1, 2, 840, 113549, 1, 1, 1];
const OID_SHA256_WITH_RSA: &[u32] = &[1, 2, 840, 113549, 1, 1, 11];
const OID_SHA256: &[u32] = &[2, 16, 840, 1, 101, 3, 4, 2, 1];
const OID_SHA1: &[u32] = &[1, 3, 14, 3, 2, 26];
const OID_SHA384: &[u32] = &[2, 16, 840, 1, 101, 3, 4, 2, 2];
const OID_SHA512: &[u32] = &[2, 16, 840, 1, 101, 3, 4, 2, 3];
const OID_PBES2: &[u32] = &[1, 2, 840, 113549, 1, 5, 13];
const OID_PBKDF2: &[u32] = &[1, 2, 840, 113549, 1, 5, 12];
const OID_HMAC_SHA1: &[u32] = &[1, 2, 840, 113549, 2, 7];
const OID_HMAC_SHA256: &[u32] = &[1, 2, 840, 113549, 2, 9];
const OID_HMAC_SHA384: &[u32] = &[1, 2, 840, 113549, 2, 10];
const OID_HMAC_SHA512: &[u32] = &[1, 2, 840, 113549, 2, 11];
const OID_AES128_CBC: &[u32] = &[2, 16, 840, 1, 101, 3, 4, 1, 2];
const OID_AES192_CBC: &[u32] = &[2, 16, 840, 1, 101, 3, 4, 1, 22];
const OID_AES256_CBC: &[u32] = &[2, 16, 840, 1, 101, 3, 4, 1, 42];
const OID_DES_EDE3_CBC: &[u32] = &[1, 2, 840, 113549, 3, 7];
const OID_PBE_SHA1_3DES: &[u32] = &[1, 2, 840, 113549, 1, 12, 1, 3];
const OID_KEY_BAG: &[u32] = &[1, 2, 840, 113549, 1, 12, 10, 1, 1];
const OID_SHROUDED_KEY_BAG: &[u32] = &[1, 2, 840, 113549, 1, 12, 10, 1, 2];
const OID_CERT_BAG: &[u32] = &[1, 2, 840, 113549, 1, 12, 10, 1, 3];
const OID_X509_CERT: &[u32] = &[1, 2, 840, 113549, 1, 9, 22, 1];
const OID_FRIENDLY_NAME: &[u32] = &[1, 2, 840, 113549, 1, 9, 20];
const OID_LOCAL_KEY_ID: &[u32] = &[1, 2, 840, 113549, 1, 9, 21];

// ---------------------------------------------------------------------------
// Generování klíče a samopodepsaného certifikátu
// ---------------------------------------------------------------------------

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    // Howard Hinnantův algoritmus civil_from_days.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn der_time(unix_secs: i64) -> Vec<u8> {
    let days = unix_secs.div_euclid(86_400);
    let secs = unix_secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let (hour, minute, second) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if (1950..2050).contains(&year) {
        der_tlv(
            0x17,
            format!(
                "{:02}{month:02}{day:02}{hour:02}{minute:02}{second:02}Z",
                year % 100
            )
            .as_bytes(),
        )
    } else {
        der_tlv(
            0x18,
            format!("{year:04}{month:02}{day:02}{hour:02}{minute:02}{second:02}Z").as_bytes(),
        )
    }
}

fn der_name(common_name: &str) -> Vec<u8> {
    let attribute = |oid: &[u32], value: &str| {
        der_set(&[der_seq(&[der_oid(oid), der_tlv(0x13, value.as_bytes())])])
    };
    der_seq(&[
        attribute(&[2, 5, 4, 6], "CZ"),
        attribute(&[2, 5, 4, 10], "Project Eden"),
        attribute(&[2, 5, 4, 3], common_name),
    ])
}

fn spki_der(public: &RsaPublicKey) -> Vec<u8> {
    let rsa_public = der_seq(&[
        der_int(&public.n().to_bytes_be()),
        der_int(&public.e().to_bytes_be()),
    ]);
    let mut bit_string = vec![0u8];
    bit_string.extend_from_slice(&rsa_public);
    der_seq(&[
        der_seq(&[der_oid(OID_RSA_ENCRYPTION), der_null()]),
        der_tlv(0x03, &bit_string),
    ])
}

fn rsa_sign(private: &RsaPrivateKey, data: &[u8]) -> Result<Vec<u8>, String> {
    private
        .sign(Pkcs1v15Sign::new::<sha2::Sha256>(), &sha256(data))
        .map_err(|err| format!("RSA podpis selhal: {err}"))
}

impl SigningKey {
    /// Vygeneruje nový RSA-2048 klíč se samopodepsaným
    /// certifikátem CN=Project Eden na 30 let.
    pub fn generate() -> Result<Self, String> {
        let mut rng = rsa::rand_core::OsRng;
        let private = RsaPrivateKey::new(&mut rng, 2048)
            .map_err(|err| format!("generování RSA klíče selhalo: {err}"))?;
        let public = RsaPublicKey::from(&private);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let mut serial = random_bytes(8)?;
        serial[0] &= 0x7f;
        if serial.iter().all(|b| *b == 0) {
            serial[7] = 1;
        }
        let name = der_name("Project Eden");
        let spki = spki_der(&public);
        let ski = sha1::Sha1::digest(&spki);
        let extensions = der_explicit(
            3,
            &der_seq(&[der_seq(&[
                der_oid(&[2, 5, 29, 14]),
                der_octet_string(&der_octet_string(&ski)),
            ])]),
        );
        let algorithm = der_seq(&[der_oid(OID_SHA256_WITH_RSA), der_null()]);
        let tbs = der_seq(&[
            der_explicit(0, &der_int(&[2])),
            der_int(&serial),
            algorithm.clone(),
            name.clone(),
            der_seq(&[der_time(now - 86_400), der_time(now + 30 * 365 * 86_400)]),
            name,
            spki,
            extensions,
        ]);
        let signature = rsa_sign(&private, &tbs)?;
        let mut bit_string = vec![0u8];
        bit_string.extend_from_slice(&signature);
        let certificate_der = der_seq(&[tbs, algorithm, der_tlv(0x03, &bit_string)]);
        Ok(Self {
            private,
            certificate_der,
        })
    }

    pub fn certificate_der(&self) -> &[u8] {
        &self.certificate_der
    }

    pub fn certificate_sha256(&self) -> String {
        hex(&sha256(&self.certificate_der))
    }

    fn public_key_der(&self) -> Vec<u8> {
        spki_der(&RsaPublicKey::from(&self.private))
    }

    fn private_key_pkcs8_der(&self) -> Result<Vec<u8>, String> {
        use rsa::pkcs8::EncodePrivateKey as _;
        self.private
            .to_pkcs8_der()
            .map(|doc| doc.as_bytes().to_vec())
            .map_err(|err| format!("kódování soukromého klíče selhalo: {err}"))
    }
}

// ---------------------------------------------------------------------------
// PKCS12: načítání a ukládání keystore
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum HashAlg {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl HashAlg {
    fn output_len(self) -> usize {
        match self {
            Self::Sha1 => 20,
            Self::Sha256 => 32,
            Self::Sha384 => 48,
            Self::Sha512 => 64,
        }
    }
    fn block_len(self) -> usize {
        match self {
            Self::Sha1 | Self::Sha256 => 64,
            Self::Sha384 | Self::Sha512 => 128,
        }
    }
    fn digest(self, data: &[u8]) -> Vec<u8> {
        match self {
            Self::Sha1 => sha1::Sha1::digest(data).to_vec(),
            Self::Sha256 => sha2::Sha256::digest(data).to_vec(),
            Self::Sha384 => sha2::Sha384::digest(data).to_vec(),
            Self::Sha512 => sha2::Sha512::digest(data).to_vec(),
        }
    }
    fn hmac(self, key: &[u8], data: &[u8]) -> Vec<u8> {
        macro_rules! run {
            ($digest:ty) => {{
                let mut mac = Hmac::<$digest>::new_from_slice(key).expect("HMAC klíč");
                mac.update(data);
                mac.finalize().into_bytes().to_vec()
            }};
        }
        match self {
            Self::Sha1 => run!(sha1::Sha1),
            Self::Sha256 => run!(sha2::Sha256),
            Self::Sha384 => run!(sha2::Sha384),
            Self::Sha512 => run!(sha2::Sha512),
        }
    }
}

/// PKCS12 KDF (RFC 7292 příloha B). Heslo jako BMPString
/// UTF-16BE s ukončovací nulou; prázdné heslo = žádný vstup.
fn pkcs12_kdf(
    hash: HashAlg,
    id: u8,
    password: &str,
    salt: &[u8],
    iterations: u32,
    size: usize,
) -> Vec<u8> {
    let v = hash.block_len();
    let u = hash.output_len();
    let diversifier = vec![id; v];
    let expand = |input: &[u8]| -> Vec<u8> {
        if input.is_empty() {
            return Vec::new();
        }
        let count = v * input.len().div_ceil(v);
        input.iter().copied().cycle().take(count).collect()
    };
    let salt_expanded = expand(salt);
    let password_bmp: Vec<u8> = if password.is_empty() {
        Vec::new()
    } else {
        password
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .chain([0, 0])
            .collect()
    };
    let password_expanded = expand(&password_bmp);
    let mut material = [salt_expanded, password_expanded].concat();
    let mut out = Vec::new();
    while out.len() < size {
        let mut block = [diversifier.clone(), material.clone()].concat();
        for _ in 0..iterations.max(1) {
            block = hash.digest(&block);
        }
        out.extend_from_slice(&block);
        // B = block opakovaný na délku v; I_j = (I_j + B + 1) mod 2^v
        let b: Vec<u8> = block.iter().copied().cycle().take(v).collect();
        for chunk in material.chunks_mut(v) {
            let mut carry = 1u32;
            for i in (0..v).rev() {
                let sum = u32::from(chunk[i]) + u32::from(b[i]) + carry;
                chunk[i] = (sum & 0xff) as u8;
                carry = sum >> 8;
            }
        }
        let _ = u;
    }
    out.truncate(size);
    out
}

fn aes_cbc_decrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    macro_rules! run {
        ($cipher:ty) => {
            Decryptor::<$cipher>::new_from_slices(key, iv)
                .map_err(|_| "neplatná délka klíče/IV".to_owned())?
                .decrypt_padded_vec_mut::<Pkcs7>(data)
                .map_err(|_| "dešifrování selhalo (špatné heslo ke keystore?)".to_owned())
        };
    }
    match key.len() {
        16 => run!(Aes128),
        24 => run!(Aes192),
        32 => run!(Aes256),
        _ => Err("nepodporovaná délka AES klíče".to_owned()),
    }
}

fn aes_cbc_encrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Vec<u8> {
    macro_rules! run {
        ($cipher:ty) => {
            Encryptor::<$cipher>::new_from_slices(key, iv)
                .expect("AES klíč/IV")
                .encrypt_padded_vec_mut::<Pkcs7>(data)
        };
    }
    match key.len() {
        16 => run!(Aes128),
        24 => run!(Aes192),
        _ => run!(Aes256),
    }
}

fn des3_cbc_decrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    Decryptor::<des::TdesEde3>::new_from_slices(key, iv)
        .map_err(|_| "neplatná délka klíče/IV".to_owned())?
        .decrypt_padded_vec_mut::<Pkcs7>(data)
        .map_err(|_| "dešifrování selhalo (špatné heslo ke keystore?)".to_owned())
}

/// Rozbalí EncryptedPrivateKeyInfo / EncryptedData podle
/// AlgorithmIdentifier: PBES2 (PBKDF2 + AES/3DES-CBC) a staré
/// PKCS12 PBE SHA1+3DES. Heslo pro PBKDF2 je UTF-8, jak to dělá
/// Java keytool; pro PKCS12 KDF BMPString.
fn decrypt_with_password(
    algorithm: Tlv<'_>,
    encrypted: &[u8],
    password: &str,
) -> Result<Vec<u8>, String> {
    let parts = parse_children(algorithm.content)?;
    let oid = oid_arcs(expect(parts[0], 0x06, "algoritmus")?.content)?;
    if oid == OID_PBES2 {
        let params = parse_children(expect(parts[1], 0x30, "PBES2 parametry")?.content)?;
        let kdf = parse_children(expect(params[0], 0x30, "KDF")?.content)?;
        if oid_arcs(expect(kdf[0], 0x06, "KDF OID")?.content)? != OID_PBKDF2 {
            return Err("nepodporovaná KDF v keystore (čekám PBKDF2)".to_owned());
        }
        let kdf_params = parse_children(expect(kdf[1], 0x30, "PBKDF2 parametry")?.content)?;
        let salt = expect(kdf_params[0], 0x04, "sůl")?.content;
        let iterations = parse_u32_int(kdf_params[1])?;
        let mut key_len: Option<usize> = None;
        let mut prf = HashAlg::Sha1;
        for extra in &kdf_params[2..] {
            if extra.tag == 0x02 {
                key_len = Some(parse_u32_int(*extra)? as usize);
            } else if extra.tag == 0x30 {
                let prf_parts = parse_children(extra.content)?;
                let prf_oid = oid_arcs(expect(prf_parts[0], 0x06, "PRF OID")?.content)?;
                prf = if prf_oid == OID_HMAC_SHA1 {
                    HashAlg::Sha1
                } else if prf_oid == OID_HMAC_SHA256 {
                    HashAlg::Sha256
                } else if prf_oid == OID_HMAC_SHA384 {
                    HashAlg::Sha384
                } else if prf_oid == OID_HMAC_SHA512 {
                    HashAlg::Sha512
                } else {
                    return Err("nepodporovaná PRF v keystore".to_owned());
                };
            }
        }
        let encryption = parse_children(expect(params[1], 0x30, "šifra")?.content)?;
        let cipher_oid = oid_arcs(expect(encryption[0], 0x06, "OID šifry")?.content)?;
        let iv = expect(encryption[1], 0x04, "IV")?.content;
        let default_key_len = if cipher_oid == OID_AES128_CBC {
            16
        } else if cipher_oid == OID_AES192_CBC {
            24
        } else if cipher_oid == OID_AES256_CBC {
            32
        } else if cipher_oid == OID_DES_EDE3_CBC {
            24
        } else {
            return Err("nepodporovaná šifra v keystore (čekám AES/3DES-CBC)".to_owned());
        };
        let mut key = vec![0u8; key_len.unwrap_or(default_key_len)];
        macro_rules! derive {
            ($digest:ty) => {
                pbkdf2::pbkdf2_hmac::<$digest>(password.as_bytes(), salt, iterations, &mut key)
            };
        }
        match prf {
            HashAlg::Sha1 => derive!(sha1::Sha1),
            HashAlg::Sha256 => derive!(sha2::Sha256),
            HashAlg::Sha384 => derive!(sha2::Sha384),
            HashAlg::Sha512 => derive!(sha2::Sha512),
        }
        if cipher_oid == OID_DES_EDE3_CBC {
            des3_cbc_decrypt(&key, iv, encrypted)
        } else {
            aes_cbc_decrypt(&key, iv, encrypted)
        }
    } else if oid == OID_PBE_SHA1_3DES {
        let params = parse_children(expect(parts[1], 0x30, "PBE parametry")?.content)?;
        let salt = expect(params[0], 0x04, "sůl")?.content;
        let iterations = parse_u32_int(params[1])?;
        let key = pkcs12_kdf(HashAlg::Sha1, 1, password, salt, iterations, 24);
        let iv = pkcs12_kdf(HashAlg::Sha1, 2, password, salt, iterations, 8);
        des3_cbc_decrypt(&key, &iv, encrypted)
    } else {
        Err("nepodporovaný šifrovací algoritmus v keystore".to_owned())
    }
}

fn parse_u32_int(tlv: Tlv<'_>) -> Result<u32, String> {
    let content = expect(tlv, 0x02, "celé číslo")?.content;
    let mut value: u64 = 0;
    for byte in content {
        value = (value << 8) | u64::from(*byte);
    }
    u32::try_from(value).map_err(|_| "celé číslo mimo rozsah".to_owned())
}

fn pbes2_algorithm(salt: &[u8], iv: &[u8]) -> Vec<u8> {
    der_seq(&[
        der_oid(OID_PBES2),
        der_seq(&[
            der_seq(&[
                der_oid(OID_PBKDF2),
                der_seq(&[
                    der_octet_string(salt),
                    der_int(&PBKDF2_ITERATIONS.to_be_bytes()),
                    der_int(&[32]),
                    der_seq(&[der_oid(OID_HMAC_SHA256), der_null()]),
                ]),
            ]),
            der_seq(&[der_oid(OID_AES256_CBC), der_octet_string(iv)]),
        ]),
    ])
}

fn encrypt_with_password(plain: &[u8], password: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
    let salt = random_bytes(16)?;
    let iv = random_bytes(16)?;
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password.as_bytes(), &salt, PBKDF2_ITERATIONS, &mut key);
    Ok((
        pbes2_algorithm(&salt, &iv),
        aes_cbc_encrypt(&key, &iv, plain),
    ))
}

struct Bag {
    oid: Vec<u32>,
    value: Vec<u8>,
    friendly_name: Option<String>,
    local_key_id: Option<Vec<u8>>,
}

fn bag_attributes(bag_parts: &[Tlv<'_>]) -> (Option<String>, Option<Vec<u8>>) {
    let mut friendly = None;
    let mut local_id = None;
    if let Some(attributes) = bag_parts.get(2)
        && let Ok(list) = parse_children(attributes.content)
    {
        for attribute in list {
            let Ok(parts) = parse_children(attribute.content) else {
                continue;
            };
            if parts.len() < 2 {
                continue;
            }
            let Ok(oid) = oid_arcs(parts[0].content) else {
                continue;
            };
            let Ok(values) = parse_children(parts[1].content) else {
                continue;
            };
            let Some(value) = values.first() else {
                continue;
            };
            if oid == OID_FRIENDLY_NAME {
                let units: Vec<u16> = value
                    .content
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| u16::from_be_bytes(*b))
                    .collect();
                friendly = String::from_utf16(&units).ok();
            } else if oid == OID_LOCAL_KEY_ID {
                local_id = Some(value.content.to_vec());
            }
        }
    }
    (friendly, local_id)
}

fn collect_bags(safe_contents: &[u8], bags: &mut Vec<Bag>) -> Result<(), String> {
    let (seq, _) = parse_tlv(safe_contents)?;
    for bag in parse_children(expect(seq, 0x30, "SafeContents")?.content)? {
        let parts = parse_children(expect(bag, 0x30, "SafeBag")?.content)?;
        if parts.len() < 2 {
            continue;
        }
        let oid = oid_arcs(expect(parts[0], 0x06, "bag OID")?.content)?;
        let value = expect(parts[1], 0xa0, "bag hodnota")?.content.to_vec();
        let (friendly_name, local_key_id) = bag_attributes(&parts);
        bags.push(Bag {
            oid,
            value,
            friendly_name,
            local_key_id,
        });
    }
    Ok(())
}

impl SigningKey {
    /// Načte RSA klíč a certifikát z PKCS12 keystore (formát
    /// keytool/apksigner). Alias None = první klíč v keystore.
    pub fn from_pkcs12(data: &[u8], password: &str, alias: Option<&str>) -> Result<Self, String> {
        let (pfx, _) =
            parse_tlv(data).map_err(|_| "keystore není platný PKCS12 soubor".to_owned())?;
        let parts = parse_children(expect(pfx, 0x30, "PFX")?.content)?;
        if parts.len() < 2 {
            return Err("keystore není platný PKCS12 soubor".to_owned());
        }
        let auth_safe = parse_children(expect(parts[1], 0x30, "authSafe")?.content)?;
        if oid_arcs(expect(auth_safe[0], 0x06, "authSafe OID")?.content)? != OID_DATA {
            return Err("nepodporovaný tvar PKCS12 keystore".to_owned());
        }
        let auth_safe_bytes = {
            let explicit = expect(auth_safe[1], 0xa0, "authSafe obsah")?;
            let (octet, _) = parse_tlv(explicit.content)?;
            expect(octet, 0x04, "authSafe data")?.content.to_vec()
        };
        // Ověření MAC, když je přítomné: špatné heslo poznáme hned.
        if let Some(mac_data) = parts.get(2) {
            verify_pkcs12_mac(mac_data, &auth_safe_bytes, password)?;
        }
        let (contents_seq, _) = parse_tlv(&auth_safe_bytes)?;
        let mut bags = Vec::new();
        for content_info in
            parse_children(expect(contents_seq, 0x30, "AuthenticatedSafe")?.content)?
        {
            let info = parse_children(expect(content_info, 0x30, "ContentInfo")?.content)?;
            let oid = oid_arcs(expect(info[0], 0x06, "ContentInfo OID")?.content)?;
            if oid == OID_DATA {
                let explicit = expect(info[1], 0xa0, "data obsah")?;
                let (octet, _) = parse_tlv(explicit.content)?;
                collect_bags(expect(octet, 0x04, "SafeContents")?.content, &mut bags)?;
            } else if oid == OID_ENCRYPTED_DATA {
                let explicit = expect(info[1], 0xa0, "encryptedData obsah")?;
                let (encrypted_data, _) = parse_tlv(explicit.content)?;
                let encrypted_parts =
                    parse_children(expect(encrypted_data, 0x30, "EncryptedData")?.content)?;
                let encrypted_info = parse_children(
                    expect(encrypted_parts[1], 0x30, "EncryptedContentInfo")?.content,
                )?;
                let algorithm = encrypted_info[1];
                let encrypted = expect(encrypted_info[2], 0x80, "šifrovaný obsah")?.content;
                let plain = decrypt_with_password(algorithm, encrypted, password)?;
                collect_bags(&plain, &mut bags)?;
            }
        }
        let matches_alias = |bag: &Bag| {
            alias.is_none_or(|alias| {
                bag.friendly_name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(alias))
            })
        };
        let key_bag = bags
            .iter()
            .find(|bag| {
                (bag.oid == OID_SHROUDED_KEY_BAG || bag.oid == OID_KEY_BAG) && matches_alias(bag)
            })
            .ok_or_else(|| match alias {
                Some(alias) => format!("v keystore není klíč s aliasem {alias}"),
                None => "v keystore není žádný soukromý klíč".to_owned(),
            })?;
        let private_der = if key_bag.oid == OID_SHROUDED_KEY_BAG {
            let (info, _) = parse_tlv(&key_bag.value)?;
            let info_parts =
                parse_children(expect(info, 0x30, "EncryptedPrivateKeyInfo")?.content)?;
            let encrypted = expect(info_parts[1], 0x04, "šifrovaný klíč")?.content;
            decrypt_with_password(info_parts[0], encrypted, password)?
        } else {
            key_bag.value.clone()
        };
        let private = RsaPrivateKey::from_pkcs8_der(&private_der)
            .map_err(|_| "soukromý klíč v keystore není RSA PKCS8 klíč".to_owned())?;
        let cert_bag = bags
            .iter()
            .filter(|bag| bag.oid == OID_CERT_BAG)
            .find(|bag| {
                bag.local_key_id.is_some() && bag.local_key_id == key_bag.local_key_id
                    || matches_alias(bag)
            })
            .or_else(|| bags.iter().find(|bag| bag.oid == OID_CERT_BAG))
            .ok_or("v keystore není certifikát ke klíči")?;
        let (cert_value, _) = parse_tlv(&cert_bag.value)?;
        let cert_parts = parse_children(expect(cert_value, 0x30, "CertBag")?.content)?;
        if oid_arcs(expect(cert_parts[0], 0x06, "typ certifikátu")?.content)? != OID_X509_CERT {
            return Err("certifikát v keystore není X.509".to_owned());
        }
        let explicit = expect(cert_parts[1], 0xa0, "certifikát")?;
        let (octet, _) = parse_tlv(explicit.content)?;
        let certificate_der = expect(octet, 0x04, "certifikát DER")?.content.to_vec();
        Ok(Self {
            private,
            certificate_der,
        })
    }

    /// Uloží klíč jako PKCS12 keystore čitelný keytoolem
    /// i apksignerem (PBES2 AES-256, MAC HMAC-SHA256).
    pub fn to_pkcs12(&self, password: &str, alias: &str) -> Result<Vec<u8>, String> {
        let local_key_id = sha1::Sha1::digest(&self.certificate_der).to_vec();
        let attributes = der_set(&[
            der_seq(&[
                der_oid(OID_FRIENDLY_NAME),
                der_set(&[der_tlv(
                    0x1e,
                    &alias
                        .encode_utf16()
                        .flat_map(u16::to_be_bytes)
                        .collect::<Vec<u8>>(),
                )]),
            ]),
            der_seq(&[
                der_oid(OID_LOCAL_KEY_ID),
                der_set(&[der_octet_string(&local_key_id)]),
            ]),
        ]);
        let (algorithm, encrypted_key) =
            encrypt_with_password(&self.private_key_pkcs8_der()?, password)?;
        let key_bag = der_seq(&[
            der_oid(OID_SHROUDED_KEY_BAG),
            der_explicit(0, &der_seq(&[algorithm, der_octet_string(&encrypted_key)])),
            attributes.clone(),
        ]);
        let cert_bag = der_seq(&[
            der_oid(OID_CERT_BAG),
            der_explicit(
                0,
                &der_seq(&[
                    der_oid(OID_X509_CERT),
                    der_explicit(0, &der_octet_string(&self.certificate_der)),
                ]),
            ),
            attributes,
        ]);
        let safe_contents = der_seq(&[key_bag, cert_bag]);
        let auth_safe = der_seq(&[der_seq(&[
            der_oid(OID_DATA),
            der_explicit(0, &der_octet_string(&safe_contents)),
        ])]);
        let mac_salt = random_bytes(20)?;
        let mac_key = pkcs12_kdf(HashAlg::Sha256, 3, password, &mac_salt, MAC_ITERATIONS, 32);
        let mac = HashAlg::Sha256.hmac(&mac_key, &auth_safe);
        let mac_data = der_seq(&[
            der_seq(&[
                der_seq(&[der_oid(OID_SHA256), der_null()]),
                der_octet_string(&mac),
            ]),
            der_octet_string(&mac_salt),
            der_int(&MAC_ITERATIONS.to_be_bytes()),
        ]);
        Ok(der_seq(&[
            der_int(&[3]),
            der_seq(&[
                der_oid(OID_DATA),
                der_explicit(0, &der_octet_string(&auth_safe)),
            ]),
            mac_data,
        ]))
    }
}

fn verify_pkcs12_mac(
    mac_data: &Tlv<'_>,
    auth_safe_bytes: &[u8],
    password: &str,
) -> Result<(), String> {
    let parts = parse_children(expect(*mac_data, 0x30, "MacData")?.content)?;
    let digest_info = parse_children(expect(parts[0], 0x30, "DigestInfo")?.content)?;
    let algorithm = parse_children(expect(digest_info[0], 0x30, "MAC algoritmus")?.content)?;
    let oid = oid_arcs(expect(algorithm[0], 0x06, "MAC OID")?.content)?;
    let hash = if oid == OID_SHA1 {
        HashAlg::Sha1
    } else if oid == OID_SHA256 {
        HashAlg::Sha256
    } else if oid == OID_SHA384 {
        HashAlg::Sha384
    } else if oid == OID_SHA512 {
        HashAlg::Sha512
    } else {
        return Err("nepodporovaný MAC algoritmus v keystore".to_owned());
    };
    let expected = expect(digest_info[1], 0x04, "MAC")?.content;
    let salt = expect(parts[1], 0x04, "MAC sůl")?.content;
    let iterations = parts.get(2).map_or(Ok(1), |tlv| parse_u32_int(*tlv))?;
    let key = pkcs12_kdf(hash, 3, password, salt, iterations, hash.output_len());
    if hash.hmac(&key, auth_safe_bytes) != expected {
        return Err("špatné heslo ke keystore (MAC nesedí)".to_owned());
    }
    Ok(())
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("nelze vytvořit složku {}: {err}", parent.display()))?;
    }
    let temp = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let write = (|| -> std::io::Result<()> {
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    if let Err(err) = write {
        std::fs::remove_file(&temp).ok();
        return Err(format!("nelze uložit {}: {err}", path.display()));
    }
    std::fs::rename(&temp, path).map_err(|err| {
        std::fs::remove_file(&temp).ok();
        format!("nelze uložit {}: {err}", path.display())
    })
}

fn password_path_for(keystore: &Path) -> PathBuf {
    keystore.with_extension("password")
}

fn generate_password() -> Result<String, String> {
    Ok(base64(&random_bytes(18)?).replace(['+', '/', '='], ""))
}

/// Zajistí podpisový klíč v keystore na dané cestě: existující
/// načte, chybějící vygeneruje a bezpečně uloží i s heslem
/// do sousedního `.password` souboru (jen pro vlastníka).
/// Další verze se tak podepíšou stejným klíčem a aktualizace
/// půjdou instalovat přes sebe.
pub fn ensure_signing_keystore(
    keystore_path: &Path,
) -> Result<(SigningKey, EnsuredKeystore), String> {
    let password_path = password_path_for(keystore_path);
    if keystore_path.is_file() {
        let password = std::fs::read_to_string(&password_path).map_err(|_| {
            format!(
                "keystore {} existuje, ale chybí soubor s heslem {}; \
                 bez něj klíč nenačtu. Obnov oba soubory ze zálohy, nebo \
                 keystore smaž a nech vygenerovat nový (aktualizace pak \
                 nepůjdou instalovat přes starou verzi)",
                keystore_path.display(),
                password_path.display()
            )
        })?;
        let data = std::fs::read(keystore_path)
            .map_err(|err| format!("nelze přečíst {}: {err}", keystore_path.display()))?;
        let key = SigningKey::from_pkcs12(&data, password.trim(), Some(KEY_ALIAS_DEFAULT))
            .or_else(|_| SigningKey::from_pkcs12(&data, password.trim(), None))?;
        let info = EnsuredKeystore {
            keystore_path: keystore_path.to_path_buf(),
            password_path,
            created: false,
            certificate_sha256: key.certificate_sha256(),
        };
        return Ok((key, info));
    }
    let key = SigningKey::generate()?;
    let password = generate_password()?;
    let pkcs12 = key.to_pkcs12(&password, KEY_ALIAS_DEFAULT)?;
    write_private_file(&password_path, format!("{password}\n").as_bytes())?;
    if let Err(err) = write_private_file(keystore_path, &pkcs12) {
        std::fs::remove_file(&password_path).ok();
        return Err(err);
    }
    let info = EnsuredKeystore {
        keystore_path: keystore_path.to_path_buf(),
        password_path,
        created: true,
        certificate_sha256: key.certificate_sha256(),
    };
    Ok((key, info))
}

// ---------------------------------------------------------------------------
// Podpis APK v1 + v2 + v3 se zarovnáním jako zipalign
// ---------------------------------------------------------------------------

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u32;
        let mut j = 0;
        while j < 8 {
            crc = if crc & 1 != 0 {
                0xedb8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
            j += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in data {
        crc = CRC_TABLE[((crc ^ u32::from(*byte)) & 0xff) as usize] ^ (crc >> 8);
    }
    crc ^ 0xffff_ffff
}

fn deflate(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut encoder =
        flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(data)
        .and_then(|()| encoder.finish())
        .map_err(|err| format!("komprese položky APK selhala: {err}"))
}

/// Řádek manifestu zalomený na 72 bajtů podle JAR specifikace.
fn manifest_line(name: &str, value: &str) -> Vec<u8> {
    let line = format!("{name}: {value}");
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut first = true;
    let mut rest = bytes;
    loop {
        let room = if first { 72 } else { 71 };
        if rest.len() <= room {
            if !first {
                out.push(b' ');
            }
            out.extend_from_slice(rest);
            out.extend_from_slice(b"\r\n");
            return out;
        }
        if !first {
            out.push(b' ');
        }
        out.extend_from_slice(&rest[..room]);
        out.extend_from_slice(b"\r\n");
        rest = &rest[room..];
        first = false;
    }
}

/// v1 JAR podpis: MANIFEST.MF, CERT.SF a CERT.RSA (PKCS7).
fn v1_signature_files(entries: &[Entry], key: &SigningKey) -> Result<Vec<Entry>, String> {
    let mut sorted: Vec<&Entry> = entries
        .iter()
        .filter(|entry| !is_signature_file(&entry.name))
        .collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut manifest = Vec::new();
    manifest.extend(manifest_line("Manifest-Version", "1.0"));
    manifest.extend_from_slice(b"\r\n");
    let mut sections: Vec<(String, Vec<u8>)> = Vec::new();
    for entry in &sorted {
        let mut section = Vec::new();
        section.extend(manifest_line("Name", &entry.name));
        section.extend(manifest_line(
            "SHA-256-Digest",
            &base64(&sha256(&entry.data)),
        ));
        section.extend_from_slice(b"\r\n");
        manifest.extend_from_slice(&section);
        sections.push((entry.name.clone(), section));
    }
    let mut sf = Vec::new();
    sf.extend(manifest_line("Signature-Version", "1.0"));
    sf.extend(manifest_line("Created-By", "1.0 (Project Eden)"));
    sf.extend(manifest_line(
        "SHA-256-Digest-Manifest",
        &base64(&sha256(&manifest)),
    ));
    sf.extend(manifest_line("X-Android-APK-Signed", "2, 3"));
    sf.extend_from_slice(b"\r\n");
    for (name, section) in &sections {
        sf.extend(manifest_line("Name", name));
        sf.extend(manifest_line("SHA-256-Digest", &base64(&sha256(section))));
        sf.extend_from_slice(b"\r\n");
    }
    let rsa = pkcs7_signature(&sf, key)?;
    let make = |name: &str, data: Vec<u8>| Entry {
        name: name.to_owned(),
        data,
        stored: false,
        unix_mode: None,
    };
    Ok(vec![
        make("META-INF/MANIFEST.MF", manifest),
        make("META-INF/CERT.SF", sf),
        make("META-INF/CERT.RSA", rsa),
    ])
}

/// PKCS7 SignedData s odděleným obsahem, jak ho čeká JAR podpis:
/// bez autentizovaných atributů, podpis přímo nad .SF souborem.
fn pkcs7_signature(sf: &[u8], key: &SigningKey) -> Result<Vec<u8>, String> {
    let cert = parse_tlv(&key.certificate_der)
        .map_err(|_| "certifikát klíče není platný DER".to_owned())?
        .0;
    let tbs = parse_children(expect(cert, 0x30, "certifikát")?.content)?[0];
    let tbs_parts = parse_children(expect(tbs, 0x30, "TBSCertificate")?.content)?;
    // [0] verze, sériové číslo, algoritmus, vydavatel, ...
    let (serial, issuer) = if tbs_parts[0].tag == 0xa0 {
        (tbs_parts[1], tbs_parts[3])
    } else {
        (tbs_parts[0], tbs_parts[2])
    };
    let signature = rsa_sign(&key.private, sf)?;
    let signer_info = der_seq(&[
        der_int(&[1]),
        der_seq(&[issuer.full.to_vec(), serial.full.to_vec()]),
        der_seq(&[der_oid(OID_SHA256), der_null()]),
        der_seq(&[der_oid(OID_RSA_ENCRYPTION), der_null()]),
        der_octet_string(&signature),
    ]);
    let signed_data = der_seq(&[
        der_int(&[1]),
        der_set(&[der_seq(&[der_oid(OID_SHA256), der_null()])]),
        der_seq(&[der_oid(OID_DATA)]),
        der_explicit(0, &key.certificate_der),
        der_set(&[signer_info]),
    ]);
    Ok(der_seq(&[
        der_oid(OID_SIGNED_DATA),
        der_explicit(0, &signed_data),
    ]))
}

fn lp(data: &[u8]) -> Vec<u8> {
    let mut out = (data.len() as u32).to_le_bytes().to_vec();
    out.extend_from_slice(data);
    out
}

fn lp_sequence(items: &[Vec<u8>]) -> Vec<u8> {
    lp(&items
        .iter()
        .map(|item| lp(item))
        .collect::<Vec<_>>()
        .concat())
}

/// Digest obsahu podle v2/v3: 1 MiB chunky přes sekce
/// (položky, centrální adresář, EOCD s upraveným offsetem).
fn content_digest(sections: &[&[u8]]) -> [u8; 32] {
    let mut chunk_digests = Vec::new();
    let mut chunk_count: u32 = 0;
    for section in sections {
        for chunk in section.chunks(1024 * 1024) {
            let mut hasher = sha2::Sha256::new();
            hasher.update([0xa5]);
            hasher.update((chunk.len() as u32).to_le_bytes());
            hasher.update(chunk);
            chunk_digests.extend_from_slice(&hasher.finalize());
            chunk_count += 1;
        }
    }
    let mut hasher = sha2::Sha256::new();
    hasher.update([0x5a]);
    hasher.update(chunk_count.to_le_bytes());
    hasher.update(&chunk_digests);
    hasher.finalize().into()
}

const SIG_ALG_RSA_PKCS1_SHA256: u32 = 0x0103;
const V2_BLOCK_ID: u32 = 0x7109_871a;
const V3_BLOCK_ID: u32 = 0xf053_68c0;
const PADDING_BLOCK_ID: u32 = 0x4272_6577;
const MIN_SDK_V3: u32 = 24;
const MAX_SDK: u32 = 0x7fff_ffff;

fn signer_block_value(digest: &[u8; 32], key: &SigningKey, v3: bool) -> Result<Vec<u8>, String> {
    let mut digest_record = SIG_ALG_RSA_PKCS1_SHA256.to_le_bytes().to_vec();
    digest_record.extend_from_slice(&lp(digest));
    let digests = lp_sequence(&[digest_record]);
    let certificates = lp_sequence(std::slice::from_ref(&key.certificate_der));
    let signed_data = if v3 {
        [
            digests,
            certificates,
            MIN_SDK_V3.to_le_bytes().to_vec(),
            MAX_SDK.to_le_bytes().to_vec(),
            lp(&[]),
        ]
        .concat()
    } else {
        // Stripping-protection atribut jako apksigner: hodnota 3
        // znamená, že APK je podepsané i schématy v2 a v3.
        let mut attribute = 0xbeef_f00du32.to_le_bytes().to_vec();
        attribute.extend_from_slice(&3u32.to_le_bytes());
        [digests, certificates, lp_sequence(&[attribute]), lp(&[])].concat()
    };
    let signature = rsa_sign(&key.private, &signed_data)?;
    let mut signature_record = SIG_ALG_RSA_PKCS1_SHA256.to_le_bytes().to_vec();
    signature_record.extend_from_slice(&lp(&signature));
    let mut signer = lp(&signed_data);
    if v3 {
        signer.extend_from_slice(&MIN_SDK_V3.to_le_bytes());
        signer.extend_from_slice(&MAX_SDK.to_le_bytes());
    }
    signer.extend_from_slice(&lp_sequence(&[signature_record]));
    signer.extend_from_slice(&lp(&key.public_key_der()));
    Ok(lp_sequence(&[signer]))
}

fn signing_block(digest: &[u8; 32], key: &SigningKey) -> Result<Vec<u8>, String> {
    let pair = |id: u32, value: &[u8]| {
        let mut out = ((value.len() + 4) as u64).to_le_bytes().to_vec();
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(value);
        out
    };
    let mut pairs = pair(V2_BLOCK_ID, &signer_block_value(digest, key, false)?);
    pairs.extend(pair(V3_BLOCK_ID, &signer_block_value(digest, key, true)?));
    // Zarovnání celého bloku na 4096 bajtů výplňovým párem,
    // stejně jako apksigner/zipalign.
    let total_without_padding = 8 + pairs.len() + 24;
    let remainder = total_without_padding % 4096;
    if remainder != 0 {
        let padding_total = 4096 - remainder;
        if padding_total >= 12 {
            pairs.extend(pair(PADDING_BLOCK_ID, &vec![0u8; padding_total - 12]));
        }
    }
    let block_size = (pairs.len() + 24) as u64;
    let mut block = block_size.to_le_bytes().to_vec();
    block.extend_from_slice(&pairs);
    block.extend_from_slice(&block_size.to_le_bytes());
    block.extend_from_slice(b"APK Sig Block 42");
    Ok(block)
}

struct CentralEntry {
    name: String,
    method: u16,
    crc: u32,
    compressed_size: u32,
    size: u32,
    local_offset: u32,
    unix_mode: Option<u32>,
}

/// Zapíše položky jako zarovnané APK podepsané v1+v2+v3.
/// Nekomprimované položky se zarovnají na 4 bajty, uložené
/// nativní knihovny na 4096 bajtů jako zipalign -p.
pub(crate) fn write_signed_apk(entries: &[Entry], key: &SigningKey) -> Result<Vec<u8>, String> {
    let mut all: Vec<Entry> = entries
        .iter()
        .filter(|entry| !is_signature_file(&entry.name))
        .cloned()
        .collect();
    all.extend(v1_signature_files(entries, key)?);

    let mut body = Vec::new();
    let mut central = Vec::new();
    for entry in &all {
        let (method, payload) = if entry.stored {
            (0u16, entry.data.clone())
        } else {
            (8u16, deflate(&entry.data)?)
        };
        let crc = crc32(&entry.data);
        let local_offset = body.len();
        let name = entry.name.as_bytes();
        let alignment = if entry.stored && entry.name.ends_with(".so") {
            4096
        } else if entry.stored {
            4
        } else {
            1
        };
        let header_len = 30 + name.len();
        let mut padding = 0usize;
        if alignment > 1 {
            let data_start = local_offset + header_len;
            padding = (alignment - data_start % alignment) % alignment;
            if padding > 0 && padding < 4 {
                padding += alignment;
            }
        }
        let extra_len = padding;
        let mut header = Vec::with_capacity(header_len + extra_len);
        header.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        header.extend_from_slice(&20u16.to_le_bytes()); // verze
        header.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 názvy
        header.extend_from_slice(&method.to_le_bytes());
        header.extend_from_slice(&0u16.to_le_bytes()); // čas
        header.extend_from_slice(&0x21u16.to_le_bytes()); // datum 1980-01-01
        header.extend_from_slice(&crc.to_le_bytes());
        header.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        header.extend_from_slice(&(entry.data.len() as u32).to_le_bytes());
        header.extend_from_slice(&(name.len() as u16).to_le_bytes());
        header.extend_from_slice(&(extra_len as u16).to_le_bytes());
        header.extend_from_slice(name);
        if extra_len > 0 {
            header.extend_from_slice(&0xd935u16.to_le_bytes());
            header.extend_from_slice(&((extra_len - 4) as u16).to_le_bytes());
            header.resize(header.len() + extra_len - 4, 0);
        }
        body.extend_from_slice(&header);
        body.extend_from_slice(&payload);
        central.push(CentralEntry {
            name: entry.name.clone(),
            method,
            crc,
            compressed_size: payload.len() as u32,
            size: entry.data.len() as u32,
            local_offset: local_offset as u32,
            unix_mode: entry.unix_mode,
        });
    }

    let central_dir = |cd_offset: u32| -> Vec<u8> {
        let mut out = Vec::new();
        for entry in &central {
            let name = entry.name.as_bytes();
            out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes()); // verze vytvoření
            out.extend_from_slice(&20u16.to_le_bytes()); // verze potřeby
            out.extend_from_slice(&0x0800u16.to_le_bytes());
            out.extend_from_slice(&entry.method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0x21u16.to_le_bytes());
            out.extend_from_slice(&entry.crc.to_le_bytes());
            out.extend_from_slice(&entry.compressed_size.to_le_bytes());
            out.extend_from_slice(&entry.size.to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra
            out.extend_from_slice(&0u16.to_le_bytes()); // komentář
            out.extend_from_slice(&0u16.to_le_bytes()); // disk
            out.extend_from_slice(&0u16.to_le_bytes()); // interní atributy
            let external = entry.unix_mode.unwrap_or(0o100_644) << 16;
            out.extend_from_slice(&external.to_le_bytes());
            out.extend_from_slice(&entry.local_offset.to_le_bytes());
            out.extend_from_slice(name);
        }
        let _ = cd_offset;
        out
    };
    let eocd = |cd_offset: u32, cd_size: u32| -> Vec<u8> {
        let mut out = Vec::with_capacity(22);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(central.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    };

    // Digest se počítá nad tělem, centrálním adresářem a EOCD,
    // ve kterém offset centrálního adresáře ukazuje na začátek
    // podpisového bloku.
    let cd = central_dir(0);
    let block_len = signing_block(&[0u8; 32], key)?.len();
    let signing_block_offset = body.len() as u32;
    let digest = content_digest(&[&body, &cd, &eocd(signing_block_offset, cd.len() as u32)]);
    let block = signing_block(&digest, key)?;
    debug_assert_eq!(block.len(), block_len);
    let cd_offset = signing_block_offset + block.len() as u32;
    let mut out = body;
    out.extend_from_slice(&block);
    out.extend_from_slice(&cd);
    out.extend_from_slice(&eocd(cd_offset, cd.len() as u32));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_entries() -> Vec<Entry> {
        vec![
            Entry {
                name: "AndroidManifest.xml".to_owned(),
                data: b"<manifest/>".to_vec(),
                stored: false,
                unix_mode: None,
            },
            Entry {
                name: "lib/arm64-v8a/libtest.so".to_owned(),
                data: vec![0x7f; 5000],
                stored: true,
                unix_mode: Some(0o100_755),
            },
            Entry {
                name: "resources.arsc".to_owned(),
                data: vec![1u8; 100],
                stored: true,
                unix_mode: None,
            },
        ]
    }

    #[test]
    fn generated_key_pkcs12_roundtrip() {
        let key = SigningKey::generate().unwrap();
        let exported = key.to_pkcs12("test-heslo", "project-eden").unwrap();
        let loaded =
            SigningKey::from_pkcs12(&exported, "test-heslo", Some("project-eden")).unwrap();
        assert_eq!(loaded.certificate_sha256(), key.certificate_sha256());
        assert!(SigningKey::from_pkcs12(&exported, "spatne", None).is_err());
        assert!(SigningKey::from_pkcs12(&exported, "test-heslo", Some("jiny")).is_err());
    }

    #[test]
    fn ensure_keystore_creates_and_reuses() {
        let dir =
            std::env::temp_dir().join(format!("project-eden-sign-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("apk-signing.keystore");
        let (key, info) = ensure_signing_keystore(&path).unwrap();
        assert!(info.created);
        assert!(path.is_file());
        assert!(info.password_path.is_file());
        let (again, info2) = ensure_signing_keystore(&path).unwrap();
        assert!(!info2.created);
        assert_eq!(again.certificate_sha256(), key.certificate_sha256());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn signed_apk_has_v1_v2_v3_and_alignment() {
        let key = SigningKey::generate().unwrap();
        let apk = write_signed_apk(&test_entries(), &key).unwrap();
        // EOCD a centrální adresář
        let eocd = apk.len() - 22;
        assert_eq!(&apk[eocd..eocd + 4], &0x0605_4b50u32.to_le_bytes());
        let cd_offset = u32::from_le_bytes(apk[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
        let cd_size = u32::from_le_bytes(apk[eocd + 12..eocd + 16].try_into().unwrap()) as usize;
        assert_eq!(cd_offset + cd_size, eocd);
        // Podpisový blok těsně před centrálním adresářem
        assert_eq!(&apk[cd_offset - 16..cd_offset], b"APK Sig Block 42");
        let block_size =
            u64::from_le_bytes(apk[cd_offset - 24..cd_offset - 16].try_into().unwrap()) as usize;
        let block_start = cd_offset - block_size - 8;
        assert_eq!(block_size + 8, (block_size + 8).div_ceil(4096) * 4096);
        let mut ids = Vec::new();
        let mut pos = block_start + 8;
        while pos < cd_offset - 24 {
            let len = u64::from_le_bytes(apk[pos..pos + 8].try_into().unwrap()) as usize;
            ids.push(u32::from_le_bytes(
                apk[pos + 8..pos + 12].try_into().unwrap(),
            ));
            pos += 8 + len;
        }
        assert!(ids.contains(&V2_BLOCK_ID));
        assert!(ids.contains(&V3_BLOCK_ID));
        // Digest v bloku sedí s obsahem
        let digest = content_digest(&[
            &apk[..block_start],
            &apk[cd_offset..cd_offset + cd_size],
            &{
                let mut eocd_bytes = apk[eocd..].to_vec();
                eocd_bytes[16..20].copy_from_slice(&(block_start as u32).to_le_bytes());
                eocd_bytes
            },
        ]);
        assert!(apk[block_start..cd_offset].windows(32).any(|w| w == digest));
        // Položky přes zip reader, v1 soubory a zarovnání .so
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(apk.clone())).unwrap();
        for name in [
            "META-INF/MANIFEST.MF",
            "META-INF/CERT.SF",
            "META-INF/CERT.RSA",
        ] {
            assert!(archive.by_name(name).is_ok(), "chybí {name}");
        }
        let so_start = archive
            .by_name("lib/arm64-v8a/libtest.so")
            .unwrap()
            .data_start()
            .unwrap();
        assert_eq!(so_start % 4096, 0);
        let arsc_start = archive
            .by_name("resources.arsc")
            .unwrap()
            .data_start()
            .unwrap();
        assert_eq!(arsc_start % 4, 0);
    }
}
