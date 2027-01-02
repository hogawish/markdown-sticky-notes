const path=require('node:path'),{spawnSync}=require('node:child_process');
for(const file of ['test-config.cjs','test-approval-details.mjs','test-decision-mcp.mjs','codex/lib/test-answers.cjs','codex/lib/test-chat-wait.cjs','codex/lib/test-desktop-questions.cjs','codex/lib/test-aggregate.cjs','codex/watcher/test-fleet.cjs','claude/test.cjs','claude/test-question-card.mjs']){
 const result=spawnSync(process.execPath,[path.join(__dirname,file)],{stdio:'inherit',windowsHide:true});
 if(result.error||result.status!==0){process.exitCode=1;break;}
}
