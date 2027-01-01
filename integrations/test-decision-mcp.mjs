import assert from 'node:assert/strict';
import {PassThrough} from 'node:stream';
import {setImmediate as tick} from 'node:timers/promises';
import {serveDecisions} from './decision-mcp.mjs';
import {questionAnswer, questionInput, questionMarkdown} from './decision-window.mjs';

function client(version) {
  const input = new PassThrough();
  const received = [];
  const active = [];
  serveDecisions(input, line => received.push(JSON.parse(line)),
    (question, signal) => new Promise(resolve => {
      signal.addEventListener('abort', () => resolve({status:'cancelled'}), {once:true});
      active.push({question, signal, resolve});
    }));
  const send = (method, id, params) => input.write(JSON.stringify({jsonrpc:'2.0', method, id, params}) + '\n');
  send('initialize', 0, {protocolVersion:version});
  send('notifications/initialized');
  send('tools/list', 1);
  return {input, received, active, send};
}

const codex = client('2025-11-25');
const claude = client('2024-11-05');
const call = (client, id, topic, question) => client.send('tools/call', id, {
  name:'ask_for_decision', arguments:{topic, question},
});
call(codex, 2, 'pull_request', 'PRを送ってよいですか？');
call(claude, 2, 'design', 'この設計でよいですか？');
call(codex, 2, 'pull_request', 'duplicate request ID');
await tick();
assert.equal(codex.received[0].result.protocolVersion, '2025-11-25');
assert.equal(claude.received[0].result.protocolVersion, '2024-11-05');
assert.equal(codex.received[1].result.tools[0].name, 'ask_for_decision');
assert.equal(codex.active.length, 1);
assert.equal(claude.active.length, 1);
assert.equal(codex.active[0].question.question, 'PRを送ってよいですか？');
assert.equal(claude.active[0].question.question, 'この設計でよいですか？');
codex.active[0].resolve({status:'answered', choice:'proceed', text:null});
claude.active[0].resolve({status:'answered', choice:'reply', text:'この部分を見直して。'});
await tick();
assert.equal(codex.received.filter(message => message.id === 2).length, 1);
assert.equal(claude.received.filter(message => message.id === 2).length, 1);
assert.equal(JSON.parse(codex.received[2].result.content[0].text).choice, 'proceed');
assert.equal(JSON.parse(claude.received[2].result.content[0].text).text, 'この部分を見直して。');
call(claude, 3, 'design', 'キャンセルの確認');
claude.send('notifications/cancelled', undefined, {requestId:3});
await tick();
assert(claude.active[1].signal.aborted);
assert(!claude.received.some(message => message.id === 3));
call(codex, 4, ['design'], 'Invalid topic');
await tick();
assert.equal(codex.received.at(-1).error.code, -32602);
call(codex, 5, undefined, '次の候補をどれにしますか？');
call(claude, 5, 'scheduling', '来週に変更しますか？');
await tick();
assert.equal(codex.active.at(-1).question.topic, 'general');
assert.equal(claude.active.at(-1).question.topic, 'general');
assert.match(questionMarkdown(claude.active.at(-1).question, 'fixture', '2026-01-01T00:00:00Z'),
  /title: "判断待ち"/);
const antigravity = client('2025-06-18');
antigravity.send('tools/call', 2, {
  name:'ask_for_decision', arguments:{question:'どの候補にしますか？', options:[' 月曜 ', '金曜', '<b>保留</b>']},
});
await tick();
const pending = antigravity.active[0];
assert.deepEqual(pending.question.options, ['月曜', '金曜', '<b>保留</b>']);
assert.throws(() => questionInput({question:'test', options:[' ']}));
assert.equal(questionAnswer(pending.question, {choice:'option', option_index:3, text:null}), null);
assert.equal(questionAnswer(pending.question, {choice:'proceed', text:null}), null);
assert.equal(questionAnswer(pending.question, {choice:'reply', text:'別の日がいいです'}).text, '別の日がいいです');
const selected = questionAnswer(pending.question, {choice:'option', option_index:1, text:'午後なら大丈夫'});
pending.resolve(selected);
await tick();
const responses = antigravity.received.filter(message => message.id === 2);
assert.equal(responses.length, 1);
assert.deepEqual(JSON.parse(responses[0].result.content[0].text),
  {status:'answered', choice:'option', option_index:1, option:'金曜', text:'午後なら大丈夫'});
const selectionArchive = questionMarkdown(pending.question, 'fixture', '2026-01-01T00:00:00Z',
  {...selected, ended_at:'2026-01-01T00:01:00Z'});
assert.match(selectionArchive, /## 選択肢\n\n    1\. 月曜\n    2\. 金曜\n    3\. <b>保留<\/b>/);
assert.match(selectionArchive, /## 結果\n\n    金曜\n\n    午後なら大丈夫/);
antigravity.input.end();
codex.input.end();
claude.input.end();

const markdown = questionMarkdown(claude.active[0].question, 'fixture', '2026-01-01T00:00:00Z', {
  status:'answered', choice:'revise', text:'first\n---\narchived: false', ended_at:'2026-01-01T00:01:00Z',
});
assert.match(markdown, /\narchived: true\nended_at: "2026-01-01T00:01:00Z"/);
assert.match(markdown, /見直して\n\n    first\n    ---\n    archived: false/);
console.log('PASS decision MCP: isolated clients, one response per request, cancellation and Markdown archive');
