// Protocol and live checks append metadata outside the repository. Keep payloads and credentials out.
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const {createHash} = require('node:crypto');
const {spawnSync} = require('node:child_process');
let destination;

function command(executable, args) {
  const result = spawnSync(executable, args, {cwd:path.resolve(__dirname,'..'),encoding:'utf8',timeout:10000});
  return result.status===0 ? result.stdout.trim() : null;
}

function revision(file) {
  const status=command('git',['status','--porcelain']);
  return {acom_commit:command('git',['rev-parse','HEAD']),dirty:status===null?null:status!=='',
    scenario_sha256:createHash('sha256').update(fs.readFileSync(file)).digest('hex')};
}

function appendRecord(t, row) {
  destination ||= process.env.ACOM_PROVIDER_RESULTS ||
    path.join(fs.mkdtempSync(path.join(os.tmpdir(),'acom-provider-results-')),'runs.jsonl');
  fs.appendFileSync(destination,JSON.stringify(row)+'\n',{mode:0o600});
  t.diagnostic('Provider check record: '+destination);
}

async function providerRun(t, file, provider, mode, scenario, requested, check) {
  const row={...revision(file),scenario,provider,cli_version:command(provider,['--version']),mode,
    requested,observed:null,started_at:new Date().toISOString(),outcome:'interrupted'};
  try {
    await check(row);
    row.outcome='pass';
  } catch(error) {
    row.outcome=error.outcome || (t.signal.aborted?'interrupted':'fail');
    throw error;
  } finally {
    row.finished_at=new Date().toISOString();
    appendRecord(t,row);
  }
}

const lines = text => text.split('\n').flatMap(line => {
  try { return [JSON.parse(line)]; } catch { return []; }
});
function resumeOffsets(first) {
  // Both files must exist after a verified first turn. A zero fallback would
  // let the first turn's completion and tool calls count again after reopening.
  return {stdout:fs.statSync(first.output_log).size, native:fs.statSync(first.conversation_history).size};
}
function since(file, offset = 0) {
  if (!file || !fs.existsSync(file)) return [];
  return lines(fs.readFileSync(file).subarray(offset).toString('utf8'));
}
function evidence(harness, stdout, native) {
  const completion = harness === 'claude'
    ? stdout.some(e => e.type === 'result' && e.is_error === false && e.subtype === 'success')
    : stdout.some(e => e.type === 'turn.completed');
  const contexts = native.filter(e => e.type === 'turn_context').map(e => e.payload || {});
  const models = harness === 'claude'
    ? stdout.filter(e => e.type === 'assistant').map(e => e.message?.model).filter(Boolean)
    : contexts.map(e => e.model).filter(Boolean);
  const commands = harness === 'claude'
    ? stdout.flatMap(e => e.type === 'assistant' ? (e.message?.content || []).filter(c => c.type === 'tool_use').map(c => c.input?.command).filter(Boolean) : [])
    : stdout.filter(e => e.type === 'item.completed' && e.item?.type === 'command_execution' && e.item.exit_code === 0).map(e => e.item.command).filter(Boolean);
  return {
    completion,
    models: [...new Set(models)],
    model_source: harness === 'claude' ? 'stdout assistant.message.model' : 'native turn_context.payload.model',
    native_efforts: [...new Set(contexts.map(e => e.reasoning_effort || e.effort).filter(Boolean))],
    acom_commands: ['me', 'limits', 'done'].filter(command => commands.some(text => new RegExp(`\\bacom\\s+${command}\\b`).test(text))),
  };
}

module.exports={appendRecord,providerRun,revision,evidence,since,resumeOffsets};
