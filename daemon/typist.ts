// [Claude] Types messages into a live Claude Code session and makes sure Claude Code takes each one.
// [Claude] Hook events tell when typing works and when a message was taken; the screen is never read for that.
// [Claude] Findings this relies on (2026-11-15, 20 runs in auto mode with Remote Control):
// [Claude] - Text typed once the SessionStart hook has fired lands whole in the input box.
// [Claude] - Enter is ignored for about 5 s after SessionStart, while Remote Control connects, so Enter is pressed
// [Claude]   again every 200 ms until the UserPromptSubmit hook fires (23 to 27 Enters when typed at SessionStart).
// [Claude] - The prompt in UserPromptSubmit is exactly the typed text, so comparing the two catches a garbled message.
// [Claude]   The exception is a long message (j30, 1,176 characters, Claude Code 2.1.326):
// [Claude]   Claude Code takes it as a paste and wraps it in a <pasted_content> element, which is removed before
// [Claude] comparing.
// [Claude] Findings of 2026-11-29 (Claude Code on Linux, after m6 on Windows):
// [Claude] - A turn interrupted with Esc before its first tool call puts its message back into the input box, so a
// [Claude]   message typed next would be appended to that text.
// [Claude] - Ctrl+C empties the input box, however long its text; a burst of Ctrl+U doesn't do so reliably.
// [Claude]   Ctrl+C on an empty input box only shows "Press Ctrl-C again to exit", which the text typed next dismisses.
// [Claude] - Ctrl+C right after SessionStart ends Claude Code (exit code 130), so Ctrl+C is pressed only after an
// [Claude]   interrupt, when the TUI is surely up.
// [Claude] Findings of 2026-12-08 (Claude Code 2.1.339 on Windows):
// [Claude] - A message typed while a turn runs is queued ("Queued · ctrl+x ctrl+s to send now"), and UserPromptSubmit
// [Claude]   fires for it at once, so the typist confirms it like any other message.
// [Claude]   Claude Code then hands it to the running turn after its next tool call, or runs it as a turn of its own
// [Claude]   after the running turn ends; for that turn, no UserPromptSubmit fires (see unansweredQueued in jobs.ts).

/** [Claude] How long a message may take from type() until Claude Code takes it. */
export const DELIVERY_TIMEOUT_MS = 30_000;
/** [Claude] How often Enter is pressed until Claude Code takes the message. */
export const ENTER_INTERVAL_MS = 200;
/** [Claude] The key that empties the input box of Claude Code (Ctrl+C). */
export const CLEAR_INPUT = '\x03';

interface Outgoing {
  text: string;
  deadline: number;
  typed: boolean;
}

export class Typist {
  private started = false;
  /** [Claude] Whether the input box may hold text that was not typed by the typist (after an interrupt). */
  private inputDirty = false;
  private outbox: Outgoing[] = [];
  private key: (k: string) => void;
  private onFail: (why: string) => void;
  private now: () => number;

  constructor(key: (k: string) => void, onFail: (why: string) => void, now: () => number = Date.now) {
    this.key = key;
    this.onFail = onFail;
    this.now = now;
  }

  /** [Claude] Whether a message is still waiting to be taken (the owner then calls tick() every ENTER_INTERVAL_MS). */
  get busy(): boolean {
    return this.outbox.length > 0;
  }

  /** [Claude] Queues a message; newlines become spaces, because the TUI takes a typed newline as Enter. */
  type(text: string) {
    this.outbox.push({ text: text.replace(/\r?\n/g, ' '), deadline: this.now() + DELIVERY_TIMEOUT_MS, typed: false });
  }

  /** [Claude] Called for the SessionStart hook. */
  sessionStarted() {
    this.started = true;
  }

  /** [Claude] Called after Esc interrupted a turn, which may have put its message back into the input box. */
  interrupted() {
    this.inputDirty = true;
  }

  /** [Claude] Called for the UserPromptSubmit hook; a prompt that isn't the typed message fails the delivery. */
  submitted(prompt: string | undefined) {
    const next = this.outbox[0];
    if (!next?.typed) return; // [Claude] a prompt typed on the phone, or the one given on the command line
    this.outbox.shift();
    const received = unwrappedPrompt((prompt ?? '').trim());
    if (received !== next.text.trim()) {
      this.fail(`Claude Code received a different message than the one typed: "${String(prompt ?? '').slice(0, 200)}".`);
    }
  }

  /**
   * [Claude] Empties the input box if an interrupt may have left text in it, otherwise types the next message, or
   * [Claude] presses Enter again, or gives up once the deadline has passed.
   */
  tick() {
    const next = this.outbox[0];
    if (!next) return;
    if (this.now() > next.deadline) {
      this.fail(next.typed
        ? `Claude Code didn't take the message within ${DELIVERY_TIMEOUT_MS / 1000} s.`
        : `Claude Code didn't finish starting within ${DELIVERY_TIMEOUT_MS / 1000} s.`);
      return;
    }
    if (!this.started) return;
    // [Claude] Press Ctrl+C one tick before the text, and the first Enter one tick after the text, because the TUI
    // [Claude] takes keys that arrive together with text as part of a paste.
    if (!next.typed && this.inputDirty) {
      this.key(CLEAR_INPUT);
      this.inputDirty = false;
    } else if (!next.typed) {
      this.key(next.text);
      next.typed = true;
    } else this.key('\r');
  }

  /** [Claude] Drops every message not yet taken (the turn is interrupted, or the session ends). */
  cancel() {
    this.outbox = [];
  }

  private fail(why: string) {
    this.outbox = [];
    this.onFail(why);
  }
}

/**
 * [Claude] Matches a prompt that Claude Code took as a paste, as j30 received it:
 * [Claude] `<pasted_content id="c2b3">`, a newline, the text, a newline, `</pasted_content id="c2b3">`.
 * [Claude] The closing id must repeat the opening one, so text that merely contains such tags is not unwrapped.
 */
const PASTED_CONTENT = /^<pasted_content id="([^"]+)">\n([\s\S]*)\n<\/pasted_content id="\1">$/;

/** [Claude] Returns the trimmed text inside a <pasted_content> element, or `prompt` itself when it isn't one. */
export function unwrappedPrompt(prompt: string): string {
  const match = PASTED_CONTENT.exec(prompt);
  if (!match) return prompt;
  return match[2].trim();
}
