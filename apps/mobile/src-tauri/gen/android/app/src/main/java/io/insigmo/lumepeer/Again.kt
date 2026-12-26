package io.insigmo.lumepeer

import android.app.Activity
import android.content.Intent
import android.os.Binder
import android.os.Bundle
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.Process
import android.os.RemoteException

/**
 * Opens the application in a new process once the old one is gone.
 *
 * A process of ours ends with its window. Android may take the window away and
 * keep the process frozen, so that it only comes to its end when the application
 * is opened again, and it takes the new window along. This stands in a process of
 * its own meanwhile.
 *
 * The system says when the old one is gone: another process cannot be looked up in
 * `/proc`. Nothing is opened before that, because in the old process it would only
 * come back here.
 */
class Again : Activity() {
  private val turn = Handler(Looper.getMainLooper())
  private val gone = IBinder.DeathRecipient { turn.post { reopen() } }
  private var old: IBinder? = null

  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    val process = intent.extras?.getBinder(OLD) ?: return finish()
    try {
      process.linkToDeath(gone, 0)
      old = process
    } catch (_: RemoteException) {
      return reopen()
    }
    // It has guests to say goodbye to, which takes it a second at most.
    turn.postDelayed({ Process.killProcess(intent.getIntExtra(PID, 0)) }, PATIENCE_MS)
    turn.postDelayed({ finish() }, 2 * PATIENCE_MS)
  }

  private fun reopen() {
    if (isFinishing) return
    startActivity(
      Intent(this, MainActivity::class.java).setAction(intent.action).setData(intent.data),
    )
    finish()
  }

  override fun onDestroy() {
    turn.removeCallbacksAndMessages(null)
    old?.unlinkToDeath(gone, 0)
    super.onDestroy()
  }

  companion object {
    private const val OLD = "old"
    private const val PID = "pid"
    private const val PATIENCE_MS = 3_000L

    /** Lives as long as this process does. */
    private val alive = Binder()

    /** Instead of `window`, which was opened in a process that is about to end. */
    fun open(window: Activity) {
      val process = Bundle().apply { putBinder(OLD, alive) }
      window.startActivity(
        Intent(window, Again::class.java)
          .setAction(window.intent.action)
          .setData(window.intent.data)
          .putExtras(process)
          .putExtra(PID, Process.myPid()),
      )
      window.finish()
    }
  }
}
