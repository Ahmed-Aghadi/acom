// Synthetic client that rewrites the same session on its second invocation.
const session = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
const client = `#!${process.execPath}
const fs = require('node:fs'), path = require('node:path');
if (process.argv[2] === 'app-server') process.exit(0);
let prompt = '';
process.stdin.on('data', chunk => prompt += chunk);
process.stdin.on('end', () => {
  const marker = path.join(process.env.ACOM_HOME, 'capture-count');
  const turn = fs.existsSync(marker) ? Number(fs.readFileSync(marker, 'utf8')) + 1 : 1;
  fs.writeFileSync(marker, String(turn));
  const session = '${session}';
  const dir = path.join(process.env.CODEX_HOME, 'sessions', '2026', '01', '01');
  fs.mkdirSync(dir, { recursive: true });
  const history = path.join(dir, 'rollout-' + session + '.jsonl');
  const content = turn === 1 ? 'alpha' : 'omega';
  fs.writeFileSync(history, JSON.stringify({ type: 'session_meta', payload: { id: session } }) + '\\n' +
    JSON.stringify({ type: 'event_msg', payload: { type: 'agent_message', message: content } }) + '\\n');
  console.log(JSON.stringify({ type: 'thread.started', thread_id: session }));
  console.log(JSON.stringify({ type: 'turn.completed' }));
});
`;

module.exports = { session, client };
