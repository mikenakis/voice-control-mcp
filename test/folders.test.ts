import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { prepareWorkplace, resolveFolder } from '../console/folders.ts';
import { gitRepo, tempDir } from './helpers.ts';

const JOBS = path.join(tempDir(), 'jobs');

test('resolveFolder: default is home, ~ expands, relative is under home', () => {
  const home = tempDir();
  fs.mkdirSync(path.join(home, 'projects/x'), { recursive: true });
  assert.equal(resolveFolder(undefined, home), home);
  assert.equal(resolveFolder('~/projects/x', home), path.join(home, 'projects/x'));
  assert.equal(resolveFolder('projects/x', home), path.join(home, 'projects/x'));
});

test('resolveFolder: refuses missing folders, files, and outside home without approval', () => {
  const home = tempDir();
  const outside = tempDir();
  fs.writeFileSync(path.join(home, 'f'), '');
  assert.throws(() => resolveFolder('nope', home), /There is no folder/);
  assert.throws(() => resolveFolder('f', home), /not a folder/);
  assert.throws(() => resolveFolder(outside, home), /outside the home folder/);
  assert.equal(resolveFolder(outside, home, true), outside);
  // a symlink inside home that points outside is still outside
  fs.symlinkSync(outside, path.join(home, 'link'));
  assert.throws(() => resolveFolder('link', home), /outside the home folder/);
});

test('prepareWorkplace: outside a repository the job starts in the jobs folder, with the folder added', () => {
  const dir = tempDir();
  const jobs = path.join(tempDir(), 'jobs');
  assert.deepEqual(prepareWorkplace(dir, 'j1', jobs), { cwd: jobs, addDir: dir });
  assert.ok(fs.existsSync(jobs));
  fs.mkdirSync(path.join(jobs, 'x'));
  assert.deepEqual(prepareWorkplace(path.join(jobs, 'x'), 'j2', jobs), { cwd: path.join(jobs, 'x') });
});

test('prepareWorkplace: a repository gets a worktree on bridge/<id>, same relative place, excluded locally', () => {
  const repo = gitRepo(path.join(tempDir(), 'r'));
  fs.mkdirSync(path.join(repo, 'src'));
  const w = prepareWorkplace(path.join(repo, 'src'), 'j7', JOBS);
  assert.equal(w.repo, repo);
  assert.equal(w.branch, 'bridge/j7');
  assert.equal(w.worktree, path.join(repo, '.claude/worktrees/bridge-j7'));
  assert.equal(w.cwd, path.join(repo, '.claude/worktrees/bridge-j7/src'));
  assert.ok(fs.existsSync(path.join(w.worktree!, 'README.md')));
  const status = execFileSync('git', ['-C', repo, 'status', '--porcelain'], { encoding: 'utf8' });
  assert.equal(status, '');
  // a second job gets its own
  assert.equal(prepareWorkplace(repo, 'j8', JOBS).branch, 'bridge/j8');
});

test('prepareWorkplace: a repository without commits is refused clearly', () => {
  const repo = path.join(tempDir(), 'empty');
  fs.mkdirSync(repo);
  execFileSync('git', ['-C', repo, 'init', '-q']);
  assert.throws(() => prepareWorkplace(repo, 'j1', JOBS), /has no commits yet/);
});
