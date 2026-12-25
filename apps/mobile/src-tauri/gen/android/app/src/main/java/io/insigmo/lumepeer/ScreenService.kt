package io.insigmo.lumepeer

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.util.DisplayMetrics
import android.view.Display
import kotlin.concurrent.thread

/**
 * Shows this phone's screen to a guest for as long as the person lets it: the
 * system asks them first, keeps a notification up meanwhile, and this service
 * is what may go on while another application is in front.
 */
class ScreenService : Service() {
  private val main = Handler(Looper.getMainLooper())
  private var projection: MediaProjection? = null
  private var picture: VirtualDisplay? = null
  private var drawn = 0L
  private var awake: PowerManager.WakeLock? = null

  @Volatile private var showing = false

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    when (intent?.action) {
      SHOW -> show(intent)
      ANSWER -> Phone.answer(intent.getStringExtra(LABEL) ?: "", intent.getIntExtra(HOW, Phone.NO))
      else -> stopSelf()
    }
    // Started again without the person's yes, it would have nothing to show.
    return START_NOT_STICKY
  }

  private fun show(intent: Intent) {
    startForeground(NOTE, note(null, null), ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION)
    if (showing) {
      told(true)
      return
    }
    val yes = consent(intent)
    val screen = yes?.let {
      getSystemService(MediaProjectionManager::class.java).getMediaProjection(Activity.RESULT_OK, it)
    }
    if (screen == null) {
      told(false)
      stopSelf()
      return
    }
    projection = screen
    screen.registerCallback(
      object : MediaProjection.Callback() {
        // The person stopped it in the system's own controls, or the phone
        // was locked.
        override fun onStop() = stopSelf()
      },
      main,
    )
    if (!draw()) {
      told(false)
      stopSelf()
      return
    }
    showing = true
    Phone.shown(true)
    thread(name = "guest-orders") {
      while (showing) {
        val order = Phone.next() ?: continue
        main.post { if (showing) perform(order) }
      }
    }
    told(true)
  }

  @Suppress("DEPRECATION")
  private fun consent(intent: Intent): Intent? = intent.getParcelableExtra(CONSENT)

  /** Has the system draw the screen, at its size of the moment. */
  private fun draw(): Boolean {
    val metrics = DisplayMetrics()
    @Suppress("DEPRECATION")
    getSystemService(DisplayManager::class.java)
      .getDisplay(Display.DEFAULT_DISPLAY)
      .getRealMetrics(metrics)
    val size = Phone.size(metrics.widthPixels, metrics.heightPixels)
    if (size == drawn) {
      return true
    }
    val width = (size shr 32).toInt()
    val height = size.toInt()
    val density = (metrics.densityDpi.toLong() * width / metrics.widthPixels).toInt().coerceAtLeast(1)
    val surface = Phone.surface(width, height) ?: return false
    val there = picture
    if (there == null) {
      picture = projection?.createVirtualDisplay(
        "lumepeer",
        width,
        height,
        density,
        DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
        surface,
        null,
        main,
      ) ?: return false
    } else {
      there.resize(width, height, density)
      there.surface = surface
    }
    drawn = size
    return true
  }

  override fun onConfigurationChanged(newConfig: Configuration) {
    super.onConfigurationChanged(newConfig)
    if (showing) {
      draw()
    }
  }

  private fun perform(order: String) {
    val verb = order.substringBefore(' ')
    val rest = order.substringAfter(' ', "")
    when (verb) {
      "guest" -> guest(rest)
      "clip" -> getSystemService(ClipboardManager::class.java)
        .setPrimaryClip(ClipData.newPlainText("", rest))
      else -> Touch.current?.perform(verb, rest)
    }
  }

  /** `waiting <label> <name>`, `here <label> <name>` or `gone`. */
  private fun guest(said: String) {
    val (state, label, name) = (said.split(' ', limit = 3) + listOf("", "")).take(3)
    val here = state == "here"
    getSystemService(NotificationManager::class.java).notify(
      NOTE,
      note(label.takeIf { state != "gone" }, name.takeIf { state == "waiting" }, here),
    )
    if (here && awake == null) {
      // A phone nobody touches with a finger turns itself off, and the picture
      // with it.
      @Suppress("DEPRECATION")
      awake = getSystemService(PowerManager::class.java)
        .newWakeLock(PowerManager.SCREEN_BRIGHT_WAKE_LOCK, "lumepeer:guest")
        .apply { acquire(LONGEST_SESSION_MS) }
    } else if (!here) {
      sleepAgain()
    }
  }

  private fun sleepAgain() {
    awake?.takeIf { it.isHeld }?.release()
    awake = null
  }

  private fun note(label: String?, waiting: String?, here: Boolean = false): Notification {
    val asked = label != null && waiting != null
    val channel = if (asked) ASKED else SHOWN
    getSystemService(NotificationManager::class.java).createNotificationChannel(
      NotificationChannel(
        channel,
        text(if (asked) "asked" else "shown"),
        if (asked) NotificationManager.IMPORTANCE_HIGH else NotificationManager.IMPORTANCE_LOW,
      ),
    )
    val open = PendingIntent.getActivity(
      this,
      0,
      Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
      PendingIntent.FLAG_IMMUTABLE,
    )
    val builder = Notification.Builder(this, channel)
      .setSmallIcon(android.R.drawable.ic_menu_view)
      .setContentTitle(
        when {
          asked -> waiting.orEmpty().ifEmpty { text("somebody") }
          here -> text("watched")
          else -> text("shown")
        },
      )
      .setContentText(if (asked) text("asked") else null)
      .setContentIntent(open)
      .setOngoing(true)
    if (asked) {
      builder.addAction(answer("deny", label!!, Phone.NO))
      builder.addAction(answer("view", label, Phone.VIEW))
      builder.addAction(answer("allow", label, Phone.CONTROL))
    } else {
      builder.addAction(action("stop", Intent(this, ScreenService::class.java).setAction(STOP), STOP_REQUEST))
    }
    return builder.build()
  }

  private fun answer(name: String, label: String, how: Int) = action(
    name,
    Intent(this, ScreenService::class.java).setAction(ANSWER).putExtra(LABEL, label).putExtra(HOW, how),
    how,
  )

  private fun action(name: String, intent: Intent, request: Int): Notification.Action {
    val pending = PendingIntent.getService(
      this,
      request,
      intent,
      PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )
    return Notification.Action.Builder(null, text(name), pending).build()
  }

  override fun onDestroy() {
    showing = false
    Phone.shown(false)
    Touch.current?.letGo()
    sleepAgain()
    picture?.release()
    projection?.stop()
    super.onDestroy()
  }

  companion object {
    const val SHOW = "show"
    const val STOP = "stop"
    const val CONSENT = "consent"
    private const val ANSWER = "answer"
    private const val LABEL = "label"
    private const val HOW = "how"
    private const val NOTE = 1
    private const val STOP_REQUEST = 10
    private const val SHOWN = "shown"
    private const val ASKED = "asked"
    private const val LONGEST_SESSION_MS = 12L * 60 * 60 * 1000

    /** What the notification says, in the page's language. */
    var texts: Map<String, String> = emptyMap()

    private fun text(name: String) = texts[name] ?: name

    /** Told once whether the screen is shown. */
    var asked: ((Boolean) -> Unit)? = null

    private fun told(shown: Boolean) {
      asked?.invoke(shown)
      asked = null
    }

    fun stop(context: Context) {
      context.stopService(Intent(context, ScreenService::class.java))
    }
  }
}
