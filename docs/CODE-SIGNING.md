# Code-signing the Windows installer

**Author:** Jorge Maravilla

## Why this matters

The ChillPDF installer is currently **unsigned**. That is why:

- Chrome and Edge may say *"Dangerous download blocked"* or *"isn't commonly downloaded"*.
- Windows SmartScreen shows *"Windows protected your PC"* with an unknown publisher.

A code-signing certificate puts your verified name on the installer. It does not change what the app does.

## Do you need it?

| Situation | Recommendation |
|---|---|
| Only you install ChillPDF, on your own PCs | **No.** Keep the download (*Keep* in the browser), then *More info → Run anyway*. It is a one-time click per version. |
| You hand the installer to clients or colleagues | **Yes, worth it.** An unsigned installer from a security consultant looks wrong, and client IT policies (application control, endpoint protection) often block unsigned software outright. |

Buying a certificate is your decision; nothing in the build depends on it.

## What you should know before buying

1. **You cannot get the key as a file any more.** Since June 2023 the public certificate authorities must keep code-signing keys on certified hardware. You receive either a **USB token** or access to a **cloud signing service**. A `.pfx` file from a public authority is no longer on offer.
2. **Identity check.** As you work under your own name, you need an *individual* (not organisation) certificate. The authority verifies your government ID. Your legal name becomes the publisher name shown by Windows.
3. **Warnings do not vanish on day one.** SmartScreen builds reputation per publisher over time and downloads. Expect the warning to fade after the first installs, not immediately. The more expensive "EV" certificates no longer reliably skip this either.
4. **Prices and eligibility change.** Check the provider's current terms, in particular whether they issue to individuals in the Philippines.

### The two practical routes

| Route | How signing works | Fits the automatic build? |
|---|---|---|
| **Cloud signing service** (for example Certum SimplySign, SSL.com eSigner, DigiCert KeyLocker, Microsoft Trusted Signing) | The key stays with the provider; the build asks the service to sign | Yes, but each service has its own tool. Tell me which one you chose and I will add its step to the build. |
| **USB token** | The token must be plugged into the PC that signs | Not on GitHub's build machines. You download the unsigned installer and sign it on your own PC (steps below). |

> Microsoft Trusted Signing is the cheapest of these, but when this was written it was limited to certain countries for individuals. Check whether the Philippines is covered before planning on it.

## What is already prepared in the build

`.github/workflows/build.yml` has an **optional** signing step. It is skipped, and the installer is built unsigned exactly as today, unless you add these repository secrets:

| Name | Kind | Content |
|---|---|---|
| `WINDOWS_SIGN_PFX_BASE64` | Secret | the certificate with its private key (`.pfx`), Base64-encoded |
| `WINDOWS_SIGN_PFX_PASSWORD` | Secret | the password of that `.pfx` |
| `WINDOWS_SIGN_TIMESTAMP_URL` | Variable (optional) | timestamp server; default `http://timestamp.digicert.com` |

When they exist, the build signs the app, the two TWAIN scan helpers and both installers (SHA-256, timestamped).

**Limits, stated plainly:**

- This step needs the key as a `.pfx` file. Because of point 1 above, that means a certificate you issued yourself or one from an organisation's internal authority. Such a certificate is trusted only on PCs where it has been installed as trusted; everyone else still sees the warning. For a publicly trusted certificate you need one of the two routes above.
- **It has not been run.** No certificate was available while building it. The first signed build is the test.

### Trying the pipeline with a self-issued certificate (optional, free)

Useful to see the signing step work, or for PCs you manage yourself. In PowerShell on your PC:

```powershell
$cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject "CN=Jorge Maravilla" `
  -CertStoreLocation Cert:\CurrentUser\My -NotAfter (Get-Date).AddYears(3)
$pw = Read-Host -AsSecureString "Choose a password"
Export-PfxCertificate -Cert $cert -FilePath "$HOME\chillpdf-codesign.pfx" -Password $pw
[Convert]::ToBase64String([IO.File]::ReadAllBytes("$HOME\chillpdf-codesign.pfx")) | Set-Clipboard
```

Then in GitHub: **Settings → Secrets and variables → Actions → New repository secret**. Paste the clipboard as `WINDOWS_SIGN_PFX_BASE64`, and add the password as `WINDOWS_SIGN_PFX_PASSWORD`. Run the build again.

Keep the `.pfx` file out of the repository and out of shared folders. Anyone who has it and the password can sign software in your name. Delete it from your PC once it is stored in GitHub and in your password manager.

### Signing on your own PC with a USB token

1. Download `ChillPDF_1.0.0_x64-setup.exe` from the GitHub build as usual.
2. Install the *Windows SDK Signing Tools* (part of the free Windows SDK) and the token's driver.
3. Plug in the token and run, in a terminal:

```powershell
signtool sign /a /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 "ChillPDF_1.0.0_x64-setup.exe"
signtool verify /pa /v "ChillPDF_1.0.0_x64-setup.exe"
```

This signs the installer, which is the file Windows and browsers check on download. The program files inside stay unsigned. That is enough to remove the download warning, but strict application-control policies at a client may still want the files inside signed, which needs the cloud route.

## Android

Not affected. The APK is already signed with your own key (`ANDROID_KEYSTORE_BASE64`). The "install unknown apps" prompt on Android comes from installing outside the Play Store, not from a missing signature.
