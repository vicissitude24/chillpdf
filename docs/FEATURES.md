# ChillPDF v1 — feature coverage vs Adobe Acrobat / Wondershare PDFelement

**Author:** Jorge Maravilla

Legend: ✅ implemented and tested in this build · 🟡 implemented, needs testing on your device or account · ⛔ not in v1

## Verification status
- **Tested here end to end** against the real engine, with outputs checked by independent tools (poppler `pdfsig`/`pdftotext`, `qpdf`, pypdf): viewing, annotations, 1:1 text editing, forms, true redaction, AES-256 protection, digital signing/verification, page operations, form creation, link and bookmark editing, document comparison, batch processing, paragraph editing, find & replace, editable OCR (with the Tesseract engine standing in for Windows OCR), PDF → Excel / PowerPoint (files opened with openpyxl, python-pptx and LibreOffice), timestamped signatures (against a local RFC 3161 test server, validated with `pdfsig` and pyHanko), ECDSA signatures, long-term validation (against a local test certificate authority with OCSP and CRL, validated with pyHanko with network access switched off), calculated form fields and buttons, saved batch sequences, PDF → Word (files opened with python-docx and LibreOffice), PDF/A conversion (43 test files converted and all confirmed by the independent validator **veraPDF**), **CAD drawings** (31 AutoCAD sample drawings from the LibreDWG project plus a test floor plan, compared page by page with the drawings rendered by the independent library ezdxf), **layer show/hide**, and the UI in desktop and phone layouts.
- **Compiled for Windows**, but not run on Windows here: **opening DWG files through the ODA File Converter** (the app flow is tested with a simulated converter; the converter itself is not part of ChillPDF), WIA scanning, **TWAIN scanning** (the scan flow in the app is tested with a simulated scanner; the helper programs that talk to the driver have never met a real scanner), Windows OCR, DPAPI, the "Open with" / default-app registration, and **signing with the Windows certificate store / smart cards** (the signing path itself is tested here with a stand-in key store; the Windows-specific part is not). The CI builds the installer on a real Windows runner.
- **Built for Android**, but not run on a device here (no emulator in this environment): the ML Kit scanner and OCR, SAF file access, share, print, TTS and Google sign-in.
- **Public timestamp servers** (DigiCert, Sectigo, GlobalSign, FreeTSA) could not be reached from the build environment. The protocol is tested against a local server; try your preferred server once and check the result under *Verify signatures*.
- **Public revocation services** (OCSP/CRL of commercial certificate authorities) could not be reached either; long-term validation is tested against a local authority only.
- **Microsoft Word** was not available: Word files were checked with LibreOffice and python-docx. Open one in Word once and tell me if anything looks off.
- **Code signing** of the installer is prepared but has never run (no certificate). See CODE-SIGNING.md.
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
| Form creation (designing new fields) | ✓ | ✅ text, checkbox, radio group, dropdown, **list box**, **button** and signature fields with name, tooltip, required/read-only, default value. **Calculated fields**: sum, product, average, smallest, largest, with a number format. **Buttons**: clear the form, print, open a web address, go to a page, send the form. Written as standard form entries so Acrobat runs them too. Custom JavaScript ⛔ |
| XFA forms (LiveCycle) | partial | ⛔ (PDFium build without XFA) |
| Fill & Sign (handwritten signatures, initials) | ✓ | ✅ |
| Certificate digital signatures, certification, verification | ✓ | ✅ RSA and ECDSA (P-256, P-384) Digital IDs, imported from .p12/.pfx. Self-signed IDs made in ChillPDF are RSA-2048 |
| Signing with Windows certificate store / smart cards / USB tokens | ✓ | 🟡 Windows only. Certificates in your personal store with an RSA or ECDSA key, including smart cards and tokens that Windows lists there; Windows asks for the PIN. Not yet run on a real card. Tokens that only offer the legacy CSP interface ⛔ |
| Timestamp server (RFC 3161) | ✓ | ✅ optional, any RFC 3161 server address; the timestamp is checked and shown when verifying |
| Long-term validation (PAdES-LTV: embedded OCSP/CRL) | ✓ | ✅ optional when signing with a certificate from an authority: ChillPDF fetches the revocation answer (OCSP, or the CRL when there is no OCSP) for the whole chain and the timestamp authority and stores it in the file. A revoked certificate is refused. *Verify signatures* shows the revocation status and "LTV enabled". 🟡 with commercial authorities (tested against a local authority only) |
| Multi-party e-sign workflow with audit trail (Adobe Sign / Wondershare Sign) | ✓ (cloud service) | 🟡 basic "Request signature" via Drive sharing; no audit certificate |
| Password protection AES-256 & permissions | ✓ | ✅ |
| True redaction + search & redact patterns | ✓ | ✅ (text, images, vector paths fully inside the box, annotations; pages with nested form XObjects are rasterised for safety) |
| Sanitize / remove hidden information | ✓ | ✅ |
| Organize, merge, split, extract, insert, rotate, crop, N-up | ✓ | ✅ |
| OCR (searchable PDF) | ✓ | 🟡 Windows OCR / ML Kit (on-device). Recognised text is added invisibly (searchable), or — with *Editable text* — replaces the scanned letters with real text you can edit. You can also click a single scanned paragraph in Edit mode and only that paragraph is converted |
| Scan from flatbed/ADF | ✓ | 🟡 WIA (most scanners). **TWAIN** for older scanners that only have a TWAIN driver: offered automatically when Windows finds no scanner, or chosen in Settings. TWAIN is experimental: not yet tried with a real scanner |
| Mobile camera scan | app | 🟡 ML Kit document scanner |
| Compress / optimise | ✓ | ✅ |
| PDF → Excel | ✓ | ✅ on the device. Tables are found by column alignment; numbers and percentages become real numbers. One sheet per page or one sheet for all |
| PDF → PowerPoint | ✓ | ✅ on the device. One slide per page: text becomes editable text boxes, everything else is the slide background picture |
| PDF → Word | ✓ (local) | ✅ on the device (.docx): flowing, editable paragraphs with fonts, sizes, colours, bold/italic, alignment; tables; pictures; two-column pages joined into one flow. *Picture mode* gives an exact picture of every page. Google Drive's converter stays as a second option |
| Office → PDF | ✓ | 🟡 via Google Drive |
| PDF → images / text | ✓ | ✅ |
| Compare documents | ✓ | ✅ side-by-side word-level text comparison with page matching, change navigation and "Mark changes" (highlights + notes). Differences in images, drawings and formatting are not detected |
| Bookmark editing (add, rename, move, nest, delete) | ✓ | ✅ |
| Link editing (web, e-mail, page links) | ✓ | ✅ |
| PDF/A conversion & validation | ✓ | ✅ **To PDF/A** saves a PDF/A-2b archive copy; **Check PDF/A** lists what stands in the way, with page numbers. Not a formal certification: see the limits below |
| Batch processing / action wizard | ✓ | ✅ watermark, page numbers, OCR, compress, flatten, sanitize and password protection across many files (originals untouched). **Saved sequences**: keep a set of operations under a name and reuse it; passwords are never stored. PDF/A conversion is not part of Batch yet |
| Register as default PDF app (Windows) | ✓ | 🟡 the app registers itself for "Open with" and offers to open Windows' default-apps page. Windows does not let any app make itself the default silently |
| Code-signed Windows installer | ✓ | ⛔ unsigned, so browsers and SmartScreen warn on download. The build is prepared for a certificate; buying one is your decision (CODE-SIGNING.md) |
| AI assistant | ✓ | ⛔ |
| Print | ✓ | 🟡 system print dialog (desktop renders pages at 150–300 dpi; Android prints the PDF) |
| Layers (optional content): show/hide | ✓ | ✅ **Layers** tab in the side panel for any PDF that has layers: tick boxes, search, show all / hide all / reset. What you see is also what prints. The file itself is not changed |
| Open CAD drawings (DXF) | ✓ (Acrobat: via AutoCAD; PDFelement: ⛔) | ✅ on PC and phone. The drawing becomes a sharp vector PDF page; every CAD layer becomes a PDF layer you can hide or show; layers that are off or frozen in the drawing start hidden. Measuring uses the drawing's own units. Save it as a normal PDF to share |
| Open CAD drawings (DWG) | ✓ (via AutoCAD) | 🟡 Windows, with the free **ODA File Converter** installed (ChillPDF shows the steps the first time). Not on the phone: open the DXF there, or convert on the PC |
| CAD editing (draw, move, change entities) | AutoCAD | ⛔ ChillPDF is a viewer for drawings. Mark-up, measuring and comments on the PDF work as usual |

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
- **Windows certificates / smart cards:** only certificates Windows lists in your personal store are offered. If your card does not appear, install the card's middleware (minidriver) first.
- **Long-term validation (LTV):**
  - Needs an internet connection while signing. Only certificate serial numbers go to the authority's revocation service, never the document.
  - Not available for self-signed Digital IDs: there is no authority to ask.
  - If the authority cannot be reached, ChillPDF tells you and you can sign without LTV.
  - When a second person signs later, their own revocation data is added at that point; ChillPDF does not refresh the data of earlier signatures.
- **CAD drawings:**
  - Only the *model space* (the drawing itself) is shown. Layout sheets with title blocks and viewports are not; when a drawing has *only* a layout, that layout is shown.
  - AutoCAD's own .shx fonts are not available: text uses Liberation Sans/Serif/Mono (and DejaVu or a CJK font for other scripts). Text keeps its position, height and angle, but letter shapes and widths differ slightly.
  - Not drawn: 3D solids and surfaces, attached pictures and PDF underlays, drawings referenced from other files (xrefs), text along arcs, shapes. Objects from add-on software (for example Civil 3D, AutoCAD Architecture, Tangent) are drawn from the preview picture stored with them when there is one. ChillPDF lists what was left out each time you open a drawing.
  - Colours are adjusted for white paper: white lines become black, and very light colours (yellow, cyan) are darkened so they stay readable.
  - Very dense hatch patterns become a light tint of their colour.
  - A few objects very far away from the plan are left off the page so the plan is not shown tiny. The message says how many.
  - Units: when a drawing does not say which unit it uses, ChillPDF assumes millimetres (metric drawings) and says so. Check one known dimension with the measuring tool before relying on measurements; *Scale* (View tab) can correct it for that drawing.
  - Dynamic blocks are shown in the state they were saved in.
- **DWG:** needs the free ODA File Converter on Windows (opendesign.com). It converts the DWG to DXF on your PC; nothing is uploaded. If a DWG still does not open, ask the sender for a DXF or PDF export.
- **Calculated fields and buttons:** the calculations ChillPDF writes are the standard ones every full PDF reader understands. Browser PDF viewers and many phone apps do not run calculations or buttons at all; the fields then simply stay as typed.
- **PDF → Word:**
  - The result is rebuilt from where the text sits on the page. Simple reports, letters and contracts come out well; complex layouts (text wrapped around pictures, nested tables, forms) need tidying up, or use *Picture mode*.
  - Fonts that are not installed on the other computer are substituted there. Headers, footers and footnotes become ordinary paragraphs.
  - Scanned pages stay pictures unless you run OCR first.
- **PDF/A:**
  - The copy is **PDF/A-2b** (looks the same in the long term). Not PDF/A-1, not the "a" or "u" levels.
  - ChillPDF's own check covers the main rules, not every clause of ISO 19005. It is **not a formal certification**. If an archive or authority requires proof, validate the copy with **veraPDF** (free). In testing, every copy ChillPDF produced passed veraPDF.
  - Fonts that are only named in the file are embedded from the same family or a metric-compatible one (Liberation, Carlito, Caladea). A page that uses a font ChillPDF cannot embed (symbol fonts such as ZapfDingbats, unknown typefaces), or CMYK colours, is **replaced by a 200 dpi picture** of itself: it looks the same, links stay, but its text can no longer be selected or searched. The result dialog lists these pages. Untick *Turn pages that cannot be repaired into pictures* to keep the text; the copy is then not fully PDF/A and the dialog says so.
  - Removed because PDF/A forbids them: passwords, JavaScript, attachments, launch/sound/movie actions, hidden notes. **Existing signatures are removed too**, because the file is rewritten. Convert first, then sign: signing a PDF/A copy in ChillPDF keeps it PDF/A.
  - The open document is never changed; the PDF/A copy is a new file.
- **TWAIN scanning:**
  - Experimental. It has been compiled and its screens tested, but never run against a real scanner. If your scanner works through the normal Windows route (WIA), keep using that.
  - The scanner maker's own window opens for the scan; resolution, colour and feeder are set there.
  - Needs the scanner maker's TWAIN driver. 32-bit and 64-bit drivers are both supported; the driver runs in a small separate program, so a faulty driver cannot take ChillPDF down with it.
- **Self-signed Digital IDs:** Acrobat shows these as "validity unknown" until the recipient trusts your certificate. For legal weight under the PH E-Commerce Act / EU eIDAS, use a certificate from an accredited provider.
