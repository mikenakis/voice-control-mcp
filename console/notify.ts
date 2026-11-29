// [Claude] Push notifications to the phone of Alex through ntfy (https://ntfy.sh), the public server.
// [Claude] The topic name is the only secret: anyone who knows it can read and send notifications, so it is a long random
// [Claude] name kept owner-only in the state folder of the bridge (`ntfy-topic`), created by `claude-bridge ntfy`.

import fs from 'node:fs';
import path from 'node:path';
import { randomBytes } from 'node:crypto';

export const NTFY_SERVER = 'https://ntfy.sh';

/**
 * [Claude] ntfy priorities (https://docs.ntfy.sh/publish/#message-priority): 4 (high) for a job that finished, 5 (max)
 * [Claude] for a job that waits for Alex or went wrong.
 * [Claude] Normal priority (3) is not used, because Android can hold normal-priority messages back for minutes while
 * [Claude] the phone is idle.
 */
export type Priority = 4 | 5;

export interface Notice {
  title: string;
  message: string;
  priority: Priority;
}

export type Notifier = (n: Notice) => void;

/** [Claude] Returns the topic in `file`, or undefined when notifications aren't set up. */
export function readTopic(file: string): string | undefined {
  if (!fs.existsSync(file)) return undefined;
  const topic = fs.readFileSync(file, 'utf8').trim();
  if (!/^[A-Za-z0-9_-]{20,64}$/.test(topic)) throw new Error(`The ntfy topic in ${file} is not a valid topic name.`);
  return topic;
}

/** [Claude] Returns the topic in `file`, creating a random one first when there is none. */
export function ensureTopic(file: string): string {
  const existing = readTopic(file);
  if (existing) return existing;
  fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
  const topic = `bridge-${randomBytes(18).toString('base64url')}`;
  fs.writeFileSync(file, topic + '\n', { mode: 0o600 });
  return topic;
}

/**
 * [Claude] Creates a notifier that posts to `topic`.
 * [Claude] A notification that can't be sent is logged and dropped, because a network problem must not stop a job.
 */
export function ntfyNotifier(topic: string, log: (m: string) => void, post: typeof fetch = fetch): Notifier {
  return (n) => {
    const body = truncateUtf8(n.message, MAX_BODY_BYTES);
    post(`${NTFY_SERVER}/${topic}`, { method: 'POST', body, headers: { Title: asciiHeader(n.title), Priority: String(n.priority) } })
      .then((r) => {
        if (!r.ok) log(`ntfy refused "${n.title}": HTTP ${r.status}`);
      })
      .catch((e: Error) => log(`ntfy could not send "${n.title}": ${e.message}`));
  };
}

// [Claude] ntfy delivers a body longer than 4,096 bytes as an attached file instead of as text, so the body is cut to that
// [Claude] many bytes.
const MAX_BODY_BYTES = 4096;

/** [Claude] Returns the longest start of `s` whose UTF-8 encoding fits in `maxBytes`, without splitting a character. */
export function truncateUtf8(s: string, maxBytes: number): string {
  const bytes = Buffer.from(s, 'utf8');
  if (bytes.length <= maxBytes) return s;
  let end = maxBytes;
  // [Claude] Back off over continuation bytes (10xxxxxx), so that the cut falls at the start of a character.
  while (end > 0 && (bytes[end] & 0xc0) === 0x80) end--;
  return bytes.subarray(0, end).toString('utf8');
}

/** [Claude] A header value as ASCII, because fetch refuses other characters in headers. */
function asciiHeader(s: string): string {
  return s.replace(/[^\x20-\x7e]/g, '?').slice(0, 200);
}
