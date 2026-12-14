// The installed CLI receives synthetic responses in a disposable provider home.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { once } = require('node:events');
const fs = require('node:fs');
const { createServer } = require('node:http');
const os = require('node:os');
const path = require('node:path');
const { serve, until } = require('./fixture-installation.cjs');
const { claudeReply, codexReply } = require('./fixture-responses.cjs');
const { providerRun } = require('./provider-evidence.cjs');

for (const [provider, model] of [['codex','gpt-6-sol'], ['claude','claude-sonnet-4-6']]) {
  test(provider+' resumes a closed agent using a recovered native transcript', {
    skip: process.env.ACOM_SESSION_PROTOCOL_TEST !== '1', timeout: 60000
  }, t => providerRun(t, __filename, provider, 'cli-loopback', 'recover-and-reopen',
    {model, effort:'low'}, async record => {
      assert.ok(process.env.ACOM_BINARY, 'Set ACOM_BINARY to the isolated build');
      const binary = fs.realpathSync(process.env.ACOM_BINARY);
      const cli = fs.realpathSync(execFileSync('which',[provider],{encoding:'utf8'}).trim());
      assert.ok(!fs.existsSync(path.join(path.dirname(binary), provider)), 'use an isolated build');
      const root = fs.mkdtempSync(path.join(os.tmpdir(), 'acom-reopen-'));
      const project = path.join(root,'project'), profile = path.join(root,provider);
      const previousReply = [], errors = [];
      const responder = createServer(async (req,res) => {
        if (req.url.startsWith('/v1/messages/count_tokens')) {
          res.writeHead(200, {'Content-Type':'application/json'}).end('{"input_tokens":8}');
          return;
        }
        if (req.method !== 'POST' || !/^\/v1\/(?:responses|messages)(?:\?|$)/.test(req.url)) {
          res.writeHead(404).end();
          return;
        }
        try {
          let raw = '';
          for await (const chunk of req) raw += chunk;
          const body = JSON.parse(raw);
          record.observed = {model:body.model, effort:body.reasoning?.effort ?? body.output_config?.effort ?? null};
          assert.deepEqual(record.observed, {model, effort:'low'});
          assert.ok(previousReply.length < 2, 'unexpected extra model request');
          previousReply.push(JSON.stringify(body.input || body.messages).includes('Synthetic reply.'));
          if (provider === 'codex') codexReply(res, false, previousReply.length);
          else claudeReply(res, body, false);
        } catch (error) {
          errors.push(error);
          res.writeHead(400).end();
        }
      });
      try {
        responder.listen(0,'127.0.0.1');
        await once(responder,'listening');
        for (const dir of ['home','codex','claude','bin','project']) fs.mkdirSync(path.join(root,dir));
        fs.symlinkSync(cli,path.join(root,'bin',provider));
        fs.symlinkSync(process.execPath,path.join(root,'bin','node'));
        const origin = 'http://127.0.0.1:'+responder.address().port;
        if (provider === 'codex') fs.writeFileSync(path.join(profile,'config.toml'),[
          'model_provider="localtest"', 'model_providers.localtest.name="Local fixture"',
          'model_providers.localtest.base_url="'+origin+'/v1"',
          'model_providers.localtest.wire_api="responses"'
        ].join('\n'));
        await serve(root, path.join(root,'state'), binary, false, async api => {
          const {id} = await api('/projects',{path:project});
          const base = '/p/'+id;
          const agent = await api(base+'/agents',{harness:provider,model,effort:'low',task:'Synthetic recovery check.'});
          const route = base+'/agents/'+agent.id;
          async function finished(turn) {
            let state;
            await until(provider+' turn '+turn, async () => {
              if (errors.length) throw errors[0];
              state = await api(route);
              assert.ok(!['paused','crashed'].includes(state.state),state.problem || state.state);
              return state.state === 'idle' && state.turns === turn;
            });
            return state;
          }
          const first = await finished(1);
          assert.ok(first.session);
          await api(route+'/close',{});
          const source = fs.realpathSync(first.conversation_history);
          assert.ok(source.startsWith(fs.realpathSync(profile)+path.sep));
          const destination = path.join(root,'restored');
          const result = await api(route+'/backups/recover',{session:first.session,destination});
          const restored = fs.realpathSync(result.transcript);
          assert.ok(restored.startsWith(fs.realpathSync(destination)+path.sep));
          assert.ok(fs.readFileSync(source).equals(fs.readFileSync(restored)), 'recovery preserves every byte');
          fs.renameSync(source,path.join(root,'original'));
          fs.copyFileSync(restored,source,fs.constants.COPYFILE_EXCL);
          const thread = await api(base+'/threads',{title:'Resume',members:[String(agent.id)]});
          await api(base+'/messages',{thread:thread.id,text:'Continue the fixture.'});
          assert.equal((await api(route)).state,'closed');
          await api(route+'/reopen',{});
          const second = await finished(2);
          assert.equal(second.session,first.session);
          assert.deepEqual(previousReply,[false,true],'only the resumed request contains the previous reply');
          record.turns = second.turns;
          record.same_session = true;
          record.recovered_bytes = fs.statSync(restored).size;
        }, {claudeOrigin:provider === 'claude' ? origin : undefined, signal:t.signal});
      } finally {
        responder.closeAllConnections();
        await new Promise(resolve=>responder.close(resolve));
        fs.rmSync(root,{recursive:true,force:true});
      }
    }));
}
