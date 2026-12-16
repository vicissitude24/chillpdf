//! JSON command dispatcher shared by the Tauri app (desktop & Android) and the HTTP
//! development bridge. Commands that produce files write them to an `out` path.
//! Author: Jorge Maravilla

use crate::engine::{Engine, RenderOpts};
use crate::ffi::VRect;
use anyhow::{anyhow, bail, Result};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::path::Path;

fn arg<T: DeserializeOwned>(a: &Value, k: &str) -> Result<T> {
    let v = a.get(k).ok_or_else(|| anyhow!("Missing argument '{k}'"))?;
    serde_json::from_value(v.clone()).map_err(|e| anyhow!("Bad argument '{k}': {e}"))
}
fn opt<T: DeserializeOwned>(a: &Value, k: &str) -> Option<T> {
    a.get(k).filter(|v| !v.is_null()).and_then(|v| serde_json::from_value(v.clone()).ok())
}

fn write_out(path: &str, bytes: &[u8]) -> Result<Value> {
    if let Some(parent) = Path::new(path).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(path, bytes).map_err(|e| anyhow!("Unable to write {path}: {e}"))?;
    Ok(json!({ "path": path, "size": bytes.len() }))
}

fn data_or_path(a: &Value) -> Result<Vec<u8>> {
    if let Some(p) = opt::<String>(a, "path") {
        return std::fs::read(&p).map_err(|e| anyhow!("Cannot read {p}: {e}"));
    }
    if let Some(d) = opt::<String>(a, "data") {
        let b64 = d.split(',').next_back().unwrap_or(&d);
        return Ok(base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64.trim())?);
    }
    bail!("Provide 'path' or 'data'")
}

pub fn call(e: &mut Engine, cmd: &str, a: &Value) -> Result<Value> {
    let doc = || -> Result<u32> { arg(a, "doc") };
    let page = || -> Result<i32> { arg(a, "page") };
    Ok(match cmd {
        "ping" => json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") }),
        // ---------- documents
        "open" => {
            let info = e.open_path(&arg::<String>(a, "path")?, opt(a, "password"))?;
            let items = crate::annots::take_imported(info.id);
            json!({ "info": info, "items": items })
        }
        "close" => {
            e.close(doc()?)?;
            json!(null)
        }
        "info" => json!(e.info(doc()?)?),
        "page_info" => json!(e.page_info(doc()?, page()?)?),
        "undo" => json!({ "done": e.undo(doc()?)?, "info": e.info(doc()?)? }),
        "redo" => json!({ "done": e.redo(doc()?)?, "info": e.info(doc()?)? }),
        // ---------- text
        "runs" => json!(crate::text::runs(e, doc()?, page()?)?),
        "page_text" => json!(crate::text::page_text(e, doc()?, page()?)?),
        "doc_text" => {
            let d = doc()?;
            let n = e.page_count(d)?;
            let mut s = String::new();
            for p in 0..n {
                s.push_str(&crate::text::page_text(e, d, p)?);
                s.push_str("\n\x0c\n");
            }
            if let Some(out) = opt::<String>(a, "out") {
                write_out(&out, s.as_bytes())?
            } else {
                json!(s)
            }
        }
        "char_rects" => json!(crate::text::char_rects(e, doc()?, page()?, arg(a, "i")?, arg(a, "n")?)?),
        "search" => json!(crate::text::search(e, doc()?, &arg::<String>(a, "q")?, opt(a, "case").unwrap_or(false), opt(a, "word").unwrap_or(false), opt(a, "max").unwrap_or(2000))?),
        "find_pattern" => {
            let re = match opt::<String>(a, "pattern") {
                Some(p) => crate::text::pattern(&p).ok_or_else(|| anyhow!("Unknown pattern {p}"))?.to_string(),
                None => arg::<String>(a, "regex")?,
            };
            json!(crate::text::find_regex(e, doc()?, &re, opt(a, "ci").unwrap_or(true))?)
        }
        // ---------- object editing (1:1 edit)
        "objects" => json!(e.list_objects(doc()?, page()?)?),
        "text_lines" => json!(e.text_lines(doc()?, page()?)?),
        "edit_text" => json!(e.edit_text_line(doc()?, page()?, &arg::<Vec<i32>>(a, "ids")?, &arg::<String>(a, "text")?, &opt(a, "style").unwrap_or_default())?),
        "paragraphs" => json!(e.text_paragraphs(doc()?, page()?)?),
        "edit_paragraph" => json!(e.edit_paragraph(doc()?, page()?, &arg::<Vec<Vec<i32>>>(a, "lines")?, &arg::<String>(a, "text")?, &opt(a, "style").unwrap_or_default())?),
        "replace_text" => {
            let only = match (opt::<i32>(a, "page"), opt::<crate::ffi::VRect>(a, "rect")) {
                (Some(p), Some(r)) => Some((p, r)),
                _ => None,
            };
            json!(e.replace_text(doc()?, &arg::<String>(a, "q")?, &arg::<String>(a, "with")?, opt(a, "case").unwrap_or(false), opt(a, "word").unwrap_or(false), only)?)
        }
        "ocr_editable" => {
            let d = doc()?;
            let n = e.page_count(d)?;
            let pages: Vec<i32> = opt(a, "pages").unwrap_or_else(|| (0..n).collect());
            json!({ "lines": e.ocr_make_editable(d, &pages, opt(a, "family"))? })
        }
        "add_text" => {
            e.add_text(
                doc()?,
                page()?,
                arg(a, "x")?,
                arg(a, "y")?,
                &arg::<String>(a, "text")?,
                &opt::<String>(a, "family").unwrap_or_else(|| "Montserrat".into()),
                opt(a, "size").unwrap_or(12.0),
                &opt::<String>(a, "color").unwrap_or_else(|| "#000000".into()),
                opt(a, "bold").unwrap_or(false),
                opt(a, "italic").unwrap_or(false),
                true,
            )?;
            json!(null)
        }
        "move_objects" => {
            e.move_objects(doc()?, page()?, &arg::<Vec<i32>>(a, "ids")?, arg(a, "dx")?, arg(a, "dy")?)?;
            json!(null)
        }
        "resize_objects" => {
            e.resize_objects(doc()?, page()?, &arg::<Vec<i32>>(a, "ids")?, arg(a, "from")?, arg(a, "to")?)?;
            json!(null)
        }
        "delete_objects" => {
            e.delete_objects(doc()?, page()?, &arg::<Vec<i32>>(a, "ids")?)?;
            json!(null)
        }
        "recolor_objects" => {
            e.recolor_objects(doc()?, page()?, &arg::<Vec<i32>>(a, "ids")?, &arg::<String>(a, "color")?, opt(a, "stroke").unwrap_or(false))?;
            json!(null)
        }
        "add_image" => {
            let bytes = data_or_path(a)?;
            e.add_image(doc()?, page()?, arg::<VRect>(a, "rect")?, &bytes, true)?;
            json!(null)
        }
        "replace_image" => {
            let bytes = data_or_path(a)?;
            e.replace_image(doc()?, page()?, arg(a, "idx")?, &bytes)?;
            json!(null)
        }
        "extract_image" => write_out(&arg::<String>(a, "out")?, &e.extract_image(doc()?, page()?, arg(a, "idx")?)?)?,
        "fonts" => json!(e.fonts().families()),
        // ---------- forms
        "fields" => json!(e.form_fields(doc()?, page()?)?),
        "set_field" => {
            let d = doc()?;
            e.set_field(d, page()?, arg(a, "annot")?, opt::<String>(a, "value").as_deref(), opt(a, "checked"))?;
            let calcs: Vec<crate::forms::Calc> = opt(a, "calcs").unwrap_or_default();
            json!(e.recalc(d, &calcs)?)
        }
        "form_logic" => json!(e.form_logic(doc()?)?),
        "press_button" => {
            let d = doc()?;
            e.press_button(d, page()?, arg(a, "annot")?)?;
            let calcs: Vec<crate::forms::Calc> = opt(a, "calcs").unwrap_or_default();
            json!(e.recalc(d, &calcs)?)
        }
        "delete_field" => {
            e.delete_field(doc()?, page()?, arg(a, "annot")?)?;
            json!(null)
        }
        // Replace the live document with a saved file (after a save that changed structure).
        "reload" => {
            let d = doc()?;
            let bytes = std::fs::read(arg::<String>(a, "path")?)?;
            e.replace_bytes(d, bytes)?;
            let info = e.info(d)?;
            let dd = e.doc(d)?;
            dd.undo.clear();
            dd.redo.clear();
            dd.modified = false;
            dd.had_signatures = info.signatures > 0;
            json!(e.info(d)?)
        }
        // ---------- pages
        "insert_blank" => {
            e.insert_blank(doc()?, arg(a, "at")?, opt(a, "w").unwrap_or(595.28), opt(a, "h").unwrap_or(841.89))?;
            json!(e.info(doc()?)?)
        }
        "delete_pages" => {
            e.delete_pages(doc()?, &arg::<Vec<i32>>(a, "pages")?)?;
            json!(e.info(doc()?)?)
        }
        "move_pages" => {
            e.move_pages(doc()?, &arg::<Vec<i32>>(a, "pages")?, arg(a, "dest")?)?;
            json!(e.info(doc()?)?)
        }
        "reorder" => {
            e.reorder(doc()?, &arg::<Vec<i32>>(a, "order")?)?;
            json!(e.info(doc()?)?)
        }
        "rotate_pages" => {
            e.rotate_pages(doc()?, &arg::<Vec<i32>>(a, "pages")?, arg(a, "delta")?)?;
            json!(e.info(doc()?)?)
        }
        "duplicate_pages" => {
            e.duplicate_pages(doc()?, &arg::<Vec<i32>>(a, "pages")?)?;
            json!(e.info(doc()?)?)
        }
        "insert_file" => {
            let bytes = std::fs::read(arg::<String>(a, "path")?)?;
            e.insert_from(doc()?, arg(a, "at")?, &bytes, opt::<String>(a, "password").as_deref(), &opt::<Vec<i32>>(a, "pages").unwrap_or_default())?;
            json!(e.info(doc()?)?)
        }
        "crop" => {
            e.crop_pages(doc()?, &arg::<Vec<i32>>(a, "pages")?, arg(a, "rect")?)?;
            json!(e.info(doc()?)?)
        }
        "extract_pages" => write_out(&arg::<String>(a, "out")?, &e.extract_pages(doc()?, &arg::<Vec<i32>>(a, "pages")?)?)?,
        "split" => {
            let ranges: Vec<(i32, i32)> = arg(a, "ranges")?;
            let dir: String = arg(a, "out_dir")?;
            let base: String = opt(a, "base").unwrap_or_else(|| "part".into());
            let parts = e.split(doc()?, &ranges)?;
            let mut files = Vec::new();
            for (k, bytes) in parts.iter().enumerate() {
                let p = Path::new(&dir).join(format!("{base}-{:02}.pdf", k + 1));
                files.push(write_out(&p.to_string_lossy(), bytes)?);
            }
            json!(files)
        }
        "n_up" => write_out(&arg::<String>(a, "out")?, &e.n_up(doc()?, opt(a, "w").unwrap_or(841.89), opt(a, "h").unwrap_or(595.28), opt(a, "nx").unwrap_or(2), opt(a, "ny").unwrap_or(1))?)?,
        "merge" => {
            let inputs: Vec<Value> = arg(a, "inputs")?;
            let mut v = Vec::new();
            for i in inputs {
                let p: String = arg(&i, "path")?;
                v.push((std::fs::read(&p).map_err(|e| anyhow!("{p}: {e}"))?, opt::<String>(&i, "password")));
            }
            write_out(&arg::<String>(a, "out")?, &e.merge(&v)?)?
        }
        "images_to_pdf" => {
            let paths: Vec<String> = arg(a, "paths")?;
            let imgs: Vec<Vec<u8>> = paths.iter().map(std::fs::read).collect::<std::io::Result<_>>()?;
            let id = e.images_to_pdf(&imgs, opt(a, "page_size"), opt(a, "dpi").unwrap_or(200.0), opt(a, "margin").unwrap_or(0.0))?;
            if let Some(name) = opt::<String>(a, "name") {
                e.doc(id)?.name = name;
            }
            json!({ "info": e.info(id)?, "items": [] })
        }
        "cad_open" => {
            let path: String = arg(a, "path")?;
            let data = std::fs::read(&path).map_err(|err| anyhow::anyhow!("Cannot read {path}: {err}"))?;
            let stem = std::path::Path::new(&opt::<String>(a, "name").unwrap_or_else(|| path.clone()))
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Drawing".into());
            let fonts = {
                let fi = e.fonts();
                let pick1 = |fam: &str| fi.pick(fam, false, false).map(|f| std::path::PathBuf::from(&f.path));
                let pick = |fams: &str| fams.split(',').find_map(|f| pick1(f));
                crate::cad::CadFonts {
                    sans: pick("liberationsans,arimo,arial"),
                    serif: pick("liberationserif,tinos,timesnewroman"),
                    mono: pick("liberationmono,cousine,couriernew"),
                    fallback: pick("dejavusans,arialunicodems,segoeui,arial,notosans,roboto"),
                    cjk: pick("ipagothic,ipapgothic,msgothic,yugothic,microsoftyahei,simsun,malgungothic,notosanscjkjp,notosanscjksc,notosanscjk,droidsansfallback"),
                }
            };
            let opts = crate::cad::CadOpts { title: stem.clone(), author: opt::<String>(a, "author").unwrap_or_default(), fonts };
            let (pdf, cad) = crate::cad::dxf_to_pdf(&data, &opts)?;
            let info = e.open_bytes(pdf, &format!("{stem}.pdf"), None, None)?;
            let id = info.id;
            e.doc(id)?.modified = true;
            json!({ "info": e.info(id)?, "items": [], "cad": cad })
        }
        "layers_list" => json!(e.layers_list(doc()?)?),
        "layers_set" => {
            e.layers_set(doc()?, arg(a, "hidden")?)?;
            json!(null)
        }
        "new_blank" => {
            let id = e.new_document(&opt::<String>(a, "name").unwrap_or_else(|| "Untitled.pdf".into()))?;
            e.insert_blank(id, 0, opt(a, "w").unwrap_or(595.28), opt(a, "h").unwrap_or(841.89))?;
            e.doc(id)?.undo.clear();
            json!({ "info": e.info(id)?, "items": [] })
        }
        // ---------- protect
        "redact" => json!(e.apply_redactions(doc()?, &arg::<Vec<crate::redact::Mark>>(a, "marks")?, &opt(a, "opts").unwrap_or_default())?),
        "watermark" => {
            e.watermark(doc()?, &arg(a, "opts")?)?;
            json!(null)
        }
        "header_footer" => {
            e.header_footer(doc()?, &arg(a, "opts")?)?;
            json!(null)
        }
        "compress" => {
            let (changed, total) = e.compress_images(doc()?, opt(a, "dpi").unwrap_or(150.0), opt(a, "quality").unwrap_or(75), opt(a, "grayscale").unwrap_or(false))?;
            json!({ "changed": changed, "images": total })
        }
        // ---------- save / export
        "export" => {
            let opts: crate::export::ExportOpts = opt(a, "opts").unwrap_or_default();
            let mut bytes = e.export(doc()?, &opts)?;
            if opt(a, "optimize").unwrap_or(false) {
                bytes = crate::export::optimize(&bytes)?;
            }
            if let Some(sign) = a.get("sign").filter(|v| !v.is_null()) {
                let id: String = arg(sign, "id")?;
                let mut so: crate::sign::SignOpts = opt(sign, "opts").unwrap_or_default();
                so.font = e.fonts().pick("liberationsans", false, false).map(|f| f.path.clone()).and_then(|p| std::fs::read(p).ok());
                if let Some(p) = so.page {
                    so.matrix = Some(e.page_info(doc()?, p)?.m);
                }
                let http = e.http.take();
                let signed = if opt::<String>(sign, "source").as_deref() == Some("system") {
                    match e.signer.take() {
                        Some(ext) => {
                            let r = crate::sign::sign_external(ext.as_ref(), &bytes, &id, &so, http.as_deref());
                            e.signer = Some(ext);
                            r
                        }
                        None => Err(anyhow!("Certificates from the system store are only available on Windows")),
                    }
                } else {
                    let pw: String = arg(sign, "password")?;
                    crate::sign::sign(&e.data_dir, &bytes, &id, &pw, &so, http.as_deref())
                };
                e.http = http;
                bytes = signed?;
            }
            let out: String = arg(a, "out")?;
            let res = write_out(&out, &bytes)?;
            if opt(a, "mark_saved").unwrap_or(true) {
                let d = doc()?;
                if let Ok(dd) = e.doc(d) {
                    dd.modified = false;
                    dd.path = Some(out.clone());
                    dd.name = Path::new(&out).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                }
            }
            res
        }
        "optimize_file" => {
            let src = std::fs::read(arg::<String>(a, "path")?)?;
            write_out(&arg::<String>(a, "out")?, &crate::export::optimize(&src)?)?
        }
        "verify" => {
            let d = doc()?;
            let bytes = if let Some(p) = opt::<String>(a, "path") { std::fs::read(p)? } else { e.doc(d)?.bytes().to_vec() };
            json!(crate::sign::verify(&e.data_dir, &bytes)?)
        }
        // ---------- digital IDs
        "ids_list" => json!(crate::sign::list_ids(&e.data_dir)),
        // certificates with a private key in the operating system's store (Windows)
        "system_ids" => match &e.signer {
            Some(ext) => json!({ "available": true, "ids": ext.list()? }),
            None => json!({ "available": false, "ids": [] }),
        },
        "can_timestamp" => json!(e.http.is_some()),
        "id_create" => json!(crate::sign::create_id(
            &e.data_dir,
            &arg::<String>(a, "name")?,
            &opt::<String>(a, "email").unwrap_or_default(),
            &opt::<String>(a, "org").unwrap_or_default(),
            &opt::<String>(a, "country").unwrap_or_default(),
            &arg::<String>(a, "password")?,
            opt(a, "years").unwrap_or(5)
        )?),
        "id_import" => json!(crate::sign::import_id(&e.data_dir, &std::fs::read(arg::<String>(a, "path")?)?, &arg::<String>(a, "password")?)?),
        "id_delete" => {
            crate::sign::delete_id(&e.data_dir, &arg::<String>(a, "id")?)?;
            json!(null)
        }
        "id_export" => write_out(&arg::<String>(a, "out")?, &crate::sign::export_id(&e.data_dir, &arg::<String>(a, "id")?)?)?,
        "cert_export" => write_out(&arg::<String>(a, "out")?, &crate::sign::export_cert(&e.data_dir, &arg::<String>(a, "id")?, &arg::<String>(a, "password")?)?)?,
        "cert_trust" => json!(crate::sign::trust_cert(&e.data_dir, &std::fs::read(arg::<String>(a, "path")?)?)?),
        // ---------- OCR
        "ocr" => {
            let d = doc()?;
            let n = e.page_count(d)?;
            let pages: Vec<i32> = opt(a, "pages").unwrap_or_else(|| (0..n).collect());
            let lang: String = opt(a, "lang").unwrap_or_default();
            let skip = opt(a, "skip_text").unwrap_or(true);
            let engine = e.ocr.take().unwrap_or_else(|| Box::new(crate::ocr::TesseractCli));
            let r = e.ocr_pages(d, &pages, engine.as_ref(), &lang, skip);
            e.ocr = Some(engine);
            json!({ "words": r? })
        }
        "ocr_words" => json!({ "words": e.apply_ocr_words(doc()?, page()?, &arg::<Vec<crate::ocr::OcrWord>>(a, "words")?, arg(a, "scale")?)? }),
        "render_to_file" => {
            let scale: f64 = opt(a, "scale").unwrap_or(crate::ocr::OCR_SCALE);
            let img = e.render(doc()?, page()?, scale, None, RenderOpts { annotations: opt(a, "annotations").unwrap_or(true), forms: true, grayscale: false, print: true, layers: true })?;
            let fmt: String = opt(a, "format").unwrap_or_else(|| "png".into());
            let bytes = if fmt == "jpg" || fmt == "jpeg" { crate::engine::encode_jpeg(&img, opt(a, "quality").unwrap_or(90))? } else { crate::engine::encode_png(&img)? };
            let mut r = write_out(&arg::<String>(a, "out")?, &bytes)?;
            r["width"] = json!(img.w);
            r["height"] = json!(img.h);
            r
        }
        "export_xlsx" => {
            let d = doc()?;
            let n = e.page_count(d)?;
            let pages: Vec<i32> = opt(a, "pages").unwrap_or_else(|| (0..n).collect());
            json!(crate::office::export_xlsx(e, d, &pages, &arg::<String>(a, "out")?, &opt(a, "opts").unwrap_or_default())?)
        }
        "export_docx" => {
            let d = doc()?;
            let n = e.page_count(d)?;
            let pages: Vec<i32> = opt(a, "pages").unwrap_or_else(|| (0..n).collect());
            json!(crate::word::export_docx(e, d, &pages, &arg::<String>(a, "out")?, &opt(a, "opts").unwrap_or_default())?)
        }
        "pdfa_convert" => {
            let (bytes, res) = e.pdfa_convert(doc()?, &opt(a, "opts").unwrap_or_default())?;
            let mut v = json!(res);
            let w = write_out(&arg::<String>(a, "out")?, &bytes)?;
            v["path"] = w["path"].clone();
            v["size"] = w["size"].clone();
            v
        }
        "pdfa_check" => json!(e.pdfa_check(doc()?)?),
        "export_pptx" => {
            let d = doc()?;
            let n = e.page_count(d)?;
            let pages: Vec<i32> = opt(a, "pages").unwrap_or_else(|| (0..n).collect());
            let opts: crate::office::PptxOpts = match opt(a, "opts") {
                Some(o) => o,
                None => serde_json::from_value(json!({}))?,
            };
            json!(crate::office::export_pptx(e, d, &pages, &arg::<String>(a, "out")?, &opts)?)
        }
        "export_images" => {
            let d = doc()?;
            let n = e.page_count(d)?;
            let pages: Vec<i32> = opt(a, "pages").unwrap_or_else(|| (0..n).collect());
            let dpi: f64 = opt(a, "dpi").unwrap_or(150.0);
            let fmt: String = opt(a, "format").unwrap_or_else(|| "png".into());
            let dir: String = arg(a, "out_dir")?;
            let base: String = opt(a, "base").unwrap_or_else(|| "page".into());
            let mut files = Vec::new();
            for p in pages {
                let img = e.render(d, p, dpi / 72.0, None, RenderOpts { print: true, ..Default::default() })?;
                let (bytes, ext) = if fmt == "jpg" { (crate::engine::encode_jpeg(&img, 90)?, "jpg") } else { (crate::engine::encode_png(&img)?, "png") };
                let path = Path::new(&dir).join(format!("{base}-{:03}.{ext}", p + 1));
                files.push(write_out(&path.to_string_lossy(), &bytes)?);
            }
            json!(files)
        }
        // ---------- navigation & extras
        "outline" => json!(e.outline(doc()?)?),
        "links" => json!(e.links(doc()?, page()?)?),
        "attachments" => json!(e.attachments(doc()?)?),
        "attachment_save" => write_out(&arg::<String>(a, "out")?, &e.attachment_bytes(doc()?, arg(a, "index")?)?)?,
        "attachment_add" => {
            let p: String = arg(a, "path")?;
            let name = opt::<String>(a, "name").unwrap_or_else(|| Path::new(&p).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into()));
            e.add_attachment(doc()?, &name, &std::fs::read(&p)?)?;
            json!(null)
        }
        "attachment_delete" => {
            e.delete_attachment(doc()?, arg(a, "index")?)?;
            json!(null)
        }
        _ => bail!("Unknown command '{cmd}'"),
    })
}

/// Render helper used by the shells' image endpoints.
pub fn render(e: &mut Engine, doc: u32, page: i32, scale: f64, clip: Option<(i32, i32, i32, i32)>, annotations: bool) -> Result<crate::engine::Rgba> {
    e.render(doc, page, scale.clamp(0.05, 12.0), clip, RenderOpts { annotations, layers: true, ..Default::default() })
}
