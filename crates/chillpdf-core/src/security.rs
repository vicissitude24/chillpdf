//! Password protection (AES-256, PDF 2.0 security handler revision 6), permission
//! control, password removal, and sanitising hidden data.
//! Author: Jorge Maravilla

use anyhow::{anyhow, bail, Result};
use lopdf::encryption::crypt_filters::{Aes256CryptFilter, CryptFilter};
use lopdf::{Document, EncryptionState, EncryptionVersion, Object, Permissions};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Deserialize, Debug, Clone)]
pub struct EncryptOpts {
    /// Password needed to open the file (may be empty = opens without password but
    /// permissions are still enforced by compliant viewers).
    #[serde(default)]
    pub user_password: String,
    /// Password needed to change security settings. Defaults to a random strong value
    /// when empty so restrictions cannot be lifted with an empty password.
    #[serde(default)]
    pub owner_password: String,
    #[serde(default = "yes")]
    pub allow_print: bool,
    #[serde(default = "yes")]
    pub allow_print_hq: bool,
    #[serde(default = "yes")]
    pub allow_copy: bool,
    #[serde(default = "yes")]
    pub allow_modify: bool,
    #[serde(default = "yes")]
    pub allow_annotate: bool,
    #[serde(default = "yes")]
    pub allow_fill_forms: bool,
    #[serde(default = "yes")]
    pub allow_assemble: bool,
    #[serde(default = "yes")]
    pub allow_accessibility: bool,
    #[serde(default = "yes")]
    pub encrypt_metadata: bool,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize, Debug, Clone, Default)]
pub struct SanitizeOpts {
    #[serde(default)]
    pub metadata: bool,
    #[serde(default)]
    pub javascript: bool,
    #[serde(default)]
    pub attachments: bool,
    #[serde(default)]
    pub comments: bool,
    #[serde(default)]
    pub links: bool,
    #[serde(default)]
    pub thumbnails: bool,
    #[serde(default)]
    pub private_data: bool,
}

#[derive(Serialize, Debug, Default)]
pub struct SanitizeReport {
    pub removed: Vec<String>,
}

pub fn random_password() -> String {
    let mut b = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut b);
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

pub fn encrypt(bytes: &[u8], opts: &EncryptOpts) -> Result<Vec<u8>> {
    let mut doc = Document::load_mem(bytes).map_err(|e| anyhow!("Unable to parse PDF for encryption: {e}"))?;
    if doc.is_encrypted() {
        bail!("Document is already encrypted; remove the existing password first");
    }
    let mut perms = Permissions::empty();
    let flags = [
        (opts.allow_print, Permissions::PRINTABLE),
        (opts.allow_print_hq, Permissions::PRINTABLE_IN_HIGH_QUALITY),
        (opts.allow_copy, Permissions::COPYABLE),
        (opts.allow_modify, Permissions::MODIFIABLE),
        (opts.allow_annotate, Permissions::ANNOTABLE),
        (opts.allow_fill_forms, Permissions::FILLABLE),
        (opts.allow_assemble, Permissions::ASSEMBLABLE),
        (opts.allow_accessibility, Permissions::COPYABLE_FOR_ACCESSIBILITY),
    ];
    for (on, p) in flags {
        if on {
            perms |= p;
        }
    }
    let owner = if opts.owner_password.is_empty() { random_password() } else { opts.owner_password.clone() };
    let mut key = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut key);
    let filter: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
    let state = EncryptionState::try_from(EncryptionVersion::V5 {
        encrypt_metadata: opts.encrypt_metadata,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), filter)]),
        file_encryption_key: &key,
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: &owner,
        user_password: &opts.user_password,
        permissions: perms,
    })
    .map_err(|e| anyhow!("Encryption setup failed: {e:?}"))?;
    // A file ID is required by the standard security handler.
    ensure_id(&mut doc);
    doc.encrypt(&state).map_err(|e| anyhow!("Encryption failed: {e}"))?;
    let mut out = Vec::with_capacity(bytes.len() + 4096);
    doc.save_to(&mut out)?;
    Ok(out)
}

fn ensure_id(doc: &mut Document) {
    if doc.trailer.get(b"ID").is_err() {
        let mut id = vec![0u8; 16];
        rand::thread_rng().fill_bytes(&mut id);
        let s = Object::String(id, lopdf::StringFormat::Hexadecimal);
        doc.trailer.set("ID", Object::Array(vec![s.clone(), s]));
    }
}

/// Remove the password and all restrictions (requires the correct password).
pub fn decrypt(bytes: &[u8], password: &str) -> Result<Vec<u8>> {
    let mut doc = Document::load_mem_with_password(bytes, password).or_else(|_| {
        let mut d = Document::load_mem(bytes)?;
        if d.is_encrypted() {
            d.decrypt(password)?;
        }
        Ok::<Document, lopdf::Error>(d)
    });
    let doc = doc.as_mut().map_err(|e| anyhow!("Wrong password or unsupported encryption: {e}"))?;
    doc.trailer.remove(b"Encrypt");
    let mut out = Vec::with_capacity(bytes.len());
    doc.save_to(&mut out)?;
    Ok(out)
}

/// Remove hidden data that commonly leaks information.
pub fn sanitize(bytes: &[u8], o: &SanitizeOpts) -> Result<(Vec<u8>, SanitizeReport)> {
    let mut doc = Document::load_mem(bytes).map_err(|e| anyhow!("Unable to parse PDF: {e}"))?;
    let mut rep = SanitizeReport::default();
    let catalog_id = doc.trailer.get(b"Root").and_then(|r| r.as_reference()).map_err(|_| anyhow!("PDF has no catalog"))?;
    if o.metadata {
        if let Ok(info) = doc.trailer.get(b"Info").and_then(|r| r.as_reference()) {
            if let Ok(d) = doc.get_dictionary_mut(info) {
                let keys: Vec<Vec<u8>> = d.iter().map(|(k, _)| k.clone()).collect();
                for k in keys {
                    d.remove(&k);
                }
                d.set("Producer", Object::string_literal("ChillPDF"));
            }
            rep.removed.push("Document properties (author, title, dates, software)".into());
        }
        if let Ok(cat) = doc.get_dictionary_mut(catalog_id) {
            if cat.remove(b"Metadata").is_some() {
                rep.removed.push("XMP metadata stream".into());
            }
        }
        // per-object metadata streams (images etc.)
        let mut cnt = 0;
        for (_, obj) in doc.objects.iter_mut() {
            let d = match obj {
                Object::Dictionary(d) => Some(d),
                Object::Stream(s) => Some(&mut s.dict),
                _ => None,
            };
            if let Some(d) = d {
                if d.get(b"Type").ok().and_then(|t| t.as_name().ok()) != Some(b"Metadata".as_slice()) && d.remove(b"Metadata").is_some() {
                    cnt += 1;
                }
                if d.remove(b"PieceInfo").is_some() {
                    cnt += 1;
                }
            }
        }
        if cnt > 0 {
            rep.removed.push(format!("{cnt} embedded metadata / private application entries"));
        }
    }
    if o.javascript {
        let mut cnt = 0;
        if let Ok(cat) = doc.get_dictionary_mut(catalog_id) {
            if cat.remove(b"OpenAction").is_some() {
                cnt += 1;
            }
            if cat.remove(b"AA").is_some() {
                cnt += 1;
            }
        }
        // Names -> JavaScript
        let names_ref = doc.get_dictionary(catalog_id).ok().and_then(|c| c.get(b"Names").ok()).and_then(|n| n.as_reference().ok());
        if let Some(nr) = names_ref {
            if let Ok(n) = doc.get_dictionary_mut(nr) {
                if n.remove(b"JavaScript").is_some() {
                    cnt += 1;
                }
            }
        } else if let Ok(cat) = doc.get_dictionary_mut(catalog_id) {
            if let Ok(Object::Dictionary(n)) = cat.get_mut(b"Names") {
                if n.remove(b"JavaScript").is_some() {
                    cnt += 1;
                }
            }
        }
        for (_, obj) in doc.objects.iter_mut() {
            if let Object::Dictionary(d) = obj {
                let is_js = d.get(b"S").ok().and_then(|s| s.as_name().ok()) == Some(b"JavaScript".as_slice());
                if is_js {
                    d.set("JS", Object::string_literal(""));
                    cnt += 1;
                }
                if d.remove(b"AA").is_some() {
                    cnt += 1;
                }
            }
        }
        if cnt > 0 {
            rep.removed.push(format!("{cnt} JavaScript actions"));
        }
    }
    if o.attachments {
        let mut removed = false;
        let names_ref = doc.get_dictionary(catalog_id).ok().and_then(|c| c.get(b"Names").ok()).and_then(|n| n.as_reference().ok());
        if let Some(nr) = names_ref {
            if let Ok(n) = doc.get_dictionary_mut(nr) {
                removed |= n.remove(b"EmbeddedFiles").is_some();
            }
        } else if let Ok(cat) = doc.get_dictionary_mut(catalog_id) {
            if let Ok(Object::Dictionary(n)) = cat.get_mut(b"Names") {
                removed |= n.remove(b"EmbeddedFiles").is_some();
            }
        }
        if let Ok(cat) = doc.get_dictionary_mut(catalog_id) {
            removed |= cat.remove(b"AF").is_some();
        }
        if removed {
            rep.removed.push("Embedded file attachments".into());
        }
    }
    if o.comments || o.links {
        let pages: Vec<lopdf::ObjectId> = doc.get_pages().values().copied().collect();
        let mut cnt = 0;
        for pid in pages {
            let annots: Vec<Object> = match doc.get_dictionary(pid).ok().and_then(|d| d.get(b"Annots").ok()).cloned() {
                Some(Object::Array(a)) => a,
                Some(Object::Reference(r)) => doc.get_object(r).ok().and_then(|o| o.as_array().ok().cloned()).unwrap_or_default(),
                _ => continue,
            };
            let mut keep = Vec::new();
            for a in annots {
                let sub = a
                    .as_reference()
                    .ok()
                    .and_then(|r| doc.get_dictionary(r).ok())
                    .and_then(|d| d.get(b"Subtype").ok())
                    .and_then(|s| s.as_name().ok())
                    .map(|s| s.to_vec())
                    .unwrap_or_default();
                let is_link = sub == b"Link";
                let is_widget = sub == b"Widget";
                let drop = (o.links && is_link) || (o.comments && !is_link && !is_widget);
                if drop {
                    cnt += 1;
                } else {
                    keep.push(a);
                }
            }
            if let Ok(d) = doc.get_dictionary_mut(pid) {
                d.set("Annots", Object::Array(keep));
            }
        }
        if cnt > 0 {
            rep.removed.push(format!("{cnt} comments/links"));
        }
    }
    if o.thumbnails {
        let pages: Vec<lopdf::ObjectId> = doc.get_pages().values().copied().collect();
        let mut cnt = 0;
        for pid in pages {
            if let Ok(d) = doc.get_dictionary_mut(pid) {
                if d.remove(b"Thumb").is_some() {
                    cnt += 1;
                }
            }
        }
        if cnt > 0 {
            rep.removed.push(format!("{cnt} embedded page thumbnails"));
        }
    }
    if o.private_data {
        if let Ok(cat) = doc.get_dictionary_mut(catalog_id) {
            for k in [b"SpiderInfo".as_slice(), b"Perms".as_slice(), b"Legal".as_slice()] {
                if cat.remove(k).is_some() {
                    rep.removed.push(format!("Catalog /{}", String::from_utf8_lossy(k)));
                }
            }
        }
    }
    doc.prune_objects();
    let mut out = Vec::new();
    doc.save_to(&mut out)?;
    Ok((out, rep))
}
