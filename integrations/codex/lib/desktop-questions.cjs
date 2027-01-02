const fs = require('node:fs');
const path = require('node:path');
const {createHash, randomUUID} = require('node:crypto');
const {execFile} = require('node:child_process');
const {promisify} = require('node:util');
const {humanAnswerRows, humanMessage} = require('./answers.cjs');

const exec = promisify(execFile);

function questionForm(questions, threadId) {
  if (!Array.isArray(questions) || !questions.length) return null;
  const prompts = [];
  for (const item of questions) {
    const question = item?.title ?? item?.question;
    if (typeof question !== 'string' || !question.trim() || item.isSecret || item.is_secret ||
        !Array.isArray(item.options) || !item.options.length) return null;
    const options = item.options.map(option => typeof option === 'string' ? {label:option, description:''} : {
      label:option?.label, description:typeof option?.description === 'string' ? option.description : '',
    });
    if (options.some(option => typeof option.label !== 'string' || !option.label.trim())) return null;
    prompts.push({question,options,multiple:false,allowOther:item.isOther === true || item.is_other === true});
  }
  return {topic:'general',question:'',prompts,link:'codex://threads/' + threadId};
}

function answerMessage(episode, answers) {
  const replies = answers.map((answer, index) => ({
    questionItemId:JSON.stringify(['request_user_input_async',episode.callId,index]),
    question:episode.form.prompts[index].question,
    answer,
  }));
  return '<send_user_message_question_reply>' + JSON.stringify(replies) + '</send_user_message_question_reply>';
}

function createDesktopQuestionCards({threadId, root, archiveFolder, executable, codex, log,
    send = async message => {
      const {stdout} = await exec(codex,['queue','--thread',threadId,'--message',message],{windowsHide:true});
      return /Queued message (\S+) for thread (\S+)\./.exec(stdout)?.[2] === threadId;
    }, present, markdown,
}) {
  const active = new Map();
  fs.mkdirSync(root,{recursive:true});
  const module = import('../../decision-window.mjs');
  let turnId, stopped = false;

  function retire(episode) {
    active.delete(episode.callId);
    episode.controller.abort();
  }
  async function archive(episode, answers, ended_at) {
    retire(episode);
    const format = markdown ?? (await module).questionMarkdown;
    const file = path.join(archiveFolder,'bksf-question-' + episode.id + '.md');
    const outcome = answers?.every(answer => answer.trim())
      ? {status:'answered',choice:'form',answers,ended_at} : {status:'cancelled',ended_at};
    const body = format(episode.form,episode.id,episode.created,outcome) + [
      '', `質問ターンID: ${episode.turnId}`, `質問呼び出しID: ${episode.callId}`, `回答ID: ${episode.id}`,
      ...(episode.deliveryTurnId ? [`受信ターンID: ${episode.deliveryTurnId}`] : []),'',
    ].join('\n');
    try { fs.writeFileSync(file,body,{flag:'wx'}); }
    catch (error) { if (error.code !== 'EEXIST') throw error; }
    log({event:'desktop-question-archived',callId:episode.callId,ended_at});
  }
  async function display(episode) {
    const ask = present ?? (await module).askInWindow;
    if (stopped || episode.controller.signal.aborted) return;
    const result = await ask(episode.form,episode.controller.signal,{
      executable,archiveFolder,id:episode.id,created:episode.created,archiveExternally:true,
    });
    if (stopped || active.get(episode.callId) !== episode || episode.controller.signal.aborted ||
        result.status !== 'answered') return;
    const answers = result.answers;
    if (!Array.isArray(answers) || answers.length !== episode.form.prompts.length ||
        answers.some((answer,index) => typeof answer !== 'string' || !answer.trim() ||
          (!episode.form.prompts[index].allowOther && !episode.form.prompts[index].options.some(option => option.label === answer)))) {
      log({event:'desktop-question-invalid-answer',callId:episode.callId});
      return;
    }
    const message = answerMessage(episode,answers);
    // Reserve the one allowed enqueue before launching the CLI. An ambiguous
    // exit does not justify a second enqueue.
    try { fs.writeFileSync(episode.attempt,JSON.stringify({answerId:episode.id}),{flag:'wx'}); }
    catch (error) { if (error.code === 'EEXIST') return; throw error; }
    episode.sent = {message,answers};
    if (!(await send(message))) log({event:'desktop-question-send-unconfirmed',callId:episode.callId});
  }
  function offer(callId, questions, created) {
    if (active.has(callId)) return true;
    if (!turnId || !callId || !fs.existsSync(executable) || !fs.existsSync(codex) ||
        !fs.existsSync(archiveFolder)) return false;
    const form = questionForm(questions,threadId);
    if (!form) return false;
    const key = createHash('sha256').update(JSON.stringify([threadId,turnId,callId])).digest('hex');
    const attempt = path.join(root,key+'.json');
    if (fs.existsSync(attempt)) return true;
    const episode = {
      id:randomUUID(), threadId, turnId, callId, attempt, created, form,
      controller:new AbortController(), nativeAnswers:new Map(), sent:null, deliveryTurnId:null,
    };
    active.set(callId,episode);
    void display(episode).catch(error=>{
      log({event:'desktop-question-error',callId,reason:error.code ?? error.name});
      // The native question remains available even if the local card failed.
      if (!episode.sent && active.get(callId) === episode) retire(episode);
    });
    return true;
  }
  async function observe(event) {
    const payload = event.payload ?? {};
    if (event.type === 'event_msg' && payload.type === 'task_started') turnId = payload.turn_id;
    const message = active.size ? humanMessage(event) : null;
    if (message) {
      let delivered;
      for (const episode of active.values()) {
        if (episode.sent?.message === message.text) {
          episode.deliveryTurnId ||= message.turnId;
          delivered = episode;
          break;
        }
      }
      for (const row of humanAnswerRows(event)) {
        const episode = active.get(row.callId);
        // Our queued reply now has the same shape as a Desktop button reply.
        // Keep it pending until its receiving turn completes.
        if (!episode || episode === delivered || row.index >= episode.form.prompts.length) continue;
        episode.nativeAnswers.set(row.index,row.answer);
        if (episode.nativeAnswers.size === episode.form.prompts.length) {
          await archive(episode,episode.form.prompts.map((_,index)=>episode.nativeAnswers.get(index)),event.timestamp);
        }
      }
    }
    if (event.type !== 'event_msg') return;
    if (payload.type === 'task_complete') {
      for (const episode of active.values()) {
        if (episode.deliveryTurnId && episode.deliveryTurnId === payload.turn_id) {
          await archive(episode,episode.sent.answers,event.timestamp);
        }
      }
    } else if (payload.type === 'turn_aborted') {
      for (const episode of active.values()) {
        if (episode.turnId === payload.turn_id || episode.deliveryTurnId === payload.turn_id) {
          await archive(episode,null,event.timestamp);
        }
      }
    }
  }
  return {
    offer, observe, waiting:()=>active.size>0,
    stop() { stopped = true; for (const episode of active.values()) retire(episode); },
  };
}

module.exports = {createDesktopQuestionCards,questionForm,answerMessage};
