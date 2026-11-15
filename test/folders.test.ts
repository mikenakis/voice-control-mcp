import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { prepareWorkplace, resolveFolder } from '../console/folders.ts';
import { gitRepo, tempDir } from './helpers.ts';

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

test('prepareWorkplace: outside any repository the job starts in the jobs folder, with the folder added', () => {
  const home = tempDir();
  const jobs = path.join(home, 'jobs');
  const docs = path.join(home, 'Documents');
  fs.mkdirSync(docs);
  assert.deepEqual(prepareWorkplace(docs, home, jobs), { cwd: jobs, addDir: docs });
  assert.deepEqual(prepareWorkplace(home, home, jobs), { cwd: jobs, addDir: home });
  assert.ok(fs.existsSync(jobs));
  fs.mkdirSync(path.join(jobs, 'x'));
  assert.deepEqual(prepareWorkplace(path.join(jobs, 'x'), home, jobs), { cwd: path.join(jobs, 'x') });
});

test('prepareWorkplace: a project repository is worked in directly, on its current branch, recording the start commit', () => {
  const home = tempDir();
  const repo = gitRepo(path.join(home, 'projects/app'));
  fs.mkdirSync(path.join(repo, 'src'));
  const head = execFileSync('git', ['-C', repo, 'rev-parse', 'HEAD'], { encoding: 'utf8' }).trim();
  const w = prepareWorkplace(path.join(repo, 'src'), home, path.join(home, 'jobs'));
  assert.deepEqual(w, { cwd: path.join(repo, 'src'), repo, branch: 'main', startCommit: head });
  // no worktrees, no new branches
  assert.equal(execFileSync('git', ['-C', repo, 'worktree', 'list'], { encoding: 'utf8' }).trim().split('\n').length, 1);
  assert.equal(execFileSync('git', ['-C', repo, 'branch', '--list'], { encoding: 'utf8' }).trim(), '* main');
});

test('prepareWorkplace: a repository without commits is fine (no start commit)', () => {
  const home = tempDir();
  const repo = path.join(home, 'empty');
  fs.mkdirSync(repo);
  execFileSync('git', ['-C', repo, 'init', '-q', '-b', 'main']);
  assert.deepEqual(prepareWorkplace(repo, home, path.join(home, 'jobs')), { cwd: repo, repo, branch: 'main', startCommit: undefined });
});

test('prepareWorkplace: the home config repository is not a project: home jobs still start in the jobs folder', () => {
  const home = tempDir();
  execFileSync('git', ['-C', home, 'init', '-q', '-b', 'main']);
  const docs = path.join(home, 'Documents');
  fs.mkdirSync(docs);
  const jobs = path.join(home, 'jobs');
  assert.deepEqual(prepareWorkplace(docs, home, jobs), { cwd: jobs, addDir: docs, repo: home, branch: 'main', startCommit: undefined });
  // a project repository inside the home repository is still a project
  const repo = gitRepo(path.join(home, 'projects/app'));
  assert.equal(prepareWorkplace(repo, home, jobs).cwd, repo);
});
