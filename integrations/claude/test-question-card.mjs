import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {handleQuestionCard, questionForm} from './question-card.mjs';
import {questionAnswer} from '../decision-window.mjs';

const root = fs.mkdtempSync(path.join(os.tmpdir(), 'bksf-claude-question-test-'));
try {
  const writes = [];
  const executable = path.join(root, 'fixture.exe');
  fs.writeFileSync(executable, '');
  const input = {
    questions:[
      {question:'どの色？', multiSelect:false, options:[{label:'青', description:'薄い青'},{label:'赤'}]},
      {question:'付けるものは？', multiSelect:true, options:[{label:'画像'},{label:'リンク'}]},
    ],
  };
  const request = {
    session_id:'fixture', tool_name:'AskUserQuestion', tool_use_id:'toolu_test', tool_input:input,
  };
  const config = {
    stateDir:path.join(root,'state'), executable, archiveFolder:root, link:'claude://claude.ai/chat/12345678-1234-1234-1234-123456789abc',
    log:() => {}, write:line => writes.push(JSON.parse(line)),
  };
  const call = (name, fields = {}, options = config) => handleQuestionCard({...request, hook_event_name:name, ...fields}, options);
  const receiptFiles = () => fs.readdirSync(root).filter(file => file.endsWith('.md'));
  assert.equal(questionForm({questions:[input.questions[0], input.questions[0]]}), null);
  assert.equal(questionAnswer(questionForm(input), {choice:'form', answers:['青']}), null);
  assert.equal(await call('PreToolUse'), true);
  assert.equal(await call('Notification', {tool_name:'', notification_type:'permission_prompt',
    message:'Claude needs your permission to use AskUserQuestion'}), true);
  assert.equal(await call('Notification', {tool_name:'', notification_type:'permission_prompt',
    message:'Claude needs your permission to use Bash'}), false);
  assert.equal(await call('PermissionRequest', {tool_use_id:undefined}, {
    ...config, ask:async form => {
      assert.equal(form.prompts[0].options[0].description, '薄い青');
      assert.equal(form.prompts[1].multiple, true);
      return questionAnswer(form, {choice:'form', answers:['赤','画像, リンク']});
    },
  }), true);
  assert.deepEqual(writes, [{hookSpecificOutput:{
    hookEventName:'PermissionRequest', decision:{behavior:'allow', updatedInput:{
      ...input, answers:{'どの色？':'赤','付けるものは？':'画像, リンク'},
    }},
  }}]);
  const answer = {tool_response:{answers:{'どの色？':'赤','付けるものは？':'画像, リンク'}}};
  assert.equal(await call('PostToolUse', answer), true);
  assert.equal(await call('PostToolUse', answer), true);
  assert.equal(receiptFiles().length, 1);
  const archive = fs.readFileSync(path.join(root, receiptFiles()[0]), 'utf8');
  assert.match(archive, /archived: true\nended_at:/);
  assert.match(archive, /## 結果\n\n    どの色？\n    赤\n\n    付けるものは？\n    画像, リンク/);
  assert.match(archive, /\(claude:\/\/claude\.ai\/chat\//);

  const next = {tool_use_id:'toolu_native'};
  assert.equal(await call('PreToolUse', next), true);
  let completionFile;
  const started = call('PermissionRequest', {tool_use_id:undefined}, {
    ...config, ask:async (_form,_signal,requestOptions) => {
      completionFile = requestOptions.completionFile;
      await call('PostToolUse', {...next, tool_response:{answers:{'どの色？':'青','付けるものは？':['リンク']}}});
      return {status:'answered', choice:'form', answers:['赤','画像']};
    },
  });
  assert.equal(await started, true);
  assert(fs.existsSync(completionFile));
  assert.equal(writes.length, 1, 'native answer prevents a second response');
  assert.equal(receiptFiles().length, 2);
  assert(receiptFiles().some(file => /## 結果\n\n    どの色？\n    青\n\n    付けるものは？\n    リンク/.test(
    fs.readFileSync(path.join(root,file), 'utf8'))));
  console.log('PASS Claude question cards: two questions, multi-select, native completion, one archive and no duplicate reply');
} finally { fs.rmSync(root, {recursive:true, force:true}); }
