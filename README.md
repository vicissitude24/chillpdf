# ChillPDF

**Author:** Jorge Maravilla · Version 1.0.0

ChillPDF is a fast PDF viewer and editor for **Windows** and **Android** built from one codebase. Most work happens on your device; Google Drive is contacted only when you use a Drive feature.

- **Engine:** Rust with Google's PDFium for rendering and editing, lopdf for annotations, encryption and signing, and RustCrypto.
- **App shell:** Tauri 2. Uses WebView2 on Windows and Android System WebView on phones, so the installers are small and the app starts quickly.

---

## Features (v1)

| Area | What you get |
|---|---|
| **View** | Fast native rendering with sharp zoom at any level. Continuous scroll, fit width/page, pinch and Ctrl+wheel zoom. Night mode, thumbnails, bookmarks, links, search (match case / whole word), read aloud, tabs for several documents. |
| **Comment** | Highlight, underline, strikeout and squiggly (drag over text). Pen, marker, rectangle, ellipse, line, arrow, text box, sticky note, stamps (built-in, custom, or with your name and date), eraser, comment list. All saved as **standard PDF annotations** that Acrobat and PDFelement show correctly. ChillPDF can re-edit them later. |
| **Edit (1:1)** | Click any paragraph (or single line) and retype it in place; the paragraph **re-wraps inside its original width** and the content below makes room. **Find & replace** across the document. ChillPDF keeps the **original embedded font, size, colour and position**. If that font lacks a character you type, it uses the same font installed on the PC, or a metric-compatible one (Carlito = Calibri, Liberation = Arial/Times/Courier). You can also move or delete text, move/resize/replace/extract images, recolour graphics, and add text (Montserrat by default) or images. Plus whiteout, watermark, header & footer, page numbers, Bates numbering, and file attachments. |
| **Fill & Sign** | Fill AcroForm fields (text, checkbox, radio, dropdown, list box); calculated totals update as you type and form buttons work. Text, ✓ ✗ • marks and dates. Handwritten signatures and initials (draw, type with script fonts, or upload with background removal), saved in your signature library. |
| **Digital signatures** | Create a self-signed RSA-2048 Digital ID or import a `.p12`/`.pfx` (RSA or ECDSA P-256/P-384) from a certificate authority. Signatures are CMS/PKCS#7 detached SHA-256 (with signing-certificate-v2) and can show your handwritten signature. Certification signatures (DocMDP) are supported. On Windows you can also sign with a certificate from the **Windows certificate store, a smart card or USB token** (the key never leaves the card). Optional **trusted timestamp** from any RFC 3161 server and **long-term validation (LTV)**: proof that the certificate was not revoked is stored in the file, so the signature can still be checked after the certificate expires. Signatures can be verified, including tamper detection, the timestamp, and whether later changes were made. You can manage trusted certificates and export your certificate or a backup. |
| **Protect** | Password protection with **AES-256 (PDF 2.0, revision 6)** and permissions (print, copy, edit, comment, forms, assemble). Remove security. **True redaction**: marked text, image pixels and graphics are removed from the file, not just covered. You can mark areas, mark text, or use **Search & redact** with personal-data patterns (email, phone, PH TIN/SSS/PhilSys, SG NRIC, cards, IBAN, IP addresses…). Sanitize removes metadata, JavaScript, attachments and hidden data. Flatten. |
| **Forms** | **Create forms**: place text fields, checkboxes, radio groups, dropdowns, list boxes, buttons and signature fields, set names, tooltips, required/read-only and defaults. Text fields can be **worked out** from others (sum, product, average, smallest, largest); buttons can clear the form, print, open a link, go to a page or send the form. Save, and they are immediately fillable in ChillPDF, Acrobat and browsers. List and delete existing fields. |
| **Links & bookmarks** | Add web, e-mail and page links over any area. Add, rename, reorder, nest and delete bookmarks in the side panel. |
| **Compare** | Open two versions side by side: changed, removed and added words are highlighted, pages are matched even when pages were inserted, and "Mark changes" writes the differences into your document as highlights and notes. |
| **Batch** | Apply watermark, page numbers, OCR, compression, flattening, sanitizing and AES-256 password protection to many PDFs in one run. Save a set of operations as a named **sequence** and reuse it. Originals are never modified. |
| **Pages** | Organizer with drag-to-reorder and multi-select. Rotate, delete, duplicate, insert blank, insert from file, extract, split (every N pages, ranges, halves), merge, crop, N-up. |
| **Convert** | OCR on the device: the built-in Windows OCR engine on PC, Google ML Kit on Android. It adds an invisible, searchable text layer, or turns the scan into **real, editable text**. **PDF → Word** (flowing, editable text with tables and pictures), **PDF → Excel** (tables become rows and columns with real numbers) and **PDF → PowerPoint** (editable text boxes over the page picture), all on the device. **PDF/A-2b** archive copies with a built-in check. Compress (downsample/re-encode images plus lossless optimisation). Export pages to images or text. Images → PDF. |
| **Scan** | Windows: the standard scan dialog for **flatbed and document-feeder scanners** (WIA), plus **TWAIN** for older scanners (experimental). Android: camera document scanner with edge detection and multi-page capture (ML Kit). |
| **CAD drawings** | Open **DXF** floor plans on PC and phone, and **DWG** on Windows (with the free ODA File Converter). The plan becomes a sharp vector PDF page; **hide or show CAD layers** (walls, furniture, dimensions, text…) in the **Layers** panel, which also works for any PDF that has layers. Measure in the drawing's own units, mark it up, and save it as a normal PDF. Step by step: [`docs/CAD-DRAWINGS.md`](docs/CAD-DRAWINGS.md). |
| **Google Drive** | Browse, open and save PDFs in a **ChillPDF** folder. Office → PDF and PDF → Word (Google's converter, includes OCR). Signature library sync through a hidden app folder. Request a signature by sharing through Drive. |

See [`docs/FEATURES.md`](docs/FEATURES.md) for the comparison with Acrobat and PDFelement, including what is **not** in v1.

---

## Install

### Windows 10/11
Run `ChillPDF_1.0.0_x64-setup.exe` from the GitHub Actions or Release artifacts. It installs for the current user, so no admin rights are needed, and registers ChillPDF as a handler for `.pdf` files.

The installer is not code-signed, so the browser and Windows SmartScreen warn about it: choose *Keep*, then *More info → Run anyway*. [`docs/CODE-SIGNING.md`](docs/CODE-SIGNING.md) explains how to remove the warning with a certificate.

### Android 8.0+
Install `app-universal-release.apk` or the arm64 APK. You'll need to allow "Install unknown apps" for your browser or file manager. Google Play services are required for the camera scanner, OCR and Drive sign-in.

---

## Google Drive (one-time setup)
ChillPDF uses **your own** Google Cloud project, so no third party ever gets access to your Drive. Follow [`docs/GOOGLE-SETUP.md`](docs/GOOGLE-SETUP.md); it takes about 10 minutes.

---

## Build from source

Prerequisites: Rust (stable), Node 22, and for Android the SDK + NDK 28 + Java 21.

```bash
npm ci
# PDFium binary (chromium/8125) from https://github.com/bblanchon/pdfium-binaries
#   Windows: src-tauri/resources/pdfium/pdfium.dll
#   Android: src-tauri/gen/android/app/src/main/jniLibs/<abi>/libpdfium.so
npx tauri build                                   # Windows installer
npx tauri android build --apk --target aarch64    # Android APK
```

Development in a desktop browser against the real engine:

```bash
npm run build && cargo run -p chillpdf-dev        # http://127.0.0.1:8787
```

CI (`.github/workflows/build.yml`) builds both platforms on every push. Repository secrets:

| Secret | Purpose |
|---|---|
| `ANDROID_KEYSTORE_BASE64` | `base64 -w0 chillpdf-release.jks`. Keeps APK updates signed with the same key |
| `ANDROID_KEYSTORE_PASSWORD` | keystore and key password |
| `CHILLPDF_GOOGLE_CLIENT_ID` / `CHILLPDF_GOOGLE_CLIENT_SECRET` | optional; bakes your Desktop OAuth client into the Windows build |
| `WINDOWS_SIGN_PFX_BASE64` / `WINDOWS_SIGN_PFX_PASSWORD` | optional; code-signs the Windows build (see `docs/CODE-SIGNING.md`) |

## Architecture

```
crates/chillpdf-core   Rust engine: PDFium FFI, text layer, 1:1 object editing, annotations,
                       forms, pages, true redaction, AES-256, digital signatures, OCR layer,
                       Word/Excel/PowerPoint export, PDF/A
crates/chillpdf-dev    HTTP bridge to run the same UI in a browser (testing)
crates/chillpdf-twain  Small Windows helper (built 64-bit and 32-bit) that talks to TWAIN scanner drivers
src-tauri              Tauri shell: page-image protocol, dialogs, Drive, Windows OCR/WIA,
                       Android plugin (Kotlin): SAF, ML Kit scanner/OCR, share, print, TTS, Google auth
src/                   UI (vanilla JS, one codebase for desktop ribbon + mobile bottom bar)
```

Licences of bundled components are in [`THIRD-PARTY-NOTICES.md`](THIRD-PARTY-NOTICES.md).
