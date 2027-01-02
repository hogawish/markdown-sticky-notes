// Print a local hook snippet; never overwrite the user's existing settings.
const fs=require('node:fs'),path=require('node:path');
const config=JSON.parse(fs.readFileSync(path.join(__dirname,'settings.hooks.example.json'),'utf8'));
for(const groups of Object.values(config.hooks))for(const group of groups)for(const hook of group.hooks){
 hook.command=process.execPath;
 hook.args=[path.join(__dirname,'sticky_hook.mjs')];
}
if (process.argv.includes('--auto-link-only')) {
 const hook = {
  type: 'command',
  command: process.execPath,
  args: [path.join(__dirname,'sticky-link-start.mjs')],
  timeout: 5,
 };
 config.hooks = { SessionStart: [{ matcher: 'startup', hooks: [hook] }] };
} else if (process.argv.includes('--decision-cards')) {
 const hook = (async = false) => ({
  type: 'command', command: process.execPath,
  args: [path.join(__dirname,'sticky_hook.mjs'), '--decision-cards'], ...(async && {async:true}),
 });
 const askOnly = '^AskUserQuestion$';
 config.hooks.PreToolUse[0].matcher = '^(mcp__ccd_turn__wrap_up|mcp__computer-use__.*|mcp__remote-devices__.*)$';
 config.hooks.PreToolUse.push({matcher:askOnly, hooks:[hook()]});
 config.hooks.PermissionRequest = [{matcher:askOnly, hooks:[hook()]}];
 for (const event of ['Notification','PostToolUse','PostToolUseFailure']) {
  for (const group of config.hooks[event]) group.hooks[0] = hook(true);
 }
 for (const event of ['Interrupt','SessionEnd']) config.hooks[event] = [{hooks:[hook()]}];
}
process.stdout.write(JSON.stringify(config,null,2)+'\n');
