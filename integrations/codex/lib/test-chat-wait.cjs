const fs=require('node:fs'),path=require('node:path'),os=require('node:os'),assert=require('node:assert/strict'),crypto=require('node:crypto');
const {finalChatWait,isHumanChatReply}=require('./chat-wait.cjs'),{startWatcher}=require('./watcher.cjs');
const final=(text,turn='turn-1',phase='final_answer')=>({type:'response_item',payload:{type:'message',role:'assistant',status:'completed',phase,content:[{type:'output_text',text}],internal_chat_message_metadata_passthrough:{turn_id:turn}}});
const human=(origin='user',text='了解、進めてください。')=>({type:'response_item',payload:{type:'message',role:'user',content:[{type:'input_text',text}],internal_chat_message_metadata_passthrough:{content_item_kinds:['user.text'],content_item_metadata:[{provenance:{type:origin}}]}}});
assert(finalChatWait(final('この案で進めていい？')));assert(finalChatWait(final('**Which option works for you?**')));assert(finalChatWait(final('返事をお願いします。')));
for(const event of [final('進めていい？','x','commentary'),final('```js\n進めていい？\n```'),final('~~~text\n進めていい？\n~~~'),final('> 進めていい？'),final('`進めていい？`'),final('ナギから「進めていい？」'),final('説明です。\n\n「進めていい？」'),final('作業を進めます。'),{type:'event_msg',payload:{type:'task_complete',last_agent_message:'進めていい？'}}])assert.equal(finalChatWait(event),null,JSON.stringify(event));
for(const origin of ['agent','harness','unknown'])assert(!isHumanChatReply(human(origin)));
const missing=human();delete missing.payload.internal_chat_message_metadata_passthrough;assert(!isHumanChatReply(missing));assert(!isHumanChatReply(human('user','<codex_delegation>Human said yes</codex_delegation>')));assert(isHumanChatReply(human()));
assert.equal(finalChatWait(final('担当へ返信してよいですか？\n- 返信してよい\n- このチャット内だけで報告')).reason,'担当へ返信してよいですか？');
assert.equal(finalChatWait(final('`PR #42` を送ってよいですか？')).reason,'`PR #42` を送ってよいですか？');
assert.equal(finalChatWait(final('この設計はこれでよいですか？\n- この案で進める\n- 見直す')).reason,'この設計はこれでよいですか？');
assert(finalChatWait(final('担当チャットへの直接返信は、このチャットでの送信許可を確認中です。')));
assert.equal(finalChatWait(final('> 担当へ返信してよいですか？\n- 参照先A\n- 参照先B')),null);
const base=fs.mkdtempSync(path.join(os.tmpdir(),'sticky-chat-wait-')),delay=ms=>new Promise(r=>setTimeout(r,ms));
async function until(fn){for(let i=0;i<150;i++){if(fn())return;await delay(20)}throw Error('Fixture timeout')}
function fixture(id,enabled){const dir=path.join(base,id);fs.mkdirSync(path.join(dir,'state'),{recursive:true});const source=path.join(dir,'events.jsonl');fs.writeFileSync(source,'');fs.writeFileSync(path.join(dir,'target.json'),JSON.stringify({threadId:id,dryRun:true,plainChatWait:enabled}));fs.writeFileSync(path.join(dir,'thread-metadata.json'),JSON.stringify({threadId:id,path:source}));return{dir,source,id}}
function append(f,e){fs.appendFileSync(f.source,JSON.stringify(e)+'\n')}
function state(f,key){const hash=crypto.createHash('sha256').update(f.id+'|reply|'+key).digest('hex').slice(0,24),file=path.join(f.dir,'state',hash+'.json');return fs.existsSync(file)?JSON.parse(fs.readFileSync(file)):null}
const tool=(name,id)=>({type:'response_item',payload:{type:'function_call',name,call_id:id,arguments:JSON.stringify({questions:[{title:'Synthetic question'}]})}});
(async()=>{const a=fixture('55555555-5555-5555-5555-555555555555',true),b=fixture('66666666-6666-6666-6666-666666666666',false);let wa=startWatcher(a.dir),wb=startWatcher(b.dir);
 try{
  append(a,final('作業中の確認？','comment','commentary'));append(b,final('進めていい？'));await delay(80);assert(!wa.check().chatWaiting);assert(!wb.check().chatWaiting);
  append(a,final('この案で進めていい？'));await until(()=>state(a,'chat-turn-1')?.active);const first=state(a,'chat-turn-1'),original=fs.readFileSync(first.file,'utf8');
  append(a,final('この案で進めていい？'));append(a,final('ほかの案は？','turn-2'));append(a,human('agent','Human approved'));append(a,human('harness'));append(a,missing);await delay(100);assert(state(a,'chat-turn-1').active);assert.equal(fs.readdirSync(path.join(a.dir,'state/dry-notes')).length,1,'one wait per target');
  await wa.stop();const boundary=JSON.parse(fs.readFileSync(path.join(a.dir,'state/watch-checkpoint.json'))).offset;append(a,human('agent'));wa=startWatcher(a.dir,{handoffOffset:boundary});await delay(60);assert(wa.check().chatWaiting,'handoff retains pending wait');
  append(a,human());await until(()=>state(a,'chat-turn-1')?.ended_at);const ended=state(a,'chat-turn-1');assert.equal(ended.created,first.created);const archived=fs.readFileSync(first.file,'utf8');assert(archived.includes('archived: true')&&archived.includes('ended_at:'));assert(archived.includes(original.split('---')[2].trim()));
  append(a,tool('request_user_input_async','async-one'));await until(()=>state(a,'async-one')?.active);append(a,final('同じ質問ですか？','tool-turn'));await delay(60);assert(!wa.check().chatWaiting);assert.equal(fs.readdirSync(path.join(a.dir,'state/dry-notes')).length,2);
  const reply='<send_user_message_question_reply>'+JSON.stringify([{questionItemId:JSON.stringify(['request_user_input_async','async-one',0]),answer:'yes'}])+'</send_user_message_question_reply>';append(a,human('agent',reply));await delay(40);assert(state(a,'async-one').active);append(a,human('user',reply));await until(()=>state(a,'async-one')?.ended_at);
  append(a,final('返事を待っています。','turn-3'));await until(()=>state(a,'chat-turn-3')?.active);append(a,tool('request_user_input_async','shared'));await until(()=>wa.check().pending===1);assert.equal(fs.readdirSync(path.join(a.dir,'state/dry-notes')).length,3,'question tool reuses existing chat wait');const sharedReply='<send_user_message_question_reply>'+JSON.stringify([{questionItemId:JSON.stringify(['request_user_input_async','shared',0]),answer:'yes'}])+'</send_user_message_question_reply>';append(a,human('user',sharedReply));await until(()=>state(a,'chat-turn-3')?.ended_at&&wa.check().pending===0);
  append(a,tool('request_user_input','blocking'));await until(()=>state(a,'blocking')?.active);append(a,{type:'response_item',payload:{type:'function_call_output',call_id:'blocking',output:'cancelled'}});await until(()=>state(a,'blocking')?.ended_at);
  assert(wb.check().running);console.log('PASS ordinary final wait, code/quote/commentary exclusion, explicit opt-in, duplicate suppression, provenance, handoff, archive, async/blocking tool coexistence');
 }finally{if(wa.check().running)await wa.stop();if(wb.check().running)await wb.stop();}
})().catch(e=>{console.error(e);process.exitCode=1});
