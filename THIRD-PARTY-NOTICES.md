# Third-party components

**Prepared by:** Jorge Maravilla

ChillPDF bundles or links the following open-source components:

| Component | Licence | Use |
|---|---|---|
| PDFium (Google, via bblanchon/pdfium-binaries) | BSD-3-Clause / Apache-2.0 | rendering & editing engine |
| pdfium-render (bindings only) | MIT / Apache-2.0 | typed PDFium bindings |
| lopdf | MIT | annotations, incremental updates, encryption |
| RustCrypto (rsa, sha2, cms, x509-cert, der, spki), p12-keystore | MIT / Apache-2.0 | digital signatures, Digital IDs |
| image, png, ttf-parser, regex, serde, anyhow, chrono, rand, base64 | MIT / Apache-2.0 | utilities |
| Tauri 2 and plugins (dialog, opener, single-instance) | MIT / Apache-2.0 | app shell |
| reqwest, rustls | MIT / Apache-2.0 / ISC | Google Drive HTTPS |
| windows-rs | MIT / Apache-2.0 | Windows OCR, WIA, DPAPI |
| Google Play services Auth / ML Kit document scanner & text recognition | Android SDK licence | Android sign-in, scanner, OCR |
| Liberation Sans/Serif/Mono 2.x | SIL Open Font License 1.1 | metric-compatible substitutes for Arial/Times/Courier |
| Carlito, Caladea | SIL Open Font License 1.1 | metric-compatible substitutes for Calibri/Cambria |
| Montserrat | SIL Open Font License 1.1 | default UI and text font |
| Dancing Script, Great Vibes, Satisfy (Fontsource) | SIL Open Font License 1.1 | typed signatures |

The full licence texts are available from each project. The OFL allows bundling these fonts in software and embedding them in documents.
