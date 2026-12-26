package io.insigmo.lumepeer

import android.content.res.Configuration
import android.os.Bundle
import android.view.View
import android.webkit.WebView
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import app.tauri.barcodescanner.BarcodeScannerPlugin
import app.tauri.plugin.PluginManager
import kotlin.math.roundToInt

class MainActivity : TauriActivity() {
  private var page: WebView? = null

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    if (used) {
      Again.open(this)
      return
    }
    used = true
    // The page keeps clear of the bars, the camera's cutout and the keyboard:
    // only recent WebViews tell a page where those are.
    val content = findViewById<View>(android.R.id.content)
    ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
      val taken = insets.getInsets(
        WindowInsetsCompat.Type.systemBars() or
          WindowInsetsCompat.Type.displayCutout() or
          WindowInsetsCompat.Type.ime(),
      )
      view.setPadding(taken.left, taken.top, taken.right, taken.bottom)
      WindowInsetsCompat.CONSUMED
    }
  }

  override fun onWebViewCreate(webView: WebView) {
    page = webView
    if (served) {
      // Android 10 and 11 make a window anew when the system changes its colours or
      // its way to navigate, whatever the manifest says. Tauri keeps the plugins, and
      // with them the window from before: the camera never opens for that one.
      PluginManager.load(webView, "barcode-scanner", BarcodeScannerPlugin(this), "{}")
      PluginManager.load(webView, "device", Device(this), "{}")
    }
    served = true
  }

  override fun onConfigurationChanged(newConfig: Configuration) {
    super.onConfigurationChanged(newConfig)
    // A page takes the size of the text from the system once, when it is made.
    page?.settings?.textZoom = (newConfig.fontScale * 100).roundToInt()
  }

  override fun onDestroy() {
    // The process outlives a window that is only built anew.
    if (isChangingConfigurations) used = false
    super.onDestroy()
  }

  private companion object {
    /** Whether this process has had its window, with which it ends. */
    var used = false

    /** Whether this process has had a page, for which Tauri made the plugins. */
    var served = false
  }
}
