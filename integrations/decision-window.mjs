import {spawn} from 'node:child_process';
import {randomUUID} from 'node:crypto';
import {promises as fs} from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const WAIT_MS = 120_000;
const titles = {pull_request: 'PR送信の確認', design: '設計の確認'};
const labels = {
  proceed: '進めてOK', revise: '見直して', reply: 'テキストで回答',
  cancelled: 'キャンセル', timed_out: '時間切れ',
};

export function questionInput(args) {
  const valid = (value, max) => typeof value === 'string' && value.length <= max &&
    !/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u202a-\u202e\u2066-\u2069]/u.test(value);
  if (!args || typeof args.topic !== 'string' || !Object.hasOwn(titles, args.topic) || !valid(args.question, 4000) ||
      !args.question.trim() || (args.context !== undefined && !valid(args.context, 6000))) {
    throw new Error('質問の種類、質問文、補足を確認してください。');
  }
  return {topic: args.topic, question: args.question.trim(), context: args.context?.trim() || null};
}

// Indented text blocks keep the original question and answer as text in Markdown.
const block = text => text.replace(/\r\n?/g, '\n').split('\n').map(line => '    ' + line).join('\n');

export function questionMarkdown(question, id, created, outcome) {
  const title = titles[question.topic];
  const lines = ['---', 'id: ' + id, 'title: "' + title + '"', 'created: "' + created + '"',
    'archived: ' + !!outcome];
  if (outcome) lines.push('ended_at: "' + outcome.ended_at + '"');
  lines.push('---', '', '## 質問', '', block(question.question), '');
  if (question.context) lines.push('## 補足', '', block(question.context), '');
  if (outcome) {
    lines.push('## 結果', '', labels[outcome.choice || outcome.status], '');
    if (outcome.text) lines.push(block(outcome.text), '');
    lines.push('終了：' + outcome.ended_at, '');
  }
  return lines.join('\n');
}

function receiveReply(executable, note, env, deadline, signal) {
  return new Promise((resolve, reject) => {
    if (signal.aborted) { resolve({status:'cancelled'}); return; }
    const child = spawn(executable, ['open', note, '--focus'], {env, windowsHide:true, stdio:['pipe', 'pipe', 'ignore']});
    let output = '';
    let timedOut = false;
    let forceExit;
    const stop = () => {
      child.stdin.end();
      forceExit ??= setTimeout(() => child.kill(), 3000);
    };
    const timer = setTimeout(() => { timedOut = true; stop(); }, Math.max(0, deadline - Date.now()));
    signal.addEventListener('abort', stop, {once:true});
    child.stdin.on('error', () => {});
    child.stdout.setEncoding('utf8').on('data', data => {
      output += data;
      if (output.length > 30_000) child.kill();
    });
    let launchError;
    child.once('error', error => { launchError = error; });
    child.once('close', code => {
      clearTimeout(timer);
      clearTimeout(forceExit);
      signal.removeEventListener('abort', stop);
      if (signal.aborted) { resolve({status:'cancelled'}); return; }
      if (launchError) { reject(launchError); return; }
      const replies = output.split(/\r?\n/).filter(line => line.startsWith('BKSF_REPLY:'));
      if (code === 0 && !timedOut && replies.length === 1) {
        try {
          const {choice, text} = JSON.parse(replies[0].slice('BKSF_REPLY:'.length));
          if (['proceed','revise','reply'].includes(choice) &&
              (text === null || (typeof text === 'string' && text.length <= 4000 && !!text.trim())) &&
              (choice !== 'reply' || text)) {
            resolve({status:'answered', choice, text});
            return;
          }
        } catch {}
      }
      if (code !== 0 && !timedOut) { reject(new Error('判断待ちの付箋を表示できませんでした。')); return; }
      resolve({status: timedOut || Date.now() >= deadline ? 'timed_out' : 'cancelled'});
    });
  });
}

export async function askInWindow(question, signal, {executable, archiveFolder}) {
  if (!path.isAbsolute(executable) || !path.isAbsolute(archiveFolder)) {
    throw new Error('BKSFのexeとアーカイブ保存先を絶対パスで設定してください。');
  }
  const folder = await fs.realpath(archiveFolder);
  if (!(await fs.stat(folder)).isDirectory()) throw new Error('アーカイブ保存先を確認してください。');
  await fs.access(executable);
  if (signal.aborted) return {status:'cancelled'};

  const id = randomUUID();
  const created = new Date().toISOString();
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'bksf-question-'));
  const note = path.join(root, 'question.md');
  try {
    const profile = path.join(root, 'profile');
    await fs.mkdir(profile);
    await fs.writeFile(note, questionMarkdown(question, id, created), {flag:'wx'});
    await fs.writeFile(path.join(profile, 'config.json'), JSON.stringify({
      folders:[{path:root, label:'判断待ち'}],
      notes:{[path.toNamespacedPath(note)]:{w:460,h:420,pin:true}},
    }), {flag:'wx'});
    const expires_at_ms = Date.now() + WAIT_MS;
    const payload = JSON.stringify({...question, note, expires_at_ms});
    if (payload.length > 30_000) throw new Error('質問と補足が長すぎます。');
    const env = {...process.env};
    for (const key of Object.keys(env)) {
      if (/^(?:WEBVIEW2_|BKSF_LIVE_|BKSF_APPROVAL_TRIAL_RECEIPT$|STICKY_NO_SINGLE$|STICKY_DIR$|STICKY_CONFIG_DIR$)/i.test(key)) delete env[key];
    }
    Object.assign(env, {
      STICKY_NO_SINGLE:'1', STICKY_DIR:root, STICKY_CONFIG_DIR:profile,
      WEBVIEW2_USER_DATA_FOLDER:path.join(root, 'webview'), BKSF_LIVE_QUESTION:payload,
    });
    const outcome = {...await receiveReply(executable, note, env, expires_at_ms, signal), ended_at:new Date().toISOString()};
    const archive = path.join(folder, 'bksf-question-' + id + '.md');
    try {
      await fs.writeFile(archive, questionMarkdown(question, id, created, outcome), {flag:'wx'});
      return {...outcome, archive};
    } catch {
      // Never lose a captured answer because the archive drive became unavailable.
      return {...outcome, archive_error:'終了した付箋を保存できませんでした。'};
    }
  } finally {
    // root is the absolute directory this request alone created with mkdtemp.
    await fs.rm(root, {recursive:true, force:true, maxRetries:4, retryDelay:100}).catch(() => {});
  }
}
