// ChillPDF native Android services. Author: Jorge Maravilla
package com.jmaravilla.chillpdf

import android.app.Activity
import android.content.ContentValues
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.CancellationSignal
import android.os.Environment
import android.os.ParcelFileDescriptor
import android.print.PageRange
import android.print.PrintAttributes
import android.print.PrintDocumentAdapter
import android.print.PrintDocumentInfo
import android.print.PrintManager
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.speech.tts.TextToSpeech
import android.webkit.WebView
import androidx.activity.result.ActivityResult
import androidx.activity.result.IntentSenderRequest
import androidx.core.content.FileProvider
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import com.google.android.gms.auth.api.identity.AuthorizationRequest
import com.google.android.gms.auth.api.identity.ClearTokenRequest
import com.google.android.gms.auth.api.identity.Identity
import com.google.android.gms.common.api.Scope
import com.google.mlkit.vision.common.InputImage
import com.google.mlkit.vision.documentscanner.GmsDocumentScannerOptions
import com.google.mlkit.vision.documentscanner.GmsDocumentScanning
import com.google.mlkit.vision.documentscanner.GmsDocumentScanningResult
import com.google.mlkit.vision.text.TextRecognition
import com.google.mlkit.vision.text.latin.TextRecognizerOptions
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.util.Locale

@TauriPlugin
class ChillPlugin(private val activity: Activity) : Plugin(activity) {
  private var tts: TextToSpeech? = null
  private var lastToken: String? = null
  private var scanDir: String? = null
  private var authInteractive = true

  companion object {
    /** Files handed to the app by "Open with" / "Share", waiting for the UI. */
    val pending = mutableListOf<JSObject>()
  }

  override fun load(webView: WebView) {
    handleIntent(activity.intent)
  }

  override fun onNewIntent(intent: Intent) {
    handleIntent(intent)
  }

  // ------------------------------------------------------------------ helpers
  private fun displayName(uri: Uri): String {
    var name = "document.pdf"
    try {
      activity.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
        if (c.moveToFirst()) {
          val i = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
          if (i >= 0) c.getString(i)?.let { name = it }
        }
      }
    } catch (_: Exception) {}
    if (uri.scheme == "file") uri.lastPathSegment?.let { name = it }
    return name.replace("/", "_")
  }

  /** Copy a content:// URI into the app cache so the engine can read it by path. */
  private fun copyToCache(uri: Uri, sub: String = "picked"): JSObject {
    val name = displayName(uri)
    val dir = File(activity.cacheDir, "$sub/${System.nanoTime()}")
    dir.mkdirs()
    val out = File(dir, name)
    activity.contentResolver.openInputStream(uri).use { input ->
      FileOutputStream(out).use { o -> input!!.copyTo(o, 1 shl 16) }
    }
    val r = JSObject()
    r.put("path", out.absolutePath)
    r.put("name", name)
    r.put("uri", uri.toString())
    return r
  }

  private fun handleIntent(intent: Intent?) {
    if (intent == null) return
    try {
      val uris = mutableListOf<Uri>()
      when (intent.action) {
        Intent.ACTION_VIEW -> intent.data?.let { uris.add(it) }
        Intent.ACTION_SEND -> {
          @Suppress("DEPRECATION")
          (intent.getParcelableExtra<Uri>(Intent.EXTRA_STREAM))?.let { uris.add(it) }
        }
        Intent.ACTION_SEND_MULTIPLE -> {
          @Suppress("DEPRECATION")
          intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM)?.let { uris.addAll(it) }
        }
      }
      for (u in uris) {
        val f = copyToCache(u, "opened")
        // Keep the URI only if we can write back to it (Save overwrites the original).
        val writable = (intent.flags and Intent.FLAG_GRANT_WRITE_URI_PERMISSION) != 0
        if (!writable) f.remove("uri")
        synchronized(pending) { pending.add(f) }
      }
      if (uris.isNotEmpty()) intent.action = Intent.ACTION_MAIN
    } catch (e: Exception) {
      android.util.Log.e("ChillPDF", "open intent failed", e)
    }
  }

  @Command
  fun takePendingFiles(invoke: Invoke) {
    val arr = JSArray()
    synchronized(pending) {
      for (f in pending) arr.put(f)
      pending.clear()
    }
    invoke.resolveObject(arr)
  }

  // ------------------------------------------------------------------ files
  @Command
  fun pickFiles(invoke: Invoke) {
    val args = invoke.getArgs()
    val kind = args.optString("kind", "pdf")
    val multiple = args.optBoolean("multiple", false)
    val mimes = when (kind) {
      "pdf" -> arrayOf("application/pdf")
      "image" -> arrayOf("image/*")
      "office" -> arrayOf(
        "application/msword", "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "application/vnd.ms-excel", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "application/vnd.ms-powerpoint", "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "application/vnd.oasis.opendocument.text", "application/vnd.oasis.opendocument.spreadsheet",
        "application/vnd.oasis.opendocument.presentation", "text/plain", "text/csv", "application/rtf")
      "p12" -> arrayOf("application/x-pkcs12", "application/octet-stream")
      "cert" -> arrayOf("application/pkix-cert", "application/x-x509-ca-cert", "application/octet-stream")
      else -> arrayOf("*/*")
    }
    val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
      addCategory(Intent.CATEGORY_OPENABLE)
      type = if (mimes.size == 1) mimes[0] else "*/*"
      if (mimes.size > 1) putExtra(Intent.EXTRA_MIME_TYPES, mimes)
      putExtra(Intent.EXTRA_ALLOW_MULTIPLE, multiple)
      addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
    }
    startActivityForResult(invoke, intent, "pickResult")
  }

  @ActivityCallback
  fun pickResult(invoke: Invoke, result: ActivityResult) {
    val arr = JSArray()
    if (result.resultCode == Activity.RESULT_OK && result.data != null) {
      val data = result.data!!
      val uris = mutableListOf<Uri>()
      data.clipData?.let { c -> for (i in 0 until c.itemCount) uris.add(c.getItemAt(i).uri) }
      if (uris.isEmpty()) data.data?.let { uris.add(it) }
      Thread {
        for (u in uris) {
          try {
            try {
              activity.contentResolver.takePersistableUriPermission(u, Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
            } catch (_: Exception) {
              try { activity.contentResolver.takePersistableUriPermission(u, Intent.FLAG_GRANT_READ_URI_PERMISSION) } catch (_: Exception) {}
            }
            arr.put(copyToCache(u))
          } catch (e: Exception) {
            android.util.Log.e("ChillPDF", "copy failed", e)
          }
        }
        invoke.resolveObject(arr)
      }.start()
    } else invoke.resolveObject(arr)
  }

  @Command
  fun createDocument(invoke: Invoke) {
    val args = invoke.getArgs()
    val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
      addCategory(Intent.CATEGORY_OPENABLE)
      type = args.optString("mime", "application/pdf")
      putExtra(Intent.EXTRA_TITLE, args.optString("name", "document.pdf"))
    }
    startActivityForResult(invoke, intent, "createResult")
  }

  @ActivityCallback
  fun createResult(invoke: Invoke, result: ActivityResult) {
    val r = JSObject()
    val uri = result.data?.data
    if (result.resultCode == Activity.RESULT_OK && uri != null) {
      try { activity.contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION) } catch (_: Exception) {}
      r.put("uri", uri.toString())
      r.put("name", displayName(uri))
    }
    invoke.resolve(r)
  }

  @Command
  fun writeUri(invoke: Invoke) {
    val args = invoke.getArgs()
    Thread {
      try {
        val uri = Uri.parse(args.getString("uri"))
        activity.contentResolver.openOutputStream(uri, "wt").use { out ->
          FileInputStream(File(args.getString("path"))).use { it.copyTo(out!!, 1 shl 16) }
        }
        invoke.resolve(JSObject())
      } catch (e: Exception) {
        invoke.reject("Could not save the file: ${e.message}")
      }
    }.start()
  }

  @Command
  fun saveToDownloads(invoke: Invoke) {
    val args = invoke.getArgs()
    Thread {
      try {
        val folder = args.optString("folder", "ChillPDF")
        val paths = args.getJSONArray("paths")
        var saved = 0
        for (i in 0 until paths.length()) {
          val f = File(paths.getString(i))
          if (!f.exists()) continue
          val mime = when (f.extension.lowercase(Locale.ROOT)) {
            "pdf" -> "application/pdf"; "png" -> "image/png"; "jpg", "jpeg" -> "image/jpeg"; "txt" -> "text/plain"
            else -> "application/octet-stream"
          }
          if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val values = ContentValues().apply {
              put(MediaStore.Downloads.DISPLAY_NAME, f.name)
              put(MediaStore.Downloads.MIME_TYPE, mime)
              put(MediaStore.Downloads.RELATIVE_PATH, "${Environment.DIRECTORY_DOWNLOADS}/$folder")
            }
            val uri = activity.contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values) ?: continue
            activity.contentResolver.openOutputStream(uri).use { out -> FileInputStream(f).use { it.copyTo(out!!) } }
          } else {
            @Suppress("DEPRECATION")
            val dir = File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS), folder)
            dir.mkdirs()
            f.copyTo(File(dir, f.name), overwrite = true)
          }
          saved++
        }
        val r = JSObject()
        r.put("saved", saved)
        r.put("location", "Downloads/$folder")
        invoke.resolve(r)
      } catch (e: Exception) {
        invoke.reject("Could not save to Downloads: ${e.message}")
      }
    }.start()
  }

  @Command
  fun share(invoke: Invoke) {
    val args = invoke.getArgs()
    try {
      val src = File(args.getString("path"))
      val dir = File(activity.cacheDir, "share").apply { mkdirs() }
      val f = File(dir, args.optString("name", src.name))
      src.copyTo(f, overwrite = true)
      val uri = FileProvider.getUriForFile(activity, "${activity.packageName}.fileprovider", f)
      val send = Intent(Intent.ACTION_SEND).apply {
        type = "application/pdf"
        putExtra(Intent.EXTRA_STREAM, uri)
        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
      }
      activity.startActivity(Intent.createChooser(send, "Share PDF"))
      invoke.resolve(JSObject())
    } catch (e: Exception) {
      invoke.reject("Share failed: ${e.message}")
    }
  }

  @Command
  fun print(invoke: Invoke) {
    val args = invoke.getArgs()
    val file = File(args.getString("path"))
    activity.runOnUiThread {
      try {
        val pm = activity.getSystemService(Activity.PRINT_SERVICE) as PrintManager
        pm.print(file.name, object : PrintDocumentAdapter() {
          override fun onLayout(old: PrintAttributes?, new: PrintAttributes?, cancel: CancellationSignal?, cb: LayoutResultCallback, extras: Bundle?) {
            if (cancel?.isCanceled == true) { cb.onLayoutCancelled(); return }
            cb.onLayoutFinished(PrintDocumentInfo.Builder(file.name).setContentType(PrintDocumentInfo.CONTENT_TYPE_DOCUMENT).build(), true)
          }
          override fun onWrite(pages: Array<out PageRange>?, dest: ParcelFileDescriptor, cancel: CancellationSignal?, cb: WriteResultCallback) {
            try {
              FileInputStream(file).use { input -> FileOutputStream(dest.fileDescriptor).use { input.copyTo(it) } }
              cb.onWriteFinished(arrayOf(PageRange.ALL_PAGES))
            } catch (e: Exception) { cb.onWriteFailed(e.message) }
          }
        }, null)
        invoke.resolve(JSObject())
      } catch (e: Exception) {
        invoke.reject("Printing failed: ${e.message}")
      }
    }
  }

  // ------------------------------------------------------------------ scanner (ML Kit document scanner)
  @Command
  fun scanDocument(invoke: Invoke) {
    scanDir = invoke.getArgs().optString("dir", activity.cacheDir.absolutePath)
    val options = GmsDocumentScannerOptions.Builder()
      .setGalleryImportAllowed(true)
      .setPageLimit(100)
      .setResultFormats(GmsDocumentScannerOptions.RESULT_FORMAT_JPEG)
      .setScannerMode(GmsDocumentScannerOptions.SCANNER_MODE_FULL)
      .build()
    GmsDocumentScanning.getClient(options).getStartScanIntent(activity)
      .addOnSuccessListener { sender -> startIntentSenderForResult(invoke, IntentSenderRequest.Builder(sender).build(), "scanResult") }
      .addOnFailureListener { e -> invoke.reject("Document scanner unavailable (Google Play services required): ${e.message}") }
  }

  @ActivityCallback
  fun scanResult(invoke: Invoke, result: ActivityResult) {
    val r = JSObject()
    val paths = JSArray()
    if (result.resultCode == Activity.RESULT_OK) {
      val res = GmsDocumentScanningResult.fromActivityResultIntent(result.data)
      val dir = File(scanDir ?: activity.cacheDir.absolutePath).apply { mkdirs() }
      res?.pages?.forEachIndexed { i, page ->
        val out = File(dir, String.format(Locale.ROOT, "scan-%03d.jpg", i + 1))
        activity.contentResolver.openInputStream(page.imageUri).use { input -> FileOutputStream(out).use { input!!.copyTo(it) } }
        paths.put(out.absolutePath)
      }
    }
    r.put("paths", paths)
    invoke.resolve(r)
  }

  // ------------------------------------------------------------------ OCR (ML Kit, on-device)
  @Command
  fun ocrImage(invoke: Invoke) {
    val args = invoke.getArgs()
    try {
      val image = InputImage.fromFilePath(activity, Uri.fromFile(File(args.getString("path"))))
      TextRecognition.getClient(TextRecognizerOptions.DEFAULT_OPTIONS).process(image)
        .addOnSuccessListener { text ->
          val words = JSArray()
          for (block in text.textBlocks) for (line in block.lines) for (el in line.elements) {
            val b = el.boundingBox ?: continue
            val w = JSObject()
            w.put("text", el.text)
            w.put("x", b.left.toDouble()); w.put("y", b.top.toDouble())
            w.put("w", b.width().toDouble()); w.put("h", b.height().toDouble())
            words.put(w)
          }
          val r = JSObject()
          r.put("words", words)
          invoke.resolve(r)
        }
        .addOnFailureListener { e -> invoke.reject("Text recognition failed: ${e.message}") }
    } catch (e: Exception) {
      invoke.reject("Text recognition failed: ${e.message}")
    }
  }

  // ------------------------------------------------------------------ read aloud
  @Command
  fun speak(invoke: Invoke) {
    val args = invoke.getArgs()
    val text = args.optString("text", "")
    val rate = args.optDouble("rate", 1.0).toFloat()
    val go = {
      tts?.setSpeechRate(rate)
      tts?.speak(text.take(TextToSpeech.getMaxSpeechInputLength() - 1), TextToSpeech.QUEUE_FLUSH, null, "chillpdf")
      invoke.resolve(JSObject())
    }
    if (tts == null) {
      tts = TextToSpeech(activity) { status -> if (status == TextToSpeech.SUCCESS) go() else invoke.reject("Text-to-speech is not available") }
    } else go()
  }

  @Command
  fun stopSpeaking(invoke: Invoke) {
    tts?.stop()
    invoke.resolve(JSObject())
  }

  // ------------------------------------------------------------------ Google authorisation (Drive)
  @Command
  fun googleAuthorize(invoke: Invoke) {
    val args = invoke.getArgs()
    authInteractive = args.optBoolean("interactive", true)
    val scopes = mutableListOf<Scope>()
    val arr = args.optJSONArray("scopes")
    if (arr != null) for (i in 0 until arr.length()) scopes.add(Scope(arr.getString(i)))
    val req = AuthorizationRequest.builder().setRequestedScopes(scopes).build()
    Identity.getAuthorizationClient(activity).authorize(req)
      .addOnSuccessListener { res ->
        if (res.hasResolution()) {
          if (!authInteractive) { invoke.resolve(JSObject()); return@addOnSuccessListener }
          val pi = res.pendingIntent!!
          startIntentSenderForResult(invoke, IntentSenderRequest.Builder(pi.intentSender).build(), "authResult")
        } else {
          lastToken = res.accessToken
          val r = JSObject(); r.put("accessToken", res.accessToken); invoke.resolve(r)
        }
      }
      .addOnFailureListener { e -> invoke.reject("Google authorisation failed: ${e.message}. Check the Android OAuth client (package name + SHA-1) in Google Cloud Console.") }
  }

  @ActivityCallback
  fun authResult(invoke: Invoke, result: ActivityResult) {
    try {
      val res = Identity.getAuthorizationClient(activity).getAuthorizationResultFromIntent(result.data)
      lastToken = res.accessToken
      val r = JSObject(); r.put("accessToken", res.accessToken); invoke.resolve(r)
    } catch (e: Exception) {
      invoke.reject("Google sign-in was cancelled")
    }
  }

  @Command
  fun googleSignOut(invoke: Invoke) {
    val t = lastToken
    if (t != null) {
      try { Identity.getAuthorizationClient(activity).clearToken(ClearTokenRequest.builder().setToken(t).build()) } catch (_: Exception) {}
    }
    lastToken = null
    invoke.resolve(JSObject())
  }
}
