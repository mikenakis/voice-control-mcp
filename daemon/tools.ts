// [Claude] The actions of the MCP tool (shared/protocol.ts), run on the machine against the job runner.
// [Claude] Every reply is a few short plain sentences, because voice Claude reads it aloud.
// [Claude] Replies speak only of the machine and its current work, never of jobs: the runner keeps only the current
// [Claude] job, so the machine alone says what is meant.

import { type ToolResult, toolWaitSeconds, WAIT_ACTION } from '../shared/protocol.ts';
import { createHash } from 'node:crypto';
import path from 'node:path';
import { VoiceControlError } from './errors.ts';
import { resolveFolder } from './folders.ts';
import { type JobRunner, latestStep, questionIn } from './jobs.ts';
import { MACHINE, MACHINE_NAME, MACHINE_SUBJECT } from './machine.ts';
import type { Job, ProgressStep } from './store.ts';

/**
 * [Claude] Returns a folder as the user hears it: "your home folder", a path under home starting with "~/", or the full
 * [Claude] path.
 */
export function where(job: Job, home: string): string {
  const folder = job.addDir ?? job.cwd;
  if (folder === home) return 'your home folder';
  const rel = path.relative(home, folder);
  return rel && !rel.startsWith('..') && !path.isAbsolute(rel) ? `~/${rel.split(path.sep).join('/')}` : folder;
}

/**
 * [Claude] Returns the reference of the question the job is waiting on, like "orion.kqfa", which `answer` must quote,
 * [Claude] or undefined when it waits on none.
 * [Claude] The part before the dot names the machine, so that the MCP server routes the answer there.
 * [Claude] The letters after it are derived from the session and the count of questions, so that each question gets
 * [Claude] its own reference, and nothing in it sounds like the name or number of a job.
 */
export function questionRef(job: Job, machine = MACHINE): string | undefined {
  if (job.status !== 'permission' && job.status !== 'question') return undefined;
  const digest = createHash('sha256').update(`${job.sessionId}:${job.asks ?? 0}`).digest();
  const letters = Array.from(digest.subarray(0, 4), (b) => String.fromCharCode(97 + (b % 26))).join('');
  return `${machine}.${letters}`;
}

/** [Claude] A length of time as voice Claude says it: "less than a minute", "3 minutes", "1 hour and 5 minutes". */
export function spokenDuration(ms: number): string {
  const minutes = Math.floor(ms / 60_000);
  if (minutes < 1) return 'less than a minute';
  const count = (n: number, unit: string) => `${n} ${unit}${n === 1 ? '' : 's'}`;
  if (minutes < 60) return count(minutes, 'minute');
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  return rest ? `${count(hours, 'hour')} and ${count(rest, 'minute')}` : count(hours, 'hour');
}

/** [Claude] "4", "step 4", 4 → 4; anything else → undefined. */
export function stepNumber(raw: unknown): number | undefined {
  const m = String(raw ?? '').trim().match(/^(?:step\s*)?(\d+)$/i);
  return m ? Number(m[1]) : undefined;
}

/**
 * [Claude] The steps of a working job that voice Claude has not heard yet: every note after step `after`, and the
 * [Claude] latest automatic step if it is newer than those notes.
 * [Claude] An automatic step older than the latest note is left out, because a later note already says more.
 * [Claude] Without `after`, only the latest step.
 */
export function newSteps(job: Job, after?: number): ProgressStep[] {
  if (after === undefined) {
    const step = latestStep(job);
    return step ? [step] : [];
  }
  const notes = (job.notes ?? []).filter((s) => s.n > after);
  const auto = job.autoStep;
  const fresh = auto && auto.n > after && auto.n > (notes.at(-1)?.n ?? 0) ? [auto] : [];
  return [...notes, ...fresh];
}

/** [Claude] A step as a spoken sentence: "reading jobs.ts" → "Reading jobs.ts." */
function sentence(note: string): string {
  const bare = note.replace(/[.!?]*$/, '');
  return `${bare.charAt(0).toUpperCase()}${bare.slice(1)}.`;
}

/** [Claude] The steps voice Claude has not heard, as spoken sentences, or an empty string. */
function spokenSteps(job: Job, after?: number): string {
  const steps = newSteps(job, after);
  if (!steps.length) return '';
  return ` ${steps.length === 1 ? 'Latest step' : 'New steps'}: ${steps.map((s) => sentence(s.note)).join(' ')}`;
}

/**
 * [Claude] The name of the latest step, like "(Heard up to step 7.)", which voice Claude passes back as `after`;
 * [Claude] empty while the job has no steps.
 */
function heardMarker(job: Job): string {
  return job.lastStep ? ` (Heard up to step ${job.lastStep}.)` : '';
}

/**
 * [Claude] The steps of a working job that voice Claude has not heard (after step `after`), and how long ago it last
 * [Claude] showed signs of life.
 */
export function activity(job: Job, now: number, after?: number): string {
  const since = job.activityAt ?? job.updatedAt;
  return `${spokenSteps(job, after)} Last activity ${spokenDuration(now - since)} ago.${heardMarker(job)}`;
}

/**
 * [Claude] The current work of the machine, spoken; when working, only the steps after step `after` (default: only the
 * [Claude] latest step).
 */
export function describe(job: Job, now = Date.now(), after?: number): string {
  switch (job.status) {
    case 'working':
      return `${MACHINE_SUBJECT} is working on: ${job.title}.${activity(job, now, after)}`;
    case 'permission':
      return `${MACHINE_SUBJECT} is waiting for a yes or no. It wants to ${job.permission?.summary ?? 'do something'}. (Ref ${questionRef(job)}.)`;
    case 'question': {
      // [Claude] Say the text above the question line too, because a job explains its question there (j89.3 and j89.4
      // [Claude] on 2026-11-23 reached the user as the bare question).
      const reply = (job.lastReply ?? '').trim();
      const question = questionIn(reply);
      if (question === undefined) return `${MACHINE_SUBJECT} asked: ${reply} (Ref ${questionRef(job)}.)`;
      const explanation = reply.slice(0, reply.lastIndexOf('\n') + 1).trim();
      const asked = `asked: ${question} (Ref ${questionRef(job)}.)`;
      return explanation ? `${MACHINE_SUBJECT} wrote: ${explanation}\n\nThen it ${asked}` : `${MACHINE_SUBJECT} ${asked}`;
    }
    case 'done':
      return `${MACHINE_SUBJECT} finished. ${job.lastReply ?? ''}`.trim();
    case 'failed':
      return `${MACHINE_SUBJECT} failed. ${job.error ?? ''}`.trim();
    case 'stopped':
      return `${MACHINE_SUBJECT} was stopped.`;
    case 'held':
      return `${MACHINE_SUBJECT} holds this until Voice Control MCP has restarted to apply an update. It starts by itself as soon as Voice Control MCP is back, in a few seconds.`;
  }
}

const YES = /^(yes|yeah|yep|yup|sure|ok(ay)?|allow|approve|go ahead|do it)\b/i;
const NO = /^(no|nope|nah|deny|don'?t|do not|stop|cancel)\b/i;

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/**
 * Wait while the job works, up to `seconds`; then the job as it is.
 * [Claude] Progress steps do not end the wait, because a result that arrives in the background can cut voice Claude
 * [Claude] off mid-sentence, so voice Claude hears steps only when the user asks for them.
 */
async function settle(runner: JobRunner, id: string, seconds: number): Promise<Job> {
  const until = Date.now() + seconds * 1000;
  let job = runner.get(id);
  while (job.status === 'working' && Date.now() < until) {
    await sleep(250);
    job = runner.get(id);
  }
  return job;
}

/** `waits` is how long each tool may wait for the job (tests shorten it). */
export async function runTool(runner: JobRunner, name: string, args: Record<string, unknown>, waits = toolWaitSeconds): Promise<ToolResult> {
  try {
    return await run(runner, name, args, waits);
  } catch (e) {
    if (e instanceof VoiceControlError) return { text: e.message, isError: true };
    throw e;
  }
}

const NOTHING_SENT = `Nothing has been sent to ${MACHINE_NAME} yet.`;

async function run(runner: JobRunner, name: string, args: Record<string, unknown>, waits: typeof toolWaitSeconds): Promise<ToolResult> {
  const current = (): Job => {
    const job = runner.current();
    if (!job) throw new VoiceControlError(NOTHING_SENT);
    return job;
  };

  switch (name) {
    case 'send_to_claude_code': {
      const message = String(args.message ?? '');
      const wait = waits(name, args);
      const folder = args.folder ? String(args.folder) : undefined;
      const latest = runner.current();
      // [Claude] Start new work in another folder than that of the current work, because Claude Code fixes the folder
      // [Claude] of a session when it starts.
      const fresh = args.new_work === true || !latest || (folder !== undefined && resolveFolder(folder, runner.home) !== latest.folder);
      if (!fresh) {
        const before = latest.lastStep ?? 0;
        const { job: sent, queued } = runner.send(latest.id, message);
        const job = await settle(runner, sent.id, wait);
        // [Claude] Say whether the message was queued, because a queued message is taken in only after the next step of
        // [Claude] the current work, or after that work.
        const how = queued
          ? `Queued for ${MACHINE_NAME}, which was busy: it takes the message in after its current step, or once its current work is done.`
          : `Sent to ${MACHINE_NAME}.`;
        return { text: job.status === 'working' ? `${how} It's working on it.${spokenSteps(job, before)}${heardMarker(job)}` : queued ? `${how} ${describe(job)}` : describe(job) };
      }
      const started = runner.start({ message, folder });
      const job = await settle(runner, started.id, wait);
      return { text: job.status === 'working' ? `Sent to ${MACHINE_NAME} as new work, in ${where(job, runner.home)}. It's working on it.${spokenSteps(job, 0)}${heardMarker(job)}` : describe(job) };
    }

    case WAIT_ACTION: {
      const job = await settle(runner, current().id, waits(name, args));
      // [Claude] Leave the steps and the "(Heard up to step N.)" marker out of a wait that ran out, because voice
      // [Claude] Claude starts the next wait without a word to the user, so the steps must still be new when asked for.
      if (job.status === 'working') return { text: `Nothing yet: ${MACHINE_NAME} is still working. Call ${WAIT_ACTION} again to keep waiting.` };
      return { text: describe(job) };
    }

    case 'get_status':
      return { text: describe(current(), Date.now(), stepNumber(args.after)) };

    case 'anything_waiting': {
      const notices = runner.takeNotices().join(' ');
      const say = (text: string) => ({ text: notices ? `${notices} ${text}` : text });
      const job = runner.current();
      if (!job) return say(`Nothing needs you. ${NOTHING_SENT}`);
      if (job.status === 'permission' || job.status === 'question' || job.status === 'failed') return say(describe(job));
      return say(`Nothing needs you right now. ${describe(job)}`);
    }

    case 'answer': {
      // Idempotent, because the app may send the same call again: an answer names the question it
      // answers, and one that doesn't match the job's current question is ignored.
      const answer = String(args.answer ?? '').trim();
      if (!answer) throw new VoiceControlError('The answer is empty.');
      const asked = String(args.ref ?? '').replace(/\s+/g, '').toLowerCase();
      if (!asked) throw new VoiceControlError(`Say which question this answers: its reference, like ${MACHINE}.abcd, as the status gave it.`);
      const job = current();
      if (questionRef(job) !== asked) return { text: `Ignored: that question is already answered or no longer asked. ${describe(job)}` };
      if (job.status === 'permission') {
        const decision = YES.test(answer) ? 'yes' : NO.test(answer) ? 'no' : undefined;
        if (!decision) return { text: `${MACHINE_SUBJECT} needs a plain yes or no. It wants to ${job.permission?.summary}. (Ref ${asked}.)`, isError: true };
        const before = job.lastStep ?? 0;
        runner.answer(decision, job.id);
        const after = await settle(runner, job.id, waits(name, args));
        const told = `Told ${MACHINE_NAME} ${decision}.`;
        const carrying = `${told} ${decision === 'yes' ? "It's carrying on." : "It won't do that."}${spokenSteps(after, before)}${heardMarker(after)}`;
        return { text: after.status === 'working' ? carrying : `${told} ${describe(after)}` };
      }
      const before = job.lastStep ?? 0;
      runner.send(job.id, answer);
      const after = await settle(runner, job.id, waits(name, args));
      return { text: after.status === 'working' ? `Sent your answer to ${MACHINE_NAME}. It's working on it.${spokenSteps(after, before)}${heardMarker(after)}` : describe(after) };
    }

    case 'stop': {
      // Idempotent like answer, because the app may send the same call again.
      const job = runner.current();
      if (job?.status === 'stopped') return { text: `${MACHINE_SUBJECT} is already stopped.` };
      if (!job || (job.status !== 'working' && job.status !== 'permission' && job.status !== 'held')) {
        return { text: `${MACHINE_SUBJECT} isn't working on anything, so there is nothing to stop.` };
      }
      runner.stop(job.id);
      return { text: `Stopped ${MACHINE_NAME}. It can take new work now, or carry on with this work when you send it more.` };
    }

    default:
      return { text: `Unknown action ${name}.`, isError: true };
  }
}
