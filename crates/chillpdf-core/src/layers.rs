//! PDF layers (optional content groups): list them and show or hide them on screen.
//!
//! Hiding a layer is a view setting, like in Acrobat: the document itself is not
//! changed. Pages are drawn from a second, read-only copy of the document whose
//! default layer configuration says which layers are off. That copy is rebuilt only
//! when the document or the choice of hidden layers changes.
//! Author: Jorge Maravilla

use crate::engine::Engine;
use crate::ffi::*;
use anyhow::{anyhow, Result};
use lopdf::{Dictionary, Document, Object, ObjectId};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};

pub struct LayerView {
    pub hidden: BTreeSet<usize>,
    handle: FPDF_DOCUMENT,
    _data: Vec<u8>,
    pages: HashMap<i32, FPDF_PAGE>,
    /// document revision the copy was made from (u64::MAX = not built yet)
    revision: u64,
}

#[derive(Serialize, Clone, Debug)]
pub struct Layer {
    pub idx: usize,
    pub name: String,
    /// visible when the file is opened
    pub default_on: bool,
    /// visible right now in ChillPDF
    pub visible: bool,
    pub locked: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct LayerNode {
    /// index into `layers`, or none for a label that only groups other layers
    pub idx: Option<usize>,
    pub label: String,
    pub children: Vec<LayerNode>,
}

#[derive(Serialize, Clone, Debug)]
pub struct LayerList {
    pub layers: Vec<Layer>,
    pub tree: Vec<LayerNode>,
}

pub(crate) fn text_string(o: &Object) -> String {
    match o {
        Object::String(b, _) => {
            if b.starts_with(&[0xFE, 0xFF]) {
                let u: Vec<u16> = b[2..].chunks(2).filter(|c| c.len() == 2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                String::from_utf16_lossy(&u)
            } else if b.starts_with(&[0xEF, 0xBB, 0xBF]) {
                String::from_utf8_lossy(&b[3..]).into_owned()
            } else {
                b.iter().map(|c| *c as char).collect()
            }
        }
        Object::Name(n) => String::from_utf8_lossy(n).into_owned(),
        _ => String::new(),
    }
}

fn deref<'a>(doc: &'a Document, o: &'a Object) -> &'a Object {
    match o {
        Object::Reference(id) => doc.get_object(*id).unwrap_or(o),
        _ => o,
    }
}

fn oc_properties(doc: &Document) -> Option<(ObjectId, Dictionary)> {
    let cat_id = doc.trailer.get(b"Root").ok()?.as_reference().ok()?;
    let cat = doc.get_object(cat_id).ok()?.as_dict().ok()?;
    let ocp = deref(doc, cat.get(b"OCProperties").ok()?).as_dict().ok()?.clone();
    Some((cat_id, ocp))
}

fn refs(doc: &Document, o: Option<&Object>) -> Vec<ObjectId> {
    match o.map(|o| deref(doc, o)) {
        Some(Object::Array(a)) => a.iter().filter_map(|x| x.as_reference().ok()).collect(),
        _ => Vec::new(),
    }
}

fn read_list(doc: &Document) -> Option<(Vec<ObjectId>, LayerList)> {
    let (_, ocp) = oc_properties(doc)?;
    let ocgs = refs(doc, ocp.get(b"OCGs").ok());
    if ocgs.is_empty() {
        return None;
    }
    let d = ocp.get(b"D").ok().map(|o| deref(doc, o)).and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default();
    let base_off = d.get(b"BaseState").ok().and_then(|o| o.as_name().ok()).map(|n| n == b"OFF").unwrap_or(false);
    let on: BTreeSet<ObjectId> = refs(doc, d.get(b"ON").ok()).into_iter().collect();
    let off: BTreeSet<ObjectId> = refs(doc, d.get(b"OFF").ok()).into_iter().collect();
    let locked: BTreeSet<ObjectId> = refs(doc, d.get(b"Locked").ok()).into_iter().collect();
    let mut layers = Vec::new();
    for (i, id) in ocgs.iter().enumerate() {
        let name = doc.get_object(*id).ok().and_then(|o| o.as_dict().ok()).and_then(|g| g.get(b"Name").ok()).map(text_string).unwrap_or_default();
        let default_on = if base_off { on.contains(id) } else { !off.contains(id) };
        layers.push(Layer { idx: i, name: if name.trim().is_empty() { format!("Layer {}", i + 1) } else { name }, default_on, visible: default_on, locked: locked.contains(id) });
    }
    let index: HashMap<ObjectId, usize> = ocgs.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let mut seen = BTreeSet::new();
    fn walk(doc: &Document, arr: &[Object], index: &HashMap<ObjectId, usize>, seen: &mut BTreeSet<usize>, depth: usize) -> Vec<LayerNode> {
        let mut out: Vec<LayerNode> = Vec::new();
        if depth > 16 {
            return out;
        }
        for o in arr {
            match o {
                Object::Reference(id) => {
                    if let Some(i) = index.get(id) {
                        if seen.insert(*i) {
                            out.push(LayerNode { idx: Some(*i), label: String::new(), children: Vec::new() });
                        }
                    } else if let Ok(Object::Array(a)) = doc.get_object(*id) {
                        let kids = walk(doc, a, index, seen, depth + 1);
                        attach(&mut out, kids, a);
                    }
                }
                Object::Array(a) => {
                    let kids = walk(doc, a, index, seen, depth + 1);
                    attach(&mut out, kids, a);
                }
                _ => {}
            }
        }
        out
    }
    /// A nested array is either the children of the layer just before it, or a
    /// labelled group when it starts with a text string.
    fn attach(out: &mut Vec<LayerNode>, kids: Vec<LayerNode>, a: &[Object]) {
        if let Some(Object::String(..)) = a.first() {
            out.push(LayerNode { idx: None, label: text_string(&a[0]), children: kids });
        } else if let Some(last) = out.last_mut().filter(|l| l.idx.is_some() && l.children.is_empty()) {
            last.children = kids;
        } else {
            out.extend(kids);
        }
    }
    let mut tree = match d.get(b"Order").ok().map(|o| deref(doc, o)) {
        Some(Object::Array(a)) => walk(doc, a, &index, &mut seen, 0),
        _ => Vec::new(),
    };
    // layers that the order list leaves out still get a row
    for l in &layers {
        if !seen.contains(&l.idx) {
            tree.push(LayerNode { idx: Some(l.idx), label: String::new(), children: Vec::new() });
        }
    }
    Some((ocgs, LayerList { layers, tree }))
}

/// Same document with a default configuration in which exactly `hidden` are off.
fn with_hidden(bytes: &[u8], hidden: &BTreeSet<usize>) -> Result<Vec<u8>> {
    let mut doc = Document::load_mem(bytes)?;
    let (cat_id, mut ocp) = oc_properties(&doc).ok_or_else(|| anyhow!("This PDF has no layers"))?;
    let ocgs = refs(&doc, ocp.get(b"OCGs").ok());
    let mut d = ocp.get(b"D").ok().map(|o| deref(&doc, o)).and_then(|o| o.as_dict().ok()).cloned().unwrap_or_default();
    let (mut on, mut off) = (Vec::new(), Vec::new());
    for (i, id) in ocgs.iter().enumerate() {
        if hidden.contains(&i) {
            off.push(Object::Reference(*id));
        } else {
            on.push(Object::Reference(*id));
        }
    }
    d.set("BaseState", Object::Name(b"ON".to_vec()));
    d.set("ON", Object::Array(on));
    d.set("OFF", Object::Array(off));
    // automatic states (by zoom, print, language…) would override the choice
    d.remove(b"AS");
    ocp.set("D", Object::Dictionary(d));
    // other configurations are not needed for drawing
    ocp.remove(b"Configs");
    if let Ok(cat) = doc.get_object_mut(cat_id).and_then(|o| o.as_dict_mut()) {
        cat.set("OCProperties", Object::Dictionary(ocp));
    }
    let mut out = Vec::new();
    doc.save_to(&mut out)?;
    Ok(out)
}

impl Engine {
    fn plain_bytes(&mut self, id: u32) -> Result<Vec<u8>> {
        let b = self.b;
        let d = self.doc(id)?;
        save_to_vec(b, d.handle, FPDF_REMOVE_SECURITY)
    }

    /// The document's layers with their current visibility in ChillPDF.
    pub fn layers_list(&mut self, id: u32) -> Result<LayerList> {
        let bytes = self.plain_bytes(id)?;
        let Some((_, mut list)) = Document::load_mem(&bytes).ok().and_then(|doc| read_list(&doc)) else {
            return Ok(LayerList { layers: Vec::new(), tree: Vec::new() });
        };
        if let Some(v) = self.layer_views.get(&id) {
            for l in list.layers.iter_mut() {
                l.visible = !v.hidden.contains(&l.idx);
            }
        }
        Ok(list)
    }

    /// Choose which layers are hidden on screen (by index in the layer list).
    pub fn layers_set(&mut self, id: u32, hidden: BTreeSet<usize>) -> Result<()> {
        self.doc(id)?;
        self.drop_layer_view(id);
        self.layer_views.insert(id, LayerView { hidden, handle: std::ptr::null_mut(), _data: Vec::new(), pages: HashMap::new(), revision: u64::MAX });
        Ok(())
    }

    pub(crate) fn drop_layer_view(&mut self, id: u32) {
        if let Some(v) = self.layer_views.remove(&id) {
            self.close_view(v);
        }
    }

    fn close_view(&self, v: LayerView) {
        unsafe {
            for p in v.pages.values() {
                self.b.FPDF_ClosePage(*p);
            }
            if !v.handle.is_null() {
                self.b.FPDF_CloseDocument(v.handle);
            }
        }
    }

    /// The page to draw on screen: from the layer view when layers are hidden.
    pub(crate) fn view_page(&mut self, id: u32, index: i32) -> Result<Option<FPDF_PAGE>> {
        let rev = self.doc(id)?.revision;
        let Some(v) = self.layer_views.get(&id) else { return Ok(None) };
        if v.hidden.is_empty() {
            return Ok(None);
        }
        if v.revision != rev || v.handle.is_null() {
            let hidden = v.hidden.clone();
            let bytes = self.plain_bytes(id)?;
            let data = with_hidden(&bytes, &hidden)?;
            let handle = unsafe { self.b.FPDF_LoadMemDocument64(&data, None) };
            if handle.is_null() {
                return Ok(None);
            }
            if let Some(old) = self.layer_views.remove(&id) {
                self.close_view(old);
            }
            self.layer_views.insert(id, LayerView { hidden, handle, _data: data, pages: HashMap::new(), revision: rev });
        }
        let b = self.b;
        let v = self.layer_views.get_mut(&id).unwrap();
        if let Some(p) = v.pages.get(&index) {
            return Ok(Some(*p));
        }
        let p = unsafe { b.FPDF_LoadPage(v.handle, index) };
        if p.is_null() {
            return Ok(None);
        }
        v.pages.insert(index, p);
        Ok(Some(p))
    }
}
