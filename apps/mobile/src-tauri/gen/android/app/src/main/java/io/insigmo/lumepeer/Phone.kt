package io.insigmo.lumepeer

import android.view.Surface

/** What `host.rs` answers: this phone as a host (ADR 0212). */
object Phone {
  init {
    System.loadLibrary("lumepeer_mobile")
  }

  /** The size to draw a screen of this size at: the width in the upper half. */
  @JvmStatic external fun size(width: Int, height: Int): Long

  /** Where to draw the screen, or null if there is no such place. */
  @JvmStatic external fun surface(width: Int, height: Int): Surface?

  /**
   * Says that the screen is being drawn, or is not any more. [hands] is whether
   * this application has a [Touch] that could be switched on.
   */
  @JvmStatic external fun shown(on: Boolean, hands: Boolean)

  /** Says that this phone is on another network. */
  @JvmStatic external fun moved()

  /**
   * Waits for the next order. Null if there was none for a while. [touch] is
   * whether there is a [Touch] to perform a guest's input.
   */
  @JvmStatic external fun next(touch: Boolean): String?

  /** Answers a guest: [CONTROL], [VIEW] or [NO]. */
  @JvmStatic external fun answer(label: String, answer: Int)

  const val CONTROL = 2
  const val VIEW = 1
  const val NO = 0
}
