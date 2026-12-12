# ChillPDF v1 — feature coverage vs Adobe Acrobat / Wondershare PDFelement

**Author:** Jorge Maravilla

Legend: ✅ implemented and tested in this build · 🟡 implemented, needs testing on your device or account · ⛔ not in v1

## Verification status
- **Tested here end to end** against the real engine, with outputs checked by independent tools (poppler `pdfsig`/`pdftotext`, `qpdf`, pypdf): viewing, annotations, 1:1 text editing, forms, true redaction, AES-256 protection, digital signing/verification, page operations, form creation, link and bookmark editing, document comparison, batch processing, and the UI in desktop and phone layouts.
- **Compiled for Windows**, but not run on Windows here: WIA scanning, Windows OCR, DPAPI, and the "Open with" / default-app registration. The CI builds the installer on a real Windows runner.
- **Built for Android**, but not run on a device here (no emulator in this environment): the ML Kit scanner and OCR, SAF file access, share, print, TTS and Google sign-in.
- **Google Drive:** needs your OAuth clients (see GOOGLE-SETUP.md).

| Capability | Acrobat / PDFelement | ChillPDF v1 |
|---|---|---|
| Fast viewing, zoom, search, bookmarks, thumbnails, night mode | ✓ | ✅ |
| Page display: single, continuous, two-page, two-page scroll, cover page | ✓ | ✅ |
| Rulers (in/cm/mm/pt, cursor tracking) and grid | ✓ | ✅ |
| Read mode (full screen) and presentation mode | ✓ | ✅ |
| Reader view: reflowed text, adjustable size, serif/sans, light/sepia/dark, read aloud | ✓ (Liquid Mode) | ✅ |
| Measure distance / perimeter / area with custom scale | ✓ | ✅ (saved as standard dimension annotations) |
| Text markup, drawing, shapes, notes, stamps | ✓ | ✅ (standard PDF annotations, re-editable) |
| Edit existing text in place (same font) | ✓ | ✅ line-level, keeps the embedded font. Uses the system font or a metric-compatible one when glyphs are missing |
| Paragraph reflow while editing (text flows to next line) | ✓ | ⛔ v1 edits line by line. Re-wrapping a whole paragraph is planned for a later version |
| Move / resize / replace / delete images and graphics | ✓ | ✅ |
| Add text / images / whiteout | ✓ | ✅ |
| Watermark, header/footer, page numbers, Bates | ✓ | ✅ |
| Form filling (AcroForm) | ✓ | ✅ |
| Form creation (designing new fields) | ✓ | ✅ text, checkbox, radio group, dropdown and signature fields with name, tooltip, required/read-only, default value. List boxes, buttons, calculations and JavaScript actions ⛔ |
| XFA forms (LiveCycle) | partial | ⛔ (PDFium build without XFA) |
| Fill & Sign (handwritten signatures, initials) | ✓ | ✅ |
| Certificate digital signatures, certification, verification | ✓ | ✅ RSA Digital IDs (self-signed or imported .p12/.pfx) |
| Signing with Windows certificate store / smart cards / USB tokens | ✓ | ⛔ planned (export your cert as .pfx and import meanwhile) |
| Timestamp server (RFC 3161) & long-term validation (PAdES-LTV) | ✓ | ⛔ planned |
| Multi-party e-sign workflow with audit trail (Adobe Sign / Wondershare Sign) | ✓ (cloud service) | 🟡 basic "Request signature" via Drive sharing; no audit certificate |
| Password protection AES-256 & permissions | ✓ | ✅ |
| True redaction + search & redact patterns | ✓ | ✅ (text, images, vector paths fully inside the box, annotations; pages with nested form XObjects are rasterised for safety) |
| Sanitize / remove hidden information | ✓ | ✅ |
| Organize, merge, split, extract, insert, rotate, crop, N-up | ✓ | ✅ |
| OCR (searchable PDF) | ✓ | 🟡 Windows OCR / ML Kit (on-device). Recognised text is added invisibly. "Editable OCR" (turning scans into editable text objects) is not in v1 |
| Scan from flatbed/ADF | ✓ | 🟡 WIA (most scanners). TWAIN-only scanners are not supported in v1 |
| Mobile camera scan | app | 🟡 ML Kit document scanner |
| Compress / optimise | ✓ | ✅ |
| PDF → Word / Excel / PowerPoint | ✓ (local) | 🟡 PDF → Word via Google Drive. Excel/PowerPoint output ⛔ |
| Office → PDF | ✓ | 🟡 via Google Drive |
| PDF → images / text | ✓ | ✅ |
| Compare documents | ✓ | ✅ side-by-side word-level text comparison with page matching, change navigation and "Mark changes" (highlights + notes). Differences in images, drawings and formatting are not detected |
| Bookmark editing (add, rename, move, nest, delete) | ✓ | ✅ |
| Link editing (web, e-mail, page links) | ✓ | ✅ |
| PDF/A conversion & validation | ✓ | ⛔ planned |
| Batch processing / action wizard | ✓ | ✅ watermark, page numbers, OCR, compress, flatten, sanitize and password protection across many files (originals untouched). Custom saved action sequences ⛔ |
| Register as default PDF app (Windows) | ✓ | 🟡 the app registers itself for "Open with" and offers to open Windows' default-apps page. Windows does not let any app make itself the default silently |
| AI assistant | ✓ | ⛔ |
| Print | ✓ | 🟡 system print dialog (desktop renders pages at 150–300 dpi; Android prints the PDF) |

## Known limitations to keep in mind
- **1:1 text editing:**
  - Embedded fonts are usually *subsets*. When you type a character the original subset doesn't contain, ChillPDF switches that line to the same font installed on the PC (or a metric-compatible one), and tells you when it does.
  - Text drawn as outlines (vector paths) or inside images can't be edited as text. Run OCR first for scans.
- **Redaction:**
  - Vector graphics that only *partly* overlap a redaction box stay underneath the black box (still covered).
  - Use "Maximum assurance (rasterise)" when graphics may carry sensitive data, such as vector-drawn signatures.
  - Always run **Sanitize** before sharing redacted files externally.
- **Form creation:** new fields become fillable after you save (ChillPDF reloads the saved copy automatically, which also clears the undo history at that point). Saving with designed fields also makes added text, images and drawn signatures a permanent part of the page.
- **Compare:** scanned documents must be OCR'd first, because only text is compared.
- **Self-signed Digital IDs:** Acrobat shows these as "validity unknown" until the recipient trusts your certificate. For legal weight under the PH E-Commerce Act / EU eIDAS, use a certificate from an accredited provider.
