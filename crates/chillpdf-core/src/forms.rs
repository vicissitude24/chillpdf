//! Interactive AcroForm filling through PDFium's form-fill environment, so field
//! appearances are regenerated exactly like a desktop viewer would.
//! Author: Jorge Maravilla

use crate::engine::Engine;
use crate::ffi::*;
use anyhow::{bail, Result};
use serde::Serialize;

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
        unsafe { b.FPDFPage_CloseAnnot(a) };
        res?;
        self.touch(doc);
        Ok(())
    }
}
