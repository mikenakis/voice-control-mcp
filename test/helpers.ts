import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type { SessionCallbacks, SessionFactory, SessionHandle, SessionOptions } from '../console/session.ts';

export function tempDir(prefix = 'voice-control-test-'): string {
  // [Claude] Use the native realpath, as Voice Control MCP does, so that on Windows the folder has its full long name.
  return fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), prefix)));
}

/** A git repository with one commit. */
export function gitRepo(dir: string): string {
  fs.mkdirSync(dir, { recursive: true });
  const g = (...a: string[]) => execFileSync('git', ['-C', dir, ...a], { stdio: 'ignore' });
  g('init', '-q', '-b', 'main');
  fs.writeFileSync(path.join(dir, 'README.md'), 'hi\n');
  g('add', '.');
  g('-c', 'user.name=t', '-c', 'user.email=t@example.com', 'commit', '-q', '-m', 'first');
  return dir;
}

export class FakeSession implements SessionHandle {
  opts: SessionOptions;
  cb: SessionCallbacks;
  typed: string[] = [];
  interrupted = 0;
  closed = false;
  exited = false;
  /** [Claude] Whether close() leaves the process running until exit() is called, as a real /exit takes a moment. */
  slowExit = false;
  constructor(opts: SessionOptions, cb: SessionCallbacks) {
    this.opts = opts;
    this.cb = cb;
  }
  get alive() {
    return !this.exited && !this.closed;
  }
  type(t: string) {
    this.typed.push(t);
  }
  /** [Claude] How many interrupts dropped the queued messages. */
  droppedQueue = 0;
  interrupt(dropQueued = false) {
    this.interrupted++;
    if (dropQueued) this.droppedQueue++;
  }
  close() {
    this.closed = true;
    if (!this.slowExit) this.exit(0);
  }
  exit(code: number | null) {
    if (this.exited) return;
    this.exited = true;
    this.cb.onExit(code, 'screen');
  }
  stop(reply: string, transcriptPath?: string) {
    this.cb.onEvent({ hook_event_name: 'Stop', last_assistant_message: reply, transcript_path: transcriptPath });
  }
  /** [Claude] The PreToolUse hook event of a tool call. */
  tool(name: string, input: unknown) {
    this.cb.onEvent({ hook_event_name: 'PreToolUse', tool_name: name, tool_input: input });
  }
}

export function fakeFactory(): { factory: SessionFactory; sessions: FakeSession[] } {
  const sessions: FakeSession[] = [];
  return {
    sessions,
    factory: (o, cb) => {
      const s = new FakeSession(o, cb);
      sessions.push(s);
      return s;
    },
  };
}
