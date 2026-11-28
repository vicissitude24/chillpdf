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

const SIG_PLACEHOLDER_BYTES: usize = 24 * 1024;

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

fn cn_of(name: &Name) -> String {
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
pub fn sign(data_dir: &Path, bytes: &[u8], id: &str, password: &str, opts: &SignOpts) -> Result<Vec<u8>> {
    let (key_der, chain) = open_p12(&export_id(data_dir, id)?, password)?;
    let key = RsaPrivateKey::from_pkcs8_der(&key_der).map_err(|_| anyhow!("Only RSA Digital IDs are supported for signing"))?;
    let leaf = chain[0].clone();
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
        "Contents" => Object::String(vec![0u8; SIG_PLACEHOLDER_BYTES], StringFormat::Hexadecimal),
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
            let font = inc.new_document.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" });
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

    let mut out = Vec::with_capacity(bytes.len() + SIG_PLACEHOLDER_BYTES * 2 + 8192);
    inc.save_to(&mut out)?;

    // --- locate placeholders (in the appended section)
    let tail_start = bytes.len().saturating_sub(16);
    let br_pat = b"/ByteRange [0 9999999999 9999999999 9999999999]";
    let br_pos = find_from(&out, br_pat, tail_start).or_else(|| find_from(&out, b"/ByteRange[0 9999999999 9999999999 9999999999]", tail_start)).ok_or_else(|| anyhow!("Signature placeholder not found"))?;
    let br_len = if out[br_pos..].starts_with(br_pat) { br_pat.len() } else { br_pat.len() - 1 };
    let zeros = vec![b'0'; SIG_PLACEHOLDER_BYTES * 2];
    let mut needle = vec![b'<'];
    needle.extend_from_slice(&zeros[..64]);
    let c_start = find_from(&out, &needle, tail_start).ok_or_else(|| anyhow!("Signature contents placeholder not found"))?;
    let c_end = c_start + 1 + SIG_PLACEHOLDER_BYTES * 2 + 1; // after '>'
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
    let cms_der = build_cms(&key, &chain, &digest)?;
    if cms_der.len() > SIG_PLACEHOLDER_BYTES {
        bail!("Signature too large for placeholder");
    }
    let hexsig: String = cms_der.iter().map(|b| format!("{:02x}", b)).collect();
    out[c_start + 1..c_start + 1 + hexsig.len()].copy_from_slice(hexsig.as_bytes());
    Ok(out)
}

fn find_from(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from >= hay.len() {
        return None;
    }
    hay[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

fn build_cms(key: &RsaPrivateKey, chain: &[Certificate], digest: &[u8]) -> Result<Vec<u8>> {
    let leaf = &chain[0];
    let signer = SigningKey::<Sha256>::new(key.clone());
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
    sdb.add_signer_info::<_, rsa::pkcs1v15::Signature>(sib).map_err(cmse)?;
    let ci = sdb.build().map_err(cmse)?;
    Ok(ci.to_der()?)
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
            if alg == "1.2.840.113549.1.1.1" || alg == "1.2.840.113549.1.1.11" || alg == "1.2.840.113549.1.1.13" || alg == "1.2.840.113549.1.1.12" {
                let pk = <RsaPublicKey as rsa::pkcs8::DecodePublicKey>::from_public_key_der(&spki_der)?;
                let sigv = rsa::pkcs1v15::Signature::try_from(si.signature.as_bytes())?;
                rep.signature_ok = match digest_oid.as_str() {
                    "2.16.840.1.101.3.4.2.3" => VerifyingKey::<sha2::Sha512>::new(pk).verify(&signed_der, &sigv).is_ok(),
                    "2.16.840.1.101.3.4.2.2" => VerifyingKey::<sha2::Sha384>::new(pk).verify(&signed_der, &sigv).is_ok(),
                    _ => VerifyingKey::<Sha256>::new(pk).verify(&signed_der, &sigv).is_ok(),
                };
            } else {
                bail!("Signature algorithm {alg} is not supported for verification yet");
            }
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
