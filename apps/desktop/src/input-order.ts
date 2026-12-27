// What a window sends its host, in the order it happened (ADR 0215).
//
// Every input command is answered by a task of its own on the Rust side, and
// two that are under way at once may overtake each other. A release that got
// ahead of its press left the button held down on the host: the click after it
// did nothing. A press ahead of its move clicked where the pointer had been.
// So the next command goes out once the one before it has been answered.

/** Hands one input command to the Rust side; settles with its answer. */
type Send = () => Promise<unknown>;

/** Sends input commands one after another. */
export class InputOrder {
  readonly #waiting: { send: Send; move: boolean }[] = [];
  #sending = false;

  /** Sends a press, a release or a wheel after everything put before it. */
  put(send: Send): void {
    this.#add(send, false);
  }

  /**
   * The same for a pointer move. One still waiting right behind another takes
   * its place, so a slow answer delays the pointer by one move and not by all
   * of them.
   */
  putMove(send: Send): void {
    this.#add(send, true);
  }

  #add(send: Send, move: boolean): void {
    const last = this.#waiting.at(-1);
    if (move && last?.move) {
      last.send = send;
    } else {
      this.#waiting.push({ send, move });
    }
    if (!this.#sending) {
      void this.#drain();
    }
  }

  async #drain(): Promise<void> {
    this.#sending = true;
    for (let next = this.#waiting.shift(); next; next = this.#waiting.shift()) {
      try {
        await next.send();
      } catch (error) {
        // Refused, or the session is gone. The next one may still be wanted:
        // it can be the release of what is held down.
        console.debug('an input command was refused:', error);
      }
    }
    this.#sending = false;
  }
}
