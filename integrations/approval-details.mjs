const unsafeDisplay = /[\x00-\x08\x0b-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]/u;
const text = value => typeof value === 'string' && !!value.trim();
const pullRequestTool = /^mcp__(?:codex_apps__github_|(?:github|plugin_github_github)__)create_pull_request$/;
const repositoryName = /^[a-z0-9_.-]+\/[a-z0-9_.-]+$/i;

// If the request cannot be shown in full, let the provider present its own prompt.
export function approvalDetails(provider, tool, input) {
  if (tool === 'Bash' || tool === 'PowerShell') {
    const command = input?.command;
    return text(command) && command.length <= 4096 && !unsafeDisplay.test(command) ? command : null;
  }
  if (!input || typeof input !== 'object' || Array.isArray(input)) return null;

  let details;
  if (provider === 'codex' && tool === 'apply_patch' && text(input.command)) {
    const {command, ...other} = input;
    details = 'ファイル変更 (apply_patch)\n' + command;
    if (Object.keys(other).length) details += '\n' + JSON.stringify(other, null, 2);
  } else if (provider === 'claude' && tool === 'Edit' && text(input.file_path) &&
      typeof input.old_string === 'string' && typeof input.new_string === 'string') {
    const {file_path, old_string, new_string, ...other} = input;
    details = 'ファイル変更 (Edit)\n' + file_path + '\n\n変更前\n' + old_string + '\n\n変更後\n' + new_string;
    if (Object.keys(other).length) details += '\n' + JSON.stringify(other, null, 2);
  } else if (provider === 'claude' && tool === 'Write' && text(input.file_path) && typeof input.content === 'string') {
    const {file_path, content, ...other} = input;
    details = 'ファイル変更 (Write)\n' + file_path + '\n\n書き込む内容\n' + content;
    if (Object.keys(other).length) details += '\n' + JSON.stringify(other, null, 2);
  } else if (pullRequestTool.test(tool)) {
    const slug = text(input.owner) && text(input.repo) ? input.owner + '/' + input.repo : '';
    const repository = input.repository_full_name ?? slug;
    if (typeof repository !== 'string' || !repositoryName.test(repository) ||
        (slug && repository.toLowerCase() !== slug.toLowerCase()) ||
        !text(input.head) || !text(input.base) ||
        (!text(input.title) && !Number.isSafeInteger(input.issue))) return null;
    details = 'GitHubのプルリクエストを作成 · ' + repository + '\n' + input.head + ' → ' + input.base;
    if (text(input.title)) details += '\n' + input.title;
    details += '\n\n' + JSON.stringify(input, null, 2);
  } else {
    return null;
  }

  details = details.replace(/\r\n/g, '\n');
  // The existing local app handoff uses a Windows environment variable.
  return details.length <= 8192 && !unsafeDisplay.test(details) ? details : null;
}
