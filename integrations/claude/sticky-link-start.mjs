import { fileURLToPath } from 'node:url';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, writeFileSync } from 'node:fs';

if (process.env.CLAUDE_CODE_ENTRYPOINT !== 'claude-desktop') process.exit(0);

const chunks = [];
for await (const chunk of process.stdin) chunks.push(chunk);
const { hook_event_name, source, session_id } = JSON.parse(Buffer.concat(chunks).toString('utf8'));
if (hook_event_name !== 'SessionStart' || source !== 'startup' || !/^[A-Za-z0-9-]{1,128}$/.test(session_id ?? '')) process.exit(0);

const hash = createHash('sha256').update(session_id).digest('hex');
if (existsSync(new URL("./state/link-" + hash + ".json", import.meta.url))) process.exit(0);
const proofDir = new URL('./sessions/', import.meta.url);
mkdirSync(proofDir, { recursive: true });
writeFileSync(new URL(hash, proofDir), 'SessionStart\n');
console.log(JSON.stringify({
  hookSpecificOutput: {
    hookEventName: 'SessionStart',
    additionalContext: 'On the first user turn, use the sticky-link skill to register this Desktop chat. Continue the user request if registration is unavailable. ' +
      'Registration executable and script: ' + JSON.stringify([
        process.execPath, fileURLToPath(new URL('./sticky-link-register.mjs', import.meta.url))
      ])
  }
}));
