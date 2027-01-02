const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {setImmediate:tick} = require('node:timers/promises');
const {createDesktopQuestionCards} = require('./desktop-questions.cjs');

async function main() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(),'bksf-desktop-question-'));
  try {
    const threadId = '55555555-5555-5555-5555-555555555555';
    const at = '2027-01-02T09:40:30.645Z';
    const executable = path.join(root,'fixture.exe');
    fs.writeFileSync(executable,'');
    const sent = [], cards = [];
    const controller = createDesktopQuestionCards({
      threadId,root:path.join(root,'state'),archiveFolder:root,executable,codex:executable,log:()=>{},
      send:async message=>{sent.push(message);return true;},
      present:(form,signal)=>new Promise(resolve=>cards.push({form,signal,resolve})),
    });
    const lifecycle = (type,turn_id) => ({type:'event_msg',timestamp:at,payload:{type,turn_id}});
    const user = (text,turn_id,origin='user') => ({
      type:'response_item',timestamp:at,payload:{
        type:'message',role:'user',content:[{type:'input_text',text}],
        internal_chat_message_metadata_passthrough:{
          turn_id,content_item_kinds:['user.text'],content_item_metadata:[{provenance:{type:origin}}],
        },
      },
    });
    const native = (callId,index,answer) => '<send_user_message_question_reply>' + JSON.stringify([{
      questionItemId:JSON.stringify(['request_user_input_async',callId,index]),answer,
    }]) + '</send_user_message_question_reply>';
    const options = [{title:'どの色？',options:['青','紫']}];
    const files = () => fs.readdirSync(root).filter(file=>file.endsWith('.md'));
    await controller.observe(lifecycle('task_started','turn-card'));
    assert(controller.offer('call-card',options,at));
    assert(controller.offer('call-card',options,at));
    assert.equal(cards.length,1);
    cards[0].resolve({status:'answered',answers:['紫']});
    cards[0].resolve({status:'answered',answers:['青']});
    await tick();
    assert.equal(sent.length,1);
    const envelope = /^<send_user_message_question_reply>(.*)<\/send_user_message_question_reply>$/.exec(sent[0]);
    assert(envelope);
    assert.deepEqual(JSON.parse(envelope[1]),[{
      questionItemId:JSON.stringify(['request_user_input_async','call-card',0]),
      question:'どの色？',answer:'紫',
    }]);
    await controller.observe(user(sent[0],'turn-other','agent'));
    await controller.observe(lifecycle('task_complete','turn-other'));
    assert.equal(files().length,0);
    await controller.observe(user(sent[0],'turn-received'));
    assert.equal(files().length,0);
    assert(controller.waiting());
    await controller.observe(lifecycle('task_complete','turn-received'));
    await controller.observe(lifecycle('task_complete','turn-received'));
    assert.equal(files().length,1);
    assert.match(fs.readFileSync(path.join(root,files()[0]),'utf8'),/archived: true\nended_at: .*\n[\s\S]*    紫/);
    assert(controller.offer('call-card',options,at));
    assert.equal(cards.length,1);

    await controller.observe(lifecycle('task_started','turn-native'));
    assert(controller.offer('call-native',[...options,{title:'どの曜日？',options:['月曜','金曜']}],at));
    assert.equal(cards.length,2);
    await controller.observe(user(native('another-call',0,'青'),'turn-input'));
    assert(!cards[1].signal.aborted);
    await controller.observe(user(native('call-native',0,'青'),'turn-input','agent'));
    assert(!cards[1].signal.aborted);
    await controller.observe(user(native('call-native',0,'青'),'turn-input'));
    assert(!cards[1].signal.aborted);
    await controller.observe(user(native('call-native',1,'金曜'),'turn-input'));
    assert(cards[1].signal.aborted);
    cards[1].resolve({status:'answered',answers:['紫','月曜']});
    await tick();
    assert.equal(sent.length,1);
    assert.equal(files().length,2);
    assert(files().some(name=>/## 結果\n\n    どの色？\n    青\n\n    どの曜日？\n    金曜/.test(
      fs.readFileSync(path.join(root,name),'utf8'))));
    assert(!controller.offer('call-secret',[{title:'秘匿入力',options:['yes'],isSecret:true}],at));
    assert(!controller.waiting());
    controller.stop();
    console.log('PASS Codex Desktop cards: one presentation and enqueue, verified delivery archive, native answers close without sending');
  } finally { fs.rmSync(root,{recursive:true,force:true}); }
}

main().catch(error=>{console.error(error);process.exitCode=1;});
