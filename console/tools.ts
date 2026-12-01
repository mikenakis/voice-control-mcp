// [Claude] The actions of the MCP tool (shared/protocol.ts), run on Orion against the job runner. Every reply is a few
// short plain sentences, because voice Claude reads it aloud.

import { type ToolResult, toolWaitSeconds, WAIT_ACTION } from '../shared/protocol.ts';
import path from 'node:path';
import { BridgeError } from './errors.ts';
import { type JobRunner, latestStep, questionIn } from './jobs.ts';
import { JOB_PREFIX } from './machine.ts';
import type { Job, ProgressStep } from './store.ts';

/** [Claude] "3", "j3", "J3", "job 3" → "j3" ("m3" for `prefix` "m"); a letter given is kept ("m3" stays "m3"). */
export function jobId(raw: unknown, prefix = JOB_PREFIX): string | undefined {
  const m = String(raw ?? '').trim().match(/^(?:job\s*)?([a-z])?\s*(\d+)$/i);
  return m ? `${m[1]?.toLowerCase() ?? prefix}${m[2]}` : raw ? String(raw).trim() : undefined;
}

/** [Claude] A folder as Alex hears it: "your home folder", a path under home starting with "~/", or the full path. */
export function where(job: Job, home: string): string {
  const folder = job.addDir ?? job.cwd;
  if (folder === home) return 'your home folder';
  const rel = path.relative(home, folder);
  return rel && !rel.startsWith('..') && !path.isAbsolute(rel) ? `~/${rel.split(path.sep).join('/')}` : folder;
}

/** The name of the question a job is waiting on, like "j1.3", which `answer` must quote; else undefined. */
export function questionId(job: Job): string | undefined {
  return job.status === 'permission' || job.status === 'question' ? `${job.id}.${job.asks ?? 0}` : undefined;
}

/** [Claude] "j1.3", "1.3", "J1 .3" → "j1.3" ("m1.3" for `prefix` "m"). */
function normalQuestionId(raw: unknown, prefix = JOB_PREFIX): string | undefined {
  const m = String(raw ?? '').trim().match(/^([a-z])?\s*(\d+)\s*\.\s*(\d+)$/i);
  return m ? `${m[1]?.toLowerCase() ?? prefix}${m[2]}.${m[3]}` : undefined;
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

/** One job, spoken; for a working job, only the steps after step `after` (default: only the latest step). */
export function describe(job: Job, now = Date.now(), after?: number): string {
  switch (job.status) {
    case 'working':
      return `${job.id} is working on: ${job.title}.${activity(job, now, after)}`;
    case 'permission':
      return `${job.id} is waiting for a yes or no. It wants to ${job.permission?.summary ?? 'do something'}. (Question ${questionId(job)}.)`;
    case 'question': {
      // [Claude] Say the text above the question line too, because a job explains its question there (j89.3 and j89.4
      // [Claude] on 2026-11-23 reached Alex as the bare question).
      const reply = (job.lastReply ?? '').trim();
      const question = questionIn(reply);
      if (question === undefined) return `${job.id} asked: ${reply} (Question ${questionId(job)}.)`;
      const explanation = reply.slice(0, reply.lastIndexOf('\n') + 1).trim();
      const asked = `asked: ${question} (Question ${questionId(job)}.)`;
      return explanation ? `${job.id} wrote: ${explanation}\n\nThen it ${asked}` : `${job.id} ${asked}`;
    }
    case 'done':
      return `${job.id} finished. ${job.lastReply ?? ''}`.trim();
    case 'failed':
      return `${job.id} failed. ${job.error ?? ''}`.trim();
    case 'stopped':
      return `${job.id} was stopped.`;
    case 'held':
      return `${job.id} is held while the bridge restarts to apply an update. It starts by itself as soon as the bridge is back, in a few seconds.`;
  }
}

const YES = /^(yes|yeah|yep|yup|sure|ok(ay)?|allow|approve|go ahead|do it)\b/i;
const NO = /^(no|nope|nah|deny|don'?t|do not|stop|cancel)\b/i;

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/**
 * Wait while the job works, up to `seconds`; then the job as it is.
 * [Claude] Progress steps do not end the wait, because a result that arrives in the background can cut voice Claude
 * [Claude] off mid-sentence, so voice Claude hears steps only when Alex asks for them.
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
    if (e instanceof BridgeError) return { text: e.message, isError: true };
    throw e;
  }
}

async function run(runner: JobRunner, name: string, args: Record<string, unknown>, waits: typeof toolWaitSeconds): Promise<ToolResult> {
  const latest = () => runner.list()[0];
  const pick = (raw: unknown): Job => {
    const id = jobId(raw);
    if (id) return runner.get(id);
    const j = latest();
    if (!j) throw new BridgeError('There are no jobs yet.');
    return j;
  };

  switch (name) {
    case 'send_to_claude_code': {
      const message = String(args.message ?? '');
      const wait = waits(name, args);
      if (args.job) {
        const id = jobId(args.job)!;
        const before = runner.get(id).lastStep ?? 0;
        const sent = runner.send(id, message);
        const job = await settle(runner, sent.id, wait);
        return { text: job.status === 'working' ? `Sent to ${job.id}. It's working on it.${spokenSteps(job, before)}${heardMarker(job)}` : describe(job) };
      }
      const started = runner.start({ message, folder: args.folder ? String(args.folder) : undefined });
      const job = await settle(runner, started.id, wait);
      return { text: job.status === 'working' ? `Started ${job.id} in ${where(job, runner.home)}. It's still working.${spokenSteps(job, 0)}${heardMarker(job)}` : describe(job) };
    }

    case WAIT_ACTION: {
      const job = await settle(runner, pick(args.job).id, waits(name, args));
      // [Claude] Leave the steps and the "(Heard up to step N.)" marker out of a wait that ran out, because voice
      // [Claude] Claude starts the next wait without a word to Alex, so the steps must still be new when he asks.
      if (job.status === 'working') return { text: `Nothing yet: ${job.id} is still working. Call ${WAIT_ACTION} again to keep waiting.` };
      return { text: describe(job) };
    }

    case 'get_job_status':
      return { text: describe(pick(args.job), Date.now(), stepNumber(args.after)) };

    case 'anything_waiting': {
      const notices = runner.takeNotices().join(' ');
      const say = (text: string) => ({ text: notices ? `${notices} ${text}` : text });
      const job = latest();
      if (!job) return say('Nothing needs you. There are no jobs yet.');
      if (job.status === 'permission' || job.status === 'question' || job.status === 'failed') return say(describe(job));
      if (job.status === 'working') return say(`Nothing needs you right now. ${describe(job)}`);
      return say(`Nothing needs you. The last job: ${describe(job)}`);
    }

    case 'answer': {
      // Idempotent, because the app may send the same call again: an answer names the question it
      // answers, and one that doesn't match the job's current question is ignored.
      const answer = String(args.answer ?? '').trim();
      if (!answer) throw new BridgeError('The answer is empty.');
      const asked = normalQuestionId(args.question);
      if (!asked) throw new BridgeError(`Say which question this answers: its name, like ${JOB_PREFIX}1.3, as the job status gave it.`);
      const job = runner.get(asked.slice(0, asked.indexOf('.')));
      if (questionId(job) !== asked) return { text: `Ignored: question ${asked} is already answered or no longer asked. ${describe(job)}` };
      if (job.status === 'permission') {
        const decision = YES.test(answer) ? 'yes' : NO.test(answer) ? 'no' : undefined;
        if (!decision) return { text: `${job.id} needs a plain yes or no. It wants to ${job.permission?.summary}. (Question ${asked}.)`, isError: true };
        const before = job.lastStep ?? 0;
        runner.answer(decision, job.id);
        const after = await settle(runner, job.id, waits(name, args));
        const told = decision === 'yes' ? `Told ${job.id} yes.` : `Told ${job.id} no.`;
        const carrying = `${told} ${decision === 'yes' ? "It's carrying on." : "It won't do that."}${spokenSteps(after, before)}${heardMarker(after)}`;
        return { text: after.status === 'working' ? carrying : `${told} ${describe(after)}` };
      }
      if (job.status === 'question') {
        const before = job.lastStep ?? 0;
        runner.send(job.id, answer);
        const after = await settle(runner, job.id, waits(name, args));
        return { text: after.status === 'working' ? `Sent your answer to ${job.id}. It's working on it.${spokenSteps(after, before)}${heardMarker(after)}` : describe(after) };
      }
      return { text: `Ignored: ${job.id} isn't waiting for an answer. ${describe(job)}` };
    }

    case 'stop_job': {
      // Idempotent like answer, because the app may send the same call again.
      const id = jobId(args.job);
      const job = id ? runner.get(id) : (runner.busy() ?? runner.held());
      if (!job) return { text: 'No job is running, so there is nothing to stop.' };
      if (job.status === 'stopped') return { text: `${job.id} is already stopped.` };
      if (job.status !== 'working' && job.status !== 'permission' && job.status !== 'held') return { text: `${job.id} isn't running, so there is nothing to stop. ${describe(job)}` };
      runner.stop(job.id);
      return { text: `Stopped ${job.id}. New jobs can start now, and ${job.id} can be continued with a new message.` };
    }

    default:
      return { text: `Unknown tool ${name}.`, isError: true };
  }
}
