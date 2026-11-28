use chillpdf_core::{engine::*, redact::*, security::*, sign::*};
fn main() -> anyhow::Result<()> {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let data: std::path::PathBuf = "/tmp/claude-0/out/data".into();
    let out = std::path::Path::new("/tmp/claude-0/out");
    let mut e = Engine::new(&root.join("vendor/pdfium/linux-x64/lib/libpdfium.so"), root.join("src-tauri/resources"), data.clone())?;
    // --- redaction of email + an image region
    let d = e.open_path(root.join("testdata/sample.pdf").to_str().unwrap(), None)?;
    let hits = chillpdf_core::text::find_regex(&mut e, d.id, chillpdf_core::text::pattern("email").unwrap(), true)?;
    let mut marks: Vec<Mark> = hits.iter().flat_map(|m| m.rects.iter().map(move |r| Mark { page: m.page, rect: *r })).collect();
    marks.push(Mark { page: 0, rect: chillpdf_core::ffi::VRect { x: 72.0, y: 240.0, w: 60.0, h: 40.0 } }); // part of green rect (path)
    let rep = e.apply_redactions(d.id, &marks, &RedactOpts { fill: None, label: Some("REDACTED".into()), rasterize: false })?;
    println!("redact report: {:?}", rep);
    let red = e.save_bytes(d.id, false)?;
    std::fs::write(out.join("redacted.pdf"), &red)?;
    let img = e.render(d.id, 0, 1.5, None, RenderOpts::default())?;
    std::fs::write(out.join("redacted.png"), encode_png(&img)?)?;
    // --- encrypt / decrypt
    let enc = encrypt(&red, &EncryptOpts { user_password: "open123".into(), owner_password: "".into(), allow_print: true, allow_print_hq: true, allow_copy: false, allow_modify: false, allow_annotate: true, allow_fill_forms: true, allow_assemble: false, allow_accessibility: true, encrypt_metadata: true })?;
    std::fs::write(out.join("encrypted.pdf"), &enc)?;
    match e.open_bytes(enc.clone(), "enc.pdf", None, None) { Err(err) => println!("open w/o pw -> {err}"), Ok(_) => println!("ERROR opened without password") }
    let de = e.open_bytes(enc.clone(), "enc.pdf", None, Some("open123".into()))?;
    println!("opened with pw: pages={} encrypted={} perms={:#x}", de.pages.len(), de.encrypted, de.permissions);
    // does PDFium keep encryption on save?
    let resaved = e.save_bytes(de.id, false)?;
    println!("pdfium resave keeps /Encrypt: {}", resaved.windows(8).any(|w| w == b"/Encrypt"));
    let plain = decrypt(&enc, "open123")?;
    std::fs::write(out.join("decrypted.pdf"), &plain)?;
    // --- digital ID + sign + verify
    let id = create_id(&data, "Jorge Maravilla", "jorge@example.com", "", "PH", "secret123", 3)?;
    println!("digital id: {} {} self_signed={}", id.name, id.not_after, id.self_signed);
    let sigimg = { let mut im = image::RgbaImage::new(300, 100); for x in 20..280 { let y = (50.0 + 30.0*((x as f64)/25.0).sin()) as u32; for t in 0..4 { im.put_pixel(x, y+t, image::Rgba([10,30,120,255])); } } let mut b = Vec::new(); image::DynamicImage::ImageRgba8(im).write_to(&mut std::io::Cursor::new(&mut b), image::ImageFormat::Png)?; base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b) };
    let m = e.page_info(d.id, 0)?.m;
    let mut opts = SignOpts { reason: Some("I approve this document".into()), location: Some("Bacolod City".into()), page: Some(0), rect: Some(chillpdf_core::ffi::VRect { x: 330.0, y: 700.0, w: 220.0, h: 70.0 }), image: Some(sigimg), show_name: true, show_date: true, show_reason: true, ..Default::default() };
    opts.matrix = Some(m);
    let signed = sign(&data, &red, &id.id, "secret123", &opts)?;
    std::fs::write(out.join("signed.pdf"), &signed)?;
    for r in verify(&data, &signed)? { println!("verify: signer={} integrity={} sig={} whole={} trusted={} err={:?}", r.signer, r.integrity_ok, r.signature_ok, r.covers_whole_file, r.trusted, r.error); }
    // tamper test: append bytes
    let mut tampered = signed.clone(); let n = tampered.len(); tampered[n/3] ^= 0x01;
    for r in verify(&data, &tampered)? { println!("tampered: integrity={} sig={}", r.integrity_ok, r.signature_ok); }
    // second signature on top (incremental) keeps the first valid
    let signed2 = sign(&data, &signed, &id.id, "secret123", &SignOpts { reason: Some("Second approval".into()), ..Default::default() })?;
    std::fs::write(out.join("signed2.pdf"), &signed2)?;
    for r in verify(&data, &signed2)? { println!("signed2: field={} integrity={} sig={} whole={}", r.field, r.integrity_ok, r.signature_ok, r.covers_whole_file); }
    Ok(())
}
