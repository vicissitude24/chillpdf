//! Interactive AcroForm filling through PDFium's form-fill environment, so field
//! appearances are regenerated exactly like a desktop viewer would.
//! Author: Jorge Maravilla

use crate::engine::Engine;
use crate::ffi::*;
use anyhow::{anyhow, bail, Result};
use lopdf::{Dictionary, Document, Object, ObjectId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Serialize, Debug)]
pub struct Field {
    /// annotation index on the page (stable until the page changes)
    pub annot: i32,
    pub name: String,
    pub kind: &'static str,
    pub rect: VRect,
    pub value: String,
    pub checked: bool,
    pub options: Vec<String>,
    pub export: String,
    pub readonly: bool,
    pub required: bool,
    pub multiline: bool,
    pub password: bool,
    pub tooltip: String,
}

/// A field whose value is worked out from other fields (Acrobat "simple calculation").
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Calc {
    pub target: String,
    /// SUM, PRD, AVG, MIN or MAX
    pub op: String,
    pub sources: Vec<String>,
    #[serde(default)]
    pub decimals: Option<u32>,
    /// pages holding the target and its source fields
    #[serde(default)]
    pub pages: Vec<i32>,
}

/// What a push button does when pressed.
#[derive(Serialize, Debug, Default, Clone)]
pub struct ButtonAction {
    /// reset, print, uri, goto, submit, named, script or other
    pub kind: &'static str,
    pub url: Option<String>,
    pub page: Option<i32>,
    pub name: Option<String>,
}

#[derive(Serialize, Debug, Default)]
pub struct FormLogic {
    /// in the order the form says they must be worked out
    pub calcs: Vec<Calc>,
    pub buttons: BTreeMap<String, ButtonAction>,
    /// scripts in the form that ChillPDF does not run
    pub scripts: usize,
}

#[derive(Serialize, Debug, Default)]
pub struct Recalc {
    /// field name -> new value
    pub values: BTreeMap<String, String>,
    pub pages: Vec<i32>,
}

fn js_of(doc: &Document, action: Option<&Object>) -> Option<String> {
    let d = deref_dict(doc, action?)?;
    if d.get(b"S").ok()?.as_name().ok()? != b"JavaScript" {
        return None;
    }
    match deref(doc, d.get(b"JS").ok()?) {
        Object::String(..) => lopdf::decode_text_string(deref(doc, d.get(b"JS").ok()?)).ok(),
        Object::Stream(st) => Some(String::from_utf8_lossy(&st.decompressed_content().unwrap_or_else(|_| st.content.clone())).into_owned()),
        _ => None,
    }
}

fn deref<'a>(doc: &'a Document, o: &'a Object) -> &'a Object {
    let mut o = o;
    for _ in 0..8 {
        match o {
            Object::Reference(id) => match doc.get_object(*id) {
                Ok(x) => o = x,
                Err(_) => break,
            },
            _ => break,
        }
    }
    o
}

fn deref_dict<'a>(doc: &'a Document, o: &'a Object) -> Option<&'a Dictionary> {
    match deref(doc, o) {
        Object::Dictionary(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}

/// `AFSimple_Calculate("SUM", new Array("a", "b"));` -> (SUM, [a, b])
pub fn parse_simple_calc(js: &str) -> Option<(String, Vec<String>)> {
    let re = regex::Regex::new(r#"AFSimple_Calculate\s*\(\s*"([A-Za-z]+)"\s*,\s*new\s+Array\s*\(((?:\s*"(?:[^"\\]|\\.)*"\s*,?)*)\s*\)\s*\)"#).ok()?;
    let c = re.captures(js)?;
    let op = c.get(1)?.as_str().to_ascii_uppercase();
    if !["SUM", "PRD", "AVG", "MIN", "MAX"].contains(&op.as_str()) {
        return None;
    }
    let item = regex::Regex::new(r#""((?:[^"\\]|\\.)*)""#).ok()?;
    let names: Vec<String> = item
        .captures_iter(c.get(2)?.as_str())
        .map(|m| {
            let raw = &m[1];
            let mut out = String::new();
            let mut esc = false;
            for ch in raw.chars() {
                if esc {
                    out.push(ch);
                    esc = false;
                } else if ch == '\\' {
                    esc = true;
                } else {
                    out.push(ch);
                }
            }
            out
        })
        .collect();
    if names.is_empty() {
        return None;
    }
    Some((op, names))
}

fn number_decimals(js: &str) -> Option<u32> {
    let re = regex::Regex::new(r"AFNumber_Format\s*\(\s*(\d+)").ok()?;
    re.captures(js)?.get(1)?.as_str().parse().ok().filter(|d| *d <= 10)
}

/// Like Acrobat's AFMakeNumber: a plain number, with "," accepted as the decimal mark.
fn make_number(v: &str) -> Option<f64> {
    let t = v.trim().replace(',', ".");
    if t.is_empty() {
        return None;
    }
    t.parse::<f64>().ok().filter(|x| x.is_finite())
}

fn format_number(v: f64, decimals: Option<u32>) -> String {
    let v = (v * 1e6).round() / 1e6;
    let v = if v == 0.0 { 0.0 } else { v };
    match decimals {
        Some(d) => {
            let t = format!("{:.*}", d as usize, v);
            if t.trim_start_matches('-').chars().all(|c| c == '0' || c == '.') { t.trim_start_matches('-').to_string() } else { t }
        }
        None => format!("{v}"),
    }
}

/// Read the calculations and button actions of a form (from an unencrypted copy of the file).
pub fn form_logic(bytes: &[u8]) -> Result<FormLogic> {
    let doc = Document::load_mem(bytes).map_err(|e| anyhow!("Unable to read the form: {e}"))?;
    let mut out = FormLogic::default();
    let page_ids: Vec<ObjectId> = doc.get_pages().values().copied().collect();
    let page_index: HashMap<ObjectId, i32> = page_ids.iter().enumerate().map(|(i, id)| (*id, i as i32)).collect();

    // Full name and the dictionaries (widget first, then its parents) of a field.
    let chain_of = |id: ObjectId| -> (String, Vec<&Dictionary>) {
        let mut parts = Vec::new();
        let mut dicts = Vec::new();
        let mut cur = Some(id);
        for _ in 0..32 {
            let Some(c) = cur else { break };
            let Ok(d) = doc.get_dictionary(c) else { break };
            if let Ok(t) = d.get(b"T") {
                if let Ok(name) = lopdf::decode_text_string(deref(&doc, t)) {
                    parts.push(name);
                }
            }
            dicts.push(d);
            cur = d.get(b"Parent").ok().and_then(|p| p.as_reference().ok());
        }
        parts.reverse();
        (parts.join("."), dicts)
    };

    let mut pages_of: BTreeMap<String, BTreeSet<i32>> = BTreeMap::new();
    let mut calc_of: BTreeMap<String, (String, Vec<String>, Option<u32>)> = BTreeMap::new();
    let mut seen_scripts: BTreeSet<String> = BTreeSet::new();
    for (pi, pid) in page_ids.iter().enumerate() {
        let Ok(pd) = doc.get_dictionary(*pid) else { continue };
        let Some(Object::Array(annots)) = pd.get(b"Annots").ok().map(|a| deref(&doc, a)) else { continue };
        for a in annots {
            let Ok(aid) = a.as_reference() else { continue };
            let Ok(ad) = doc.get_dictionary(aid) else { continue };
            if ad.get(b"Subtype").ok().and_then(|x| x.as_name().ok()) != Some(b"Widget".as_slice()) {
                continue;
            }
            let (name, dicts) = chain_of(aid);
            if name.is_empty() {
                continue;
            }
            pages_of.entry(name.clone()).or_default().insert(pi as i32);
            // additional actions: on the widget or on the field above it
            let aa = dicts.iter().find_map(|d| d.get(b"AA").ok().and_then(|x| deref_dict(&doc, x)));
            if let Some(aa) = aa {
                if let Some(js) = js_of(&doc, aa.get(b"C").ok()) {
                    match parse_simple_calc(&js) {
                        Some((op, sources)) => {
                            let dec = js_of(&doc, aa.get(b"F").ok()).and_then(|f| number_decimals(&f));
                            calc_of.insert(name.clone(), (op, sources, dec));
                        }
                        None => {
                            seen_scripts.insert(format!("C:{name}"));
                        }
                    }
                }
                if js_of(&doc, aa.get(b"V").ok()).is_some() {
                    seen_scripts.insert(format!("V:{name}"));
                }
            }
            // the button's own action
            if let Some(act) = ad.get(b"A").ok().and_then(|x| deref_dict(&doc, x)) {
                let kind = act.get(b"S").ok().and_then(|x| x.as_name().ok()).unwrap_or(b"");
                let text = |key: &[u8]| act.get(key).ok().map(|o| deref(&doc, o)).and_then(|o| lopdf::decode_text_string(o).ok().or_else(|| o.as_str().ok().map(|b| String::from_utf8_lossy(b).into_owned())));
                let mut ba = ButtonAction::default();
                match kind {
                    b"ResetForm" => ba.kind = "reset",
                    b"Named" => {
                        let nm = act.get(b"N").ok().and_then(|x| x.as_name().ok()).map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
                        ba.kind = if nm == "Print" { "print" } else { "named" };
                        ba.name = Some(nm);
                    }
                    b"URI" => {
                        ba.kind = "uri";
                        ba.url = text(b"URI");
                    }
                    b"GoTo" => {
                        ba.kind = "goto";
                        if let Some(Object::Array(dest)) = act.get(b"D").ok().map(|o| deref(&doc, o)) {
                            ba.page = dest.first().and_then(|o| o.as_reference().ok()).and_then(|r| page_index.get(&r).copied());
                        }
                    }
                    b"SubmitForm" => {
                        ba.kind = "submit";
                        ba.url = match act.get(b"F").ok().map(|o| deref(&doc, o)) {
                            Some(Object::Dictionary(fs)) => fs.get(b"F").ok().map(|o| deref(&doc, o)).and_then(|o| o.as_str().ok()).map(|b| String::from_utf8_lossy(b).into_owned()),
                            Some(o @ Object::String(..)) => o.as_str().ok().map(|b| String::from_utf8_lossy(b).into_owned()),
                            _ => None,
                        };
                    }
                    b"JavaScript" => {
                        ba.kind = "script";
                        seen_scripts.insert(format!("A:{name}"));
                    }
                    _ => ba.kind = "other",
                }
                out.buttons.insert(name.clone(), ba);
            }
        }
    }
    out.scripts = seen_scripts.len();

    // Order: the form's /CO list first, then anything it left out.
    let mut order: Vec<String> = Vec::new();
    let acro = doc.catalog().ok().and_then(|c| c.get(b"AcroForm").ok()).and_then(|a| deref_dict(&doc, a));
    if let Some(Object::Array(co)) = acro.and_then(|a| a.get(b"CO").ok()).map(|o| deref(&doc, o)) {
        for r in co {
            if let Ok(id) = r.as_reference() {
                let (name, _) = chain_of(id);
                if calc_of.contains_key(&name) && !order.contains(&name) {
                    order.push(name);
                }
            }
        }
    }
    for name in calc_of.keys() {
        if !order.contains(name) {
            order.push(name.clone());
        }
    }
    for target in order {
        let (op, sources, decimals) = calc_of[&target].clone();
        let mut pages: BTreeSet<i32> = pages_of.get(&target).cloned().unwrap_or_default();
        for s in &sources {
            let prefix = format!("{s}.");
            for (n, ps) in &pages_of {
                if n == s || n.starts_with(&prefix) {
                    pages.extend(ps.iter().copied());
                }
            }
        }
        out.calcs.push(Calc { target, op, sources, decimals, pages: pages.into_iter().collect() });
    }
    Ok(out)
}

fn kind_of(t: i32) -> &'static str {
    match t {
        FIELD_PUSHBUTTON => "button",
        FIELD_CHECKBOX => "checkbox",
        FIELD_RADIO => "radio",
        FIELD_COMBO => "combo",
        FIELD_LIST => "list",
        FIELD_TEXT => "text",
        FIELD_SIGNATURE => "signature",
        _ => "unknown",
    }
}

impl Engine {
    pub fn form_fields(&mut self, doc: u32, page: i32) -> Result<Vec<Field>> {
        let info = self.page_info(doc, page)?;
        let p = self.page(doc, page)?;
        let form = self.doc(doc)?.form;
        let b = self.b;
        let mut out = Vec::new();
        if form.is_null() {
            return Ok(out);
        }
        let n = unsafe { b.FPDFPage_GetAnnotCount(p) };
        for i in 0..n {
            let a = unsafe { b.FPDFPage_GetAnnot(p, i) };
            if a.is_null() {
                continue;
            }
            if unsafe { b.FPDFAnnot_GetSubtype(a) } != ANNOT_WIDGET {
                unsafe { b.FPDFPage_CloseAnnot(a) };
                continue;
            }
            let t = unsafe { b.FPDFAnnot_GetFormFieldType(form, a) };
            let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
            unsafe { b.FPDFAnnot_GetRect(a, &mut r) };
            let rect = VRect::from_bounds(info.m.map_rect([r.left as f64, r.bottom as f64, r.right as f64, r.top as f64]));
            let name = read_wide(|buf, len| unsafe { b.FPDFAnnot_GetFormFieldName(form, a, buf as *mut _, len) });
            let value = read_wide(|buf, len| unsafe { b.FPDFAnnot_GetFormFieldValue(form, a, buf as *mut _, len) });
            let tooltip = read_wide(|buf, len| unsafe { b.FPDFAnnot_GetFormFieldAlternateName(form, a, buf as *mut _, len) });
            let export = read_wide(|buf, len| unsafe { b.FPDFAnnot_GetFormFieldExportValue(form, a, buf as *mut _, len) });
            let flags = unsafe { b.FPDFAnnot_GetFormFieldFlags(form, a) };
            let checked = (t == FIELD_CHECKBOX || t == FIELD_RADIO) && unsafe { b.FPDFAnnot_IsChecked(form, a) } != 0;
            let mut options = Vec::new();
            if t == FIELD_COMBO || t == FIELD_LIST {
                let oc = unsafe { b.FPDFAnnot_GetOptionCount(form, a) };
                for k in 0..oc.max(0) {
                    options.push(read_wide(|buf, len| unsafe { b.FPDFAnnot_GetOptionLabel(form, a, k, buf as *mut _, len) }));
                }
            }
            out.push(Field {
                annot: i,
                name,
                kind: kind_of(t),
                rect,
                value,
                checked,
                options,
                export,
                readonly: flags & 1 != 0,
                required: flags & 2 != 0,
                multiline: t == FIELD_TEXT && flags & (1 << 12) != 0,
                password: t == FIELD_TEXT && flags & (1 << 13) != 0,
                tooltip,
            });
            unsafe { b.FPDFPage_CloseAnnot(a) };
        }
        Ok(out)
    }

    /// Remove a form field's widget from a page.
    pub fn delete_field(&mut self, doc: u32, page: i32, annot: i32) -> Result<()> {
        self.checkpoint(doc)?;
        let p = self.page(doc, page)?;
        let form = self.doc(doc)?.form;
        let b = self.b;
        unsafe {
            // Tear down the form view of this page first so no stale widget object survives.
            if !form.is_null() {
                b.FORM_ForceToKillFocus(form);
                b.FORM_OnBeforeClosePage(p, form);
            }
            let ok = b.FPDFPage_RemoveAnnot(p, annot);
            if !form.is_null() {
                b.FORM_OnAfterLoadPage(p, form);
            }
            if ok == 0 {
                bail!("Unable to remove the field");
            }
        }
        self.touch(doc);
        Ok(())
    }

    /// Set a field value. Text/combo: `value`. Checkbox/radio: `checked`.
    pub fn set_field(&mut self, doc: u32, page: i32, annot: i32, value: Option<&str>, checked: Option<bool>) -> Result<()> {
        self.checkpoint(doc)?;
        self.set_field_inner(doc, page, annot, value, checked, false)?;
        self.touch(doc);
        Ok(())
    }

    /// The form's calculations and button actions, read from the live document.
    pub fn form_logic(&mut self, doc: u32) -> Result<FormLogic> {
        let b = self.b;
        let d = self.doc(doc)?;
        if d.form.is_null() {
            return Ok(FormLogic::default());
        }
        unsafe { b.FORM_ForceToKillFocus(d.form) };
        let bytes = save_to_vec(b, d.handle, FPDF_REMOVE_SECURITY)?;
        form_logic(&bytes)
    }

    /// Work out calculated fields again (no undo point: callers pair it with the change that caused it).
    pub fn recalc(&mut self, doc: u32, calcs: &[Calc]) -> Result<Recalc> {
        let mut out = Recalc::default();
        if calcs.is_empty() {
            return Ok(out);
        }
        let count = self.page_count(doc)?;
        let pages: BTreeSet<i32> = calcs.iter().flat_map(|c| c.pages.iter().copied()).filter(|p| *p >= 0 && *p < count).collect();
        struct W {
            page: i32,
            annot: i32,
            kind: &'static str,
        }
        let mut widgets: BTreeMap<String, Vec<W>> = BTreeMap::new();
        let mut values: BTreeMap<String, String> = BTreeMap::new();
        for p in &pages {
            for f in self.form_fields(doc, *p)? {
                let v = match f.kind {
                    "checkbox" | "radio" => if f.checked { Some(f.export.clone()) } else { None },
                    _ => Some(f.value.clone()),
                };
                match v {
                    Some(v) => {
                        values.entry(f.name.clone()).or_insert(v);
                    }
                    None => {
                        values.entry(f.name.clone()).or_default();
                    }
                }
                if (f.kind == "checkbox" || f.kind == "radio") && f.checked {
                    values.insert(f.name.clone(), f.export.clone());
                }
                widgets.entry(f.name.clone()).or_default().push(W { page: *p, annot: f.annot, kind: f.kind });
            }
        }
        let mut changed: BTreeSet<i32> = BTreeSet::new();
        for c in calcs {
            let mut nums: Vec<f64> = Vec::new();
            for s in &c.sources {
                let prefix = format!("{s}.");
                for (n, v) in &values {
                    if n == s || n.starts_with(&prefix) {
                        nums.push(make_number(v).unwrap_or(0.0));
                    }
                }
            }
            let res = if nums.is_empty() {
                0.0
            } else {
                match c.op.as_str() {
                    "PRD" => nums.iter().product(),
                    "AVG" => nums.iter().sum::<f64>() / nums.len() as f64,
                    "MIN" => nums.iter().cloned().fold(f64::INFINITY, f64::min),
                    "MAX" => nums.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
                    _ => nums.iter().sum(),
                }
            };
            let text = format_number(res, c.decimals);
            let Some(ws) = widgets.get(&c.target) else { continue };
            if values.get(&c.target).map(|v| v == &text).unwrap_or(false) {
                continue;
            }
            let Some(first) = ws.iter().find(|w| w.kind == "text") else { continue };
            self.set_field_inner(doc, first.page, first.annot, Some(&text), None, true)?;
            for w in ws {
                changed.insert(w.page);
            }
            values.insert(c.target.clone(), text.clone());
            out.values.insert(c.target.clone(), text);
        }
        if !changed.is_empty() {
            self.touch(doc);
        }
        out.pages = changed.into_iter().collect();
        Ok(out)
    }

    /// Press a push button: PDFium runs the actions it implements itself (reset form).
    pub fn press_button(&mut self, doc: u32, page: i32, annot: i32) -> Result<()> {
        self.checkpoint(doc)?;
        let p = self.page(doc, page)?;
        let form = self.doc(doc)?.form;
        if form.is_null() {
            bail!("This document has no form");
        }
        let b = self.b;
        let a = unsafe { b.FPDFPage_GetAnnot(p, annot) };
        if a.is_null() {
            bail!("Button not found");
        }
        unsafe {
            let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
            b.FPDFAnnot_GetRect(a, &mut r);
            let (x, y) = (((r.left + r.right) / 2.0) as f64, ((r.top + r.bottom) / 2.0) as f64);
            b.FORM_OnMouseMove(form, p, 0, x, y);
            b.FORM_OnLButtonDown(form, p, 0, x, y);
            b.FORM_OnLButtonUp(form, p, 0, x, y);
            b.FORM_ForceToKillFocus(form);
            b.FPDFPage_CloseAnnot(a);
        }
        self.touch(doc);
        Ok(())
    }

    fn set_field_inner(&mut self, doc: u32, page: i32, annot: i32, value: Option<&str>, checked: Option<bool>, force: bool) -> Result<()> {
        let p = self.page(doc, page)?;
        let form = self.doc(doc)?.form;
        if form.is_null() {
            bail!("This document has no form");
        }
        let b = self.b;
        let a = unsafe { b.FPDFPage_GetAnnot(p, annot) };
        if a.is_null() {
            bail!("Field not found");
        }
        let t = unsafe { b.FPDFAnnot_GetFormFieldType(form, a) };
        // Calculated fields are read-only for people; lift that just for this write.
        let flags = unsafe { b.FPDFAnnot_GetFormFieldFlags(form, a) };
        let lifted = force && flags & 1 != 0 && unsafe { b.FPDFAnnot_SetFormFieldFlags(form, a, flags & !1) } != 0;
        let res = (|| -> Result<()> {
            unsafe {
                match t {
                    FIELD_TEXT => {
                        if b.FORM_SetFocusedAnnot(form, a) == 0 {
                            bail!("Unable to focus field");
                        }
                        b.FORM_SelectAllText(form, p);
                        let w = wide(value.unwrap_or(""));
                        b.FORM_ReplaceSelection(form, p, w.as_ptr());
                        b.FORM_ForceToKillFocus(form);
                    }
                    FIELD_COMBO | FIELD_LIST => {
                        let v = value.unwrap_or("");
                        let oc = b.FPDFAnnot_GetOptionCount(form, a);
                        let mut idx = -1;
                        for k in 0..oc.max(0) {
                            let lbl = read_wide(|buf, len| b.FPDFAnnot_GetOptionLabel(form, a, k, buf as *mut _, len));
                            if lbl == v {
                                idx = k;
                            }
                        }
                        b.FORM_SetFocusedAnnot(form, a);
                        if idx >= 0 {
                            b.FORM_SetIndexSelected(form, p, idx, 1);
                        } else if t == FIELD_COMBO {
                            // editable combo: type the value
                            b.FORM_SelectAllText(form, p);
                            let w = wide(v);
                            b.FORM_ReplaceSelection(form, p, w.as_ptr());
                        }
                        b.FORM_ForceToKillFocus(form);
                    }
                    FIELD_CHECKBOX | FIELD_RADIO => {
                        let want = checked.unwrap_or(true);
                        let is = b.FPDFAnnot_IsChecked(form, a) != 0;
                        if want != is {
                            // Click the widget centre: PDFium toggles and updates the AP.
                            let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
                            b.FPDFAnnot_GetRect(a, &mut r);
                            let (x, y) = (((r.left + r.right) / 2.0) as f64, ((r.top + r.bottom) / 2.0) as f64);
                            b.FORM_OnMouseMove(form, p, 0, x, y);
                            b.FORM_OnLButtonDown(form, p, 0, x, y);
                            b.FORM_OnLButtonUp(form, p, 0, x, y);
                            b.FORM_ForceToKillFocus(form);
                        }
                    }
                    _ => bail!("This field type cannot be filled here"),
                }
            }
            Ok(())
        })();
        if lifted {
            unsafe { b.FPDFAnnot_SetFormFieldFlags(form, a, flags) };
        }
        unsafe { b.FPDFPage_CloseAnnot(a) };
        res?;
        Ok(())
    }
}
