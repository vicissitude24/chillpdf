//! Document structure written at save time: form fields (AcroForm), link annotations
//! and bookmarks (outline). PDFium cannot create these, so they are appended with lopdf.
//! Author: Jorge Maravilla

use crate::annots::{bo, f, rect, s, CHILL_KEY};
use crate::ffi::*;
use anyhow::{anyhow, Result};
use base64::Engine as _;
use lopdf::{dictionary, Dictionary, IncrementalDocument, Object, ObjectId, Stream, StringFormat};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

fn pdf_text(t: &str) -> Object {
    let mut bytes = vec![0xFE, 0xFF];
    for u in t.encode_utf16() {
        bytes.extend_from_slice(&u.to_be_bytes());
    }
    Object::String(bytes, StringFormat::Hexadecimal)
}

fn arr(v: &[f64]) -> Object {
    Object::Array(v.iter().map(|x| Object::Real(*x as f32)).collect())
}

fn n(x: f64) -> String {
    let t = format!("{:.2}", x);
    t.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn rot_of(m: &Mat) -> i64 {
    if m.a > 0.5 {
        0
    } else if m.b > 0.5 {
        90
    } else if m.a < -0.5 {
        180
    } else {
        270
    }
}

fn resolve_dict(doc: &lopdf::Document, o: Option<&Object>) -> Dictionary {
    match o {
        Some(Object::Dictionary(d)) => d.clone(),
        Some(Object::Reference(r)) => doc.get_dictionary(*r).cloned().unwrap_or_default(),
        _ => Dictionary::new(),
    }
}

fn resolve_array(doc: &lopdf::Document, o: Option<&Object>) -> Vec<Object> {
    match o {
        Some(Object::Array(a)) => a.clone(),
        Some(Object::Reference(r)) => doc.get_object(*r).ok().and_then(|x| x.as_array().ok().cloned()).unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn form_xobject(inc: &mut IncrementalDocument, w: f64, h: f64, content: String, font: Option<ObjectId>) -> ObjectId {
    let mut res = Dictionary::new();
    if let Some(fid) = font {
        res.set("Font", dictionary! { "Helv" => fid });
    }
    let st = Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "BBox" => arr(&[0.0, 0.0, w, h]),
            "Resources" => res,
        },
        content.into_bytes(),
    );
    inc.new_document.add_object(st)
}

fn border_ops(w: f64, h: f64) -> String {
    format!("q 1 1 1 rg 0 0 {} {} re f 0.55 0.6 0.68 RG 1 w 0.5 0.5 {} {} re S Q\n", n(w), n(h), n(w - 1.0), n(h - 1.0))
}

fn winansi_escaped(t: &str) -> String {
    let mut o = String::from("(");
    for c in t.chars() {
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

/// Width in points of `t` set in Helvetica (WinAnsi) at `size`.
fn helv_text_width(t: &str, size: f64) -> f64 {
    let bytes: Vec<u8> = t.chars().map(|c| if (c as u32) < 256 { c as u32 as u8 } else { b'?' }).collect();
    crate::annots::text_width(&bytes, size, false)
}

fn js_action(code: &str) -> Dictionary {
    dictionary! { "S" => "JavaScript", "JS" => pdf_text(code) }
}

fn js_quote(t: &str) -> String {
    format!("\"{}\"", t.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The action a push button runs, as a PDF action dictionary.
fn button_action(it: &Value, pages: &BTreeMap<u32, ObjectId>) -> Option<Dictionary> {
    let target = s(it, "target").unwrap_or_default();
    let target = target.trim();
    match s(it, "action").as_deref().unwrap_or("none") {
        "reset" => Some(dictionary! { "S" => "ResetForm" }),
        "print" => Some(dictionary! { "S" => "Named", "N" => "Print" }),
        "url" if !target.is_empty() => Some(dictionary! { "S" => "URI", "URI" => Object::string_literal(target.to_string()) }),
        "page" => {
            let num = target.parse::<u32>().ok()?;
            let id = pages.get(&num)?;
            Some(dictionary! { "S" => "GoTo", "D" => Object::Array(vec![Object::Reference(*id), Object::Name(b"Fit".to_vec())]) })
        }
        "submit" if !target.is_empty() => {
            let (url, flags) = if target.contains("://") {
                (target.to_string(), 4) // web address: post the values as an HTML form
            } else {
                (format!("mailto:{}", target.trim_start_matches("mailto:")), 256) // e-mail: send the whole PDF
            };
            Some(dictionary! {
                "S" => "SubmitForm",
                "F" => dictionary! { "FS" => "URL", "F" => Object::string_literal(url) },
                "Flags" => flags,
            })
        }
        _ => None,
    }
}

fn safe_name(t: &str, fallback: &str) -> String {
    let v: String = t.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
    if v.is_empty() || v == "Off" {
        fallback.to_string()
    } else {
        v
    }
}

/// Create AcroForm fields for overlay items of type "field".
/// Returns the widget annotation ids per page (to be added to each page's /Annots).
pub fn write_fields(inc: &mut IncrementalDocument, items: &[&Value], mats: &HashMap<i32, Mat>, pages: &BTreeMap<u32, ObjectId>) -> Result<Vec<(i32, ObjectId)>> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let prev = inc.get_prev_documents().clone();
    let catalog_id = prev.trailer.get(b"Root")?.as_reference()?;
    let catalog = prev.get_dictionary(catalog_id)?.clone();
    let mut acro = resolve_dict(&prev, catalog.get(b"AcroForm").ok());
    let mut fields = resolve_array(&prev, acro.get(b"Fields").ok());
    // existing field names (to keep names unique)
    let mut names: HashSet<String> = HashSet::new();
    for fo in &fields {
        if let Some(d) = fo.as_reference().ok().and_then(|r| prev.get_dictionary(r).ok()) {
            if let Ok(t) = d.get(b"T") {
                if let Ok(sv) = lopdf::decode_text_string(t) {
                    names.insert(sv);
                }
            }
        }
    }
    // default resources with Helvetica
    let mut dr = resolve_dict(&prev, acro.get(b"DR").ok());
    let mut fonts = resolve_dict(&prev, dr.get(b"Font").ok());
    let helv = match fonts.get(b"Helv").ok().and_then(|o| o.as_reference().ok()) {
        Some(id) => id,
        None => {
            let id = inc.new_document.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" });
            fonts.set("Helv", id);
            id
        }
    };
    dr.set("Font", fonts);
    acro.set("DR", dr);
    if !acro.has(b"DA") {
        acro.set("DA", Object::string_literal("/Helv 0 Tf 0 g"));
    }
    acro.set("NeedAppearances", true);

    let mut unique = |base: &str| -> String {
        let base = if base.trim().is_empty() { "Field" } else { base.trim() };
        let mut name = base.to_string();
        let mut k = 2;
        while names.contains(&name) {
            name = format!("{base}_{k}");
            k += 1;
        }
        names.insert(name.clone());
        name
    };

    let mut widgets: Vec<(i32, ObjectId)> = Vec::new();
    // calculated fields, in the order they are worked out
    let mut calc_order: Vec<Object> = resolve_array(&prev, acro.get(b"CO").ok());
    // radio groups: group name -> (parent id, kids, default)
    let mut radios: Vec<(String, ObjectId, Vec<Object>, Option<String>, bool)> = Vec::new();

    for it in items {
        let page = it.get("page").and_then(|p| p.as_i64()).unwrap_or(0) as i32;
        let (Some(page_id), Some(m), Some(r)) = (pages.get(&((page + 1) as u32)).copied(), mats.get(&page), rect(it, "rect")) else { continue };
        let ub = m.invert().map_rect(r.bounds());
        let (w, h) = (ub[2] - ub[0], ub[3] - ub[1]);
        let kind = s(it, "kind").unwrap_or_else(|| "text".into());
        let size = f(it, "size", 10.0);
        let required = bo(it, "required");
        let readonly = bo(it, "readonly");
        let mut flags: i64 = (readonly as i64) | ((required as i64) << 1);
        let mut is_calc = false;
        let mut d = dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "Rect" => arr(&ub),
            "F" => 4,
            "P" => page_id,
            "BS" => dictionary! { "W" => 1, "S" => "S" },
        };
        let mut mk = dictionary! { "BC" => arr(&[0.55, 0.6, 0.68]), "BG" => arr(&[1.0, 1.0, 1.0]) };
        let rot = rot_of(m);
        if rot != 0 {
            mk.set("R", rot);
        }
        if let Some(tip) = s(it, "tooltip").filter(|t| !t.is_empty()) {
            d.set("TU", pdf_text(&tip));
        }
        let da = format!("/Helv {} Tf 0 g", n(size));
        match kind.as_str() {
            "checkbox" => {
                let checked = bo(it, "checked");
                let lw = (w.min(h) / 9.0).max(0.9);
                let on = format!(
                    "{}q 0.1 0.1 0.1 RG {} w 1 J 1 j {} {} m {} {} l {} {} l S Q\n",
                    border_ops(w, h), n(lw), n(w * 0.2), n(h * 0.52), n(w * 0.42), n(h * 0.26), n(w * 0.8), n(h * 0.78)
                );
                let on_id = form_xobject(inc, w, h, on, None);
                let off_id = form_xobject(inc, w, h, border_ops(w, h), None);
                d.set("FT", "Btn");
                d.set("T", pdf_text(&unique(&s(it, "name").unwrap_or_else(|| "Checkbox".into()))));
                d.set("V", Object::Name(if checked { b"Yes".to_vec() } else { b"Off".to_vec() }));
                d.set("DV", Object::Name(if checked { b"Yes".to_vec() } else { b"Off".to_vec() }));
                d.set("AS", Object::Name(if checked { b"Yes".to_vec() } else { b"Off".to_vec() }));
                d.set("AP", dictionary! { "N" => dictionary! { "Yes" => on_id, "Off" => off_id } });
                mk.set("CA", Object::string_literal("4"));
                d.set("DA", Object::string_literal("/ZaDb 0 Tf 0 g"));
            }
            "radio" => {
                let group = s(it, "name").filter(|x| !x.trim().is_empty()).unwrap_or_else(|| "Group".into());
                let checked = bo(it, "checked");
                let idx = match radios.iter().position(|g| g.0 == group) {
                    Some(i) => i,
                    None => {
                        let pid = inc.new_document.new_object_id();
                        radios.push((group.clone(), pid, Vec::new(), None, required));
                        radios.len() - 1
                    }
                };
                let export = safe_name(&s(it, "export").unwrap_or_default(), &format!("Choice{}", radios[idx].2.len() + 1));
                let (cx, cy, rr) = (w / 2.0, h / 2.0, (w.min(h) / 2.0 - 0.8).max(1.0));
                let k = 0.5523 * rr;
                let circle = |r0: f64, kk: f64| {
                    format!(
                        "{} {} m {} {} {} {} {} {} c {} {} {} {} {} {} c {} {} {} {} {} {} c {} {} {} {} {} {} c ",
                        n(cx + r0), n(cy),
                        n(cx + r0), n(cy + kk), n(cx + kk), n(cy + r0), n(cx), n(cy + r0),
                        n(cx - kk), n(cy + r0), n(cx - r0), n(cy + kk), n(cx - r0), n(cy),
                        n(cx - r0), n(cy - kk), n(cx - kk), n(cy - r0), n(cx), n(cy - r0),
                        n(cx + kk), n(cy - r0), n(cx + r0), n(cy - kk), n(cx + r0), n(cy)
                    )
                };
                let ring = format!("q 1 1 1 rg 0.55 0.6 0.68 RG 1 w {}B Q\n", circle(rr, k));
                let dot = format!("{}q 0.1 0.1 0.1 rg {}f Q\n", ring, circle(rr * 0.5, k * 0.5));
                let on_id = form_xobject(inc, w, h, dot, None);
                let off_id = form_xobject(inc, w, h, ring, None);
                let mut ap_n = Dictionary::new();
                ap_n.set(export.as_bytes().to_vec(), on_id);
                ap_n.set("Off", off_id);
                d.set("Parent", radios[idx].1);
                d.set("AS", Object::Name(if checked { export.as_bytes().to_vec() } else { b"Off".to_vec() }));
                d.set("AP", dictionary! { "N" => ap_n });
                mk.set("CA", Object::string_literal("l"));
                d.set("MK", mk.clone());
                let id = inc.new_document.add_object(d);
                radios[idx].2.push(Object::Reference(id));
                if checked {
                    radios[idx].3 = Some(export);
                }
                widgets.push((page, id));
                continue;
            }
            "dropdown" => {
                let opts: Vec<String> = it.get("options").and_then(|o| serde_json::from_value(o.clone()).ok()).unwrap_or_default();
                let val = s(it, "value").unwrap_or_default();
                flags |= 1 << 17; // combo
                d.set("FT", "Ch");
                d.set("T", pdf_text(&unique(&s(it, "name").unwrap_or_else(|| "Dropdown".into()))));
                d.set("Opt", Object::Array(opts.iter().map(|o| pdf_text(o)).collect()));
                d.set("DA", Object::string_literal(da.clone()));
                let mut content = border_ops(w, h);
                // small arrow at the right
                content.push_str(&format!("q 0.35 0.4 0.47 rg {} {} m {} {} l {} {} l f Q\n", n(w - 12.0), n(h / 2.0 + 2.5), n(w - 5.0), n(h / 2.0 + 2.5), n(w - 8.5), n(h / 2.0 - 2.5)));
                if !val.is_empty() {
                    d.set("V", pdf_text(&val));
                    d.set("DV", pdf_text(&val));
                    content.push_str(&format!("/Tx BMC q BT /Helv {} Tf 0 g 3 {} Td {} Tj ET Q EMC\n", n(size), n((h - size * 0.72) / 2.0), winansi_escaped(&val)));
                }
                let ap = form_xobject(inc, w, h, content, Some(helv));
                d.set("AP", dictionary! { "N" => ap });
            }
            "listbox" => {
                let opts: Vec<String> = it.get("options").and_then(|o| serde_json::from_value(o.clone()).ok()).unwrap_or_default();
                let val = s(it, "value").unwrap_or_default();
                let sel = opts.iter().position(|o| *o == val);
                d.set("FT", "Ch");
                d.set("T", pdf_text(&unique(&s(it, "name").unwrap_or_else(|| "List".into()))));
                d.set("Opt", Object::Array(opts.iter().map(|o| pdf_text(o)).collect()));
                d.set("DA", Object::string_literal(da.clone()));
                d.set("TI", 0);
                let lh = size * 1.25;
                let mut content = border_ops(w, h);
                content.push_str(&format!("/Tx BMC q 1 1 {} {} re W n\n", n(w - 2.0), n(h - 2.0)));
                if let Some(i) = sel {
                    d.set("V", pdf_text(&val));
                    d.set("DV", pdf_text(&val));
                    d.set("I", Object::Array(vec![Object::Integer(i as i64)]));
                    content.push_str(&format!("0.6 0.757 0.855 rg 1 {} {} {} re f\n", n(h - 2.0 - lh * (i as f64 + 1.0)), n(w - 2.0), n(lh)));
                }
                content.push_str(&format!("BT /Helv {} Tf 0 g 3 {} Td\n", n(size), n(h - 2.0 - lh + size * 0.3)));
                for (i, o) in opts.iter().enumerate() {
                    if i > 0 {
                        content.push_str(&format!("0 {} Td\n", n(-lh)));
                    }
                    content.push_str(&format!("{} Tj\n", winansi_escaped(o)));
                }
                content.push_str("ET Q EMC\n");
                let ap = form_xobject(inc, w, h, content, Some(helv));
                d.set("AP", dictionary! { "N" => ap });
            }
            "button" => {
                let caption = s(it, "caption").filter(|c| !c.trim().is_empty()).unwrap_or_else(|| "Button".into());
                flags = 1 << 16; // push button: keeps no value, so never required/read-only
                d.set("FT", "Btn");
                d.set("T", pdf_text(&unique(&s(it, "name").unwrap_or_else(|| "Button".into()))));
                d.set("DA", Object::string_literal(da.clone()));
                d.set("H", "P");
                if !bo(it, "printable") {
                    d.set("F", 0); // shown on screen, left out of printouts
                }
                mk.set("BG", arr(&[0.9, 0.91, 0.94]));
                mk.set("CA", pdf_text(&caption));
                let tw = helv_text_width(&caption, size);
                let content = format!(
                    "q 0.9 0.91 0.94 rg 0 0 {} {} re f 0.55 0.6 0.68 RG 1 w 0.5 0.5 {} {} re S Q\nq BT /Helv {} Tf 0.1 0.12 0.16 rg {} {} Td {} Tj ET Q\n",
                    n(w), n(h), n(w - 1.0), n(h - 1.0), n(size), n(((w - tw) / 2.0).max(2.0)), n((h - size * 0.72) / 2.0), winansi_escaped(&caption)
                );
                let ap = form_xobject(inc, w, h, content, Some(helv));
                d.set("AP", dictionary! { "N" => ap });
                if let Some(act) = button_action(it, pages) {
                    d.set("A", act);
                }
            }
            "signature" => {
                d.set("FT", "Sig");
                d.set("T", pdf_text(&unique(&s(it, "name").unwrap_or_else(|| "Signature".into()))));
                let content = format!("q 0.97 0.98 1 rg 0 0 {} {} re f 0.55 0.6 0.68 RG 1 w [3 2] 0 d 0.5 0.5 {} {} re S Q\n", n(w), n(h), n(w - 1.0), n(h - 1.0));
                let ap = form_xobject(inc, w, h, content, None);
                d.set("AP", dictionary! { "N" => ap });
            }
            _ => {
                let val = s(it, "value").unwrap_or_default();
                let multiline = bo(it, "multiline");
                if multiline {
                    flags |= 1 << 12;
                }
                d.set("FT", "Tx");
                d.set("T", pdf_text(&unique(&s(it, "name").unwrap_or_else(|| "Text".into()))));
                d.set("DA", Object::string_literal(da.clone()));
                let align = match s(it, "align").as_deref() {
                    Some("center") => 1,
                    Some("right") => 2,
                    _ => 0,
                };
                if align != 0 {
                    d.set("Q", align);
                }
                // Simple calculation and number format, written as the standard
                // Acrobat form scripts so other PDF apps work them out as well.
                let mut aa = Dictionary::new();
                let sources: Vec<String> = it.get("calcFields").and_then(|o| serde_json::from_value(o.clone()).ok()).unwrap_or_default();
                let op = match s(it, "calc").as_deref() {
                    Some("sum") => Some("SUM"),
                    Some("product") => Some("PRD"),
                    Some("average") => Some("AVG"),
                    Some("min") => Some("MIN"),
                    Some("max") => Some("MAX"),
                    _ => None,
                };
                if let (Some(op), false) = (op, sources.is_empty()) {
                    let list = sources.iter().map(|x| js_quote(x)).collect::<Vec<_>>().join(", ");
                    aa.set("C", js_action(&format!("AFSimple_Calculate(\"{op}\", new Array({list}));")));
                    flags |= 1; // worked out, not typed
                    is_calc = true;
                }
                if let Some(dec) = it.get("decimals").and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|x| x.parse().ok()))).filter(|d| *d <= 10) {
                    aa.set("F", js_action(&format!("AFNumber_Format({dec}, 1, 0, 0, \"\", true);")));
                    aa.set("K", js_action(&format!("AFNumber_Keystroke({dec}, 1, 0, 0, \"\", true);")));
                }
                if !aa.is_empty() {
                    d.set("AA", aa);
                }
                let mut content = border_ops(w, h);
                if !val.is_empty() {
                    d.set("V", pdf_text(&val));
                    d.set("DV", pdf_text(&val));
                    let y = if multiline { h - size - 2.0 } else { (h - size * 0.72) / 2.0 };
                    let first = val.lines().next().unwrap_or("");
                    let tw = helv_text_width(first, size);
                    let x = match align {
                        1 => ((w - tw) / 2.0).max(3.0),
                        2 => (w - tw - 3.0).max(3.0),
                        _ => 3.0,
                    };
                    content.push_str(&format!("/Tx BMC q BT /Helv {} Tf 0 g {} {} Td {} Tj ET Q EMC\n", n(size), n(x), n(y), winansi_escaped(first)));
                } else {
                    content.push_str("/Tx BMC EMC\n");
                }
                let ap = form_xobject(inc, w, h, content, Some(helv));
                d.set("AP", dictionary! { "N" => ap });
            }
        }
        if flags != 0 {
            d.set("Ff", flags);
        }
        d.set("MK", mk);
        let id = inc.new_document.add_object(d);
        fields.push(Object::Reference(id));
        if is_calc {
            calc_order.push(Object::Reference(id));
        }
        widgets.push((page, id));
    }
    for (group, pid, kids, default, required) in radios {
        let name = unique(&group);
        let mut parent = dictionary! {
            "FT" => "Btn",
            "Ff" => (1i64 << 15) | (1 << 14) | ((required as i64) << 1),
            "T" => pdf_text(&name),
            "Kids" => Object::Array(kids),
            "V" => Object::Name(default.clone().unwrap_or_else(|| "Off".into()).into_bytes()),
        };
        parent.set("DV", Object::Name(default.clone().unwrap_or_else(|| "Off".into()).into_bytes()));
        inc.new_document.objects.insert(pid, Object::Dictionary(parent));
        fields.push(Object::Reference(pid));
    }
    acro.set("Fields", Object::Array(fields));
    if !calc_order.is_empty() {
        acro.set("CO", Object::Array(calc_order));
    }
    let acro_id = inc.new_document.add_object(acro);
    inc.opt_clone_object_to_new_document(catalog_id)?;
    inc.new_document.get_dictionary_mut(catalog_id)?.set("AcroForm", acro_id);
    Ok(widgets)
}

/// Link annotation (web address or page jump) for an overlay item of type "link".
pub fn build_link(item: &Value, m: &Mat, page_ref: ObjectId, pages: &BTreeMap<u32, ObjectId>) -> Option<Dictionary> {
    let r = rect(item, "rect")?;
    let ub = m.invert().map_rect(r.bounds());
    let mut d = dictionary! {
        "Type" => "Annot",
        "Subtype" => "Link",
        "Rect" => arr(&ub),
        "Border" => Object::Array(vec![0.into(), 0.into(), 0.into()]),
        "F" => 4,
        "P" => page_ref,
        "H" => "I",
    };
    let url = s(item, "url").filter(|u| !u.trim().is_empty());
    if let Some(u) = url {
        d.set("A", dictionary! { "Type" => "Action", "S" => "URI", "URI" => Object::string_literal(u.trim().to_string()) });
    } else {
        let target = item.get("target").and_then(|t| t.as_i64()).unwrap_or(0);
        let tp = pages.get(&((target + 1) as u32))?;
        d.set("Dest", Object::Array(vec![Object::Reference(*tp), Object::Name(b"XYZ".to_vec()), Object::Null, Object::Null, Object::Null]));
    }
    if let Some(id) = s(item, "id") {
        d.set("NM", Object::string_literal(id));
    }
    let mut stored = item.clone();
    if let Some(o) = stored.as_object_mut() {
        o.remove("page");
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(&stored).ok()?);
    d.set(CHILL_KEY, Object::string_literal(b64));
    Some(d)
}

/// Replace the document outline (bookmarks). Items: [{title, page, children:[...]}]
pub fn write_outline(inc: &mut IncrementalDocument, outline: &[Value], pages: &BTreeMap<u32, ObjectId>) -> Result<()> {
    let catalog_id = inc.get_prev_documents().trailer.get(b"Root")?.as_reference()?;
    inc.opt_clone_object_to_new_document(catalog_id)?;
    if outline.is_empty() {
        inc.new_document.get_dictionary_mut(catalog_id)?.remove(b"Outlines");
        return Ok(());
    }
    let root_id = inc.new_document.new_object_id();
    // returns (ids of this level, total descendants)
    fn level(inc: &mut IncrementalDocument, items: &[Value], parent: ObjectId, pages: &BTreeMap<u32, ObjectId>, depth: u32) -> (Vec<ObjectId>, i64) {
        let ids: Vec<ObjectId> = items.iter().map(|_| inc.new_document.new_object_id()).collect();
        let mut total = 0i64;
        for (k, it) in items.iter().enumerate() {
            let title = it.get("title").and_then(|t| t.as_str()).unwrap_or("Bookmark");
            let mut d = dictionary! { "Title" => pdf_text(title), "Parent" => parent };
            if k > 0 {
                d.set("Prev", ids[k - 1]);
            }
            if k + 1 < ids.len() {
                d.set("Next", ids[k + 1]);
            }
            let page = it.get("page").and_then(|p| p.as_i64()).unwrap_or(-1);
            if let Some(pr) = pages.get(&((page + 1) as u32)) {
                d.set("Dest", Object::Array(vec![Object::Reference(*pr), Object::Name(b"XYZ".to_vec()), Object::Null, Object::Null, Object::Null]));
            }
            let kids: Vec<Value> = it.get("children").and_then(|c| c.as_array().cloned()).unwrap_or_default();
            total += 1;
            if !kids.is_empty() && depth < 12 {
                let (cids, cnt) = level(inc, &kids, ids[k], pages, depth + 1);
                d.set("First", cids[0]);
                d.set("Last", *cids.last().unwrap());
                d.set("Count", -cnt); // collapsed by default
            }
            inc.new_document.objects.insert(ids[k], Object::Dictionary(d));
        }
        (ids, total)
    }
    let (ids, _) = level(inc, outline, root_id, pages, 0);
    let root = dictionary! { "Type" => "Outlines", "First" => ids[0], "Last" => *ids.last().ok_or_else(|| anyhow!("empty outline"))?, "Count" => ids.len() as i64 };
    inc.new_document.objects.insert(root_id, Object::Dictionary(root));
    inc.new_document.get_dictionary_mut(catalog_id)?.set("Outlines", root_id);
    Ok(())
}
