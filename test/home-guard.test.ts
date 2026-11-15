import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { guardHomeEdit, MAX_SAVE_BYTES } from '../console/home-guard.ts';
import { claudeArgs } from '../console/session.ts';
import { gitRepo, tempDir } from './helpers.ts';

const GUARD = path.join(import.meta.dirname, '../console/home-guard.ts');

/** A home folder like Alex's: a git repository that ignores everything but listed config files. */
function homeRepo(): string {
  const home = tempDir('bridge-home-');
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
  const a = claudeArgs({ jobId: 'j1', name: 'n', cwd: '/', sessionId: 's', resume: false, prompt: 'p', eventsFile: '/e', permissionHook: 'ph', homeGuard: 'guard', appendSystemPrompt: 'x' });
  const settings = JSON.parse(a[a.indexOf('--settings') + 1]);
  assert.deepEqual(settings.hooks.PreToolUse, [{ matcher: 'Write|Edit|MultiEdit|NotebookEdit', hooks: [{ type: 'command', command: 'guard', timeout: 60 }] }]);
});
