use chillpdf_core::{engine::*, objects::TextStyle};
use std::collections::HashMap;
fn main() -> anyhow::Result<()> {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut e = Engine::new(&root.join("vendor/pdfium/linux-x64/lib/libpdfium.so"), root.join("src-tauri/resources"), "/tmp/claude-0/out/data".into())?;
    let out = std::path::Path::new("/tmp/claude-0/out");
    let info = e.open_path(root.join("testdata/sample.pdf").to_str().unwrap(), None)?;
    println!("pages={} enc={} form={} meta={:?}", info.pages.len(), info.encrypted, info.has_form, info.meta);
    for i in 0..3 { println!("page{} {:?}", i, e.page_info(info.id, i)?); }
    let t = std::time::Instant::now();
    let img = e.render(info.id, 0, 2.0, None, RenderOpts::default())?;
    println!("render {}x{} in {:?}", img.w, img.h, t.elapsed());
    std::fs::write(out.join("p0.png"), encode_png(&img)?)?;
    let runs = chillpdf_core::text::runs(&mut e, info.id, 0)?;
    println!("runs: {} first={:?}", runs.len(), runs.iter().take(3).map(|r| (&r.t, r.x as i32, r.y as i32)).collect::<Vec<_>>());
    let lines = e.text_lines(info.id, 0)?;
    for l in &lines { println!("line {:?} '{}' font={} size={:.1} color={}", l.ids, l.text, l.font.name, l.size, l.color); }
    // 1:1 edit keeping font (chars exist in subset)
    let l = lines.iter().find(|l| l.text.starts_with("The quick")).unwrap();
    let r = e.edit_text_line(info.id, 0, &l.ids, "The quick brown cat jumps over the lazy fox.", &TextStyle::default())?;
    println!("edit1 {:?}", r);
    let lines = e.text_lines(info.id, 0)?;
    let l = lines.iter().find(|l| l.text.starts_with("Invoice")).unwrap();
    let r = e.edit_text_line(info.id, 0, &l.ids, "Invoice total: PHP 99,999.00 — Zürich Ñ ₱", &TextStyle::default())?;
    println!("edit2 {:?}", r);
    e.add_text(info.id, 0, 72.0, 300.0, "Added with Montserrat\nSecond line", "Montserrat", 14.0, "#c62828", false, false, true)?;
    e.add_text(info.id, 2, 50.0, 100.0, "Upright on rotated page", "Montserrat", 16.0, "#1565c0", true, false, true)?;
    let img = e.render(info.id, 0, 2.0, None, RenderOpts::default())?;
    std::fs::write(out.join("p0_edit.png"), encode_png(&img)?)?;
    let img = e.render(info.id, 2, 1.5, None, RenderOpts::default())?;
    std::fs::write(out.join("p2_edit.png"), encode_png(&img)?)?;
    let found = chillpdf_core::text::search(&mut e, info.id, "confidential", false, false, 50)?;
    println!("search: {:?}", found.iter().map(|m| (m.page, m.rects.len())).collect::<Vec<_>>());
    let pii = chillpdf_core::text::find_regex(&mut e, info.id, chillpdf_core::text::pattern("email").unwrap(), true)?;
    println!("emails: {:?}", pii.iter().map(|m| &m.text).collect::<Vec<_>>());
    let bytes = e.save_bytes(info.id, false)?;
    // annotations via lopdf
    let items: Vec<serde_json::Value> = serde_json::from_str(r##"[
      {"id":"a1","type":"highlight","page":0,"color":"#ffeb3b","quads":[{"x":72,"y":95,"w":250,"h":16}]},
      {"id":"a2","type":"rect","page":0,"color":"#d32f2f","width":2,"rect":{"x":300,"y":250,"w":150,"h":80}},
      {"id":"a3","type":"ellipse","page":0,"color":"#1976d2","fill":"#bbdefb","width":1.5,"rect":{"x":300,"y":350,"w":150,"h":80}},
      {"id":"a4","type":"arrow","page":0,"color":"#388e3c","width":2,"points":[[100,500],[250,450]]},
      {"id":"a5","type":"ink","page":0,"color":"#6a1b9a","width":3,"paths":[[[80,600],[120,620],[160,590],[200,640]]]},
      {"id":"a6","type":"freetext","page":0,"color":"#000000","size":11,"fill":"#fff9c4","border":"#f9a825","text":"Please review this section before signing. Thanks!","rect":{"x":320,"y":560,"w":180,"h":50}},
      {"id":"a7","type":"note","page":0,"color":"#ffd54f","contents":"Sticky note text","rect":{"x":520,"y":100,"w":20,"h":20}},
      {"id":"a8","type":"stamp","page":0,"color":"#2e7d32","label":"APPROVED","sub":"Jorge Maravilla 28-Nov-2026","rect":{"x":360,"y":680,"w":180,"h":60}},
      {"id":"a9","type":"stamp","page":2,"color":"#c62828","label":"CONFIDENTIAL","rect":{"x":300,"y":200,"w":200,"h":50}},
      {"id":"a10","type":"underline","page":1,"color":"#e53935","quads":[{"x":72,"y":45,"w":200,"h":16}]}
    ]"##)?;
    let mut mats = HashMap::new();
    for p in 0..3 { mats.insert(p, e.page_info(info.id, p)?.m); }
    let mut meta = HashMap::new(); meta.insert("Author".to_string(), "Jorge Maravilla".to_string());
    let annotated = chillpdf_core::annots::write_annotations(bytes, &items, &mats, "Jorge Maravilla", &meta, None)?;
    std::fs::write(out.join("annotated.pdf"), &annotated)?;
    let i2 = e.open_bytes(annotated, "annotated.pdf", None, None)?;
    let imported = chillpdf_core::annots::take_imported(i2.id);
    println!("reopened: imported {} items (should be 10)", imported.len());
    Ok(())
}
