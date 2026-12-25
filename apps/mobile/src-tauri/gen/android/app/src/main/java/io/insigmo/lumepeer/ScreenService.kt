package io.insigmo.lumepeer

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.ClipData
import android.content.ClipboardManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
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

  /**
   * A phone nobody touches with a finger turns itself off, and the showing
   * ends with it.
   */
  @Suppress("DEPRECATION")
  private val awake by lazy {
    getSystemService(PowerManager::class.java)
      .newWakeLock(PowerManager.SCREEN_BRIGHT_WAKE_LOCK, "lumepeer:guest")
      .apply { setReferenceCounted(false) }
  }

  /** Who is looking, for the notification. */
  private var watcher: String? = null

  /** Whether [Touch] is in this application: the ordinary one is without. */
  private val hands by lazy {
    try {
      packageManager.getServiceInfo(ComponentName(this, Touch::class.java), 0)
      true
    } catch (_: PackageManager.NameNotFoundException) {
      false
    }
  }

  @Volatile private var showing = false

  /**
   * A phone that is off draws nothing, and the guest would look at the last
   * picture. Android 15 and later end the showing by themselves once it is
   * locked; before that nothing would.
   */
  private val off = object : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) = stopSelf()
  }

  /**
   * Of the networks themselves and not of "the" network, which with a VPN on
   * stays the same one when the phone leaves its Wi-Fi.
   */
  private val networks = object : ConnectivityManager.NetworkCallback() {
    override fun onAvailable(network: Network) = Phone.moved()

    override fun onLost(network: Network) = Phone.moved()
  }

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    when (intent?.action) {
      SHOW -> show(intent)
      ANSWER -> Phone.answer(intent.getStringExtra(LABEL) ?: "", intent.getIntExtra(HOW, Phone.NO))
      // Since Android 14 a person may wipe it away, and then nothing would say
      // that somebody sees this phone.
      WIPED -> if (showing) notes().notify(NOTE, shownNote())
      else -> stopSelf()
    }
    // Started again without the person's yes, it would have nothing to show.
    return START_NOT_STICKY
  }

  private fun show(intent: Intent) {
    startForeground(NOTE, shownNote(), ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION)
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
    Phone.shown(true, hands)
    awake.acquire(ALONE_MS)
    registerReceiver(off, IntentFilter(Intent.ACTION_SCREEN_OFF))
    getSystemService(ConnectivityManager::class.java).registerNetworkCallback(
      NetworkRequest.Builder().addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET).build(),
      networks,
    )
    thread(name = "guest-orders") {
      while (showing) {
        val order = Phone.next(Touch.current != null) ?: continue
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
      // In this order: Android lays the mirror out once, at the change of
      // size, for the surface it has at that moment.
      there.surface = surface
      there.resize(width, height, density)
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
    val called = name.ifEmpty { text("somebody") }
    if (state == "waiting") {
      notes().notify(QUESTION, askedNote(label, called))
    } else {
      notes().cancel(QUESTION)
    }
    watcher = called.takeIf { here }
    notes().notify(NOTE, shownNote())
    awake.acquire(if (here) LONGEST_SESSION_MS else ALONE_MS)
  }

  private fun notes() = getSystemService(NotificationManager::class.java)

  /** There for as long as the screen is shown, with the button that ends it. */
  private fun shownNote(): Notification =
    note(SHOWN, NotificationManager.IMPORTANCE_LOW, text("shown"), watcher)
      .addAction(action("stop", STOP, STOP_REQUEST))
      .setDeleteIntent(tell(WIPED, WIPED_REQUEST))
      .build()

  /** The question whether to let a guest in, beside the other one. */
  private fun askedNote(label: String, name: String): Notification =
    note(ASKED, NotificationManager.IMPORTANCE_HIGH, name, text("asked"))
      // While a screen is shown, Android 15 and later blank every notification
      // but that of the showing itself and those that say they are public.
      .setVisibility(Notification.VISIBILITY_PUBLIC)
      .addAction(answer("deny", label, Phone.NO))
      .addAction(answer("view", label, Phone.VIEW))
      .apply { if (hands) addAction(answer("allow", label, Phone.CONTROL)) }
      .build()

  private fun note(channel: String, loud: Int, title: String, more: String?): Notification.Builder {
    notes().createNotificationChannel(NotificationChannel(channel, text(channel), loud))
    val open = PendingIntent.getActivity(
      this,
      0,
      Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
      PendingIntent.FLAG_IMMUTABLE,
    )
    return Notification.Builder(this, channel)
      .setSmallIcon(android.R.drawable.ic_menu_view)
      .setContentTitle(title)
      .setContentText(more)
      .setContentIntent(open)
      .setOngoing(true)
  }

  private fun answer(name: String, label: String, how: Int) =
    action(name, ANSWER, how) { putExtra(LABEL, label).putExtra(HOW, how) }

  private fun action(name: String, what: String, request: Int, with: Intent.() -> Unit = {}) =
    Notification.Action.Builder(null, text(name), tell(what, request, with)).build()

  private fun tell(what: String, request: Int, with: Intent.() -> Unit = {}) =
    PendingIntent.getService(
      this,
      request,
      Intent(this, ScreenService::class.java).setAction(what).apply(with),
      PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )

  /** The application was wiped away, and what answers guests goes with it. */
  override fun onTaskRemoved(rootIntent: Intent?) = stopSelf()

  override fun onDestroy() {
    if (showing) {
      unregisterReceiver(off)
      getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(networks)
    }
    showing = false
    notes().cancel(QUESTION)
    Phone.shown(false, hands)
    Touch.current?.letGo()
    if (awake.isHeld) {
      awake.release()
    }
    picture?.release()
    projection?.stop()
    super.onDestroy()
  }

  companion object {
    const val SHOW = "show"
    const val STOP = "stop"
    const val CONSENT = "consent"
    private const val ANSWER = "answer"
    private const val WIPED = "wiped"
    private const val LABEL = "label"
    private const val HOW = "how"
    private const val NOTE = 1
    private const val QUESTION = 2

    // Above the numbers of the three answers, which are requests too.
    private const val STOP_REQUEST = 10
    private const val WIPED_REQUEST = 11

    /** Channels, each named by the text of the same name. */
    private const val SHOWN = "shown"
    private const val ASKED = "asked"
    private const val LONGEST_SESSION_MS = 12L * 60 * 60 * 1000

    /**
     * How long the phone stays lit without a guest: for as long as one whose
     * link dropped may come back to its session (`RECONNECT_WINDOW_SECS`).
     */
    private const val ALONE_MS = 5L * 60 * 1000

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
