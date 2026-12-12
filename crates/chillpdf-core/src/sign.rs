//! Certificate-based digital signatures (Digital IDs) and signature verification.
//!  * Digital IDs: create self-signed RSA-2048 IDs or import .p12/.pfx files
//!    (stored as password-encrypted PKCS#12 in the app data folder).
//!  * Signing: PDF incremental update with a CMS/PKCS#7 detached SHA-256 signature
//!    (SubFilter adbe.pkcs7.detached, signing-certificate-v2 attribute), optional
//!    visible appearance with the handwritten signature image.
//!  * Verification: integrity (byte range digest), signature math, coverage,
//!    certificate details and trust against the user's trusted certificates.
//! Author: Jorge Maravilla

use anyhow::{anyhow, bail, Context, Result};
use cms::builder::{SignedDataBuilder, SignerInfoBuilder};
use cms::cert::{CertificateChoices, IssuerAndSerialNumber};
use cms::content_info::ContentInfo;
use cms::signed_data::{EncapsulatedContentInfo, SignedData, SignerIdentifier};
use der::asn1::{OctetString, SetOfVec, UtcTime};
use der::{Decode, Encode};
use lopdf::{dictionary, IncrementalDocument, Object, ObjectId, Stream, StringFormat};
use rsa::pkcs1v15::{SigningKey, VerifyingKey};
use rsa::pkcs8::{DecodePrivateKey, EncodePrivateKey, EncodePublicKey};
use rsa::{RsaPrivateKey, RsaPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use signature::Verifier;
use spki::{AlgorithmIdentifierOwned, SubjectPublicKeyInfoOwned};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;
use x509_cert::builder::{Builder, CertificateBuilder, Profile};
use x509_cert::ext::pkix::{name::GeneralName, ExtendedKeyUsage, SubjectAltName};
use x509_cert::name::Name;
use x509_cert::serial_number::SerialNumber;
use x509_cert::time::Validity;
use x509_cert::Certificate;

const OID_DATA: der::oid::ObjectIdentifier = der::oid::ObjectIdentifier::new_unwrap("1.2.840.113549.1.7.1");
const OID_SHA256: der::oid::ObjectIdentifier = der::oid::ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.2.1");
const OID_SIGNING_CERT_V2: der::oid::ObjectIdentifier = der::oid::ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.16.2.47");
const OID_MESSAGE_DIGEST: der::oid::ObjectIdentifier = der::oid::ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.4");
const OID_EMAIL_PROTECTION: der::oid::ObjectIdentifier = der::oid::ObjectIdentifier::new_unwrap("1.3.6.1.5.5.7.3.4");
const OID_ADOBE_AUTHENTIC_DOCS: der::oid::ObjectIdentifier = der::oid::ObjectIdentifier::new_unwrap("1.2.840.113583.1.1.5");
const OID_MS_DOC_SIGNING: der::oid::ObjectIdentifier = der::oid::ObjectIdentifier::new_unwrap("1.3.6.1.4.1.311.10.3.12");

const OID_SIGNED_DATA: der::oid::ObjectIdentifier = der::oid::ObjectIdentifier::new_unwrap("1.2.840.113549.1.7.2");
const OID_TIMESTAMP_TOKEN: der::oid::ObjectIdentifier = der::oid::ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.16.2.14");
const OID_TST_INFO: der::oid::ObjectIdentifier = der::oid::ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.16.1.4");
const OID_SHA256_RSA: der::oid::ObjectIdentifier = der::oid::ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.11");
const OID_ECDSA_SHA256: der::oid::ObjectIdentifier = der::oid::ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.2");
const OID_RSA_KEY: &str = "1.2.840.113549.1.1.1";
const OID_EC_KEY: &str = "1.2.840.10045.2.1";
const OID_CURVE_P256: &str = "1.2.840.10045.3.1.7";
const OID_CURVE_P384: &str = "1.3.132.0.34";

/// Room reserved for the CMS signature (a timestamp token with its TSA chain needs more).
/// Both stay under 32767 bytes, the longest string PDF/A allows, so that signing a
/// PDF/A file keeps it PDF/A.
const SIG_PLACEHOLDER_BYTES: usize = 24 * 1024;
const SIG_PLACEHOLDER_BYTES_TS: usize = 30 * 1024;

/// A signing key that lives outside ChillPDF: the Windows certificate store, a smart
/// card or a USB token. The private key never leaves its store — ChillPDF hands over the
/// bytes to sign and gets the signature back.
pub trait ExternalSigner {
    /// Certificates that have a private key and can sign.
    fn list(&self) -> Result<Vec<DigitalId>>;
    /// DER certificates for `id`, signer first, then its issuers.
    fn chain(&self, id: &str) -> Result<Vec<Vec<u8>>>;
    /// RSA keys: RSASSA-PKCS1-v1_5 with SHA-256 over `data`.
    /// EC keys (P-256 / P-384): ECDSA with SHA-256 over `data`, DER encoded
    /// (see [`ecdsa_raw_to_der`] for stores that return the fixed-size r‖s form).
    fn sign(&self, id: &str, data: &[u8]) -> Result<Vec<u8>>;
}

/// HTTP POST, supplied by the app shell (used for RFC 3161 timestamp requests).
pub trait HttpPost {
    fn post(&self, url: &str, content_type: &str, body: &[u8]) -> Result<Vec<u8>>;
    /// Plain download (certificate revocation lists, issuer certificates).
    fn get(&self, url: &str) -> Result<Vec<u8>>;
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct DigitalId {
    pub id: String,
    pub name: String,
    pub email: String,
    pub organization: String,
    pub issuer: String,
    pub subject: String,
    pub not_before: String,
    pub not_after: String,
    pub self_signed: bool,
    pub fingerprint: String,
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct SignOpts {
    pub reason: Option<String>,
    pub location: Option<String>,
    pub contact: Option<String>,
    /// 0-based page for a visible signature
    pub page: Option<i32>,
    /// visible rect in view space (requires `matrix`)
    pub rect: Option<crate::ffi::VRect>,
    /// user->view matrix of `page` (supplied by the engine)
    #[serde(skip)]
    pub matrix: Option<crate::ffi::Mat>,
    /// TrueType file for the text of the visible stamp; embedded so that the signature
    /// looks the same everywhere and a PDF/A file stays PDF/A
    #[serde(skip)]
    pub font: Option<Vec<u8>>,
    /// optional handwritten signature image (PNG/JPEG data URL or base64)
    pub image: Option<String>,
    #[serde(default = "yes")]
    pub show_name: bool,
    #[serde(default = "yes")]
    pub show_date: bool,
    #[serde(default)]
    pub show_reason: bool,
    /// certify (author signature) and lock: 1 no changes, 2 form fill + sign, 3 + comments
    pub certify: Option<u8>,
    /// RFC 3161 timestamp authority URL; the signature then carries a trusted time
    #[serde(default)]
    pub tsa: Option<String>,
    /// long-term validation: embed the certificates' revocation status (OCSP / CRL)
    #[serde(default)]
    pub ltv: bool,
}
fn yes() -> bool {
    true
}

#[derive(Serialize, Debug, Default)]
pub struct SigReport {
    pub field: String,
    pub signer: String,
    pub email: String,
    pub issuer: String,
    pub signed_at: String,
    pub reason: String,
    pub location: String,
    pub sub_filter: String,
    /// document bytes covered by this signature are unchanged
    pub integrity_ok: bool,
    /// the cryptographic signature verifies with the embedded certificate
    pub signature_ok: bool,
    /// signature covers the whole current file (no later changes)
    pub covers_whole_file: bool,
    pub self_signed: bool,
    pub trusted: bool,
    pub cert_valid_now: bool,
    pub fingerprint: String,
    pub error: Option<String>,
    pub revision_length: usize,
    /// time asserted by a timestamp authority (RFC 3161), ISO 8601 UTC
    pub timestamp: Option<String>,
    /// name of the timestamp authority
    pub timestamp_by: String,
    /// the timestamp belongs to this signature and the authority's own signature verifies
    pub timestamp_ok: bool,
    /// revocation status of the signer's certificate from data embedded in the document:
    /// "good", "revoked" or "unknown"; None when the document carries none
    pub revocation: Option<String>,
    /// "OCSP" or "CRL"
    pub revocation_source: String,
    /// when the authority made that statement (or, if revoked, when it was revoked)
    pub revocation_time: String,
    /// revocation information for the whole certificate chain is embedded (long-term validation)
    pub ltv: bool,
    /// the only additions after this signature are validation data (does not alter what was signed)
    pub only_validation_added: bool,
    /// why the timestamp could not be confirmed
    pub timestamp_note: Option<String>,
}

fn ids_dir(data_dir: &Path) -> PathBuf {
    let d = data_dir.join("digital-ids");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn trusted_dir(data_dir: &Path) -> PathBuf {
    let d = data_dir.join("trusted-certs");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02X}", x)).collect()
}

pub(crate) fn cn_of(name: &Name) -> String {
    for rdn in name.0.iter() {
        for atv in rdn.0.iter() {
            if atv.oid.to_string() == "2.5.4.3" {
                if let Ok(s) = der::asn1::Utf8StringRef::try_from(&atv.value) {
                    return s.to_string();
                }
                if let Ok(s) = der::asn1::PrintableStringRef::try_from(&atv.value) {
                    return s.to_string();
                }
                return String::from_utf8_lossy(atv.value.value()).into_owned();
            }
        }
    }
    name.to_string()
}

fn email_of(cert: &Certificate) -> String {
    if let Ok(Some((_, san))) = cert.tbs_certificate.get::<SubjectAltName>() {
        for g in san.0 {
            if let GeneralName::Rfc822Name(e) = g {
                return e.to_string();
            }
        }
    }
    String::new()
}

fn describe(id: &str, cert: &Certificate) -> DigitalId {
    let subj = &cert.tbs_certificate.subject;
    let iss = &cert.tbs_certificate.issuer;
    let der = cert.to_der().unwrap_or_default();
    let mut org = String::new();
    for rdn in subj.0.iter() {
        for atv in rdn.0.iter() {
            if atv.oid.to_string() == "2.5.4.10" {
                org = String::from_utf8_lossy(atv.value.value()).into_owned();
            }
        }
    }
    DigitalId {
        id: id.to_string(),
        name: cn_of(subj),
        email: email_of(cert),
        organization: org,
        issuer: cn_of(iss),
        subject: subj.to_string(),
        not_before: cert.tbs_certificate.validity.not_before.to_string(),
        not_after: cert.tbs_certificate.validity.not_after.to_string(),
        self_signed: subj == iss,
        fingerprint: hex(&Sha256::digest(&der)),
    }
}

/// Describe a DER certificate from an outside key store.
pub fn describe_der(id: &str, der: &[u8]) -> Result<DigitalId> {
    Ok(describe(id, &Certificate::from_der(der).context("The certificate could not be read")?))
}

fn escape_dn(v: &str) -> String {
    v.replace('\\', "\\\\").replace(',', "\\,").replace('+', "\\+").replace('=', "\\=").replace('"', "\\\"").replace('<', "\\<").replace('>', "\\>").replace(';', "\\;")
}

/// Create a self-signed RSA-2048 Digital ID valid for `years` and store it.
pub fn create_id(data_dir: &Path, name: &str, email: &str, org: &str, country: &str, password: &str, years: u32) -> Result<DigitalId> {
    if name.trim().is_empty() {
        bail!("Name is required");
    }
    if password.len() < 6 {
        bail!("Use a password of at least 6 characters to protect your Digital ID");
    }
    let mut rng = rand::thread_rng();
    let key = RsaPrivateKey::new(&mut rng, 2048)?;
    let pubkey = RsaPublicKey::from(&key);
    let spki = SubjectPublicKeyInfoOwned::from_der(pubkey.to_public_key_der()?.as_bytes())?;
    let mut dn = format!("CN={}", escape_dn(name.trim()));
    if !org.trim().is_empty() {
        dn.push_str(&format!(",O={}", escape_dn(org.trim())));
    }
    if country.trim().len() == 2 {
        dn.push_str(&format!(",C={}", country.trim().to_uppercase()));
    }
    let subject = Name::from_str(&dn)?;
    let mut serial = [0u8; 16];
    rand::RngCore::fill_bytes(&mut rng, &mut serial);
    serial[0] &= 0x7F;
    let validity = Validity::from_now(Duration::from_secs(365 * 24 * 3600 * years.max(1) as u64))?;
    let signer = SigningKey::<Sha256>::new(key.clone());
    let profile = Profile::Leaf { issuer: subject.clone(), enable_key_agreement: false, enable_key_encipherment: false };
    let mut builder = CertificateBuilder::new(profile, SerialNumber::new(&serial)?, validity, subject, spki, &signer)?;
    builder.add_extension(&ExtendedKeyUsage(vec![OID_EMAIL_PROTECTION, OID_ADOBE_AUTHENTIC_DOCS, OID_MS_DOC_SIGNING]))?;
    if !email.trim().is_empty() {
        builder.add_extension(&SubjectAltName(vec![GeneralName::Rfc822Name(der::asn1::Ia5String::new(email.trim())?)]))?;
    }
    let cert = builder.build::<rsa::pkcs1v15::Signature>()?;
    let key_der = key.to_pkcs8_der()?;
    store_id(data_dir, key_der.as_bytes(), vec![cert], password)
}

fn store_id(data_dir: &Path, key_pkcs8: &[u8], chain: Vec<Certificate>, password: &str) -> Result<DigitalId> {
    let leaf = chain.first().ok_or_else(|| anyhow!("No certificate"))?.clone();
    let local_id = Sha256::digest(leaf.to_der()?)[..20].to_vec();
    let certs: Vec<p12_keystore::Certificate> = chain.iter().map(|c| p12_keystore::Certificate::from_der(&c.to_der().unwrap())).collect::<std::result::Result<_, _>>().map_err(|e| anyhow!("{e:?}"))?;
    let mut ks = p12_keystore::KeyStore::new();
    ks.add_entry("signing", p12_keystore::KeyStoreEntry::PrivateKeyChain(p12_keystore::PrivateKeyChain::new(key_pkcs8, &local_id, certs)));
    let p12 = ks
        .writer(password)
        .encryption_algorithm(p12_keystore::EncryptionAlgorithm::PbeWithHmacSha256AndAes256)
        .mac_algorithm(p12_keystore::MacAlgorithm::HmacSha256)
        .encryption_iterations(100_000)
        .write()
        .map_err(|e| anyhow!("Unable to write Digital ID: {e:?}"))?;
    let id = hex(&local_id[..8]).to_lowercase();
    let dir = ids_dir(data_dir);
    std::fs::write(dir.join(format!("{id}.p12")), &p12)?;
    let d = describe(&id, &leaf);
    std::fs::write(dir.join(format!("{id}.json")), serde_json::to_vec_pretty(&d)?)?;
    Ok(d)
}

/// Import a .p12/.pfx Digital ID (e.g. from a CA or from Acrobat).
pub fn import_id(data_dir: &Path, p12: &[u8], password: &str) -> Result<DigitalId> {
    let (key, chain) = open_p12(p12, password)?;
    // re-store under our own (strong) encryption with the same password
    store_id(data_dir, &key, chain, password)
}

fn open_p12(p12: &[u8], password: &str) -> Result<(Vec<u8>, Vec<Certificate>)> {
    let ks = p12_keystore::KeyStore::from_pkcs12(p12, password).map_err(|_| anyhow!("Wrong password or unsupported Digital ID file"))?;
    let (_, chain) = ks.private_key_chain().ok_or_else(|| anyhow!("The file does not contain a private key"))?;
    let certs: Vec<Certificate> = chain.chain().iter().map(|c| Certificate::from_der(c.as_der())).collect::<std::result::Result<_, _>>()?;
    if certs.is_empty() {
        bail!("The Digital ID has no certificate");
    }
    Ok((chain.key().to_vec(), certs))
}

pub fn list_ids(data_dir: &Path) -> Vec<DigitalId> {
    let mut v = Vec::new();
    if let Ok(rd) = std::fs::read_dir(ids_dir(data_dir)) {
        for e in rd.flatten() {
            if e.path().extension().and_then(|s| s.to_str()) == Some("json") {
                if let Ok(s) = std::fs::read(e.path()) {
                    if let Ok(d) = serde_json::from_slice::<DigitalId>(&s) {
                        v.push(d);
                    }
                }
            }
        }
    }
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

pub fn delete_id(data_dir: &Path, id: &str) -> Result<()> {
    let dir = ids_dir(data_dir);
    let safe: String = id.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let _ = std::fs::remove_file(dir.join(format!("{safe}.p12")));
    let _ = std::fs::remove_file(dir.join(format!("{safe}.json")));
    Ok(())
}

/// The encrypted .p12 (for backup or use in Acrobat).
pub fn export_id(data_dir: &Path, id: &str) -> Result<Vec<u8>> {
    let safe: String = id.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    Ok(std::fs::read(ids_dir(data_dir).join(format!("{safe}.p12")))?)
}

/// Public certificate (.cer, DER) to give to people who need to trust your signature.
pub fn export_cert(data_dir: &Path, id: &str, password: &str) -> Result<Vec<u8>> {
    let (_, chain) = open_p12(&export_id(data_dir, id)?, password)?;
    Ok(chain[0].to_der()?)
}

pub fn trust_cert(data_dir: &Path, der_or_pem: &[u8]) -> Result<String> {
    let der = if der_or_pem.starts_with(b"-----") {
        let s = String::from_utf8_lossy(der_or_pem);
        let b64: String = s.lines().filter(|l| !l.starts_with("-----")).collect();
        base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64.trim())?
    } else {
        der_or_pem.to_vec()
    };
    let cert = Certificate::from_der(&der).context("Not a valid certificate")?;
    let fp = hex(&Sha256::digest(&der));
    std::fs::write(trusted_dir(data_dir).join(format!("{}.cer", &fp[..16])), &der)?;
    Ok(cn_of(&cert.tbs_certificate.subject))
}

fn is_trusted(data_dir: &Path, cert_der: &[u8], own_ids: &[DigitalId]) -> bool {
    let fp = hex(&Sha256::digest(cert_der));
    if own_ids.iter().any(|d| d.fingerprint == fp) {
        return true;
    }
    trusted_dir(data_dir).join(format!("{}.cer", &fp[..16])).exists()
}

// ------------------------------------------------------------------ signing

fn decode_image(data: &str) -> Result<Vec<u8>> {
    let b64 = data.split(',').next_back().unwrap_or(data);
    Ok(base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64.trim())?)
}

/// Image XObject (+ soft mask) for lopdf.
fn image_xobject(inc: &mut IncrementalDocument, bytes: &[u8]) -> Result<(ObjectId, u32, u32)> {
    let img = image::load_from_memory(bytes)?.to_rgba8();
    let (w, h) = img.dimensions();
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    let mut alpha = Vec::with_capacity((w * h) as usize);
    for p in img.pixels() {
        rgb.extend_from_slice(&[p[0], p[1], p[2]]);
        alpha.push(p[3]);
    }
    let mut smask = Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64, "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8 },
        alpha,
    );
    smask.compress()?;
    let smask_id = inc.new_document.add_object(smask);
    let mut im = Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64, "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "SMask" => smask_id },
        rgb,
    );
    im.compress()?;
    Ok((inc.new_document.add_object(im), w, h))
}

fn pdf_esc(s: &str) -> String {
    let mut o = String::from("(");
    for c in s.chars() {
        let u = c as u32;
        match c {
            '(' | ')' | '\\' => {
                o.push('\\');
                o.push(c);
            }
            _ if (0x20..0x7F).contains(&u) => o.push(c),
            _ if (0xA0..=0xFF).contains(&u) => o.push_str(&format!("\\{:03o}", u)),
            _ => o.push('?'),
        }
    }
    o.push(')');
    o
}

fn pdf_text(s: &str) -> Object {
    let mut bytes = vec![0xFE, 0xFF];
    for u in s.encode_utf16() {
        bytes.extend_from_slice(&u.to_be_bytes());
    }
    Object::String(bytes, StringFormat::Hexadecimal)
}

/// Sign `bytes` with Digital ID `id`. Returns the signed PDF.
/// Sign with a Digital ID kept by ChillPDF (a password-protected .p12 in the app data folder).
pub fn sign(data_dir: &Path, bytes: &[u8], id: &str, password: &str, opts: &SignOpts, http: Option<&dyn HttpPost>) -> Result<Vec<u8>> {
    let (key_der, chain) = open_p12(&export_id(data_dir, id)?, password)?;
    enum Key {
        Rsa(SigningKey<Sha256>),
        P256(p256::ecdsa::SigningKey),
        P384(p384::ecdsa::SigningKey),
    }
    let key = if let Ok(k) = RsaPrivateKey::from_pkcs8_der(&key_der) {
        Key::Rsa(SigningKey::<Sha256>::new(k))
    } else if let Ok(k) = <p256::ecdsa::SigningKey as p256::pkcs8::DecodePrivateKey>::from_pkcs8_der(&key_der) {
        Key::P256(k)
    } else if let Ok(k) = <p384::ecdsa::SigningKey as p384::pkcs8::DecodePrivateKey>::from_pkcs8_der(&key_der) {
        Key::P384(k)
    } else {
        bail!("This Digital ID uses a key type ChillPDF cannot sign with (supported: RSA, ECDSA P-256 and P-384)");
    };
    let raw = |msg: &[u8]| -> Result<Vec<u8>> {
        use signature::hazmat::PrehashSigner;
        use signature::{SignatureEncoding, Signer};
        let fail = |e: signature::Error| anyhow!("Signing failed: {e}");
        Ok(match &key {
            Key::Rsa(k) => k.try_sign(msg).map_err(fail)?.to_vec(),
            Key::P256(k) => {
                let sig: p256::ecdsa::Signature = k.sign_prehash(&Sha256::digest(msg)).map_err(fail)?;
                sig.to_der().as_bytes().to_vec()
            }
            Key::P384(k) => {
                let sig: p384::ecdsa::Signature = k.sign_prehash(&Sha256::digest(msg)).map_err(fail)?;
                sig.to_der().as_bytes().to_vec()
            }
        })
    };
    sign_with(bytes, &chain, &raw, opts, http)
}

/// Sign with a key held by the operating system (Windows certificate store / smart card).
pub fn sign_external(ext: &dyn ExternalSigner, bytes: &[u8], id: &str, opts: &SignOpts, http: Option<&dyn HttpPost>) -> Result<Vec<u8>> {
    let chain: Vec<Certificate> = ext.chain(id)?.iter().map(|d| Certificate::from_der(d)).collect::<std::result::Result<_, _>>().context("The certificate could not be read")?;
    if chain.is_empty() {
        bail!("Certificate not found");
    }
    let raw = |msg: &[u8]| ext.sign(id, msg);
    sign_with(bytes, &chain, &raw, opts, http)
}

/// The PDF side of signing; `raw` produces the signature over the signed attributes
/// (see [`ExternalSigner::sign`] for the expected form per key type).
pub fn sign_with(bytes: &[u8], chain: &[Certificate], raw: &dyn Fn(&[u8]) -> Result<Vec<u8>>, opts: &SignOpts, http: Option<&dyn HttpPost>) -> Result<Vec<u8>> {
    let tsa = opts.tsa.as_deref().map(str::trim).filter(|u| !u.is_empty());
    if tsa.is_some() && http.is_none() {
        bail!("Timestamping is not available in this build");
    }
    let placeholder = if tsa.is_some() { SIG_PLACEHOLDER_BYTES_TS } else { SIG_PLACEHOLDER_BYTES };
    let leaf = chain[0].clone();
    // Long-term validation: get the revocation information first, so that a problem shows
    // up before the key (and a smart-card PIN) is used. Self-signed IDs have none to get.
    let mut validation = crate::ltv::ValidationData::default();
    let want_ltv = opts.ltv && !crate::ltv::self_issued(&leaf);
    if want_ltv {
        let http = http.ok_or_else(|| anyhow!("Long-term validation needs an internet connection, which is not available in this build"))?;
        crate::ltv::collect(chain, http, &mut validation)?;
        if let Some(url) = tsa {
            // the timestamp authority's certificates need revocation information as well
            let probe = request_timestamp(http, url, &Sha256::digest(b"ChillPDF long-term validation probe"))?;
            crate::ltv::collect(&token_certs(&probe), http, &mut validation).map_err(|e| anyhow!("Timestamp server: {e}"))?;
        }
    }
    let signer_name = cn_of(&leaf.tbs_certificate.subject);

    let mut inc: IncrementalDocument = bytes.try_into().map_err(|e| anyhow!("Unable to parse PDF for signing: {e}"))?;
    if inc.get_prev_documents().is_encrypted() {
        bail!("Remove the password before signing (sign first, then protect is not supported for signed files)");
    }
    let prev = inc.get_prev_documents().clone();
    let pages = prev.get_pages();
    let page_no = opts.page.unwrap_or(0).max(0);
    let page_id = *pages.get(&((page_no + 1) as u32)).ok_or_else(|| anyhow!("Page out of range"))?;
    let now = chrono::Local::now();
    let mdate = format!("D:{}{}'{}'", now.format("%Y%m%d%H%M%S"), &now.format("%z").to_string()[..3], &now.format("%z").to_string()[3..]);

    // Count existing signature fields for a unique name
    let existing_sigs = regex::bytes::Regex::new(r"/FT\s*/Sig\b").map(|r| r.find_iter(bytes).count()).unwrap_or(0);
    let field_name = format!("Signature{}", existing_sigs + 1);

    // --- signature dictionary with fixed-size placeholders
    let mut sig = dictionary! {
        "Type" => "Sig",
        "Filter" => "Adobe.PPKLite",
        "SubFilter" => "adbe.pkcs7.detached",
        "ByteRange" => Object::Array(vec![Object::Integer(0), Object::Integer(9_999_999_999), Object::Integer(9_999_999_999), Object::Integer(9_999_999_999)]),
        "Contents" => Object::String(vec![0u8; placeholder], StringFormat::Hexadecimal),
        "M" => Object::string_literal(mdate.clone()),
        "Name" => pdf_text(&signer_name),
        "Prop_Build" => dictionary! { "App" => dictionary! { "Name" => "ChillPDF" } },
    };
    if let Some(r) = opts.reason.as_ref().filter(|s| !s.is_empty()) {
        sig.set("Reason", pdf_text(r));
    }
    if let Some(l) = opts.location.as_ref().filter(|s| !s.is_empty()) {
        sig.set("Location", pdf_text(l));
    }
    if let Some(c) = opts.contact.as_ref().filter(|s| !s.is_empty()) {
        sig.set("ContactInfo", pdf_text(c));
    }
    let catalog_id = prev.trailer.get(b"Root")?.as_reference()?;
    if let Some(p) = opts.certify {
        sig.set(
            "Reference",
            Object::Array(vec![Object::Dictionary(dictionary! {
                "Type" => "SigRef",
                "TransformMethod" => "DocMDP",
                "TransformParams" => dictionary! { "Type" => "TransformParams", "P" => p.clamp(1, 3) as i64, "V" => "1.2" },
            })]),
        );
    }
    let sig_id = inc.new_document.add_object(sig);

    // --- widget + appearance
    let mut rect_user = [0.0f64; 4];
    let mut ap_id: Option<ObjectId> = None;
    if let (Some(r), Some(m)) = (opts.rect, opts.matrix) {
        let inv = m.invert();
        rect_user = inv.map_rect(r.bounds());
        let (w, h) = (r.w, r.h);
        let mut content = String::new();
        let mut res = lopdf::Dictionary::new();
        // local upright box -> form space (BBox is the user-space rect)
        let lm = crate::ffi::Mat { a: 1.0, b: 0.0, c: 0.0, d: -1.0, e: r.x, f: r.y + r.h }.then(&inv);
        content.push_str(&format!("q {:.4} {:.4} {:.4} {:.4} {:.4} {:.4} cm\n", lm.a, lm.b, lm.c, lm.d, lm.e - rect_user[0], lm.f - rect_user[1]));
        let has_text = opts.show_name || opts.show_date || opts.show_reason;
        let img_w = if has_text && opts.image.is_some() { w * 0.5 } else { w };
        if let Some(img) = &opts.image {
            let (im_id, iw, ih) = image_xobject(&mut inc, &decode_image(img)?)?;
            let s = (img_w / iw as f64).min(h / ih as f64);
            let (dw, dh) = (iw as f64 * s, ih as f64 * s);
            content.push_str(&format!("q {:.3} 0 0 {:.3} {:.3} {:.3} cm /Im1 Do Q\n", dw, dh, (img_w - dw) / 2.0, (h - dh) / 2.0));
            res.set("XObject", dictionary! { "Im1" => im_id });
        }
        if has_text {
            let probe = dictionary! { "Subtype" => "TrueType", "Encoding" => "WinAnsiEncoding" };
            let embedded = opts.font.as_deref().and_then(|data| crate::pdfa_fonts::build_simple(&inc.new_document, &probe, data, false).ok());
            let font = match embedded {
                Some(e) => {
                    let mut file = Stream::new(dictionary! { "Length1" => e.program.len() as i64 }, e.program.clone());
                    file.compress()?;
                    let file_id = inc.new_document.add_object(file);
                    let ps = format!("CPDFSG+{}", e.ps_name).into_bytes();
                    let fd = inc.new_document.add_object(dictionary! {
                        "Type" => "FontDescriptor",
                        "FontName" => Object::Name(ps.clone()),
                        "Flags" => e.flags,
                        "FontBBox" => Object::Array(e.bbox.iter().map(|v| Object::Integer(*v)).collect()),
                        "ItalicAngle" => Object::Real(e.italic_angle),
                        "Ascent" => e.ascent,
                        "Descent" => e.descent,
                        "CapHeight" => e.cap_height,
                        "StemV" => 80i64,
                        "FontFile2" => file_id,
                    });
                    inc.new_document.add_object(dictionary! {
                        "Type" => "Font",
                        "Subtype" => "TrueType",
                        "BaseFont" => Object::Name(ps),
                        "FirstChar" => e.first as i64,
                        "LastChar" => e.first as i64 + e.widths.len() as i64 - 1,
                        "Widths" => Object::Array(e.widths.iter().map(|w| Object::Integer(*w)).collect()),
                        "FontDescriptor" => fd,
                        "Encoding" => e.encoding.clone(),
                    })
                }
                None => inc.new_document.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" }),
            };
            res.set("Font", dictionary! { "F1" => font });
            let tx = if opts.image.is_some() { img_w + 4.0 } else { 4.0 };
            let mut lines: Vec<String> = Vec::new();
            if opts.show_name {
                lines.push(format!("Digitally signed by {signer_name}"));
            }
            if opts.show_date {
                lines.push(format!("Date: {}", now.format("%Y.%m.%d %H:%M:%S %z")));
            }
            if opts.show_reason {
                if let Some(rs) = opts.reason.as_ref().filter(|s| !s.is_empty()) {
                    lines.push(format!("Reason: {rs}"));
                }
            }
            let avail = w - tx - 2.0;
            let longest = lines.iter().map(|l| l.len()).max().unwrap_or(1) as f64;
            let size = (h / (lines.len() as f64 * 1.25 + 0.5)).min(avail / (longest * 0.5)).clamp(4.0, 14.0);
            content.push_str(&format!("BT /F1 {:.2} Tf 0 0 0 rg\n", size));
            let mut y = h - size * 1.1;
            for l in lines {
                content.push_str(&format!("1 0 0 1 {:.2} {:.2} Tm {} Tj\n", tx, y, pdf_esc(&l)));
                y -= size * 1.25;
            }
            content.push_str("ET\n");
        }
        content.push_str("Q\n");
        let mut st = Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form",
                "BBox" => Object::Array(vec![0.into(), 0.into(), Object::Real((rect_user[2]-rect_user[0]) as f32), Object::Real((rect_user[3]-rect_user[1]) as f32)]),
                "Resources" => res,
            },
            content.into_bytes(),
        );
        st.compress()?;
        ap_id = Some(inc.new_document.add_object(st));
    }
    let mut widget = dictionary! {
        "Type" => "Annot",
        "Subtype" => "Widget",
        "FT" => "Sig",
        "T" => Object::string_literal(field_name.clone()),
        "V" => sig_id,
        "F" => 132i64,
        "P" => page_id,
        "Rect" => Object::Array(rect_user.iter().map(|v| Object::Real(*v as f32)).collect()),
    };
    match ap_id {
        Some(a) => widget.set("AP", dictionary! { "N" => a }),
        None => {
            let empty = inc.new_document.add_object(Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => Object::Array(vec![0.into(),0.into(),0.into(),0.into()]), "Resources" => lopdf::Dictionary::new() }, Vec::new()));
            widget.set("AP", dictionary! { "N" => empty });
        }
    }
    let widget_id = inc.new_document.add_object(widget);

    // page /Annots
    inc.opt_clone_object_to_new_document(page_id)?;
    let existing: Vec<Object> = match prev.get_dictionary(page_id)?.get(b"Annots") {
        Ok(Object::Array(a)) => a.clone(),
        Ok(Object::Reference(r)) => prev.get_object(*r).ok().and_then(|o| o.as_array().ok().cloned()).unwrap_or_default(),
        _ => Vec::new(),
    };
    let mut annots = existing;
    annots.push(Object::Reference(widget_id));
    inc.new_document.get_dictionary_mut(page_id)?.set("Annots", Object::Array(annots));

    // AcroForm (inline dict or reference) -> new AcroForm object in the update
    inc.opt_clone_object_to_new_document(catalog_id)?;
    let mut acro = match prev.get_dictionary(catalog_id)?.get(b"AcroForm") {
        Ok(Object::Dictionary(d)) => d.clone(),
        Ok(Object::Reference(r)) => prev.get_dictionary(*r).cloned().unwrap_or_default(),
        _ => lopdf::Dictionary::new(),
    };
    let mut fields: Vec<Object> = match acro.get(b"Fields") {
        Ok(Object::Array(a)) => a.clone(),
        Ok(Object::Reference(r)) => prev.get_object(*r).ok().and_then(|o| o.as_array().ok().cloned()).unwrap_or_default(),
        _ => Vec::new(),
    };
    fields.push(Object::Reference(widget_id));
    acro.set("Fields", Object::Array(fields));
    acro.set("SigFlags", 3i64);
    let acro_id = inc.new_document.add_object(acro);
    {
        let cat = inc.new_document.get_dictionary_mut(catalog_id)?;
        cat.set("AcroForm", acro_id);
        if opts.certify.is_some() {
            cat.set("Perms", dictionary! { "DocMDP" => sig_id });
        }
    }

    let mut out = Vec::with_capacity(bytes.len() + placeholder * 2 + 8192);
    inc.save_to(&mut out)?;

    // --- locate placeholders (in the appended section)
    let tail_start = bytes.len().saturating_sub(16);
    let br_pat = b"/ByteRange [0 9999999999 9999999999 9999999999]";
    let br_pos = find_from(&out, br_pat, tail_start).or_else(|| find_from(&out, b"/ByteRange[0 9999999999 9999999999 9999999999]", tail_start)).ok_or_else(|| anyhow!("Signature placeholder not found"))?;
    let br_len = if out[br_pos..].starts_with(br_pat) { br_pat.len() } else { br_pat.len() - 1 };
    let zeros = vec![b'0'; placeholder * 2];
    let mut needle = vec![b'<'];
    needle.extend_from_slice(&zeros[..64]);
    let c_start = find_from(&out, &needle, tail_start).ok_or_else(|| anyhow!("Signature contents placeholder not found"))?;
    let c_end = c_start + 1 + placeholder * 2 + 1; // after '>'
    if out.get(c_end - 1) != Some(&b'>') {
        bail!("Unexpected signature placeholder layout");
    }
    let range = [0usize, c_start, c_end, out.len() - c_end];
    let br_text = format!("/ByteRange [{} {} {} {}]", range[0], range[1], range[2], range[3]);
    if br_text.len() > br_len {
        bail!("ByteRange too large");
    }
    let padded = format!("{:<width$}", br_text, width = br_len);
    out[br_pos..br_pos + br_len].copy_from_slice(padded.as_bytes());

    // --- digest & CMS
    let mut h = Sha256::new();
    h.update(&out[..c_start]);
    h.update(&out[c_end..]);
    let digest = h.finalize().to_vec();
    let mut cms_der = build_cms(raw, chain, &digest)?;
    if let (Some(url), Some(http)) = (tsa, http) {
        cms_der = add_timestamp(&cms_der, http, url)?;
    }
    if cms_der.len() > placeholder {
        bail!("The signature (with its certificates{}) is larger than the space reserved for it", if tsa.is_some() { " and timestamp" } else { "" });
    }
    let hexsig: String = cms_der.iter().map(|b| format!("{:02x}", b)).collect();
    out[c_start + 1..c_start + 1 + hexsig.len()].copy_from_slice(hexsig.as_bytes());
    if want_ltv {
        if let Some(http) = http {
            // certificates of the actual timestamp (normally the same as the probe's)
            if let Some(token) = timestamp_token_of(&cms_der) {
                let fresh: Vec<Certificate> = token_certs(&token).into_iter().filter(|c| c.to_der().map(|d| !validation.certs.contains(&d)).unwrap_or(false)).collect();
                if !fresh.is_empty() {
                    crate::ltv::collect(&fresh, http, &mut validation).map_err(|e| anyhow!("Timestamp server: {e}"))?;
                }
            }
        }
        let mut contents = cms_der.clone();
        contents.resize(placeholder, 0);
        out = crate::ltv::append_dss(&out, &validation, &contents)?;
    }
    Ok(out)
}

/// Certificates carried inside a timestamp token.
fn token_certs(token: &[u8]) -> Vec<Certificate> {
    let Ok(sd) = ContentInfo::from_der(token).and_then(|ci| ci.content.decode_as::<SignedData>()) else { return Vec::new() };
    sd.certificates.as_ref().map(|c| c.0.iter().filter_map(|cc| if let CertificateChoices::Certificate(c) = cc { Some(c.clone()) } else { None }).collect()).unwrap_or_default()
}

/// The timestamp token attached to a CMS signature, if any.
fn timestamp_token_of(cms_der: &[u8]) -> Option<Vec<u8>> {
    let sd: SignedData = ContentInfo::from_der(cms_der).ok()?.content.decode_as().ok()?;
    let si = sd.signer_infos.0.iter().next()?;
    si.unsigned_attrs.as_ref()?.iter().find(|a| a.oid == OID_TIMESTAMP_TOKEN)?.values.iter().next()?.to_der().ok()
}

fn find_from(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from >= hay.len() {
        return None;
    }
    hay[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

/// Signature bytes as the key holder returned them (already in their CMS form).
struct RawSig(Vec<u8>);

impl spki::SignatureBitStringEncoding for RawSig {
    fn to_bitstring(&self) -> der::Result<der::asn1::BitString> {
        der::asn1::BitString::from_bytes(&self.0)
    }
}

/// Adapter that lets the CMS builder sign through any key holder (file, Windows, smart card).
struct CmsSigner<'a> {
    alg: AlgorithmIdentifierOwned,
    raw: &'a dyn Fn(&[u8]) -> Result<Vec<u8>>,
    failure: std::cell::RefCell<Option<anyhow::Error>>,
}

impl signature::Keypair for CmsSigner<'_> {
    type VerifyingKey = ();
    fn verifying_key(&self) -> Self::VerifyingKey {}
}

impl spki::DynSignatureAlgorithmIdentifier for CmsSigner<'_> {
    fn signature_algorithm_identifier(&self) -> spki::Result<AlgorithmIdentifierOwned> {
        Ok(self.alg.clone())
    }
}

impl signature::Signer<RawSig> for CmsSigner<'_> {
    fn try_sign(&self, msg: &[u8]) -> std::result::Result<RawSig, signature::Error> {
        (self.raw)(msg).map(RawSig).map_err(|e| {
            *self.failure.borrow_mut() = Some(e);
            signature::Error::new()
        })
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum KeyKind {
    Rsa,
    P256,
    P384,
}

/// Key type of a certificate's public key.
fn key_kind(spki: &SubjectPublicKeyInfoOwned) -> Option<KeyKind> {
    match spki.algorithm.oid.to_string().as_str() {
        OID_RSA_KEY => Some(KeyKind::Rsa),
        OID_EC_KEY => {
            let curve = spki.algorithm.parameters.as_ref().and_then(|p| p.decode_as::<der::oid::ObjectIdentifier>().ok())?.to_string();
            match curve.as_str() {
                OID_CURVE_P256 => Some(KeyKind::P256),
                OID_CURVE_P384 => Some(KeyKind::P384),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Convert an ECDSA signature in the fixed-size r‖s form (as CNG and smart cards return it)
/// to the DER form used in CMS.
pub fn ecdsa_raw_to_der(rs: &[u8]) -> Result<Vec<u8>> {
    if rs.is_empty() || rs.len() % 2 != 0 {
        bail!("Unexpected ECDSA signature size");
    }
    let int = |v: &[u8]| {
        let mut v: Vec<u8> = v.iter().copied().skip_while(|b| *b == 0).collect();
        if v.first().map(|b| b & 0x80 != 0).unwrap_or(true) {
            v.insert(0, 0);
        }
        der_tlv(0x02, &v)
    };
    let (r, s) = rs.split_at(rs.len() / 2);
    Ok(der_seq(&[int(r), int(s)].concat()))
}

/// Check `sig` over `msg` with the public key in `spki_der`. `alg` is the signature
/// algorithm OID; `digest_oid` is used when the algorithm does not name its hash.
/// Ok(None) means: a type ChillPDF cannot check.
pub(crate) fn verify_signature(spki_der: &[u8], alg: &str, digest_oid: &str, msg: &[u8], sig: &[u8]) -> Result<Option<bool>> {
    const SHA1: &str = "1.3.14.3.2.26";
    const SHA256: &str = "2.16.840.1.101.3.4.2.1";
    const SHA384: &str = "2.16.840.1.101.3.4.2.2";
    const SHA512: &str = "2.16.840.1.101.3.4.2.3";
    let (family, hash) = match alg {
        "1.2.840.113549.1.1.1" => ("rsa", digest_oid),
        "1.2.840.113549.1.1.11" => ("rsa", SHA256),
        "1.2.840.113549.1.1.12" => ("rsa", SHA384),
        "1.2.840.113549.1.1.13" => ("rsa", SHA512),
        "1.2.840.10045.2.1" => ("ec", digest_oid),
        "1.2.840.10045.4.3.2" => ("ec", SHA256),
        "1.2.840.10045.4.3.3" => ("ec", SHA384),
        "1.2.840.10045.4.3.4" => ("ec", SHA512),
        _ => return Ok(None),
    };
    if hash == SHA1 || !matches!(hash, SHA256 | SHA384 | SHA512) {
        return Ok(None);
    }
    let spki = SubjectPublicKeyInfoOwned::from_der(spki_der)?;
    let kind = key_kind(&spki);
    if family == "rsa" {
        if kind != Some(KeyKind::Rsa) {
            return Ok(Some(false));
        }
        let pk = <RsaPublicKey as rsa::pkcs8::DecodePublicKey>::from_public_key_der(spki_der)?;
        let Ok(sigv) = rsa::pkcs1v15::Signature::try_from(sig) else { return Ok(Some(false)) };
        return Ok(Some(match hash {
            SHA512 => VerifyingKey::<sha2::Sha512>::new(pk).verify(msg, &sigv).is_ok(),
            SHA384 => VerifyingKey::<sha2::Sha384>::new(pk).verify(msg, &sigv).is_ok(),
            _ => VerifyingKey::<Sha256>::new(pk).verify(msg, &sigv).is_ok(),
        }));
    }
    use signature::hazmat::PrehashVerifier;
    let prehash = hash_by_oid(hash, msg).ok_or_else(|| anyhow!("Unsupported digest"))?;
    Ok(match kind {
        Some(KeyKind::P256) => {
            let vk = <p256::ecdsa::VerifyingKey as p256::pkcs8::DecodePublicKey>::from_public_key_der(spki_der)?;
            let Ok(s) = p256::ecdsa::Signature::from_der(sig) else { return Ok(Some(false)) };
            Some(vk.verify_prehash(&prehash, &s).is_ok())
        }
        Some(KeyKind::P384) => {
            let vk = <p384::ecdsa::VerifyingKey as p384::pkcs8::DecodePublicKey>::from_public_key_der(spki_der)?;
            let Ok(s) = p384::ecdsa::Signature::from_der(sig) else { return Ok(Some(false)) };
            Some(vk.verify_prehash(&prehash, &s).is_ok())
        }
        Some(KeyKind::Rsa) => Some(false),
        None => None,
    })
}

fn build_cms(raw: &dyn Fn(&[u8]) -> Result<Vec<u8>>, chain: &[Certificate], digest: &[u8]) -> Result<Vec<u8>> {
    let leaf = &chain[0];
    let spki_der = leaf.tbs_certificate.subject_public_key_info.to_der()?;
    let alg = match key_kind(&leaf.tbs_certificate.subject_public_key_info) {
        Some(KeyKind::Rsa) => AlgorithmIdentifierOwned { oid: OID_SHA256_RSA, parameters: Some(der::Any::from(der::asn1::AnyRef::NULL)) },
        Some(KeyKind::P256) | Some(KeyKind::P384) => AlgorithmIdentifierOwned { oid: OID_ECDSA_SHA256, parameters: None },
        None => bail!("This certificate uses a key type ChillPDF cannot sign with (supported: RSA, ECDSA P-256 and P-384)"),
    };
    let signer = CmsSigner { alg, raw, failure: Default::default() };
    let eci = EncapsulatedContentInfo { econtent_type: OID_DATA, econtent: None };
    let sid = SignerIdentifier::IssuerAndSerialNumber(IssuerAndSerialNumber {
        issuer: leaf.tbs_certificate.issuer.clone(),
        serial_number: leaf.tbs_certificate.serial_number.clone(),
    });
    let digest_alg = AlgorithmIdentifierOwned { oid: OID_SHA256, parameters: None };
    let mut sib = SignerInfoBuilder::new(&signer, sid, digest_alg.clone(), &eci, Some(digest)).map_err(cmse)?;
    // signingTime
    sib.add_signed_attribute(cms::builder::create_signing_time_attribute().map_err(cmse)?).map_err(cmse)?;
    // ESS signing-certificate-v2 (binds the certificate to the signature; PAdES baseline)
    let cert_hash = Sha256::digest(leaf.to_der()?);
    let ess = signing_cert_v2(&cert_hash)?;
    sib.add_signed_attribute(x509_cert::attr::Attribute { oid: OID_SIGNING_CERT_V2, values: SetOfVec::try_from(vec![der::Any::from_der(&ess)?])? }).map_err(cmse)?;
    let mut sdb = SignedDataBuilder::new(&eci);
    sdb.add_digest_algorithm(digest_alg).map_err(cmse)?;
    for c in chain {
        sdb.add_certificate(CertificateChoices::Certificate(c.clone())).map_err(cmse)?;
    }
    if let Err(e) = sdb.add_signer_info::<_, RawSig>(sib) {
        // the key holder's own message (wrong PIN, card removed, cancelled) beats "CMS error"
        return Err(signer.failure.borrow_mut().take().unwrap_or_else(|| cmse(e)));
    }
    let ci = sdb.build().map_err(cmse)?;
    let der = ci.to_der()?;
    // A key store can return a signature made with a different key than the certificate
    // shown (stale mapping, wrong card): never write a signature that does not verify.
    let sd: SignedData = ci.content.decode_as()?;
    let si = sd.signer_infos.0.iter().next().ok_or_else(|| anyhow!("No signer"))?;
    let attrs = si.signed_attrs.as_ref().ok_or_else(|| anyhow!("No signed attributes"))?.to_der()?;
    if verify_signature(&spki_der, &si.signature_algorithm.oid.to_string(), &OID_SHA256.to_string(), &attrs, si.signature.as_bytes())? != Some(true) {
        bail!("The key did not produce a valid signature for this certificate — nothing was signed");
    }
    Ok(der)
}

// ------------------------------------------------------------------ RFC 3161 timestamps

/// One DER element: (tag, contents, bytes after it).
fn tlv(b: &[u8]) -> Result<(u8, &[u8], &[u8])> {
    if b.len() < 2 {
        bail!("Truncated DER");
    }
    let (len, hdr) = match b[1] {
        n if n < 0x80 => (n as usize, 2),
        n => {
            let k = (n & 0x7f) as usize;
            if k == 0 || k > 4 || b.len() < 2 + k {
                bail!("Unsupported DER length");
            }
            (b[2..2 + k].iter().fold(0usize, |a, x| (a << 8) | *x as usize), 2 + k)
        }
    };
    if b.len() < hdr + len {
        bail!("Truncated DER");
    }
    Ok((b[0], &b[hdr..hdr + len], &b[hdr + len..]))
}

fn der_tlv(tag: u8, inner: &[u8]) -> Vec<u8> {
    let mut v = der_seq(inner);
    v[0] = tag;
    v
}

struct TstInfo {
    hash_oid: String,
    imprint: Vec<u8>,
    gen_time: String,
    nonce: Option<Vec<u8>>,
}

/// Fields of a TSTInfo (RFC 3161 §2.4.2) needed to check and show a timestamp.
fn parse_tst_info(b: &[u8]) -> Result<TstInfo> {
    let (t, body, _) = tlv(b)?;
    if t != 0x30 {
        bail!("Malformed timestamp");
    }
    let (_, _, rest) = tlv(body)?; // version
    let (_, _, rest) = tlv(rest)?; // policy
    let (_, mi, rest) = tlv(rest)?; // messageImprint
    let (_, alg, hashed) = tlv(mi)?;
    let (_, oid, _) = tlv(alg)?;
    let hash_oid = der::oid::ObjectIdentifier::from_bytes(oid).map(|o| o.to_string()).unwrap_or_default();
    let (_, imprint, _) = tlv(hashed)?;
    let (_, _, rest) = tlv(rest)?; // serialNumber
    let (gt_tag, gt, mut rest) = tlv(rest)?; // genTime
    if gt_tag != 0x18 {
        bail!("Malformed timestamp time");
    }
    let g = String::from_utf8_lossy(gt).into_owned();
    let gen_time = if g.len() >= 14 { format!("{}-{}-{}T{}:{}:{}Z", &g[0..4], &g[4..6], &g[6..8], &g[8..10], &g[10..12], &g[12..14]) } else { g };
    let mut nonce = None;
    while !rest.is_empty() {
        let (tag, val, r) = tlv(rest)?;
        if tag == 0x02 {
            nonce = Some(val.to_vec());
        }
        rest = r;
    }
    Ok(TstInfo { hash_oid, imprint: imprint.to_vec(), gen_time, nonce })
}

fn hash_by_oid(oid: &str, data: &[u8]) -> Option<Vec<u8>> {
    match oid {
        "2.16.840.1.101.3.4.2.1" => Some(Sha256::digest(data).to_vec()),
        "2.16.840.1.101.3.4.2.2" => Some(sha2::Sha384::digest(data).to_vec()),
        "2.16.840.1.101.3.4.2.3" => Some(sha2::Sha512::digest(data).to_vec()),
        _ => None,
    }
}

/// Ask a timestamp authority (RFC 3161) for a token over `imprint` (a SHA-256 hash) and
/// check that the answer is about exactly that hash and this request.
fn request_timestamp(http: &dyn HttpPost, url: &str, imprint: &[u8]) -> Result<Vec<u8>> {
    let mut nonce = [0u8; 8];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut nonce);
    nonce[0] = (nonce[0] & 0x7f) | 0x40; // positive, full length

    // TimeStampReq { version 1, messageImprint { sha256, hash }, nonce, certReq TRUE }
    let alg = der_seq(&[&der_tlv(0x06, OID_SHA256.as_bytes())[..], &[0x05, 0x00]].concat());
    let mi = der_seq(&[alg, der_tlv(0x04, imprint)].concat());
    let req = der_seq(&[vec![0x02, 0x01, 0x01], mi, der_tlv(0x02, &nonce), vec![0x01, 0x01, 0xff]].concat());

    let host = url.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or(url).to_string();
    let resp = http.post(url, "application/timestamp-query", &req).map_err(|e| anyhow!("No timestamp from {host}: {e}. Check the connection and the server address, or sign without a timestamp."))?;

    // TimeStampResp { status PKIStatusInfo, timeStampToken ContentInfo OPTIONAL }
    let bad = || anyhow!("{host} did not answer with a timestamp (is the address an RFC 3161 timestamp server?)");
    let (t, body, _) = tlv(&resp).map_err(|_| bad())?;
    if t != 0x30 {
        return Err(bad());
    }
    let (_, status, token) = tlv(body).map_err(|_| bad())?;
    let (st_tag, st, _) = tlv(status).map_err(|_| bad())?;
    if st_tag != 0x02 || st.len() != 1 || st[0] > 1 {
        bail!("{host} refused the timestamp request (status {})", st.first().copied().unwrap_or(255));
    }
    let (_, _, after) = tlv(token).map_err(|_| bad())?;
    let token = &token[..token.len() - after.len()];

    // The token must be about *this* signature and answer *this* request.
    let tci = ContentInfo::from_der(token).map_err(|_| bad())?;
    if tci.content_type != OID_SIGNED_DATA {
        return Err(bad());
    }
    let tsd: SignedData = tci.content.decode_as().map_err(|_| bad())?;
    let econtent = tsd.encap_content_info.econtent.as_ref().ok_or_else(bad)?;
    let tst = parse_tst_info(econtent.value()).map_err(|_| bad())?;
    if tst.hash_oid != OID_SHA256.to_string() || tst.imprint != imprint {
        bail!("{host} returned a timestamp for different data — not used");
    }
    if tst.nonce.as_deref().map(|n| n.iter().skip_while(|b| **b == 0).copied().collect::<Vec<u8>>()) != Some(nonce.to_vec()) {
        bail!("{host} returned a timestamp that does not match this request — not used");
    }

    Ok(token.to_vec())
}

/// Ask a timestamp authority to countersign the signature value and store its token as
/// the signature-time-stamp unsigned attribute. Only a hash of the signature is sent.
fn add_timestamp(cms_der: &[u8], http: &dyn HttpPost, url: &str) -> Result<Vec<u8>> {
    let ci = ContentInfo::from_der(cms_der)?;
    let sd: SignedData = ci.content.decode_as()?;
    let mut infos: Vec<cms::signed_data::SignerInfo> = sd.signer_infos.0.iter().cloned().collect();
    let si = infos.first_mut().ok_or_else(|| anyhow!("No signer"))?;
    let imprint = Sha256::digest(si.signature.as_bytes());
    let token = request_timestamp(http, url, &imprint)?;
    let token = &token[..];
    let attr = x509_cert::attr::Attribute { oid: OID_TIMESTAMP_TOKEN, values: SetOfVec::try_from(vec![der::Any::from_der(token)?])? };
    let mut unsigned: Vec<x509_cert::attr::Attribute> = si.unsigned_attrs.as_ref().map(|u| u.iter().cloned().collect()).unwrap_or_default();
    unsigned.push(attr);
    si.unsigned_attrs = Some(SetOfVec::try_from(unsigned)?);
    let sd2 = SignedData { signer_infos: cms::signed_data::SignerInfos(SetOfVec::try_from(infos)?), ..sd };
    let out = ContentInfo { content_type: ci.content_type, content: der::Any::encode_from(&sd2)? };
    Ok(out.to_der()?)
}

/// Check the timestamp token attached to a signature: (time, authority, verified, note).
fn check_timestamp(si: &cms::signed_data::SignerInfo) -> Option<(String, String, bool, Option<String>)> {
    let attr = si.unsigned_attrs.as_ref()?.iter().find(|a| a.oid == OID_TIMESTAMP_TOKEN)?;
    let token = attr.values.iter().next()?.to_der().ok()?;
    let res = (|| -> Result<(String, String, bool, Option<String>)> {
        let tci = ContentInfo::from_der(&token)?;
        let tsd: SignedData = tci.content.decode_as()?;
        if tsd.encap_content_info.econtent_type != OID_TST_INFO {
            bail!("Not a timestamp token");
        }
        let econtent = tsd.encap_content_info.econtent.as_ref().ok_or_else(|| anyhow!("Empty timestamp token"))?;
        let tst_bytes = econtent.value();
        let tst = parse_tst_info(tst_bytes)?;
        let tsi = tsd.signer_infos.0.iter().next().ok_or_else(|| anyhow!("Timestamp has no signer"))?;
        let certs: Vec<Certificate> = tsd.certificates.as_ref().map(|c| c.0.iter().filter_map(|cc| if let CertificateChoices::Certificate(c) = cc { Some(c.clone()) } else { None }).collect()).unwrap_or_default();
        let cert = match &tsi.sid {
            SignerIdentifier::IssuerAndSerialNumber(ias) => certs.iter().find(|c| c.tbs_certificate.serial_number == ias.serial_number && c.tbs_certificate.issuer == ias.issuer),
            SignerIdentifier::SubjectKeyIdentifier(_) => certs.first(),
        };
        let by = cert.map(|c| cn_of(&c.tbs_certificate.subject)).unwrap_or_default();
        // 1) the token is about this signature value
        let about_this = hash_by_oid(&tst.hash_oid, si.signature.as_bytes()).is_some_and(|h| h == tst.imprint);
        if !about_this {
            return Ok((tst.gen_time, by, false, Some("The timestamp does not belong to this signature".into())));
        }
        // 2) the authority's signature over the token verifies
        let Some(cert) = cert else { return Ok((tst.gen_time, by, false, Some("The timestamp authority's certificate is not embedded".into()))) };
        let attrs = tsi.signed_attrs.as_ref().ok_or_else(|| anyhow!("Timestamp without signed attributes"))?;
        let digest_oid = tsi.digest_alg.oid.to_string();
        let md = attrs.iter().find(|a| a.oid == OID_MESSAGE_DIGEST).and_then(|a| a.values.iter().next()).and_then(|v| OctetString::from_der(&v.to_der().ok()?).ok());
        let content_ok = match (hash_by_oid(&digest_oid, tst_bytes), md) {
            (Some(h), Some(md)) => md.as_bytes() == h.as_slice(),
            _ => false,
        };
        if !content_ok {
            return Ok((tst.gen_time, by, false, Some("The timestamp token was altered".into())));
        }
        let alg = tsi.signature_algorithm.oid.to_string();
        let signed_der = attrs.to_der()?;
        let Some(ok) = verify_signature(&cert.tbs_certificate.subject_public_key_info.to_der()?, &alg, &digest_oid, &signed_der, tsi.signature.as_bytes())? else {
            return Ok((tst.gen_time, by, false, Some("The timestamp uses a signature type ChillPDF cannot check yet (the time shown is as stated by the authority)".into())));
        };
        Ok((tst.gen_time, by, ok, (!ok).then(|| "The timestamp authority's signature does not verify".to_string())))
    })();
    Some(res.unwrap_or_else(|e| (String::new(), String::new(), false, Some(format!("Unreadable timestamp: {e}")))))
}

fn cmse(e: cms::builder::Error) -> anyhow::Error {
    anyhow!("CMS error: {e:?}")
}

/// DER of SigningCertificateV2 ::= SEQUENCE { certs SEQUENCE OF ESSCertIDv2 }
/// with ESSCertIDv2 ::= SEQUENCE { certHash OCTET STRING } (hashAlgorithm defaults to SHA-256)
fn signing_cert_v2(hash: &[u8]) -> Result<Vec<u8>> {
    let oct = OctetString::new(hash)?.to_der()?;
    let ess_cert_id = der_seq(&oct);
    let certs = der_seq(&ess_cert_id);
    Ok(der_seq(&certs))
}

fn der_seq(inner: &[u8]) -> Vec<u8> {
    let mut v = vec![0x30];
    let n = inner.len();
    if n < 128 {
        v.push(n as u8);
    } else if n < 256 {
        v.extend_from_slice(&[0x81, n as u8]);
    } else {
        v.extend_from_slice(&[0x82, (n >> 8) as u8, n as u8]);
    }
    v.extend_from_slice(inner);
    v
}

// ------------------------------------------------------------------ verification

pub fn verify(data_dir: &Path, bytes: &[u8]) -> Result<Vec<SigReport>> {
    let doc = lopdf::Document::load_mem(bytes).map_err(|e| anyhow!("Unable to parse PDF: {e}"))?;
    let own = list_ids(data_dir);
    let dss = crate::ltv::read_dss(&doc);
    let mut out = Vec::new();
    for (_, obj) in doc.objects.iter() {
        let Ok(widget) = obj.as_dict() else { continue };
        if widget.get(b"FT").ok().and_then(|o| o.as_name().ok()) != Some(b"Sig".as_slice()) {
            continue;
        }
        let Some(v) = widget.get(b"V").ok().and_then(|o| o.as_reference().ok()).and_then(|r| doc.get_dictionary(r).ok()) else { continue };
        let mut rep = SigReport::default();
        rep.field = widget.get(b"T").ok().and_then(|t| t.as_str().ok()).map(|s| String::from_utf8_lossy(s).into_owned()).unwrap_or_default();
        let txt = |k: &[u8]| -> String { v.get(k).ok().and_then(|o| o.as_str().ok()).map(|s| lopdf::decode_text_string(&Object::String(s.to_vec(), StringFormat::Literal)).unwrap_or_else(|_| String::from_utf8_lossy(s).into_owned())).unwrap_or_default() };
        rep.reason = txt(b"Reason");
        rep.location = txt(b"Location");
        rep.signed_at = txt(b"M");
        rep.sub_filter = v.get(b"SubFilter").ok().and_then(|o| o.as_name().ok()).map(|s| String::from_utf8_lossy(s).into_owned()).unwrap_or_default();
        let res = (|| -> Result<()> {
            let br: Vec<usize> = v.get(b"ByteRange")?.as_array()?.iter().map(|o| o.as_i64().unwrap_or(0) as usize).collect();
            if br.len() != 4 || br[1] > bytes.len() || br[2] + br[3] > bytes.len() {
                bail!("Malformed byte range");
            }
            rep.revision_length = br[2] + br[3];
            rep.covers_whole_file = br[2] + br[3] == bytes.len();
            rep.only_validation_added = !rep.covers_whole_file && crate::ltv::only_validation_added(bytes, br[2] + br[3], &doc);
            let contents = v.get(b"Contents")?.as_str()?.to_vec();
            let ci = ContentInfo::from_der(trim_der(&contents)).context("Invalid CMS signature")?;
            let sd: SignedData = ci.content.decode_as()?;
            let si = sd.signer_infos.0.iter().next().ok_or_else(|| anyhow!("No signer"))?;
            let certs: Vec<Certificate> = sd
                .certificates
                .as_ref()
                .map(|c| c.0.iter().filter_map(|cc| if let CertificateChoices::Certificate(c) = cc { Some(c.clone()) } else { None }).collect())
                .unwrap_or_default();
            let cert = match &si.sid {
                SignerIdentifier::IssuerAndSerialNumber(ias) => certs.iter().find(|c| c.tbs_certificate.serial_number == ias.serial_number && c.tbs_certificate.issuer == ias.issuer),
                SignerIdentifier::SubjectKeyIdentifier(_) => certs.first(),
            }
            .ok_or_else(|| anyhow!("Signer certificate not embedded"))?;
            if let Some((time, by, ok, note)) = check_timestamp(si) {
                rep.timestamp = (!time.is_empty()).then_some(time);
                rep.timestamp_by = by;
                rep.timestamp_ok = ok;
                rep.timestamp_note = note;
            }
            // revocation status from validation data embedded in the document
            let (verdict, complete) = crate::ltv::chain_status(cert, &certs, &dss);
            if let Some(v) = verdict {
                rep.revocation_source = v.source.to_string();
                rep.revocation_time = match &v.status {
                    crate::ltv::Status::Revoked(at) => at.clone(),
                    _ => v.at.clone(),
                };
                rep.revocation = Some(
                    match v.status {
                        crate::ltv::Status::Good => "good",
                        crate::ltv::Status::Revoked(_) => "revoked",
                        crate::ltv::Status::Unknown => "unknown",
                    }
                    .to_string(),
                );
            }
            rep.ltv = complete;
            let d = describe("", cert);
            rep.signer = if !d.name.is_empty() { d.name.clone() } else { txt(b"Name") };
            rep.email = d.email.clone();
            rep.issuer = d.issuer.clone();
            rep.self_signed = d.self_signed;
            rep.fingerprint = d.fingerprint.clone();
            let cert_der = cert.to_der()?;
            rep.trusted = is_trusted(data_dir, &cert_der, &own);
            let nowt = std::time::SystemTime::now();
            let nb = cert.tbs_certificate.validity.not_before.to_system_time();
            let na = cert.tbs_certificate.validity.not_after.to_system_time();
            rep.cert_valid_now = nowt >= nb && nowt <= na;
            // digest over byte ranges
            let digest_oid = si.digest_alg.oid.to_string();
            let data_digest: Vec<u8> = match digest_oid.as_str() {
                "2.16.840.1.101.3.4.2.1" => {
                    let mut h = Sha256::new();
                    h.update(&bytes[br[0]..br[0] + br[1]]);
                    h.update(&bytes[br[2]..br[2] + br[3]]);
                    h.finalize().to_vec()
                }
                "2.16.840.1.101.3.4.2.3" => {
                    let mut h = sha2::Sha512::new();
                    h.update(&bytes[br[0]..br[0] + br[1]]);
                    h.update(&bytes[br[2]..br[2] + br[3]]);
                    h.finalize().to_vec()
                }
                "2.16.840.1.101.3.4.2.2" => {
                    let mut h = sha2::Sha384::new();
                    h.update(&bytes[br[0]..br[0] + br[1]]);
                    h.update(&bytes[br[2]..br[2] + br[3]]);
                    h.finalize().to_vec()
                }
                other => bail!("Unsupported digest algorithm {other}"),
            };
            let attrs = si.signed_attrs.as_ref().ok_or_else(|| anyhow!("Signature has no signed attributes"))?;
            let md = attrs
                .iter()
                .find(|a| a.oid == OID_MESSAGE_DIGEST)
                .and_then(|a| a.values.iter().next())
                .and_then(|v| OctetString::from_der(&v.to_der().ok()?).ok())
                .ok_or_else(|| anyhow!("No message digest attribute"))?;
            rep.integrity_ok = md.as_bytes() == data_digest.as_slice();
            // signature over DER(SET OF attributes)
            let signed_der = attrs.to_der()?;
            let spki_der = cert.tbs_certificate.subject_public_key_info.to_der()?;
            let alg = si.signature_algorithm.oid.to_string();
            rep.signature_ok = match verify_signature(&spki_der, &alg, &digest_oid, &signed_der, si.signature.as_bytes())? {
                Some(ok) => ok,
                None => bail!("This signature type (algorithm {alg}) cannot be checked by ChillPDF yet"),
            };
            Ok(())
        })();
        if let Err(e) = res {
            rep.error = Some(e.to_string());
        }
        out.push(rep);
    }
    Ok(out)
}

/// Strip zero padding after the DER structure.
fn trim_der(b: &[u8]) -> &[u8] {
    if b.len() < 4 || b[0] != 0x30 {
        return b;
    }
    let (len, hdr) = match b[1] {
        n if n < 0x80 => (n as usize, 2),
        0x81 => (b[2] as usize, 3),
        0x82 => (((b[2] as usize) << 8) | b[3] as usize, 4),
        0x83 => (((b[2] as usize) << 16) | ((b[3] as usize) << 8) | b[4] as usize, 5),
        _ => return b,
    };
    &b[..(hdr + len).min(b.len())]
}

#[allow(dead_code)]
fn _unused(_: UtcTime) {}
