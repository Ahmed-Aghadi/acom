// Exercise the opt-in runner itself with a private binary directory and no installed clients.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const { spawnSync } = require('node:child_process');
const { session } = require('./fixture-capture.cjs');

test('the single-model smoke test launches only the selected model, then resumes it once', t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'acom-smoke-scope-'));
  t.after(() => fs.rmSync(dir, {recursive:true, force:true}));
  const binary = path.join(dir, 'acom');
  fs.copyFileSync(process.env.ACOM_BINARY || path.resolve(__dirname, '../target/debug/acom'), binary);
  fs.chmodSync(binary, 0o700);
  fs.writeFileSync(path.join(dir, 'codex'), `#!${process.execPath}
const fs = require('node:fs'), path = require('node:path');
const { execFileSync } = require('node:child_process');
const args = process.argv.slice(2);
if (args[0] !== 'exec') process.exit(0);
const model = args[args.indexOf('-m') + 1], resume = args[1] === 'resume';
fs.appendFileSync(path.join(__dirname,'calls'), JSON.stringify([model,resume,process.env.ACOM_ID]) + '\\n');
const prompt = fs.readFileSync(0,'utf8');
const session = '${session}', dir = path.join(process.env.CODEX_HOME,'sessions','2026','01','01');
fs.mkdirSync(dir,{recursive:true});
const history = path.join(dir, 'rollout-' + session + '.jsonl');
const event = (type,payload) => fs.appendFileSync(history,JSON.stringify({type,payload})+'\\n');
if (!resume) event('session_meta',{id:session});
event('turn_context',{model,effort:JSON.parse(args.find(a => a.startsWith('model_reasoning_effort=')).split('=')[1])});
console.log(JSON.stringify({type:'thread.started',thread_id:session}));
if (model === 'gpt-6-luna') {
  const memory = path.join(__dirname,'memory');
  if (resume) fs.appendFileSync('proof.txt',fs.readFileSync(memory,'utf8')+'\\n');
  else {
    fs.writeFileSync(memory,prompt.match(/Remember the code ([0-9a-f]+)/)[1]);
    fs.writeFileSync('proof.txt','first-turn\\n');
  }
}
execFileSync('acom',['done']);
console.log(JSON.stringify({type:'turn.completed'}));
`, {mode:0o700});
  const result = spawnSync(process.execPath, ['--test', path.join(__dirname, 'live.cjs')], {
    cwd:dir, encoding:'utf8', env:{
      PATH:dir, HOME:dir, TMPDIR:dir, CODEX_HOME:path.join(dir,'codex-profile'),
      CLAUDE_CONFIG_DIR:path.join(dir,'claude-profile'), ACOM_HOME:path.join(dir,'unused'),
      ACOM_LIVE_TEST:'1', ACOM_LIVE_MODEL:'gpt-6-luna', ACOM_BINARY:binary,
      ACOM_PROVIDER_RESULTS:path.join(dir,'test.jsonl')
    }
  });
  assert.equal(result.status, 0, result.stdout + result.stderr);
  const calls = fs.readFileSync(path.join(dir,'calls'),'utf8').trim().split('\n').map(JSON.parse);
  assert.deepEqual(calls, [['gpt-6-luna',false,'1'], ['gpt-6-luna',true,'1']]);
});
