// SPDX-License-Identifier: GPL-3.0-or-later
package com.madewithtea.opensidian

import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.os.CancellationSignal
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.print.PageRange
import android.print.PrintAttributes
import android.print.PrintDocumentAdapter
import android.print.PrintManager
import android.provider.Settings
import android.view.inputmethod.InputMethodManager
import android.webkit.JavascriptInterface
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import org.json.JSONArray
import org.json.JSONObject

class MainActivity : TauriActivity() {
  // M10.1 / M10.2: the system back (key or edge gesture) goes to the web UI's own layer stack
  // (ui/mobile.js window.__mobileBack: menu > modal > drawer > note history). Never WebView
  // history, never finish(): back at the root stays in the app.
  override val handleBackNavigation: Boolean = false

  private val ui = Handler(Looper.getMainLooper())
  private var safeJs = ""
  private var web: WebView? = null
  // PR #38 F4: the safe-area pushes carry their own token, so an inset change cancels only the previous
  // pushes and never a picker / keyboard / tree-result callback queued on the same Handler
  private val safeTok = Any()

  // M1.2: "Open folder as vault" = the system folder picker (Storage Access Framework). The grant
  // is persisted; the tree is handed to the page as its filesystem path (the vault code is plain
  // file I/O), which the app can read once "All files access" is granted.
  private val pickTree = registerForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri -> onTree(uri) }

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
  }

  override fun onWebViewCreate(webView: WebView) {
    web = webView
    // the page only ever loads the app's own origin (navguard, lib.rs nav_allowed)
    webView.addJavascriptInterface(Bridge(), "__osAndroid")
    onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
      override fun handleOnBackPressed() {
        webView.evaluateJavascript("window.__mobileBack&&window.__mobileBack()", null)
      }
    })
    // M2.2 / M3.1: the page is edge-to-edge; hand it the system-bar + cutout insets in css px
    // (device px / density) so the phone header and bottom bar pad themselves into the safe area.
    ViewCompat.setOnApplyWindowInsetsListener(webView) { v, insets ->
      val i = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
      val d = resources.displayMetrics.density
      safeJs = "window.__mobileSafe&&window.__mobileSafe(${i.top / d},${i.right / d},${i.bottom / d},${i.left / d})"
      pushSafe(webView)
      ViewCompat.onApplyWindowInsets(v, insets)
    }
  }

  // the first insets usually arrive before the page has loaded mobile.js: repeat the push a few
  // times over the cold start; every later change (rotation) pushes again
  private fun pushSafe(webView: WebView) {
    ui.removeCallbacksAndMessages(safeTok)
    for (ms in longArrayOf(0, 300, 1000, 2500, 5000, 10000)) {
      ui.postDelayed({ if (safeJs.isNotEmpty()) webView.evaluateJavascript(safeJs, null) }, safeTok, ms)
    }
  }

  private fun js(s: String) = ui.post { web?.evaluateJavascript(s, null) }

  private fun onTree(uri: Uri?) {
    if (uri == null) { js("window.__mobileTreePicked&&window.__mobileTreePicked(null,null)"); return }
    // PR #38 F13: only a document TREE the picker granted us read+write, persistably, is accepted; anything
    // else (a non-tree uri, a refused or partial grant) is reported to the page and never opened as a vault.
    // (The request code is the Activity Result registry's own: a result for another request never reaches here.)
    val rw = Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
    val granted = DocumentsContract.isTreeUri(uri) && try {
      contentResolver.takePersistableUriPermission(uri, rw)
      contentResolver.persistedUriPermissions.any { it.uri == uri && it.isReadPermission && it.isWritePermission }
    } catch (e: SecurityException) {
      android.util.Log.w("opensidian", "tree grant refused: $e"); false
    }
    if (!granted) { js("window.__mobileTreePicked&&window.__mobileTreePicked(${JSONObject.quote(uri.toString())},null,\"nogrant\")"); return }
    val path = treePath(uri)
    js("window.__mobileTreePicked&&window.__mobileTreePicked(${JSONObject.quote(uri.toString())},${if (path == null) "null" else JSONObject.quote(path)})")
  }

  // content://com.android.externalstorage.documents/tree/primary%3ADocuments%2Fv -> /storage/emulated/0/Documents/v
  // (another volume "XXXX-XXXX:dir" -> /storage/XXXX-XXXX/dir); any other provider has no path: null
  private fun treePath(uri: Uri): String? {
    if (uri.authority != "com.android.externalstorage.documents") return null
    val id = try { DocumentsContract.getTreeDocumentId(uri) } catch (e: IllegalArgumentException) { return null }
    val c = id.indexOf(':'); if (c < 0) return null
    val vol = id.substring(0, c); val rel = id.substring(c + 1).trim('/')
    if (rel.split('/').any { it == ".." || it == "." }) return null
    val root = if (vol == "primary") Environment.getExternalStorageDirectory().path else "/storage/$vol"
    return if (rel.isEmpty()) root else "$root/$rel"
  }

  // PDF export: the page the backend left in our private cache (lib.rs export_pdf_core) goes to the system print
  // screen. It is drawn by a WebView of its own: no bridge, no files, no network; its content carries all it needs.
  private var printWeb: WebView? = null
  private fun printPage(html: String, title: String, size: String, landscape: Boolean) {
    printWeb?.destroy()
    val w = WebView(this); printWeb = w   // held until the next export: the print screen asks it for pages later
    w.settings.apply { javaScriptEnabled = true; blockNetworkLoads = true; allowFileAccess = false; allowContentAccess = false }
    val media = when (size) {
      "A3" -> PrintAttributes.MediaSize.ISO_A3
      "A5" -> PrintAttributes.MediaSize.ISO_A5
      "Letter" -> PrintAttributes.MediaSize.NA_LETTER
      "Legal" -> PrintAttributes.MediaSize.NA_LEGAL
      else -> PrintAttributes.MediaSize.ISO_A4
    }.let { if (landscape) it.asLandscape() else it.asPortrait() }
    var sent = false
    w.webViewClient = object : WebViewClient() {
      override fun shouldOverrideUrlLoading(v: WebView, r: WebResourceRequest): Boolean = true
      override fun onPageFinished(v: WebView, url: String?) {
        if (sent) return
        sent = true
        PrintHold.start(this@MainActivity, title)
        try {
          (getSystemService(PRINT_SERVICE) as PrintManager).print(title, HeldAdapter(v.createPrintDocumentAdapter(title)),
            PrintAttributes.Builder().setMediaSize(media).setMinMargins(PrintAttributes.Margins.NO_MARGINS).build())
        } catch (e: RuntimeException) { PrintHold.stop(this@MainActivity); throw e }
      }
    }
    w.loadDataWithBaseURL(null, html, "text/html", "utf-8", null)
  }

  // #819: the WebView's own adapter, plus the end of the print screen (saved or cancelled): the hold is over
  private inner class HeldAdapter(private val a: PrintDocumentAdapter) : PrintDocumentAdapter() {
    override fun onStart() = a.onStart()
    override fun onLayout(old: PrintAttributes?, new: PrintAttributes, c: CancellationSignal?, cb: LayoutResultCallback, x: Bundle?) =
      a.onLayout(old, new, c, cb, x)
    override fun onWrite(pages: Array<out PageRange>, out: ParcelFileDescriptor, c: CancellationSignal?, cb: WriteResultCallback) =
      a.onWrite(pages, out, c, cb)
    override fun onFinish() { PrintHold.stop(this@MainActivity); a.onFinish() }
  }

  // PR #38 F1: minSdk is 30 (Android 11), so "All files access" is the one storage permission;
  // there is no legacy READ/WRITE_EXTERNAL_STORAGE branch
  private fun allFiles(): Boolean = Environment.isExternalStorageManager()

  inner class Bridge {
    @JavascriptInterface fun pickTree() { ui.post { pickTree.launch(null) } }
    // M9.1: the page focused a field from a gesture that was not a tap (a pull-down), which Android does not raise
    // the keyboard for; show it for the focused WebView
    @JavascriptInterface fun showIme() {
      ui.post {
        val w = web ?: return@post
        w.requestFocus()
        (getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager).showSoftInput(w, 0)
      }
    }
    // android-p2a M14.1 "Toggle keyboard": the palette runs it with the keyboard up -> hide it for the WebView
    @JavascriptInterface fun hideIme() {
      ui.post {
        val w = web ?: return@post
        (getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager).hideSoftInputFromWindow(w.windowToken, 0)
      }
    }
    // android-p2a M14.1 "Share": the note's text (+ its name as the subject) to the Android share sheet
    @JavascriptInterface fun share(title: String, text: String) {
      ui.post {
        val send = Intent(Intent.ACTION_SEND).setType("text/plain")
          .putExtra(Intent.EXTRA_SUBJECT, title).putExtra(Intent.EXTRA_TEXT, text)
        startActivity(Intent.createChooser(send, title))
      }
    }
    // PDF export: job = {title, size, landscape} from export_pdf; false = nothing to print or no print service
    @JavascriptInterface fun printPdf(job: String): Boolean {
      val f = java.io.File(cacheDir, "pdf-export.html")
      val j = try { JSONObject(job) } catch (e: org.json.JSONException) { return false }
      if (getSystemService(PRINT_SERVICE) == null) return false
      val html = try { f.readText() } catch (e: java.io.IOException) { return false } finally { f.delete() }
      ui.post { printPage(html, j.optString("title", "note"), j.optString("size"), j.optBoolean("landscape")) }
      return true
    }
    // #830: dark app theme = light icons in the status and navigation bar, and the other way round
    @JavascriptInterface fun barsDark(dark: Boolean) {
      ui.post {
        val c = WindowCompat.getInsetsController(window, window.decorView)
        c.isAppearanceLightStatusBars = !dark
        c.isAppearanceLightNavigationBars = !dark
      }
    }
    @JavascriptInterface fun trees(): String =
      JSONArray(contentResolver.persistedUriPermissions.map { it.uri.toString() }).toString()
    @JavascriptInterface fun allFiles(): Boolean = this@MainActivity.allFiles()
    @JavascriptInterface fun requestAllFiles() {
      ui.post {
        startActivity(Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, Uri.parse("package:$packageName")))
      }
    }
    // M1.1/M1.2 vault switch: one process per vault, so a switch relaunches the app (Rust has
    // already recorded the new vault as the last one, android_boot binds it). The relaunch runs from
    // a helper activity in its own process (RestartActivity), so the new app process never shares
    // a life with the old one.
    @JavascriptInterface fun restart() {
      ui.post {
        startActivity(Intent(this@MainActivity, RestartActivity::class.java)
          .putExtra(RestartActivity.PID, android.os.Process.myPid())
          .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        finishAffinity()
        Runtime.getRuntime().exit(0)
      }
    }
  }
}

// ":restart" process: wait for the old app process to be gone, start the launcher activity in a
// fresh task, then leave
class RestartActivity : android.app.Activity() {
  companion object { const val PID = "pid" }
  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    val old = intent.getIntExtra(PID, -1)
    if (old > 0) {
      android.os.Process.killProcess(old)
      // PR #38 F5: the launcher starts only once the old app process is gone (its vault lock goes with it),
      // up to 3 s; the new process's boot also waits for a lock still held (lib.rs run)
      val t0 = android.os.SystemClock.uptimeMillis()
      while (alive(old) && android.os.SystemClock.uptimeMillis() - t0 < 3000) Thread.sleep(20)
      android.util.Log.i("opensidian", "restart: old pid $old ${if (alive(old)) "still alive" else "gone"} after ${android.os.SystemClock.uptimeMillis() - t0} ms")
    }
    packageManager.getLaunchIntentForPackage(packageName)?.let { startActivity(Intent.makeRestartActivityTask(it.component)) }
    finish()
    Runtime.getRuntime().exit(0)
  }
  // a zombie (exited, not yet reaped) reads an empty cmdline and has already dropped its fds and locks
  private fun alive(pid: Int): Boolean =
    try { java.io.File("/proc/$pid/cmdline").readText().trimEnd('\u0000') == packageName } catch (e: Exception) { false }
}
