// The MCP tools (shared/protocol.ts), run on Orion against the job runner. Every reply is a few short
// plain sentences, because voice Claude reads it aloud.

import { MAX_WAIT_SECONDS, type ToolResult } from '../shared/protocol.ts';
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

export async function runTool(runner: JobRunner, name: string, args: Record<string, unknown>): Promise<ToolResult> {
  try {
    return await run(runner, name, args);
  } catch (e) {
    if (e instanceof BridgeError) return { text: e.message, isError: true };
    throw e;
  }
}

async function run(runner: JobRunner, name: string, args: Record<string, unknown>): Promise<ToolResult> {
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
      if (args.job) {
        const job = runner.send(jobId(args.job)!, message);
        return { text: `Sent to ${job.id}. It's working on it.` };
      }
      const job = runner.start({ message, folder: args.folder ? String(args.folder) : undefined });
      return { text: `Started ${job.id} in ${where(job, runner.home)}. It's working; ask me for its status any time.` };
    }

    case 'get_job_status': {
      let job = pick(args.job);
      const wait = Math.min(Math.max(Number(args.wait_seconds) || 0, 0), MAX_WAIT_SECONDS) * 1000;
      const until = Date.now() + wait;
      while (job.status === 'working' && Date.now() < until) {
        await sleep(250);
        job = runner.get(job.id);
      }
      return { text: describe(job) };
    }

    case 'anything_waiting': {
      const job = latest();
      if (!job) return { text: 'Nothing needs you. There are no jobs yet.' };
      if (job.status === 'permission' || job.status === 'question' || job.status === 'failed') return { text: describe(job) };
      if (job.status === 'working') return { text: `Nothing needs you right now. ${describe(job)}` };
      return { text: `Nothing needs you. The last job: ${describe(job)}` };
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
        return { text: decision === 'yes' ? `Told ${job.id} yes. It's carrying on.` : `Told ${job.id} no. It won't do that.` };
      }
      if (job.status === 'question') {
        runner.send(job.id, answer);
        return { text: `Sent your answer to ${job.id}. It's working on it.` };
      }
      return { text: `${job.id} isn't waiting for an answer. ${describe(job)}`, isError: true };
    }

    default:
      return { text: `Unknown tool ${name}.`, isError: true };
  }
}
