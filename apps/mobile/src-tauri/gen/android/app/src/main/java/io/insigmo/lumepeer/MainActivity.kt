package io.insigmo.lumepeer

import android.os.Bundle
import android.view.View
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

class MainActivity : TauriActivity() {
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

  override fun onDestroy() {
    // The process outlives a window that is only built anew.
    if (isChangingConfigurations) used = false
    super.onDestroy()
  }

  private companion object {
    /** Whether this process has had its window, with which it ends. */
    var used = false
  }
}
