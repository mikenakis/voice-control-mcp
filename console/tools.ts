// The MCP tools (shared/protocol.ts), run on Orion against the job runner. Every reply is a few short
// plain sentences, because voice Claude reads it aloud.

import { type ToolResult, toolWaitSeconds } from '../shared/protocol.ts';
import { BridgeError } from './errors.ts';
import { type JobRunner, questionIn } from './jobs.ts';
import type { Job } from './store.ts';

/** "3", "j3", "J3", "job 3" → "j3". */
export function jobId(raw: unknown): string | undefined {
  const m = String(raw ?? '').trim().match(/^(?:job\s*)?j?\s*(\d+)$/i);
  return m ? `j${m[1]}` : raw ? String(raw).trim() : undefined;
}

export function where(job: Job, home: string): string {
  const folder = job.addDir ?? job.cwd;
  return folder === home ? 'your home folder' : folder.startsWith(home + '/') ? '~' + folder.slice(home.length) : folder;
}

/** One job, spoken. */
export function describe(job: Job): string {
  switch (job.status) {
    case 'working':
      return `${job.id} is working on: ${job.title}.`;
    case 'permission':
      return `${job.id} is waiting for a yes or no. It wants to ${job.permission?.summary ?? 'do something'}.`;
    case 'question':
      return `${job.id} asked: ${questionIn(job.lastReply ?? '') ?? job.lastReply}`;
    case 'done':
      return `${job.id} finished. ${job.lastReply ?? ''}`.trim();
    case 'failed':
      return `${job.id} failed. ${job.error ?? ''}`.trim();
    case 'stopped':
      return `${job.id} was stopped.`;
  }
}

const YES = /^(yes|yeah|yep|yup|sure|ok(ay)?|allow|approve|go ahead|do it)\b/i;
const NO = /^(no|nope|nah|deny|don'?t|do not|stop|cancel)\b/i;

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** Wait while the job works, up to `seconds`; then the job as it is. */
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
        const job = await settle(runner, runner.send(jobId(args.job)!, message).id, wait);
        return { text: job.status === 'working' ? `Sent to ${job.id}. It's working on it.` : describe(job) };
      }
      const started = runner.start({ message, folder: args.folder ? String(args.folder) : undefined });
      const job = await settle(runner, started.id, wait);
      return { text: job.status === 'working' ? `Started ${job.id} in ${where(job, runner.home)}. It's still working.` : describe(job) };
    }

    case 'get_job_status': {
      const job = await settle(runner, pick(args.job).id, waits(name, args));
      return { text: describe(job) };
    }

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
      const answer = String(args.answer ?? '').trim();
      if (!answer) throw new BridgeError('The answer is empty.');
      const job = args.job ? pick(args.job) : (runner.busy() ?? latest());
      if (!job) throw new BridgeError('No job is waiting for an answer.');
      if (job.status === 'permission') {
        const decision = YES.test(answer) ? 'yes' : NO.test(answer) ? 'no' : undefined;
        if (!decision) return { text: `${job.id} needs a plain yes or no. It wants to ${job.permission?.summary}.`, isError: true };
        runner.answer(decision, job.id);
        const after = await settle(runner, job.id, waits(name, args));
        const told = decision === 'yes' ? `Told ${job.id} yes.` : `Told ${job.id} no.`;
        return { text: after.status === 'working' ? `${told} ${decision === 'yes' ? "It's carrying on." : "It won't do that."}` : `${told} ${describe(after)}` };
      }
      if (job.status === 'question') {
        runner.send(job.id, answer);
        const after = await settle(runner, job.id, waits(name, args));
        return { text: after.status === 'working' ? `Sent your answer to ${job.id}. It's working on it.` : describe(after) };
      }
      return { text: `${job.id} isn't waiting for an answer. ${describe(job)}`, isError: true };
    }

    default:
      return { text: `Unknown tool ${name}.`, isError: true };
  }
}
