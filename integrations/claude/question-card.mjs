import fs from 'node:fs';
import path from 'node:path';
import {createHash, randomUUID} from 'node:crypto';
import {askInWindow, questionMarkdown} from '../decision-window.mjs';

export function questionForm(input) {
  const questions = input?.questions;
  if (!Array.isArray(questions) || !questions.length) return null;
  const prompts = [];
  for (const item of questions) {
    if (typeof item?.question !== 'string' || !item.question.trim() || !Array.isArray(item.options) ||
        !item.options.length || item.options.some(option => typeof option?.label !== 'string' || !option.label.trim())) return null;
    prompts.push({
      question:item.question,
      multiple:item.multiSelect === true,
      options:item.options.map(option => ({
        label:option.label, description:typeof option.description === 'string' ? option.description : '',
      })),
    });
  }
  if (new Set(prompts.map(prompt => prompt.question)).size !== prompts.length) return null;
  return {topic:'general', question:'', prompts};
}

export function answerEvent(input, form, result) {
  if (result.status !== 'answered' || !Array.isArray(result.answers) ||
      result.answers.length !== form.prompts.length ||
      result.answers.some(answer => typeof answer !== 'string' || !answer.trim())) return null;
  const answers = Object.fromEntries(form.prompts.map((prompt, index) => [prompt.question, result.answers[index]]));
  return {hookSpecificOutput:{
    hookEventName:'PermissionRequest',
    decision:{behavior:'allow', updatedInput:{...input, answers}},
  }};
}

function fingerprint(form) {
  return createHash('sha256').update(JSON.stringify(form.prompts)).digest('hex');
}

function openRequests(root) {
  if (!fs.existsSync(root)) return [];
  return fs.readdirSync(root, {withFileTypes:true}).filter(entry => entry.isDirectory()).flatMap(entry => {
    const dir = path.join(root, entry.name);
    if (fs.existsSync(path.join(dir, 'completed'))) return [];
    try { return [{dir, ...JSON.parse(fs.readFileSync(path.join(dir, 'request.json'), 'utf8'))}]; }
    catch { return []; }
  });
}

function actualAnswers(event, form) {
  const answers = event.tool_response?.answers ?? event.tool_input?.answers;
  if (!answers || event.hook_event_name !== 'PostToolUse') return null;
  const values = form.prompts.map(prompt => {
    if (!Object.hasOwn(answers, prompt.question)) return null;
    const answer = answers[prompt.question];
    return Array.isArray(answer) && answer.every(label => typeof label === 'string') ? answer.join(', ') : answer;
  });
  return values.every(answer => typeof answer === 'string' && answer.trim()) ? values : null;
}

function finish(request, archiveFolder, answers) {
  const ended_at = new Date().toISOString();
  const file = path.join(request.dir, 'completed');
  try { fs.writeFileSync(file, ended_at, {flag:'wx'}); }
  catch (error) { if (error.code === 'EEXIST') return; throw error; }
  const archive = path.join(archiveFolder, 'bksf-question-' + request.id + '.md');
  const body = questionMarkdown(request.form, request.id, request.created, answers
    ? {status:'answered', choice:'form', answers, ended_at}
    : {status:'cancelled', ended_at});
  const temporary = archive + '.' + randomUUID() + '.tmp';
  try {
    fs.writeFileSync(temporary, body, {flag:'wx'});
    fs.renameSync(temporary, archive);
  } finally { fs.rmSync(temporary, {force:true}); }
}

export async function handleQuestionCard(event, {
  stateDir, executable, archiveFolder, link, log, ask = askInWindow, write = output => process.stdout.write(output),
}) {
  const name = event.hook_event_name;
  const root = path.join(stateDir, 'question-cards', event.session_id);
  if (name === 'Interrupt' || name === 'SessionEnd') {
    for (const request of openRequests(root)) finish(request, archiveFolder, null);
    return false;
  }
  if (name === 'Notification') {
    return event.notification_type === 'permission_prompt' &&
      (event.tool_name === 'AskUserQuestion' ||
        /^Claude needs your permission to use AskUserQuestion[.!]?$/i.test(String(event.message ?? '').trim())) &&
      openRequests(root).some(request => !fs.existsSync(path.join(request.dir, 'presentation-failed')));
  }
  if (event.tool_name !== 'AskUserQuestion') return false;
  const form = questionForm(event.tool_input);
  const callId = /^[a-z0-9_]+$/i.test(event.tool_use_id ?? '') ? event.tool_use_id : null;
  const metadata = callId && path.join(root, callId, 'request.json');
  if (name === 'PreToolUse') {
    if (!form || !metadata || !fs.existsSync(executable) || !fs.existsSync(archiveFolder)) return false;
    const created = new Date().toISOString();
    fs.mkdirSync(path.dirname(metadata), {recursive:true});
    try {
      fs.writeFileSync(metadata, JSON.stringify({
        id:randomUUID(), created, fingerprint:fingerprint(form), form:{...form, link},
      }), {flag:'wx'});
    } catch (error) { if (error.code !== 'EEXIST') throw error; }
    return true;
  }
  if (name === 'PostToolUse' || name === 'PostToolUseFailure') {
    if (!metadata || !fs.existsSync(metadata)) return false;
    const request = {dir:path.dirname(metadata), ...JSON.parse(fs.readFileSync(metadata, 'utf8'))};
    if (fs.existsSync(path.join(request.dir, 'presentation-failed'))) {
      fs.writeFileSync(path.join(request.dir, 'completed'), new Date().toISOString());
      return false;
    }
    finish(request, archiveFolder, actualAnswers(event, request.form));
    return true;
  }
  if (name !== 'PermissionRequest' || !form) return false;
  // Claude omits tool_use_id on PermissionRequest. Only answer when the
  // original question and session identify exactly one pending native call.
  const matches = openRequests(root).filter(request => request.fingerprint === fingerprint(form));
  if (matches.length !== 1) return false;
  const [request] = matches;
  const completionFile = path.join(request.dir, 'completed');
  try { fs.writeFileSync(path.join(request.dir, 'presented'), '', {flag:'wx'}); }
  catch (error) { if (error.code === 'EEXIST') return true; throw error; }
  try {
    const result = await ask(request.form, new AbortController().signal, {
      executable, archiveFolder, completionFile, id:request.id, created:request.created,
    });
    const output = answerEvent(event.tool_input, request.form, result);
    if (output && !fs.existsSync(completionFile)) write(JSON.stringify(output) + '\n');
    return true;
  } catch (error) {
    fs.writeFileSync(path.join(request.dir, 'presentation-failed'), '');
    log({action:'question-card-unavailable', error:error.message});
    return false;
  }
}
