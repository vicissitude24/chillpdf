# Connect ChillPDF to your Google Drive

**Author:** Jorge Maravilla

ChillPDF talks to Google Drive through **your own** Google Cloud project, so you stay in control of the OAuth client.

ChillPDF requests only two scopes, both least-privilege:

| Scope | Allows |
|---|---|
| `drive.file` | Only files that ChillPDF creates or that you open with it. ChillPDF **cannot** see your other Drive files. |
| `drive.appdata` | A hidden app folder used to sync your saved signatures between devices. |

Because both are "non-sensitive" scopes, you don't need Google verification for personal use.

## 1. Create the project (once)
1. Open <https://console.cloud.google.com/> → **Select project → New project** → name it `ChillPDF`.
2. **APIs & Services → Library** → search **Google Drive API** → **Enable**.
3. **APIs & Services → OAuth consent screen** (Google Auth Platform):
   - User type **External** → App name `ChillPDF`, your e-mail as support and developer contact.
   - **Data access / Scopes:** add `.../auth/drive.file` and `.../auth/drive.appdata`.
   - **Audience / Test users:** add your own Google account. Leave the app in **Testing**.

## 2. Windows (Desktop OAuth client)
1. **Credentials → Create credentials → OAuth client ID → Application type: Desktop app** → name `ChillPDF Windows`.
2. Copy the **Client ID** and **Client secret**.
3. In ChillPDF, choose **Home → Google Drive** (or any Drive action). Paste both values when asked, then sign in through your browser.
   - The refresh token is stored encrypted with Windows DPAPI in `%APPDATA%\com.jmaravilla.chillpdf\drive.json`. Only your Windows account can read it.
   - Optional: put the two values in the GitHub secrets `CHILLPDF_GOOGLE_CLIENT_ID` / `CHILLPDF_GOOGLE_CLIENT_SECRET` so CI builds include them.

## 3. Android (Android OAuth client)
1. **Credentials → Create credentials → OAuth client ID → Application type: Android**.
2. Package name: `com.jmaravilla.chillpdf`
3. SHA-1 certificate fingerprint of **your** signing key:
   ```
   keytool -list -v -keystore chillpdf-release.jks -alias chillpdf
   ```
   This must be the key that signs the APK you install. The build in this hand-off is signed with the key in `keys/chillpdf-release.jks`; its SHA-1 is in `keys/fingerprints.txt`.
4. Save. Nothing needs to be pasted into the app on Android: Google matches the package name and SHA-1 automatically. In ChillPDF, open **Google Drive** and pick your account.

> Keep `chillpdf-release.jks` and its password safe, and back them up off-device. You need the same key to install updates over the existing app, and Google sign-in is tied to its SHA-1.

## 4. Using Drive in ChillPDF
- **Home → Google Drive:** list, open and upload PDFs in the `ChillPDF` folder.
- **Home → Save to Drive** (in a document): uploads, or updates the copy you opened from Drive.
- **Convert → To Word (Drive):** Google converts the PDF (with OCR); the temporary Drive copy is deleted.
- **Home → Create PDF → From Word/Excel/PowerPoint:** conversion via Drive; the temp copy is deleted.
- **Fill & Sign → Request signature:** uploads to `ChillPDF/Signature requests` and shares the file with the signer, who gets an e-mail from Google.
- **Signatures you save** sync automatically through the hidden app folder.
- **Disconnect** (in the Drive window) revokes the token.

## Limitations
- In **Testing** mode Google expires refresh tokens after **7 days**, so ChillPDF will ask you to sign in again weekly. To avoid that, set the consent screen's publishing status to **In production**. With non-sensitive scopes only, this doesn't require a Google review; you'll just see an "unverified app" notice once.
- **Request signature** is a Drive share, not a full e-signature service. There's no signer identity verification and no audit certificate. For legally binding multi-party signing, use certificate-based Digital IDs from an accredited CA, or a dedicated service.
