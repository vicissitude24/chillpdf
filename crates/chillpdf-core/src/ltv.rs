//! Long-term validation (PAdES baseline B-LT).
//!
//! When signing: collect revocation information (OCSP responses, CRLs) for the certificates
//! behind a signature and store it in the document's DSS dictionary, so the signature can
//! still be checked after the certificates expire or the revocation services go away.
//! When verifying: read that information back and report the signer's revocation status.
//!
//! Author: Jorge Maravilla

use crate::sign::{cn_of, verify_signature, HttpPost};
use anyhow::{anyhow, bail, Result};
use der::{Decode, Encode};
use lopdf::{dictionary, Dictionary, Document, IncrementalDocument, Object, ObjectId, Stream};
use sha1::{Digest as _, Sha1};
use sha2::Sha256;
use spki::AlgorithmIdentifierOwned;
use x509_cert::crl::CertificateList;
use x509_cert::ext::pkix::name::{DistributionPointName, GeneralName};
use x509_cert::ext::pkix::{AuthorityInfoAccessSyntax, CrlDistributionPoints, ExtendedKeyUsage};
use x509_cert::Certificate;
use x509_ocsp::{BasicOcspResponse, CertId, CertStatus, OcspRequest, OcspResponse, OcspResponseStatus, Request, TbsRequest, Version};

const OID_AIA: &str = "1.3.6.1.5.5.7.1.1";
const OID_AD_OCSP: &str = "1.3.6.1.5.5.7.48.1";
const OID_AD_CA_ISSUERS: &str = "1.3.6.1.5.5.7.48.2";
const OID_CRL_DP: &str = "2.5.29.31";
const OID_EKU: &str = "2.5.29.37";
const OID_KP_OCSP_SIGNING: &str = "1.3.6.1.5.5.7.3.9";
const OID_OCSP_NOCHECK: &str = "1.3.6.1.5.5.7.48.1.5";
const OID_OCSP_BASIC: &str = "1.3.6.1.5.5.7.48.1.1";
const OID_SHA1: der::oid::ObjectIdentifier = der::oid::ObjectIdentifier::new_unwrap("1.3.14.3.2.26");

/// Revocation material gathered for one signature (all DER).
#[derive(Default)]
pub struct ValidationData {
    pub certs: Vec<Vec<u8>>,
    pub ocsps: Vec<Vec<u8>>,
    pub crls: Vec<Vec<u8>>,
}

fn add_unique(list: &mut Vec<Vec<u8>>, der: Vec<u8>) {
    if !list.contains(&der) {
        list.push(der);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Status {
    Good,
    /// revoked at (ISO 8601)
    Revoked(String),
    Unknown,
}

/// What an OCSP response or CRL says about one certificate.
#[derive(Debug, Clone)]
pub(crate) struct Verdict {
    pub status: Status,
    /// when the authority made the statement (ISO 8601 UTC)
    pub at: String,
    pub source: &'static str,
}

/// Marker error: the certificate is revoked (signing must stop, whatever else works).
#[derive(Debug)]
struct Revoked(String);
impl std::fmt::Display for Revoked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Revoked {}

fn iso(secs: u64) -> String {
    chrono::DateTime::from_timestamp(secs as i64, 0).map(|d| d.format("%Y-%m-%dT%H:%M:%SZ").to_string()).unwrap_or_default()
}

fn ext<'a>(cert: &'a Certificate, oid: &str) -> Option<&'a [u8]> {
    cert.tbs_certificate.extensions.as_ref()?.iter().find(|e| e.extn_id.to_string() == oid).map(|e| e.extn_value.as_bytes())
}

fn http_uri(g: &GeneralName) -> Option<String> {
    match g {
        GeneralName::UniformResourceIdentifier(u) => {
            let u = u.to_string();
            (u.starts_with("http://") || u.starts_with("https://")).then_some(u)
        }
        _ => None,
    }
}

/// URLs from the Authority Information Access extension for one access method.
fn aia(cert: &Certificate, method: &str) -> Vec<String> {
    ext(cert, OID_AIA)
        .and_then(|b| AuthorityInfoAccessSyntax::from_der(b).ok())
        .map(|a| a.0.iter().filter(|d| d.access_method.to_string() == method).filter_map(|d| http_uri(&d.access_location)).collect())
        .unwrap_or_default()
}

fn crl_urls(cert: &Certificate) -> Vec<String> {
    let Some(dps) = ext(cert, OID_CRL_DP).and_then(|b| CrlDistributionPoints::from_der(b).ok()) else { return Vec::new() };
    let mut out = Vec::new();
    for dp in dps.0 {
        if let Some(DistributionPointName::FullName(names)) = dp.distribution_point {
            out.extend(names.iter().filter_map(http_uri));
        }
    }
    out
}

fn host_of(url: &str) -> String {
    url.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or(url).to_string()
}

pub(crate) fn self_issued(cert: &Certificate) -> bool {
    cert.tbs_certificate.issuer == cert.tbs_certificate.subject
}

/// `cert` names `issuer` as its issuer and (where ChillPDF can check the signature type)
/// is really signed by it.
pub(crate) fn issued_by(cert: &Certificate, issuer: &Certificate) -> bool {
    if cert.tbs_certificate.issuer != issuer.tbs_certificate.subject {
        return false;
    }
    let (Ok(tbs), Ok(spki)) = (cert.tbs_certificate.to_der(), issuer.tbs_certificate.subject_public_key_info.to_der()) else { return false };
    !matches!(verify_signature(&spki, &cert.signature_algorithm.oid.to_string(), "", &tbs, cert.signature.raw_bytes()), Ok(Some(false)) | Err(_))
}

/// Strictly signed by `issuer` (unknown signature types do not count).
fn signed_by(cert: &Certificate, issuer: &Certificate) -> bool {
    if cert.tbs_certificate.issuer != issuer.tbs_certificate.subject {
        return false;
    }
    let (Ok(tbs), Ok(spki)) = (cert.tbs_certificate.to_der(), issuer.tbs_certificate.subject_public_key_info.to_der()) else { return false };
    matches!(verify_signature(&spki, &cert.signature_algorithm.oid.to_string(), "", &tbs, cert.signature.raw_bytes()), Ok(Some(true)))
}

/// DER from DER-or-PEM input.
fn to_der(data: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(data);
    if let Some(start) = text.find("-----BEGIN") {
        use base64::Engine;
        let body: String = text[start..].lines().skip(1).take_while(|l| !l.starts_with("-----END")).collect::<Vec<_>>().join("");
        if let Ok(d) = base64::engine::general_purpose::STANDARD.decode(body.trim()) {
            return d;
        }
    }
    data.to_vec()
}

fn cert_id(cert: &Certificate, issuer: &Certificate) -> Result<CertId> {
    Ok(CertId {
        hash_algorithm: AlgorithmIdentifierOwned { oid: OID_SHA1, parameters: Some(der::Any::from(der::asn1::AnyRef::NULL)) },
        issuer_name_hash: der::asn1::OctetString::new(Sha1::digest(issuer.tbs_certificate.subject.to_der()?).to_vec())?,
        issuer_key_hash: der::asn1::OctetString::new(Sha1::digest(issuer.tbs_certificate.subject_public_key_info.subject_public_key.raw_bytes()).to_vec())?,
        serial_number: cert.tbs_certificate.serial_number.clone(),
    })
}

fn cert_id_matches(id: &CertId, cert: &Certificate, issuer: &Certificate) -> bool {
    if id.serial_number != cert.tbs_certificate.serial_number {
        return false;
    }
    let Ok(name) = issuer.tbs_certificate.subject.to_der() else { return false };
    let key = issuer.tbs_certificate.subject_public_key_info.subject_public_key.raw_bytes();
    match id.hash_algorithm.oid.to_string().as_str() {
        "1.3.14.3.2.26" => id.issuer_name_hash.as_bytes() == Sha1::digest(&name).as_slice() && id.issuer_key_hash.as_bytes() == Sha1::digest(key).as_slice(),
        "2.16.840.1.101.3.4.2.1" => id.issuer_name_hash.as_bytes() == Sha256::digest(&name).as_slice() && id.issuer_key_hash.as_bytes() == Sha256::digest(key).as_slice(),
        _ => false,
    }
}

fn basic_response(der: &[u8]) -> Result<BasicOcspResponse> {
    let resp = OcspResponse::from_der(der).map_err(|_| anyhow!("the answer is not an OCSP response"))?;
    if resp.response_status != OcspResponseStatus::Successful {
        bail!("the responder answered “{:?}”", resp.response_status);
    }
    let rb = resp.response_bytes.ok_or_else(|| anyhow!("the OCSP response is empty"))?;
    if rb.response_type.to_string() != OID_OCSP_BASIC {
        bail!("unknown OCSP response type");
    }
    BasicOcspResponse::from_der(rb.response.as_bytes()).map_err(|_| anyhow!("the OCSP response could not be read"))
}

/// May `signer` answer for certificates issued by `issuer`? Either it is the issuer, or the
/// issuer delegated OCSP signing to it (RFC 6960 §4.2.2.2).
fn may_sign_ocsp(signer: &Certificate, issuer: &Certificate) -> bool {
    if signer == issuer {
        return true;
    }
    let delegated = ext(signer, OID_EKU).and_then(|b| ExtendedKeyUsage::from_der(b).ok()).map(|e| e.0.iter().any(|o| o.to_string() == OID_KP_OCSP_SIGNING)).unwrap_or(false);
    delegated && signed_by(signer, issuer)
}

/// What an OCSP response says about `cert`. Ok(None): the response is about other certificates.
pub(crate) fn check_ocsp(der: &[u8], cert: &Certificate, issuer: &Certificate) -> Result<Option<Verdict>> {
    let basic = basic_response(der)?;
    let Some(single) = basic.tbs_response_data.responses.iter().find(|s| cert_id_matches(&s.cert_id, cert, issuer)) else { return Ok(None) };
    let tbs = basic.tbs_response_data.to_der()?;
    let alg = basic.signature_algorithm.oid.to_string();
    let sig = basic.signature.raw_bytes();
    let mut signers: Vec<&Certificate> = vec![issuer];
    if let Some(cs) = &basic.certs {
        signers.extend(cs.iter());
    }
    let genuine = signers.iter().any(|c| {
        may_sign_ocsp(c, issuer) && c.tbs_certificate.subject_public_key_info.to_der().ok().map(|spki| matches!(verify_signature(&spki, &alg, "", &tbs, sig), Ok(Some(true)))).unwrap_or(false)
    });
    if !genuine {
        bail!("the OCSP response is not signed by the issuing authority");
    }
    let status = match &single.cert_status {
        CertStatus::Good(_) => Status::Good,
        CertStatus::Revoked(info) => Status::Revoked(iso(info.revocation_time.0.to_unix_duration().as_secs())),
        CertStatus::Unknown(_) => Status::Unknown,
    };
    Ok(Some(Verdict { status, at: iso(basic.tbs_response_data.produced_at.0.to_unix_duration().as_secs()), source: "OCSP" }))
}

/// What a CRL says about `cert`. Ok(None): the CRL is from another issuer.
pub(crate) fn check_crl(der: &[u8], cert: &Certificate, issuer: &Certificate) -> Result<Option<Verdict>> {
    let crl = CertificateList::from_der(der).map_err(|_| anyhow!("the revocation list could not be read"))?;
    if crl.tbs_cert_list.issuer != issuer.tbs_certificate.subject || crl.tbs_cert_list.issuer != cert.tbs_certificate.issuer {
        return Ok(None);
    }
    let tbs = crl.tbs_cert_list.to_der()?;
    let spki = issuer.tbs_certificate.subject_public_key_info.to_der()?;
    if !matches!(verify_signature(&spki, &crl.signature_algorithm.oid.to_string(), "", &tbs, crl.signature.raw_bytes()), Ok(Some(true))) {
        bail!("the revocation list is not signed by the issuing authority");
    }
    let hit = crl.tbs_cert_list.revoked_certificates.as_ref().and_then(|l| l.iter().find(|r| r.serial_number == cert.tbs_certificate.serial_number));
    let status = match hit {
        Some(r) => Status::Revoked(iso(r.revocation_date.to_unix_duration().as_secs())),
        None => Status::Good,
    };
    Ok(Some(Verdict { status, at: iso(crl.tbs_cert_list.this_update.to_unix_duration().as_secs()), source: "CRL" }))
}

fn usable(v: Option<Verdict>, who: &str) -> Result<()> {
    match v {
        None => bail!("the answer does not cover this certificate"),
        Some(Verdict { status: Status::Good, .. }) => Ok(()),
        Some(Verdict { status: Status::Revoked(at), .. }) => Err(anyhow::Error::new(Revoked(format!("The certificate of “{who}” was revoked on {} — it cannot be used to sign.", at.get(..10).unwrap_or(&at))))),
        Some(Verdict { status: Status::Unknown, .. }) => bail!("the authority does not know this certificate"),
    }
}

/// Gather certificates and revocation information for `certs` (and their issuers).
/// Fails with a plain-language message when something needed cannot be obtained.
pub fn collect(certs: &[Certificate], http: &dyn HttpPost, val: &mut ValidationData) -> Result<()> {
    let mut pool: Vec<Certificate> = certs.to_vec();
    let mut todo: Vec<Certificate> = certs.to_vec();
    let mut done: Vec<Vec<u8>> = Vec::new();
    while let Some(cert) = todo.pop() {
        let der = cert.to_der()?;
        if done.contains(&der) {
            continue;
        }
        done.push(der.clone());
        add_unique(&mut val.certs, der);
        if self_issued(&cert) {
            continue;
        }
        let who = cn_of(&cert.tbs_certificate.subject);
        let issuer = match pool.iter().find(|c| issued_by(&cert, c)).cloned() {
            Some(i) => i,
            None => {
                // not in the signature: follow the "CA issuers" pointer
                let mut found = None;
                for url in aia(&cert, OID_AD_CA_ISSUERS) {
                    if let Some(c) = http.get(&url).ok().and_then(|b| Certificate::from_der(&to_der(&b)).ok()) {
                        if issued_by(&cert, &c) {
                            found = Some(c);
                            break;
                        }
                    }
                }
                let i = found.ok_or_else(|| anyhow!("The certificate of the authority that issued “{who}” is not available, so its revocation status cannot be recorded. Sign without long-term validation."))?;
                pool.push(i.clone());
                i
            }
        };
        todo.push(issuer.clone());
        if ext(&cert, OID_OCSP_NOCHECK).is_some() {
            continue;
        }
        let mut problems: Vec<String> = Vec::new();
        let mut have = false;
        for url in aia(&cert, OID_AD_OCSP) {
            let attempt = (|| -> Result<Vec<u8>> {
                let req = OcspRequest {
                    tbs_request: TbsRequest { version: Version::V1, requestor_name: None, request_list: vec![Request { req_cert: cert_id(&cert, &issuer)?, single_request_extensions: None }], request_extensions: None },
                    optional_signature: None,
                }
                .to_der()?;
                let resp = http.post(&url, "application/ocsp-request", &req)?;
                usable(check_ocsp(&resp, &cert, &issuer)?, &who)?;
                Ok(resp)
            })();
            match attempt {
                Ok(resp) => {
                    // keep the responder's certificate with the document
                    if let Ok(basic) = basic_response(&resp) {
                        for c in basic.certs.unwrap_or_default() {
                            if let Ok(d) = c.to_der() {
                                add_unique(&mut val.certs, d);
                            }
                        }
                    }
                    add_unique(&mut val.ocsps, resp);
                    have = true;
                    break;
                }
                Err(e) if e.is::<Revoked>() => return Err(e),
                Err(e) => problems.push(format!("{}: {e}", host_of(&url))),
            }
        }
        if !have {
            for url in crl_urls(&cert) {
                let attempt = (|| -> Result<Vec<u8>> {
                    let crl = to_der(&http.get(&url)?);
                    usable(check_crl(&crl, &cert, &issuer)?, &who)?;
                    Ok(crl)
                })();
                match attempt {
                    Ok(crl) => {
                        add_unique(&mut val.crls, crl);
                        have = true;
                        break;
                    }
                    Err(e) if e.is::<Revoked>() => return Err(e),
                    Err(e) => problems.push(format!("{}: {e}", host_of(&url))),
                }
            }
        }
        if !have {
            if problems.is_empty() {
                bail!("The certificate of “{who}” names no revocation service (OCSP or CRL), so long-term validation data cannot be added. Sign without long-term validation.");
            }
            bail!("Could not get the revocation status of “{who}” ({}). Check the internet connection, or sign without long-term validation.", problems.join("; "));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ DSS in the PDF

fn stream_bytes(doc: &Document, o: &Object) -> Option<Vec<u8>> {
    let st = match o {
        Object::Reference(r) => doc.get_object(*r).ok()?.as_stream().ok()?,
        Object::Stream(s) => s,
        _ => return None,
    };
    Some(st.decompressed_content().unwrap_or_else(|_| st.content.clone()))
}

fn deref<'a>(doc: &'a Document, o: &'a Object) -> &'a Object {
    match o {
        Object::Reference(r) => doc.get_object(*r).unwrap_or(o),
        _ => o,
    }
}

fn dss_dict(doc: &Document) -> Option<&Dictionary> {
    let cat = doc.catalog().ok()?;
    deref(doc, cat.get(b"DSS").ok()?).as_dict().ok()
}

/// Entries of one DSS array as (reference, content).
fn dss_entries(doc: &Document, dss: &Dictionary, key: &[u8]) -> Vec<(Object, Vec<u8>)> {
    let Ok(arr) = dss.get(key).map(|o| deref(doc, o)).and_then(|o| o.as_array()) else { return Vec::new() };
    arr.iter().filter_map(|o| stream_bytes(doc, o).map(|b| (o.clone(), b))).collect()
}

/// Add the validation data to the document as an incremental update (the signed bytes stay
/// untouched). `sig_contents` is the signature's /Contents value, which names its VRI entry.
pub fn append_dss(pdf: &[u8], val: &ValidationData, sig_contents: &[u8]) -> Result<Vec<u8>> {
    let mut inc: IncrementalDocument = pdf.try_into().map_err(|e| anyhow!("Unable to parse the signed PDF: {e}"))?;
    let prev = inc.get_prev_documents().clone();
    let catalog_id = prev.trailer.get(b"Root")?.as_reference()?;
    inc.opt_clone_object_to_new_document(catalog_id)?;
    let old = dss_dict(&prev).cloned().unwrap_or_default();

    let mut lists: Vec<(&[u8], Vec<Object>, Vec<Object>)> = Vec::new(); // key, all refs, refs for this signature
    for (key, items) in [(b"Certs".as_slice(), &val.certs), (b"OCSPs".as_slice(), &val.ocsps), (b"CRLs".as_slice(), &val.crls)] {
        let existing = dss_entries(&prev, &old, key);
        let mut all: Vec<Object> = existing.iter().map(|(o, _)| o.clone()).collect();
        let mut mine: Vec<Object> = Vec::new();
        for data in items {
            let r = match existing.iter().find(|(_, b)| b == data) {
                Some((o, _)) => o.clone(),
                None => {
                    let mut st = Stream::new(Dictionary::new(), data.clone());
                    let _ = st.compress();
                    let r = Object::Reference(inc.new_document.add_object(st));
                    all.push(r.clone());
                    r
                }
            };
            mine.push(r);
        }
        lists.push((key, all, mine));
    }

    let mut dss = Dictionary::new();
    dss.set("Type", Object::Name(b"DSS".to_vec()));
    let mut vri_entry = Dictionary::new();
    for (key, all, mine) in &lists {
        if !all.is_empty() {
            dss.set(key.to_vec(), Object::Array(all.clone()));
        }
        if !mine.is_empty() {
            let k: &[u8] = match *key {
                b"Certs" => b"Cert",
                b"OCSPs" => b"OCSP",
                _ => b"CRL",
            };
            vri_entry.set(k.to_vec(), Object::Array(mine.clone()));
        }
    }
    let mut vri = old.get(b"VRI").ok().map(|o| deref(&prev, o)).and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default();
    let vri_key: String = Sha1::digest(sig_contents).iter().map(|b| format!("{b:02X}")).collect();
    vri.set(vri_key.into_bytes(), Object::Dictionary(vri_entry));
    dss.set("VRI", Object::Dictionary(vri));
    let dss_id: ObjectId = inc.new_document.add_object(dss);

    let cat = inc.new_document.get_dictionary_mut(catalog_id)?;
    cat.set("DSS", dss_id);
    if !cat.has(b"Extensions") {
        // DSS is an extension to PDF 1.7 (ISO 32000-2 / ETSI TS 102 778-4)
        cat.set("Extensions", dictionary! { "ADBE" => dictionary! { "BaseVersion" => Object::Name(b"1.7".to_vec()), "ExtensionLevel" => 8 } });
    }
    let mut out = Vec::with_capacity(pdf.len() + 16 * 1024);
    inc.save_to(&mut out)?;
    Ok(out)
}

/// Validation material stored in a document.
#[derive(Default)]
pub(crate) struct Dss {
    pub certs: Vec<Certificate>,
    pub ocsps: Vec<Vec<u8>>,
    pub crls: Vec<Vec<u8>>,
}

pub(crate) fn read_dss(doc: &Document) -> Dss {
    let Some(d) = dss_dict(doc) else { return Dss::default() };
    Dss {
        certs: dss_entries(doc, d, b"Certs").into_iter().filter_map(|(_, b)| Certificate::from_der(&b).ok()).collect(),
        ocsps: dss_entries(doc, d, b"OCSPs").into_iter().map(|(_, b)| b).collect(),
        crls: dss_entries(doc, d, b"CRLs").into_iter().map(|(_, b)| b).collect(),
    }
}

fn verdict_for(cert: &Certificate, issuer: &Certificate, dss: &Dss) -> Option<Verdict> {
    let mut found: Vec<Verdict> = Vec::new();
    for o in &dss.ocsps {
        if let Ok(Some(v)) = check_ocsp(o, cert, issuer) {
            found.push(v);
        }
    }
    for c in &dss.crls {
        if let Ok(Some(v)) = check_crl(c, cert, issuer) {
            found.push(v);
        }
    }
    // a revocation outweighs everything; otherwise the most recent "good"
    if let Some(v) = found.iter().find(|v| matches!(v.status, Status::Revoked(_))) {
        return Some(v.clone());
    }
    found.sort_by(|a, b| b.at.cmp(&a.at));
    found.iter().find(|v| v.status == Status::Good).or(found.first()).cloned()
}

/// Revocation status of a signer from the embedded validation data: (verdict for the signer's
/// own certificate, whether every certificate up to the root has a "good" answer embedded).
pub(crate) fn chain_status(cert: &Certificate, pool: &[Certificate], dss: &Dss) -> (Option<Verdict>, bool) {
    let mut cur = cert.clone();
    let mut signer: Option<Verdict> = None;
    let mut complete = !self_issued(cert);
    for depth in 0..10 {
        if self_issued(&cur) {
            break;
        }
        let Some(issuer) = pool.iter().chain(dss.certs.iter()).find(|c| issued_by(&cur, c)).cloned() else {
            complete = false;
            break;
        };
        let v = if ext(&cur, OID_OCSP_NOCHECK).is_some() { Some(Verdict { status: Status::Good, at: String::new(), source: "" }) } else { verdict_for(&cur, &issuer, dss) };
        if !matches!(v, Some(Verdict { status: Status::Good, .. })) {
            complete = false;
        }
        if depth == 0 {
            signer = v;
        }
        cur = issuer;
    }
    (signer, complete)
}

/// True when everything added after the first `rev_len` bytes is validation data only
/// (DSS with its certificates, OCSP responses and CRLs) — such additions do not change
/// what was signed.
pub(crate) fn only_validation_added(bytes: &[u8], rev_len: usize, cur: &Document) -> bool {
    if rev_len >= bytes.len() {
        return false;
    }
    let Ok(prev) = Document::load_mem(&bytes[..rev_len]) else { return false };
    let (Ok(cat_id), Ok(prev_cat_id)) = (cur.trailer.get(b"Root").and_then(|o| o.as_reference()), prev.trailer.get(b"Root").and_then(|o| o.as_reference())) else { return false };
    if cat_id != prev_cat_id {
        return false;
    }
    let Some(dss) = cur.catalog().ok().and_then(|c| c.get(b"DSS").ok()) else { return false };
    // objects that make up the validation data
    let mut allowed: Vec<ObjectId> = Vec::new();
    let mut stack: Vec<&Object> = vec![dss];
    while let Some(o) = stack.pop() {
        match o {
            Object::Reference(r) => {
                if !allowed.contains(r) {
                    allowed.push(*r);
                    if let Ok(t) = cur.get_object(*r) {
                        stack.push(t);
                    }
                }
            }
            Object::Array(a) => stack.extend(a.iter()),
            Object::Dictionary(d) => stack.extend(d.iter().map(|(_, v)| v)),
            Object::Stream(s) => stack.extend(s.dict.iter().map(|(_, v)| v)),
            _ => {}
        }
    }
    let strip = |d: &Dictionary| {
        let mut d = d.clone();
        d.remove(b"DSS");
        d.remove(b"Extensions");
        d
    };
    for (id, obj) in cur.objects.iter() {
        if prev.objects.get(id) == Some(obj) || allowed.contains(id) {
            continue;
        }
        if *id == cat_id {
            let same = match (obj.as_dict(), prev.objects.get(id).and_then(|o| o.as_dict().ok())) {
                (Ok(a), Some(b)) => strip(a) == strip(b),
                _ => false,
            };
            if same {
                continue;
            }
        }
        return false;
    }
    true
}
