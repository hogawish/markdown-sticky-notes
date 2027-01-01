import {createInterface} from 'node:readline';
import {pathToFileURL} from 'node:url';
import path from 'node:path';
import {askInWindow, questionInput} from './decision-window.mjs';

const versions = ['2024-11-05', '2025-03-26', '2025-06-18', '2025-11-25'];
const tool = {
  name: 'ask_for_decision',
  description: 'Ask the human a decision question in a BKSF sticky note. For a multiple-choice question, pass the actual choices as options. The human can also write a response. Does not perform the proposed action or grant tool permissions. Cancellation is not consent.',
  inputSchema: {
    type: 'object', required: ['question'], additionalProperties: false,
    properties: {
      topic: {type:'string', description:'Optional category. Use pull_request or design for those titles.'},
      question: {type:'string', maxLength:4000, description:'The specific question to show the human.'},
      context: {type:'string', maxLength:6000, description:'Relevant context, such as the PR target or the decision being reviewed.'},
      options: {type:'array', items:{type:'string'}, description:'Button labels, in the order to show them. Omit for the default decision buttons.'},
    },
  },
};

export function serveDecisions(input, write, ask) {
  const connection = createInterface({input, crlfDelay:Infinity});
  const pending = new Map();
  let closed = false;
  let initialized = false;
  const send = message => { if (!closed) write(JSON.stringify({jsonrpc:'2.0', ...message}) + '\n'); };
  const error = (id, code, message) => send({id, error:{code, message}});
  connection.on('line', line => {
    let message;
    try { message = JSON.parse(line); }
    catch { error(null, -32700, 'Parse error'); return; }
    if (!message || message.jsonrpc !== '2.0' || typeof message.method !== 'string') return;
    const {id, method, params} = message;
    if (id === undefined) {
      if (method === 'notifications/cancelled') pending.get(params?.requestId)?.abort();
      return;
    }
    if (typeof id !== 'string' && typeof id !== 'number') { error(null, -32600, 'Invalid request ID'); return; }
    if (method === 'initialize') {
      if (initialized) { error(id, -32600, 'Already initialized'); return; }
      initialized = true;
      const protocolVersion = versions.includes(params?.protocolVersion) ? params.protocolVersion : versions.at(-1);
      send({id, result:{protocolVersion, serverInfo:{name:'bksf-decisions',version:'0.1.0'}, capabilities:{tools:{}}}});
      return;
    }
    if (method === 'ping') { send({id,result:{}}); return; }
    if (!initialized) { error(id, -32000, 'Initialize the MCP connection first'); return; }
    if (method === 'tools/list') { send({id,result:{tools:[tool]}}); return; }
    if (method !== 'tools/call') { error(id, -32601, 'Method not found'); return; }
    if (params?.name !== tool.name) { error(id, -32602, 'Unknown tool'); return; }
    if (pending.has(id)) return;
    let question;
    try { question = questionInput(params.arguments); }
    catch (cause) { error(id, -32602, cause.message); return; }

    const controller = new AbortController();
    pending.set(id, controller);
    void (async () => {
      try {
        const result = await ask(question, controller.signal);
        if (!controller.signal.aborted) send({id, result:{content:[{type:'text',text:JSON.stringify(result)}]}});
      } catch (cause) {
        if (!controller.signal.aborted) send({id, result:{isError:true,content:[{type:'text',text:cause.message}]}});
      } finally {
        pending.delete(id);
      }
    })();
  });
  connection.once('close', () => {
    closed = true;
    for (const controller of pending.values()) controller.abort();
  });
  return connection;
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  const executable = process.env.BKSF_QUESTIONS_APP ||
    path.join(process.env.LOCALAPPDATA || '', 'Markdown Sticky Notes', 'app.exe');
  const archiveFolder = process.env.BKSF_QUESTIONS_FOLDER || '';
  const connection = serveDecisions(process.stdin, text => process.stdout.write(text),
    (question, signal) => askInWindow(question, signal, {executable, archiveFolder}));
  process.stdout.on('error', error => {
    if (error.code !== 'EPIPE') process.stderr.write(error.message + '\n');
    connection.close();
    process.stdin.pause();
  });
}
