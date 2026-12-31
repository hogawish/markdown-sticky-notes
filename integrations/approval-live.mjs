import fs from 'node:fs';
import path from 'node:path';
import {spawn} from 'node:child_process';
import {createHash} from 'node:crypto';
import {setTimeout as delay} from 'node:timers/promises';

const provider = process.argv[2];
const workspace = process.argv[3];
if (!['claude', 'codex'].includes(provider) || !workspace || process.argv[4] !== '--enable' || !process.env.LOCALAPPDATA) process.exit(0);
const approvalHome = path.join(process.env.LOCALAPPDATA, 'Markdown Sticky Notes Approvals');
const executable = path.join(process.env.LOCALAPPDATA, 'Markdown Sticky Notes', 'app.exe');
if (!fs.existsSync(executable)) process.exit(0);

let request;
try {
  request = JSON.parse(fs.readFileSync(0, 'utf8'));
  if (fs.realpathSync(request.cwd).toLowerCase() !== fs.realpathSync(workspace).toLowerCase()) process.exit(0);
} catch {
  process.exit(0);
}
const {session_id: session, tool_name: tool, tool_input: input} = request;
const command = input?.command;
if (request.hook_event_name !== 'PermissionRequest' ||
    !['Bash', 'PowerShell'].includes(tool) ||
    typeof session !== 'string' || !/^[a-z0-9-]{1,128}$/i.test(session) ||
    typeof command !== 'string' || !command.trim() || command.length > 4096 ||
    /[\x00-\x08\x0b-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]/u.test(command)) process.exit(0);

const key = createHash('sha256').update(session).digest('hex');
function chatLink() {
  if (provider === 'codex' && /^[0-9a-f-]{36}$/i.test(session)) return 'codex://threads/' + session;
  const registry = path.join(process.env.USERPROFILE ?? '', '.claude/hooks/agent-sticky/state', 'link-' + key + '.json');
  try {
    const {link} = JSON.parse(fs.readFileSync(registry,'utf8'));
    if (/^claude:\/\/claude\.ai\/(?:epitaxy\/local_|chat\/)[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(link)) return link;
  } catch {}
  return '';
}

const runs = path.join(approvalHome, 'runs');
fs.mkdirSync(runs,{recursive:true});
const run = fs.mkdtempSync(path.join(runs,provider+'-'));
const note = path.join(run,'approval.md');
const profile = path.join(run,'profile');
const links = chatLink();
const body = '# 実行の許可待ち\n\n' + (provider === 'claude' ? 'Claude Code' : 'ChatGPTのCodex') + ' · ' + tool + '\n\n' +
  (links ? '[チャットを開いて確認]('+links+')\n' : '');
fs.writeFileSync(note,body);
fs.mkdirSync(profile);
fs.writeFileSync(path.join(profile,'config.json'),JSON.stringify({
  folders:[{path:run,label:'承認カード試用'}],
  notes:{[path.toNamespacedPath(note)]:{open:true,w:450,h:320,pin:true}},
}));

// Notification suppression only. This file carries no approval decision.
const presentations = path.join(approvalHome,'presentations');
const expiresAt = Date.now()+42000;
const claim = path.join(presentations,key+'-'+path.basename(run)+'.json');
const childEnv = {...process.env, STICKY_NO_SINGLE:'1', STICKY_CONFIG_DIR:profile, STICKY_DIR:run,
  WEBVIEW2_USER_DATA_FOLDER:path.join(run,'webview'), BKSF_LIVE_APPROVAL:JSON.stringify({note,command,tool,link:links || null,expires_at_ms:expiresAt})};
delete childEnv.BKSF_APPROVAL_TRIAL_RECEIPT;
for (const name of Object.keys(childEnv)) {
  if (/^WEBVIEW2_/i.test(name) && name.toUpperCase() !== 'WEBVIEW2_USER_DATA_FOLDER') delete childEnv[name];
}
const child = spawn(executable,['open',note,'--focus'],{
  windowsHide:true,stdio:['pipe','pipe','ignore'],env:childEnv,
});
child.stdin.on('error', () => {});
let closed = false;
let output = '';
child.once('close',()=>{closed=true;});
child.once('error',()=>{closed=true;});
child.stdout.setEncoding('utf8').on('data',chunk=>{
  output += chunk;
  if (output.length > 512) child.kill();
});
let claimed = false;
try {
  while (!closed && Date.now() < expiresAt) {
    if (!claimed && provider === 'claude' && output.split(/\r?\n/).includes('BKSF_READY')) {
      fs.mkdirSync(presentations,{recursive:true});
      fs.writeFileSync(claim,JSON.stringify({session,tool,expiresAt,ownerPid:process.pid}),{flag:'wx'});
      claimed = true;
    }
    await delay(100);
  }
  if (closed && child.exitCode === 0) {
    const answers = output.trim().split(/\r?\n/).filter(line=>/^BKSF_DECISION:(allow|deny)$/.test(line));
    if (answers.length === 1 && Date.now() < expiresAt) {
      const behavior = answers[0].slice('BKSF_DECISION:'.length);
      process.stdout.write(JSON.stringify({hookSpecificOutput:{hookEventName:'PermissionRequest',decision:{behavior}}})+'\n');
    }
  }
} finally {
  if (!closed) child.stdin.end();
  if (claimed) fs.rmSync(claim, {force:true});
}
