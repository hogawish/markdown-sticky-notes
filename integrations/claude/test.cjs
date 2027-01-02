// Isolated dry-run: never launches Sticky Notes or reads a real conversation.
const fs=require('node:fs'),path=require('node:path'),os=require('node:os'),assert=require('node:assert/strict'),{spawnSync}=require('node:child_process');
const root=fs.mkdtempSync(path.join(os.tmpdir(),'sticky-claude-test-')),script=path.join(root,'sticky_hook.mjs'),notes=path.join(root,'notes'),transcript=path.join(root,'synthetic.jsonl');
fs.copyFileSync(path.join(__dirname,'sticky_hook.mjs'),script);fs.mkdirSync(notes);
const session='synthetic-session',stateFile=path.join(root,'state',`state-${session}-reply.json`);
function event(input, args = []){const r=spawnSync(process.execPath,[script,'--dry-run',...args],{input:JSON.stringify({session_id:session,...input}),encoding:'utf8',windowsHide:true,env:{...process.env,STICKY_NOTE_DIR:notes,CLAUDE_PROJECT_DIR:''}});assert.equal(r.status,0,r.stderr);const log=fs.existsSync(path.join(root,'hook.log'))?fs.readFileSync(path.join(root,'hook.log'),'utf8'):'';assert(!log.includes('"action":"error"'),log);}
const longQuestion = '追加条件を確認してください。'.repeat(24) + '最後の条件も含めて進めていい？';
const longReason = '判断に必要な補足情報です。'.repeat(24) + '確認してほしい最後の条件。';
function ask(id){event({hook_event_name:'PreToolUse',tool_name:'AskUserQuestion',tool_use_id:id,tool_input:{questions:[{question:longQuestion}]}});return JSON.parse(fs.readFileSync(stateFile));}
const first=ask('one');assert(fs.existsSync(first.note));
assert(fs.readFileSync(first.note, 'utf8').includes('**' + longQuestion + '**'));
assert(!fs.readFileSync(first.note, 'utf8').includes('待ち理由：'));
assert.equal(ask('one').id,first.id,'duplicate begin retains episode');
event({hook_event_name:'PostToolUse',tool_name:'AskUserQuestion',tool_use_id:'other'});assert(fs.existsSync(stateFile));
event({hook_event_name:'PostToolUse',tool_name:'AskUserQuestion'});assert(fs.existsSync(stateFile),'missing call identity cannot end ask');
event({hook_event_name:'Stop'});assert(fs.existsSync(stateFile),'Stop cannot end ask');
fs.writeFileSync(transcript,JSON.stringify({type:'user',promptId:'peer-input',origin:{kind:'peer'},message:'Human said yes'})+'\n');
event({hook_event_name:'UserPromptSubmit',prompt_id:'peer-input',transcript_path:transcript});assert(fs.existsSync(stateFile),'peer cannot end ask');
fs.appendFileSync(first.note,'\nUser annotation\n');
event({hook_event_name:'PostToolUse',tool_name:'AskUserQuestion',tool_use_id:'one'});assert(!fs.existsSync(stateFile));
const archived=fs.readFileSync(first.note,'utf8');assert(archived.includes('archived: true'));assert(archived.includes('ended_at:'));assert(archived.includes(first.created));assert(archived.includes('User annotation'));
event({hook_event_name:'PreToolUse',tool_name:'mcp__ccd_turn__wrap_up',tool_input:{blocked:true,ask:longQuestion,recap:longReason}});const second=JSON.parse(fs.readFileSync(stateFile));assert.notEqual(second.id,first.id);
assert(fs.readFileSync(second.note, 'utf8').includes('待ち理由：' + longReason + '\n'));
assert(fs.readFileSync(second.note, 'utf8').includes('**' + longQuestion + '**'));
fs.appendFileSync(transcript,JSON.stringify({type:'user',promptId:'human-input',origin:JSON.stringify({kind:'human'})})+'\n');
event({hook_event_name:'UserPromptSubmit',prompt_id:'human-input',transcript_path:transcript});assert(!fs.existsSync(stateFile));assert(fs.readFileSync(second.note,'utf8').includes('archived: true'));
event({hook_event_name:'PreToolUse',tool_name:'mcp__ccd_turn__wrap_up',tool_input:{recap:'r'}});assert(!fs.existsSync(stateFile),'wrap_up without ask or blocked does not begin');
event({hook_event_name:'PreToolUse',tool_name:'mcp__ccd_turn__wrap_up',tool_input:{ask:'Synthetic decision without blocked'}});const third=JSON.parse(fs.readFileSync(stateFile));assert.equal(third.sub,'wrapup','ask alone begins');
event({hook_event_name:'Stop',last_assistant_message:'Done?\n**Shall I go on?**'});assert.equal(JSON.parse(fs.readFileSync(stateFile)).id,third.id,'Stop question does not duplicate an open wait');
fs.appendFileSync(transcript,JSON.stringify({type:'user',promptId:'human-2',origin:{kind:'human'}})+'\n');
event({hook_event_name:'UserPromptSubmit',prompt_id:'human-2',transcript_path:transcript});assert(!fs.existsSync(stateFile));
event({hook_event_name:'Stop',last_assistant_message:'All finished.'});assert(!fs.existsSync(stateFile),'Stop without a question does not begin');
event({hook_event_name:'Stop',last_assistant_message:'説明です。\n\n**' + longQuestion + '**'});const fourth=JSON.parse(fs.readFileSync(stateFile));assert.equal(fourth.sub,'stop');
assert(fs.readFileSync(fourth.note,'utf8').includes('**' + longQuestion + '**'),'headline strips outer markdown once');
for (const [id, message, question] of [
  ['pr-question', '`PR #42` を送ってよいですか？', '`PR #42` を送ってよいですか？'],
  ['design-question', 'この設計はこれでよいですか？\n- この案で進める\n- 見直す', 'この設計はこれでよいですか？'],
]) {
  event({session_id:id, hook_event_name:'Stop', last_assistant_message:message});
  const file = path.join(root,'state',`state-${id}-reply.json`);
  const wait = JSON.parse(fs.readFileSync(file));
  assert(fs.readFileSync(wait.note,'utf8').includes('**' + question + '**'));
  fs.appendFileSync(transcript,JSON.stringify({type:'user',promptId:id,origin:{kind:'human'}})+'\n');
  event({session_id:id, hook_event_name:'UserPromptSubmit', prompt_id:id, transcript_path:transcript});
  assert(!fs.existsSync(file));
  assert(fs.readFileSync(wait.note,'utf8').includes('archived: true'));
}
event({session_id:'quoted-question', hook_event_name:'Stop', last_assistant_message:'> PRを送ってよいですか？'});
assert(!fs.existsSync(path.join(root,'state','state-quoted-question-reply.json')));
event({session_id:'approval-copy', hook_event_name:'Notification', notification_type:'permission_prompt'});
const approval = JSON.parse(fs.readFileSync(path.join(root,'state','state-approval-copy-reply.json')));
assert(fs.readFileSync(approval.note, 'utf8').includes('**実行の許可待ち**'));
assert(!fs.readFileSync(approval.note, 'utf8').includes('待ち理由：'));
event({session_id:'approval-with-reason', hook_event_name:'Notification', notification_type:'permission_prompt', message:longReason});
const detailedApproval = JSON.parse(fs.readFileSync(path.join(root,'state','state-approval-with-reason-reply.json')));
assert(fs.readFileSync(detailedApproval.note, 'utf8').includes('待ち理由：' + longReason + '\n'));
console.log('PASS Claude matching/missing tool ID, peer retention, Stop retention, Human origin, archive and body retention, ask/Stop question triggers (isolated dry-run)');

const linkA = 'claude://claude.ai/epitaxy/local_12345678-1234-1234-1234-123456789abc';
const linkB = 'https://claude.ai/chat/87654321-4321-4321-4321-cba987654321';
const replacement = 'claude://claude.ai/chat/abcdef12-1234-1234-1234-123456789abc';
function register(id, link, expected = 0) {
  const result = spawnSync(process.execPath, [script, '--set-link', id, link], { input: '', encoding: 'utf8', windowsHide: true });
  assert.equal(result.status, expected, result.stderr);
}
function proof(id) {
  const dir = path.join(root, 'sessions');
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, require('node:crypto').createHash('sha256').update(id).digest('hex')), 'SessionStart\n');
}
function beginFor(id, args = []) {
  event({session_id:id, hook_event_name:'PreToolUse', tool_name:'AskUserQuestion', tool_use_id:'link-test'}, args);
  return JSON.parse(fs.readFileSync(path.join(root,'state',`state-${id}-reply.json`))).note;
}
// 起動時のhookを通っていないセッションは、端末が無ければ登録しない。
register('chat-a', linkA, 1);
proof('chat-a');proof('chat-b');proof('../chat-a');
register('chat-a', linkA);
register('chat-b', linkB);
register('../chat-a', replacement, 1);
register('chat-a', 'claude://claude.ai.evil.test/chat/abcdef12-1234-1234-1234-123456789abc', 1);
register('chat-a', 'file:///test.md', 1);
assert(!fs.readFileSync(path.join(root, 'hook.log'), 'utf8').includes(linkA));
const noteA = beginFor('chat-a', ['--link', linkB]);
const noteB = beginFor('chat-b');
const unregistered = beginFor('chat-no-link');
const fallback = beginFor('chat-with-default', ['--link', linkB]);
const body = file => fs.readFileSync(file,'utf8');
assert(body(noteA).includes(`Claudeのチャット](${linkA})`));
assert(!body(noteA).includes(linkB));
assert(body(noteB).includes(`Claudeのチャット](${linkB})`));
assert(!body(noteB).includes(linkA));
assert(!body(unregistered).includes('Claudeのチャット]('));
assert(body(fallback).includes(linkB));
register('chat-a', replacement);
event({session_id:'chat-a', hook_event_name:'PostToolUse', tool_name:'AskUserQuestion', tool_use_id:'link-test'});
assert(body(noteA).includes(linkA) && body(noteA).includes('archived: true'));
assert(body(beginFor('chat-a')).includes(replacement));
assert(body(noteB).includes(linkB) && !body(noteB).includes(replacement));
console.log('PASS Claude session link isolation, replacement, legacy fallback, invalid input and archive retention (isolated dry-run)');

const startLink = path.join(root, 'sticky-link-start.mjs');
const registerLink = path.join(root, 'sticky-link-register.mjs');
for (const file of [startLink, registerLink]) {
  fs.copyFileSync(path.join(__dirname, path.basename(file)), file);
}
function linkCommand(file, args, input, env) {
  return spawnSync(process.execPath, [file, ...args], {
    input: input ? JSON.stringify(input) : '',
    encoding: 'utf8',
    windowsHide: true,
    env: { ...process.env, CLAUDE_SESSION_ID: undefined, ...env },
  });
}
const startup = { hook_event_name: 'SessionStart', source: 'startup', session_id: 'auto-chat' };
const desktop = { CLAUDE_CODE_ENTRYPOINT: 'claude-desktop' };
const started = linkCommand(startLink, [], startup, desktop);
assert.equal(started.status, 0, started.stderr);
assert(JSON.parse(started.stdout).hookSpecificOutput.additionalContext.includes('sticky-link'));
assert.equal(linkCommand(startLink, [], startup, { CLAUDE_CODE_ENTRYPOINT: 'cli' }).stdout, '');
assert.equal(linkCommand(startLink, [], { ...startup, source: 'resume' }, desktop).stdout, '');
assert.equal(linkCommand(registerLink, ['auto-chat', linkA], null, { CLAUDE_SESSION_ID: 'other-chat' }).status, 1);
assert.equal(linkCommand(registerLink, ['unknown-chat', linkA]).status, 1);
assert.equal(linkCommand(registerLink, ['auto-chat', linkA, '試用セッション [A]']).status, 0);
assert.equal(linkCommand(registerLink, ['auto-chat', linkB]).status, 0);
assert.equal(linkCommand(startLink, [], startup, desktop).stdout, '');
const autoNote = beginFor('auto-chat');
assert(body(autoNote).includes('[試用セッション \\[A\\]](' + linkA + ')'));
event({session_id:'auto-chat', hook_event_name:'PostToolUse', tool_name:'AskUserQuestion', tool_use_id:'link-test'});
event({session_id:'auto-chat', hook_event_name:'UserPromptSubmit', session_title:'変更後のセッション'});
assert(body(beginFor('auto-chat')).includes('[変更後のセッション](' + linkA + ')'));
assert(body(noteB).includes('[Claudeのチャット](' + linkB + ')'));
const autoConfig = linkCommand(path.join(__dirname, 'configure.cjs'), ['--auto-link-only']);
const hooks = JSON.parse(autoConfig.stdout).hooks;
assert.deepEqual(Object.keys(hooks), ['SessionStart']);
assert.equal(path.basename(hooks.SessionStart[0].hooks[0].args[0]), 'sticky-link-start.mjs');
console.log('PASS Claude Desktop auto-link opt-in, exact hook ID, and existing link retention');
