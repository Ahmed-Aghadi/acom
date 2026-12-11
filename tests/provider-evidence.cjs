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

module.exports={appendRecord,providerRun,revision};
