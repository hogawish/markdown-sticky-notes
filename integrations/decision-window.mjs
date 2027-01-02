import {spawn} from 'node:child_process';
import {randomUUID} from 'node:crypto';
import {promises as fs} from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const titles = {pull_request: 'PR送信の確認', design: '設計の確認', general: '判断待ち'};
const labels = {
  proceed: '進めてOK', revise: '見直して', reply: 'テキストで回答',
  cancelled: 'キャンセル',
};

export function questionInput(args) {
  const valid = (value, max) => typeof value === 'string' && value.length <= max &&
    !/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u202a-\u202e\u2066-\u2069]/u.test(value);
  if (!args || (args.topic !== undefined && typeof args.topic !== 'string') || !valid(args.question, 4000) ||
      !args.question.trim() || (args.context !== undefined && !valid(args.context, 6000))) {
    throw new Error('質問の種類、質問文、補足を確認してください。');
  }
  if (args.options !== undefined && (!Array.isArray(args.options) ||
      args.options.some(option => !valid(option, Infinity) || !option.trim()))) {
    throw new Error('選択肢は空白以外の文字で指定してください。');
  }
  const topic = Object.hasOwn(titles, args.topic) ? args.topic : 'general';
  return {topic, question: args.question.trim(), context: args.context?.trim() || null,
    options: args.options?.map(option => option.trim()) ?? []};
}

// Indented text blocks keep the original question and answer as text in Markdown.
const block = text => text.replace(/\r\n?/g, '\n').split('\n').map(line => '    ' + line).join('\n');

export function questionMarkdown(question, id, created, outcome) {
  const title = titles[question.topic];
  const lines = ['---', 'id: ' + id, 'title: "' + title + '"', 'created: "' + created + '"',
    'archived: ' + !!outcome];
  if (outcome) lines.push('ended_at: "' + outcome.ended_at + '"');
  lines.push('---', '');
  if (question.link) lines.push(`[元のチャットを開く](${question.link})`, '');
  lines.push('## 質問', '');
  if (question.prompts?.length) {
    for (const prompt of question.prompts) {
      lines.push(block(prompt.question), '');
      lines.push(block(prompt.options.map(option =>
        option.description ? `- ${option.label} — ${option.description}` : `- ${option.label}`).join('\n')), '');
    }
  } else lines.push(block(question.question), '');
  if (question.context) lines.push('## 補足', '', block(question.context), '');
  if (question.options?.length) {
    lines.push('## 選択肢', '', block(question.options.map((option, index) => `${index + 1}. ${option}`).join('\n')), '');
  }
  if (outcome) {
    lines.push('## 結果', '');
    if (outcome.choice === 'form') {
      question.prompts.forEach((prompt, index) => lines.push(block(prompt.question + '\n' + outcome.answers[index]), ''));
    } else lines.push(outcome.choice === 'option' ? block(outcome.option) : labels[outcome.choice || outcome.status], '');
    if (outcome.text) lines.push(block(outcome.text), '');
    lines.push('終了：' + outcome.ended_at, '');
  }
  return lines.join('\n');
}

export function questionAnswer(question, {choice, text, option_index: index, answers}) {
  if (question.prompts?.length) {
    if (choice !== 'form' || !Array.isArray(answers) || answers.length !== question.prompts.length ||
        !answers.every(answer => typeof answer === 'string' && answer.trim() && !answer.includes('\0'))) return null;
    return {status:'answered', choice, answers};
  }
  if (text !== null && (typeof text !== 'string' || text.length > 4000 || !text.trim())) return null;
  const options = question.options ?? [];
  if (choice === 'option') {
    if (!Number.isInteger(index) || index < 0 || index >= options.length) return null;
    return {status:'answered', choice, option_index:index, option:options[index], text};
  }
  if (index != null || !(choice === 'reply' ? text : !options.length && ['proceed','revise'].includes(choice))) return null;
  return {status:'answered', choice, text};
}

function receiveReply(executable, note, env, signal, question) {
  return new Promise((resolve, reject) => {
    if (signal.aborted) { resolve({status:'cancelled'}); return; }
    const child = spawn(executable, ['open', note], {env, windowsHide:true, stdio:['pipe', 'pipe', 'ignore']});
    let output = '';
    let forceExit;
    const stop = () => {
      child.stdin.end();
      forceExit ??= setTimeout(() => child.kill(), 3000);
    };
    signal.addEventListener('abort', stop, {once:true});
    child.stdin.on('error', () => {});
    child.stdout.setEncoding('utf8').on('data', data => {
      output += data;
      if (!question.prompts?.length && output.length > 30_000) child.kill();
    });
    let launchError;
    child.once('error', error => { launchError = error; });
    child.once('close', code => {
      clearTimeout(forceExit);
      signal.removeEventListener('abort', stop);
      if (signal.aborted) { resolve({status:'cancelled'}); return; }
      if (launchError) { reject(launchError); return; }
      const replies = output.split(/\r?\n/).filter(line => line.startsWith('BKSF_REPLY:'));
      if (code === 0 && replies.length === 1) {
        try {
          const result = questionAnswer(question, JSON.parse(replies[0].slice('BKSF_REPLY:'.length)));
          if (result) { resolve(result); return; }
        } catch {}
      }
      if (code !== 0) { reject(new Error('判断待ちの付箋を表示できませんでした。')); return; }
      resolve({status:'cancelled'});
    });
  });
}

export async function askInWindow(question, signal, {
  executable, archiveFolder, completionFile, id = randomUUID(), created = new Date().toISOString(), archiveExternally = false,
}) {
  if (!path.isAbsolute(executable) || !path.isAbsolute(archiveFolder)) {
    throw new Error('BKSFのexeとアーカイブ保存先を絶対パスで設定してください。');
  }
  const folder = await fs.realpath(archiveFolder);
  if (!(await fs.stat(folder)).isDirectory()) throw new Error('アーカイブ保存先を確認してください。');
  await fs.access(executable);
  if (signal.aborted) return {status:'cancelled'};
  const completed = async () => completionFile && await fs.stat(completionFile).then(() => true, error => {
    if (error.code === 'ENOENT') return false;
    throw error;
  });
  if (await completed()) return {status:'completed_in_host'};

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
    const payload = JSON.stringify({...question, note, completion_file:completionFile});
    if (payload.length > 30_000) throw new Error('質問・補足・選択肢の合計がWindowsで渡せるサイズを超えています。');
    const env = {...process.env};
    for (const key of Object.keys(env)) {
      if (/^(?:WEBVIEW2_|BKSF_LIVE_|BKSF_APPROVAL_TRIAL_RECEIPT$|STICKY_NO_SINGLE$|STICKY_DIR$|STICKY_CONFIG_DIR$)/i.test(key)) delete env[key];
    }
    Object.assign(env, {
      STICKY_NO_SINGLE:'1', STICKY_DIR:root, STICKY_CONFIG_DIR:profile,
      WEBVIEW2_USER_DATA_FOLDER:path.join(root, 'webview'), BKSF_LIVE_QUESTION:payload,
    });
    const outcome = {...await receiveReply(executable, note, env, signal, question), ended_at:new Date().toISOString()};
    if (await completed()) return {status:'completed_in_host'};
    if (archiveExternally) return outcome;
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
