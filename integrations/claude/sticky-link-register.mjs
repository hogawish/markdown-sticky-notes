import { createHash } from 'node:crypto';
import { existsSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const [, , skillSessionId, officialLink, sessionTitle] = process.argv;
const envSessionId = process.env.CLAUDE_SESSION_ID;
const sessionId = envSessionId ?? skillSessionId;
if (!sessionId || !/^[A-Za-z0-9-]{1,128}$/.test(sessionId) || sessionId !== skillSessionId) {
  console.error('セッションIDの展開結果が未取得、または環境変数と一致しません。');
  process.exit(1);
}
const hash = createHash('sha256').update(sessionId).digest('hex');
if (!existsSync(new URL(`./sessions/${hash}`, import.meta.url))) {
  console.error('展開されたIDをこのフォルダのSessionStartで確認できませんでした。');
  process.exit(1);
}
if (!officialLink) {
  console.error('公式チャットリンクが取得できませんでした。');
  process.exit(1);
}

const result = spawnSync(process.execPath, [
  fileURLToPath(new URL('./sticky_hook.mjs', import.meta.url)),
  '--set-link-if-missing', sessionId, officialLink, ...(sessionTitle ? [sessionTitle] : [])
], { stdio: 'ignore' });
if (result.status !== 0) {
  console.error('付箋への登録に失敗しました。');
  process.exit(1);
}
console.log('SessionStartのIDと一致し、付箋のリンクを確認しました。');
