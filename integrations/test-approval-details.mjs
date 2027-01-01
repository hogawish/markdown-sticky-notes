import assert from 'node:assert/strict';
import {approvalDetails} from './approval-details.mjs';

assert.equal(approvalDetails('codex', 'Bash', {command: 'echo trial'}), 'echo trial');
const patch = '*** Begin Patch\n*** Add File: test.md\n+sample\n*** End Patch';
assert(approvalDetails('codex', 'apply_patch', {command: patch}).includes(patch));
const edit = approvalDetails('claude', 'Edit', {file_path: '/tmp/check.md', old_string: 'before', new_string: '', replace_all: true});
assert(edit.includes('/tmp/check.md') && edit.includes('before') && edit.includes('"replace_all": true'));
assert(approvalDetails('claude', 'Write', {file_path: '/tmp/check.md', content: 'a\nb'}).endsWith('a\nb'));
const pr = {repository_full_name: 'example/project', head: 'topic', base: 'main', title: 'Approve this?', body: 'Details', draft: true};
for (const [provider, tool, input] of [
  ['codex', 'mcp__codex_apps__github_create_pull_request', pr],
  ['claude', 'mcp__plugin_github_github__create_pull_request', {owner: 'example', repo: 'project', head: 'topic', base: 'main', title: 'Approve this?'}],
]) {
  const detail = approvalDetails(provider, tool, input);
  assert(detail.includes('example/project\ntopic → main\nApprove this?'));
}
assert.equal(approvalDetails('codex', 'mcp__codex_apps__github_create_pull_request', {...pr, base: undefined}), null);
assert.equal(approvalDetails('codex', 'mcp__codex_apps__github_create_pull_request', {...pr, body: 'x'.repeat(9000)}), null);
assert.equal(approvalDetails('codex', 'mcp__codex_apps__github_merge_pull_request', pr), null);
assert.equal(approvalDetails('claude', 'AskUserQuestion', {questions: [{question: 'Approve?'}]}), null);
assert.equal(approvalDetails('claude', 'Write', {file_path: '/tmp/check.md', content: 'invisible\u202e'}), null);
console.log('PASS approval details for shell, file changes, and PR creation; native fallback for unsupported or incomplete requests');
