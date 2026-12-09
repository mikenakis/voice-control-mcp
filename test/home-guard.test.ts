import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { guardHomeEdit, homePathsIn, MAX_SAVE_BYTES } from '../console/home-guard.ts';
import { claudeArgs } from '../console/session.ts';
import { gitRepo, tempDir } from './helpers.ts';

const GUARD = path.join(import.meta.dirname, '../console/home-guard.ts');

/** A home folder like Alex's: a git repository that ignores everything but listed config files. */
function homeRepo(): string {
  const home = tempDir('voice-control-home-');
  const g = (...a: string[]) => execFileSync('git', ['-C', home, ...a], { encoding: 'utf8' }).trim();
  g('init', '-q', '-b', 'main');
  g('config', 'user.name', 't');
  g('config', 'user.email', 't@example.com');
  fs.writeFileSync(path.join(home, '.gitignore'), '/*\n!/.gitignore\n!/.bashrc\n');
  fs.writeFileSync(path.join(home, '.bashrc'), 'tracked\n');
  g('add', '.');
  g('commit', '-q', '-m', 'first');
  return home;
}
const git = (home: string, ...a: string[]) => execFileSync('git', ['-C', home, ...a], { encoding: 'utf8' }).trim();

test('an untracked home file is committed before the edit, and only that file', () => {
  const home = homeRepo();
  fs.mkdirSync(path.join(home, '.config/app'), { recursive: true });
  fs.writeFileSync(path.join(home, '.config/app/conf.ini'), 'original\n');
  // something else staged must not be swept into the commit
  fs.writeFileSync(path.join(home, '.bashrc'), 'tracked, edited by Alex\n');
  git(home, 'add', '.bashrc');

  const r = guardHomeEdit(home, 'j4', 'Edit', { file_path: path.join(home, '.config/app/conf.ini') });
  assert.equal(r.action, 'saved');
  assert.equal(git(home, 'log', '-1', '--format=%s'), 'Save ~/.config/app/conf.ini before job j4 changes it');
  assert.equal(git(home, 'show', '--name-only', '--format=', 'HEAD'), '.config/app/conf.ini');
  assert.equal(git(home, 'show', 'HEAD:.config/app/conf.ini'), 'original');
  assert.equal(git(home, 'diff', '--cached', '--name-only'), '.bashrc'); // still staged, not committed

  // once tracked, later edits need nothing
  assert.deepEqual(guardHomeEdit(home, 'j4', 'Write', { file_path: path.join(home, '.config/app/conf.ini') }), { action: 'none', why: 'already tracked' });
});

test('nothing to do: tracked files, new files, other tools, project repos, outside home, no home repo', () => {
  const home = homeRepo();
  assert.equal(guardHomeEdit(home, 'j1', 'Edit', { file_path: path.join(home, '.bashrc') }).action, 'none');
  assert.deepEqual(guardHomeEdit(home, 'j1', 'Write', { file_path: path.join(home, 'new.txt') }), { action: 'none', why: 'a new file: no original to save' });
  fs.writeFileSync(path.join(home, 'notes.txt'), 'x');
  assert.equal(guardHomeEdit(home, 'j1', 'Bash', { command: 'sed -i s/x/y/ notes.txt' }).action, 'none');
  const repo = gitRepo(path.join(home, 'projects/app'));
  assert.deepEqual(guardHomeEdit(home, 'j1', 'Edit', { file_path: path.join(repo, 'README.md') }), { action: 'none', why: 'in a project repository, which is its own undo' });
  const outside = tempDir();
  fs.writeFileSync(path.join(outside, 'f'), 'x');
  assert.deepEqual(guardHomeEdit(home, 'j1', 'Edit', { file_path: path.join(outside, 'f') }), { action: 'none', why: 'outside the home folder' });
  const plainHome = tempDir();
  fs.writeFileSync(path.join(plainHome, 'f'), 'x');
  assert.deepEqual(guardHomeEdit(plainHome, 'j1', 'Edit', { file_path: path.join(plainHome, 'f') }), { action: 'none', why: 'the home folder is not a git repository' });
  assert.equal(git(home, 'rev-list', '--count', 'HEAD'), '1'); // no commits made
});

test('secrets and big files are asked about, not saved', () => {
  const home = homeRepo();
  fs.mkdirSync(path.join(home, '.ssh'));
  fs.writeFileSync(path.join(home, '.ssh/config'), 'Host x\n');
  const s = guardHomeEdit(home, 'j2', 'Edit', { file_path: path.join(home, '.ssh/config') });
  assert.equal(s.action, 'ask');
  assert.match((s as { reason: string }).reason, /holds secrets/);
  fs.writeFileSync(path.join(home, 'big.log'), Buffer.alloc(MAX_SAVE_BYTES + 1));
  const b = guardHomeEdit(home, 'j2', 'Write', { file_path: path.join(home, 'big.log') });
  assert.equal(b.action, 'ask');
  assert.equal(git(home, 'rev-list', '--count', 'HEAD'), '1');
});

test('as a hook script: silent when it saved, an "ask" decision when it won\'t', () => {
  const home = homeRepo();
  fs.writeFileSync(path.join(home, 'todo.txt'), 'buy milk\n');
  const run = (input: unknown) => spawnSync(process.execPath, [GUARD, home, 'j9'], { input: JSON.stringify(input), encoding: 'utf8' });
  const saved = run({ tool_name: 'Edit', tool_input: { file_path: path.join(home, 'todo.txt') } });
  assert.equal(saved.status, 0);
  assert.equal(saved.stdout, '');
  assert.equal(git(home, 'log', '-1', '--format=%s'), 'Save ~/todo.txt before job j9 changes it');
  fs.mkdirSync(path.join(home, '.gnupg'));
  fs.writeFileSync(path.join(home, '.gnupg/gpg.conf'), 'x');
  const asked = JSON.parse(run({ tool_name: 'Write', tool_input: { file_path: path.join(home, '.gnupg/gpg.conf') } }).stdout);
  assert.equal(asked.hookSpecificOutput.hookEventName, 'PreToolUse');
  assert.equal(asked.hookSpecificOutput.permissionDecision, 'ask');
});

test('every job gets the guard as a PreToolUse hook on the file tools', () => {
  const a = claudeArgs({ jobId: 'j1', name: 'n', cwd: '/', sessionId: 's', resume: false, prompt: 'p', eventsFile: '/e', screenFile: '/s', permissionHook: 'ph', homeGuard: 'guard', appendSystemPrompt: 'x' }, 'linux');
  const settings = JSON.parse(a[a.indexOf('--settings') + 1]);
  assert.deepEqual(settings.hooks.PreToolUse.at(-1), { matcher: 'Write|Edit|MultiEdit|NotebookEdit|Bash', hooks: [{ type: 'command', command: 'guard', timeout: 60 }] });
});

test('shell commands that write: the untracked home files they name are saved first, in one commit', () => {
  const home = homeRepo();
  fs.writeFileSync(path.join(home, 'notes.txt'), 'n1\n');
  fs.mkdirSync(path.join(home, '.config'));
  fs.writeFileSync(path.join(home, '.config/app.conf'), 'c1\n');
  const cmd = `sed -i 's/n1/n2/' ~/notes.txt && cp $HOME/.config/app.conf ${home}/.bashrc`;
  const r = guardHomeEdit(home, 'j7', 'Bash', { command: cmd });
  assert.equal(r.action, 'saved');
  assert.equal(git(home, 'log', '-1', '--format=%s'), 'Save ~/notes.txt, ~/.config/app.conf before job j7 changes them');
  assert.deepEqual(git(home, 'show', '--name-only', '--format=', 'HEAD').split('\n').sort(), ['.config/app.conf', 'notes.txt']);
  // .bashrc was already tracked, so it is not part of the commit
});

test('shell commands: reads, secrets, new files and project repos are left alone', () => {
  const home = homeRepo();
  fs.writeFileSync(path.join(home, 'notes.txt'), 'x');
  fs.mkdirSync(path.join(home, '.ssh'));
  fs.writeFileSync(path.join(home, '.ssh/config'), 'x');
  const repo = gitRepo(path.join(home, 'projects/app'));
  assert.equal(guardHomeEdit(home, 'j1', 'Bash', { command: 'cat ~/notes.txt | wc -l' }).action, 'none'); // no write
  assert.equal(guardHomeEdit(home, 'j1', 'Bash', { command: 'echo hi > ~/new.txt' }).action, 'none'); // new file
  assert.equal(guardHomeEdit(home, 'j1', 'Bash', { command: 'sed -i s/a/b/ ~/.ssh/config' }).action, 'none'); // secret
  assert.equal(guardHomeEdit(home, 'j1', 'Bash', { command: `rm ${repo}/README.md` }).action, 'none'); // project repo
  assert.equal(git(home, 'rev-list', '--count', 'HEAD'), '1');
});

const linuxOnly = { skip: process.platform === 'win32' && 'Linux paths and sh; machines.test.ts covers Windows' };

test('homePathsIn finds ~, $HOME, ${HOME} and /home paths', linuxOnly, () => {
  assert.deepEqual(homePathsIn('cp ~/a.txt "${HOME}/b c" /home/m/x.y, $HOME/d;', '/home/m').sort(), ['/home/m/a.txt', '/home/m/b', '/home/m/d', '/home/m/x.y']);
});

test('the hook command skips Node for Bash commands that can\'t change a home file', linuxOnly, async () => {
  const { homeGuardCommand } = await import('../console/daemon.ts');
  const home = homeRepo();
  fs.writeFileSync(path.join(home, 'notes.txt'), 'x\n');
  const cmd = homeGuardCommand(process.execPath, GUARD, home, 'j3');
  const run = (input: unknown) => {
    const t0 = Date.now();
    const r = spawnSync('sh', ['-c', cmd], { input: JSON.stringify(input), encoding: 'utf8' });
    return { ...r, ms: Date.now() - t0 };
  };
  const read = run({ tool_name: 'Bash', tool_input: { command: 'ls -la ~/Documents' } });
  assert.equal(read.status, 0);
  assert.equal(git(home, 'rev-list', '--count', 'HEAD'), '1');
  const write = run({ tool_name: 'Bash', tool_input: { command: `sed -i s/x/y/ ${home}/notes.txt` } });
  assert.equal(write.status, 0);
  assert.equal(git(home, 'log', '-1', '--format=%s'), 'Save ~/notes.txt before job j3 changes it');
  assert.ok(read.ms < write.ms, `read ${read.ms} ms should be quicker than write ${write.ms} ms`);
  console.log(`hook cost: read-only Bash ${read.ms} ms, writing Bash ${write.ms} ms`);
  fs.writeFileSync(path.join(home, 'todo.txt'), 'y\n');
  run({ tool_name: 'Edit', tool_input: { file_path: path.join(home, 'todo.txt') } }); // file tools always go to Node
  assert.equal(git(home, 'log', '-1', '--format=%s'), 'Save ~/todo.txt before job j3 changes it');
});

test("Claude Code's own state (prompt history, transcripts) is changed without being saved; memory notes are saved", () => {
  const home = homeRepo();
  const mk = (rel: string) => {
    fs.mkdirSync(path.dirname(path.join(home, rel)), { recursive: true });
    fs.writeFileSync(path.join(home, rel), 'x\n');
    return path.join(home, rel);
  };
  const history = mk('.claude/history.jsonl');
  const transcript = mk('.claude/projects/-home-m-jobs/0b5c.jsonl');
  const memory = mk('.claude/projects/-home-m-jobs/memory/note.md');
  assert.deepEqual(guardHomeEdit(home, 'j1', 'Edit', { file_path: history }), { action: 'none', why: "Claude Code's own state, not config" });
  assert.equal(guardHomeEdit(home, 'j1', 'Write', { file_path: transcript }).action, 'none');
  assert.equal(guardHomeEdit(home, 'j1', 'Bash', { command: `sed -i d ~/.claude/history.jsonl ${transcript}` }).action, 'none');
  assert.equal(git(home, 'rev-list', '--count', 'HEAD'), '1');
  assert.equal(guardHomeEdit(home, 'j1', 'Edit', { file_path: memory }).action, 'saved');
});
