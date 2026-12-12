# ChillPDF v1 — feature coverage vs Adobe Acrobat / Wondershare PDFelement

**Author:** Jorge Maravilla

Legend: ✅ implemented and tested in this build · 🟡 implemented, needs testing on your device or account · ⛔ not in v1

## Verification status
- **Tested here end to end** against the real engine, with outputs checked by independent tools (poppler `pdfsig`/`pdftotext`, `qpdf`, pypdf): viewing, annotations, 1:1 text editing, forms, true redaction, AES-256 protection, digital signing/verification, page operations, form creation, link and bookmark editing, document comparison, batch processing, paragraph editing, find & replace, editable OCR (with the Tesseract engine standing in for Windows OCR), PDF → Excel / PowerPoint (files opened with openpyxl, python-pptx and LibreOffice), timestamped signatures (against a local RFC 3161 test server, validated with `pdfsig` and pyHanko), and the UI in desktop and phone layouts.
- **Compiled for Windows**, but not run on Windows here: WIA scanning, Windows OCR, DPAPI, the "Open with" / default-app registration, and **signing with the Windows certificate store / smart cards** (the signing path itself is tested here with a stand-in key store; the Windows-specific part is not). The CI builds the installer on a real Windows runner.
- **Built for Android**, but not run on a device here (no emulator in this environment): the ML Kit scanner and OCR, SAF file access, share, print, TTS and Google sign-in.
- **Public timestamp servers** (DigiCert, Sectigo, GlobalSign, FreeTSA) could not be reached from the build environment. The protocol is tested against a local server; try your preferred server once and check the result under *Verify signatures*.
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
| Edit existing text in place (same font) | ✓ | ✅ keeps the embedded font. Uses the system font or a metric-compatible one when glyphs are missing |
| Paragraph reflow while editing (text flows to next line) | ✓ | ✅ paragraphs are edited as one block and re-wrap inside their original width; content below moves down when there is room. Switch *Paragraphs* off (Edit tab) to edit single lines. Justified text becomes left-aligned on the lines that re-wrap |
| Find & replace | ✓ | ✅ one match or the whole document, match case / whole word, keeps the original font |
| Move / resize / replace / delete images and graphics | ✓ | ✅ |
| Add text / images / whiteout | ✓ | ✅ |
| Watermark, header/footer, page numbers, Bates | ✓ | ✅ |
| Form filling (AcroForm) | ✓ | ✅ |
| Form creation (designing new fields) | ✓ | ✅ text, checkbox, radio group, dropdown and signature fields with name, tooltip, required/read-only, default value. List boxes, buttons, calculations and JavaScript actions ⛔ |
| XFA forms (LiveCycle) | partial | ⛔ (PDFium build without XFA) |
| Fill & Sign (handwritten signatures, initials) | ✓ | ✅ |
| Certificate digital signatures, certification, verification | ✓ | ✅ RSA Digital IDs (self-signed or imported .p12/.pfx) |
| Signing with Windows certificate store / smart cards / USB tokens | ✓ | 🟡 Windows only. Certificates in your personal store with an RSA key, including smart cards and tokens that Windows lists there; Windows asks for the PIN. Not yet run on a real card. ECDSA keys and tokens that only offer the legacy CSP interface ⛔ |
| Timestamp server (RFC 3161) | ✓ | ✅ optional, any RFC 3161 server address; the timestamp is checked and shown when verifying |
| Long-term validation (PAdES-LTV: embedded OCSP/CRL) | ✓ | ⛔ |
| Multi-party e-sign workflow with audit trail (Adobe Sign / Wondershare Sign) | ✓ (cloud service) | 🟡 basic "Request signature" via Drive sharing; no audit certificate |
| Password protection AES-256 & permissions | ✓ | ✅ |
| True redaction + search & redact patterns | ✓ | ✅ (text, images, vector paths fully inside the box, annotations; pages with nested form XObjects are rasterised for safety) |
| Sanitize / remove hidden information | ✓ | ✅ |
| Organize, merge, split, extract, insert, rotate, crop, N-up | ✓ | ✅ |
| OCR (searchable PDF) | ✓ | 🟡 Windows OCR / ML Kit (on-device). Recognised text is added invisibly (searchable), or — with *Editable text* — replaces the scanned letters with real text you can edit. You can also click a single scanned paragraph in Edit mode and only that paragraph is converted |
| Scan from flatbed/ADF | ✓ | 🟡 WIA (most scanners). TWAIN-only scanners are not supported in v1 |
| Mobile camera scan | app | 🟡 ML Kit document scanner |
| Compress / optimise | ✓ | ✅ |
| PDF → Excel | ✓ | ✅ on the device. Tables are found by column alignment; numbers and percentages become real numbers. One sheet per page or one sheet for all |
| PDF → PowerPoint | ✓ | ✅ on the device. One slide per page: text becomes editable text boxes, everything else is the slide background picture |
| PDF → Word | ✓ (local) | 🟡 via Google Drive |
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
- **Paragraph editing:**
  - A paragraph is recognised from lines with the same font, spacing and left edge. Lines of similar length directly under each other (for example an address block) can be taken for one paragraph; switch *Paragraphs* off to edit them line by line.
  - Lines you did not change stay exactly where they were. Lines that re-wrap are left-aligned, so fully justified text loses its even right edge on those lines.
  - When a paragraph grows, the content below in the same column is moved down only if there is free space. Otherwise ChillPDF tells you that the text now overlaps what follows — shorten the text, or undo.
  - Rotated text is edited line by line.
- **Editable OCR:** the scanned letters are covered with the paper colour and replaced with real text in a font you choose (the original typeface of a scan cannot be recovered). Recognition is never perfect: compare with the original before sharing. Undo brings the scan back.
- **Find & replace on signed documents:** replacing text changes the signed content, so existing signatures will show as modified. ChillPDF asks before doing it.
- **PDF → Excel:** columns are detected from alignment, not from drawn table lines. Merged cells, cells with wrapped text and tables without clear column gaps can land in the wrong cell — check totals against the PDF.
- **PDF → PowerPoint:** pictures, lines and table borders are part of the background picture and cannot be edited separately. Fonts that are not installed on the other computer are substituted there.
- **Redaction:**
  - Vector graphics that only *partly* overlap a redaction box stay underneath the black box (still covered).
  - Use "Maximum assurance (rasterise)" when graphics may carry sensitive data, such as vector-drawn signatures.
  - Always run **Sanitize** before sharing redacted files externally.
- **Form creation:** new fields become fillable after you save (ChillPDF reloads the saved copy automatically, which also clears the undo history at that point). Saving with designed fields also makes added text, images and drawn signatures a permanent part of the page.
- **Compare:** scanned documents must be OCR'd first, because only text is compared.
- **Timestamps:** signing with a timestamp needs an internet connection at that moment; only a hash of your signature is sent to the timestamp server, never the document. Whether a recipient's reader *trusts* the timestamp depends on the server's certificate being trusted there (the commercial servers listed in the dialog normally are in Acrobat). ChillPDF checks that the timestamp belongs to the signature and that the authority's signature verifies; it does not check revocation.
- **Windows certificates / smart cards:** only certificates Windows lists in your personal store are offered. If your card does not appear, install the card's middleware (minidriver) first. Revocation status (OCSP/CRL) is not checked or embedded.
- **Self-signed Digital IDs:** Acrobat shows these as "validity unknown" until the recipient trusts your certificate. For legal weight under the PH E-Commerce Act / EU eIDAS, use a certificate from an accredited provider.
