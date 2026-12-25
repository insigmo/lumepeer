package io.insigmo.lumepeer

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.accessibilityservice.InputMethod
import android.accessibilityservice.GestureDescription.StrokeDescription
import android.content.Intent
import android.graphics.Path
import android.graphics.PointF
import android.hardware.display.DisplayManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.DisplayMetrics
import android.view.Display
import android.text.InputType
import android.view.InputDevice
import android.view.KeyCharacterMap
import android.view.KeyEvent
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import androidx.annotation.RequiresApi
import kotlin.math.abs

/**
 * The guest's finger and keys. Android lets an application touch another one
 * only as an accessibility service, which the person switches on in the
 * system's settings. It performs the orders of `orders.rs` and looks at
 * nothing: no event it is told of is read.
 */
class Touch : AccessibilityService() {
  private val main = Handler(Looper.getMainLooper())

  override fun onServiceConnected() {
    current = this
  }

  override fun onUnbind(intent: Intent?): Boolean {
    current = null
    return super.onUnbind(intent)
  }

  override fun onAccessibilityEvent(event: AccessibilityEvent?) = Unit

  override fun onInterrupt() = Unit

  fun perform(verb: String, rest: String) {
    when (verb) {
      "back" -> performGlobalAction(GLOBAL_ACTION_BACK)
      "home" -> performGlobalAction(GLOBAL_ACTION_HOME)
      "recents" -> performGlobalAction(GLOBAL_ACTION_RECENTS)
      "text" -> keyed { type(rest) }
      else -> {
        val words = rest.split(' ').mapNotNull { it.toIntOrNull() }
        when (verb) {
          "down" -> { liftScroll(); finger(Step.Down, place(words)) }
          "move" -> finger(Step.Move, place(words))
          "up" -> finger(Step.Up, place(words))
          "scroll" -> scroll(place(words), words[2], words[3])
          "pinch" -> pinch(place(words), words[2])
          "key" -> keyed(KEY_MS) { press(words[0], words[1]) }
        }
      }
    }
  }

  /** A place in 0..65535 each way, in pixels of the screen. */
  private fun place(words: List<Int>): PointF {
    val screen = screen()
    return PointF(
      words[0] / WHOLE * (screen.widthPixels - 1),
      words[1] / WHOLE * (screen.heightPixels - 1),
    )
  }

  private fun screen() = DisplayMetrics().also {
    @Suppress("DEPRECATION")
    getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY).getRealMetrics(it)
  }

  // --- one finger ------------------------------------------------------------
  //
  // A gesture is handed over whole, and a guest's is known only bit by bit. So
  // each bit is a gesture that says it will go on, and the next one goes on
  // from where it ended. The system takes one at a time.

  private enum class Step { Down, Move, Up }

  private val steps = ArrayDeque<Pair<Step, PointF>>()
  private var stroke: StrokeDescription? = null
  private var at = PointF()
  private var busy = false

  private fun finger(step: Step, to: PointF) {
    steps.addLast(step to to)
    next()
  }

  private fun next() {
    if (busy) {
      return
    }
    val (step, to) = steps.removeFirstOrNull() ?: return drawPinch()
    val before = stroke
    if (step == Step.Down) {
      if (before != null) {
        // The one before was never lifted.
        steps.addFirst(step to to)
        draw(before.continueStroke(line(listOf(at)), 0, SHORT_MS, false), at)
        return
      }
      at = to
      draw(StrokeDescription(line(listOf(to)), 0, SHORT_MS, true), to)
      return
    }
    if (before == null) {
      // The finger this belongs to was lifted by the system.
      next()
      return
    }
    // Everything the finger did while the system was busy, in one line.
    val points = mutableListOf(to)
    while (step == Step.Move && steps.firstOrNull()?.first == Step.Move) {
      points.add(steps.removeFirst().second)
    }
    val lasts = if (step == Step.Move) MOVE_MS else SHORT_MS
    draw(before.continueStroke(line(points), 0, lasts, step == Step.Move), points.last())
  }

  private fun line(points: List<PointF>) = Path().apply {
    moveTo(at.x, at.y)
    points.forEach { lineTo(it.x, it.y) }
  }

  private fun draw(next: StrokeDescription, to: PointF) {
    at = to
    stroke = next.takeIf { it.willContinue() }
    dispatch(next)
  }

  private fun dispatch(vararg strokes: StrokeDescription) {
    busy = true
    val done = object : GestureResultCallback() {
      override fun onCompleted(gesture: GestureDescription?) {
        busy = false
        next()
      }

      // The person touched the screen themself, which comes first.
      override fun onCancelled(gesture: GestureDescription?) {
        busy = false
        stroke = null
        next()
      }
    }
    val gesture = GestureDescription.Builder().apply { strokes.forEach { addStroke(it) } }.build()
    if (!dispatchGesture(gesture, done, main)) {
      busy = false
      stroke = null
    }
  }

  /** Lifts whatever is still on the screen. */
  fun letGo() {
    main.removeCallbacks(lift)
    scrolling = false
    pinched = 0
    steps.clear()
    if (stroke != null) {
      finger(Step.Up, at)
    }
  }

  // --- the wheel ---------------------------------------------------------------
  //
  // A finger that goes the other way, and is lifted when the wheel has rested.

  private var scrolling = false
  private var wheel = PointF()
  private val lift = Runnable { liftScroll() }

  private fun liftScroll() {
    main.removeCallbacks(lift)
    if (scrolling) {
      scrolling = false
      finger(Step.Up, wheel)
    }
  }

  private fun scroll(over: PointF, dx: Int, dy: Int) {
    val screen = screen()
    val step = screen.heightPixels.coerceAtMost(screen.widthPixels) * NOTCH / WHEEL_UNITS
    val edge = EDGE * screen.heightPixels.coerceAtMost(screen.widthPixels)
    val right = screen.widthPixels - edge
    val bottom = screen.heightPixels - edge
    val start = PointF(over.x.coerceIn(edge, right), over.y.coerceIn(edge, bottom))
    var to = PointF(wheel.x - dx * step, wheel.y + dy * step)
    if (scrolling && (to.x < edge || to.x > right || to.y < edge || to.y > bottom)) {
      liftScroll()
    }
    if (!scrolling) {
      // From the far side if there is no room to go from where the pointer is.
      val x = if (start.x - dx * step in edge..right) start.x else if (dx > 0) right else edge
      val y = if (start.y + dy * step in edge..bottom) start.y else if (dy > 0) edge else bottom
      wheel = PointF(x, y)
      scrolling = true
      finger(Step.Down, wheel)
      to = PointF(
        (x - dx * step).coerceIn(edge, right),
        (y + dy * step).coerceIn(edge, bottom),
      )
    }
    wheel = to
    finger(Step.Move, to)
    main.removeCallbacks(lift)
    main.postDelayed(lift, WHEEL_REST_MS)
  }

  // --- two fingers -------------------------------------------------------------
  //
  // Apart or together, side by side over the pointer. Known whole, unlike the
  // others: what the wheel did while the system was busy makes one gesture.

  private var pinched = 0
  private var pinchOver = PointF()

  private fun pinch(over: PointF, dy: Int) {
    liftScroll()
    pinchOver = over
    pinched += dy
    next()
  }

  private fun drawPinch() {
    if (pinched == 0 || stroke != null) {
      return
    }
    val screen = screen()
    val side = screen.heightPixels.coerceAtMost(screen.widthPixels)
    val near = PINCH_NEAR * side
    val notches = (abs(pinched) / WHEEL_UNITS).coerceAtMost(PINCH_MOST)
    val far = near + PINCH * side * notches
    val x = pinchOver.x.coerceIn(far + 1, screen.widthPixels - far - 1)
    val y = pinchOver.y
    val (from, to) = if (pinched > 0) near to far else far to near
    pinched = 0
    val finger = { way: Int ->
      val path = Path().apply {
        moveTo(x + way * from, y)
        lineTo(x + way * to, y)
      }
      StrokeDescription(path, 0, PINCH_MS)
    }
    dispatch(finger(-1), finger(1))
  }

  // --- keys --------------------------------------------------------------------

  // A key goes to the field the long way, through its window, and text goes to
  // it directly: typed right after a key, it could arrive before it. So what
  // can be said directly is ([edit]), and the rest is given a moment.

  private val keys = ArrayDeque<Pair<Long, () -> Unit>>()
  private var keying = false

  private fun keyed(lasts: Long = 0, act: () -> Unit) {
    keys.addLast(lasts to act)
    if (!keying) {
      nextKey()
    }
  }

  private fun nextKey() {
    keying = false
    while (true) {
      val (lasts, act) = keys.removeFirstOrNull() ?: return
      act()
      if (lasts > 0) {
        keying = true
        main.postDelayed({ nextKey() }, lasts)
        return
      }
    }
  }

  private fun field(): AccessibilityNodeInfo? = findFocus(AccessibilityNodeInfo.FOCUS_INPUT)

  private fun type(text: String) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
      val into = inputMethod?.currentInputConnection
      if (into != null) {
        into.commitText(text, 1, null)
        return
      }
    }
    replace(text)
  }

  private fun press(code: Int, meta: Int) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
      val into = inputMethod?.currentInputConnection
      if (into != null) {
        if (edit(into, code, meta)) {
          return
        }
        val now = SystemClock.uptimeMillis()
        for (action in listOf(KeyEvent.ACTION_DOWN, KeyEvent.ACTION_UP)) {
          into.sendKeyEvent(
            KeyEvent(
              now, now, action, code, 0, meta, KeyCharacterMap.VIRTUAL_KEYBOARD, 0,
              KeyEvent.FLAG_SOFT_KEYBOARD or KeyEvent.FLAG_KEEP_TOUCH_MODE,
              InputDevice.SOURCE_KEYBOARD,
            ),
          )
        }
        return
      }
    }
    when {
      code == KeyEvent.KEYCODE_DEL -> replace("", backspace = true)
      code == KeyEvent.KEYCODE_ENTER && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R ->
        field()?.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.id)
    }
  }

  /** Backspace and the shortcuts of the clipboard, said to the field itself. */
  @RequiresApi(Build.VERSION_CODES.TIRAMISU)
  private fun edit(
    into: InputMethod.AccessibilityInputConnection,
    code: Int,
    meta: Int,
  ): Boolean {
    val kind = inputMethod?.currentInputEditorInfo?.inputType ?: InputType.TYPE_NULL
    if (kind == InputType.TYPE_NULL) {
      // A terminal or a game: it takes keys and has no text of its own.
      return false
    }
    if (code == KeyEvent.KEYCODE_DEL && meta == 0) {
      val around = into.getSurroundingText(2, 0, 0) ?: return false
      val before = around.text.subSequence(0, around.selectionStart.coerceIn(0, around.text.length))
      when {
        around.selectionStart != around.selectionEnd -> into.commitText("", 1, null)
        before.isEmpty() -> Unit
        else -> into.deleteSurroundingText(if (before.last().isLowSurrogate()) 2 else 1, 0)
      }
      return true
    }
    val action = SHORTCUTS[code].takeIf { meta == CTRL } ?: return false
    into.performContextMenuAction(action)
    return true
  }

  /**
   * Before Android 13 there is no typing, only a field's whole text: puts [put]
   * in place of what is selected, or of the character before the cursor.
   */
  private fun replace(put: String, backspace: Boolean = false) {
    val field = field()?.takeIf { it.isEditable } ?: return
    val old = if (field.isShowingHintText) "" else field.text?.toString().orEmpty()
    val from = field.textSelectionStart.takeIf { it in 0..old.length } ?: old.length
    val to = field.textSelectionEnd.takeIf { it in from..old.length } ?: from
    val begin = if (backspace && to == from && from > 0) old.offsetByCodePoints(from, -1) else from
    val text = old.substring(0, begin) + put + old.substring(to)
    field.performAction(
      AccessibilityNodeInfo.ACTION_SET_TEXT,
      Bundle().apply {
        putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, text)
      },
    )
    val cursor = begin + put.length
    field.performAction(
      AccessibilityNodeInfo.ACTION_SET_SELECTION,
      Bundle().apply {
        putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT, cursor)
        putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT, cursor)
      },
    )
  }

  companion object {
    /** The service while it is switched on. */
    @Volatile var current: Touch? = null
      private set

    private const val CTRL = KeyEvent.META_CTRL_ON or KeyEvent.META_CTRL_LEFT_ON
    private val SHORTCUTS = mapOf(
      KeyEvent.KEYCODE_A to android.R.id.selectAll,
      KeyEvent.KEYCODE_C to android.R.id.copy,
      KeyEvent.KEYCODE_V to android.R.id.paste,
      KeyEvent.KEYCODE_X to android.R.id.cut,
      KeyEvent.KEYCODE_Y to android.R.id.redo,
      KeyEvent.KEYCODE_Z to android.R.id.undo,
    )

    private const val WHOLE = 65535f
    private const val SHORT_MS = 10L
    private const val MOVE_MS = 20L
    private const val KEY_MS = 30L

    /** `WHEEL_UNITS_PER_NOTCH`, and how much of the screen one notch moves. */
    private const val WHEEL_UNITS = 100f
    private const val NOTCH = 0.25f
    private const val WHEEL_REST_MS = 120L

    /** How far from the middle a finger is at the least, and what a notch adds. */
    private const val PINCH_NEAR = 0.1f
    private const val PINCH = 0.1f
    private const val PINCH_MOST = 3f
    private const val PINCH_MS = 100L

    /** Nearer the edge a finger would be the system's own gesture. */
    private const val EDGE = 0.12f
  }
}
