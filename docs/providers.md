# Provider contract and verification

The [SPEC build notes](../SPEC.md#build-notes) define what acom promises. A provider adapter owns the differences in launch arguments, hook output, session identity, stream parsing and accounting. Before enabling a new provider or updating an adapter, record evidence for each applicable row. An unverified capability stays identified as such.

| Behavior | Claude Code | Codex CLI | Check |
|---|---|---|---|
| Launch and continuation | Headless print mode, explicit session ID, resume the started session | Headless exec, capture thread ID, resume the started session | Observe the actual model and effort where available, tool use, saved context and same session. A missing session must produce a visible failure. |
| Updates during a turn | PostToolUse context, optional streaming summaries between replies during a background job | PostToolUse context | A tool notice can announce a message. Fetching the body and marking work handled are separate. End-to-end receipt tests must cover failed writes and redelivery. |
| Manual and automatic compaction | SessionStart with source `compact` | SessionStart with source `compact` | Put a fresh marker in hook output. Check it occurs once in the first request after the summary, including during a running turn. It must be absent from the original and summary requests. |
| Task and process lifetime | An assistant response may precede background-task completion | Item events and turn results can precede process cleanup | Use provider terminal events, exit status and owned process cleanup. Claude accepting a second streaming input does not establish delivery by acom during a background job. |
| Usage and failures | Invocation usage, message-ID deduplication, subscription stop signals | Session-cumulative usage, recoverable diagnostics, terminal failure and native error codes | Reconcile stdout and native events. Test missing usage, repeated reports, transport failure, quota pause, recovery and model mismatch. |
| Native history | Restore the transcript and verify the original session is accepted | Restore the rollout and verify the conversation through the native client | Check the backup bytes and the native client's ability to read them. Preserve an explicit missing-session failure. |

### Running checks

Fixtures test acom deterministically. A CLI with a loopback model tests the installed client's behavior, including what it actually sends. A live-service check establishes what that service and requested model did in a particular session. Documentation and an installed test describe expectations; neither alone establishes a passing run.

```sh
cargo build
ACOM_COMPACTION_PROTOCOL_TEST=1 node --test tests/compaction.cjs
ACOM_CLAUDE_PROTOCOL_TEST=1 node --test tests/claude-streaming.cjs
ACOM_BINARY=/absolute/path/to/isolated/acom ACOM_SESSION_PROTOCOL_TEST=1 node --test tests/provider-session.cjs
```

The [session recovery check](../tests/provider-session.cjs) runs the installed Codex and Claude clients against synthetic responses on loopback. Each client starts in a new home. After closing the first turn, the test recovers the transcript to a new folder, compares every byte and sets aside the original. It copies the recovered file into the temporary client home, queues a message and reopens the agent. The second turn must use the same session ID and include the first reply in the model request. This checks local transcript recovery with the rest of the client profile intact. It does not verify a live account or full profile restoration.

The four compaction probes run in temporary homes using synthetic responses. The server examines outgoing model requests, and the hook process runs the built acom binary. Both automatic tests continue after a harmless tool call. Manual Claude uses headless stream input. Manual Codex uses app-server's compact operation because exec has no manual compact command. The [Codex hook reference](https://learn.chatgpt.com/docs/hooks#sessionstart) and [Claude hook reference](https://code.claude.com/docs/en/hooks#sessionstart) describe this event.

The [live test instructions](development.md#real-provider-tests) require separate approval for providers, models, scenarios and run limits. For a live manual-compaction check, use one disposable session in a synthetic project. Complete a short initial turn, invoke native compaction, and ask for a unique code supplied only by the project-scoped compaction hook. Record hook fetch count, returned code match, actual model/effort and reported usage. Keep login data, prompt contents and native transcripts out of public results.

### Evidence records

Record the UTC start and finish, acom commit and dirty state, scenario or script revision, evidence type, CLI and version, requested and observed model/effort, attempts and outcome. Use null for unavailable observations. Keep failed attempts, quota/permission blocks and timeouts distinguishable from passes. To collect successive automated runs, set `ACOM_PROVIDER_RESULTS` to a private JSONL file. Without it, each running test worker prints the temporary record location. The catalog test keeps its more detailed per-model `results.json`. Review a sanitized summary before publishing anything.

### Recorded checks

#### Automatic compaction and quota recovery on 15 December 2026

**Live replies and account checks, simulated quota rejection.** On clean commit `723a9b6`, each installed client first received an HTTP 429 from a local fixture using a disposable profile. A test launcher replayed only the resulting error events when a message woke the idle agent between two live turns. Both projects had automatic resume enabled, a 15-second usage polling interval on their isolated servers, and no percentage cutoffs, crash retries or helpers.

| UTC interval | Client and observed model | Quota pause and automatic resume | Cumulative tokens after each live turn |
|---|---|---|---:|
| 10:32:52.383–10:33:40.923 | Claude Code 2.1.346, Haiku 4.5 (`claude-haiku-4-5-20251001`, fixed effort) | Paused at 10:33:04. A check started at 10:33:05 confirmed availability. Resumed at 10:33:06. | 19,595 → 52,835 |
| 10:33:54.665–10:34:34.575 | Codex CLI 0.177.3, `gpt-6-luna`, low effort | Paused at 10:34:11. A same-second check left the pause in place. A new check started at 10:34:27 and the agent resumed at 10:34:28. | 18,612 → 37,979 |

Each model passed on its first live run. The client session IDs matched across both turns, acom recorded one automatic resume per agent, and each model recalled its first-turn code. Counts include cache traffic. **Recovery after a provider actually exhausts and restores the subscription remains unverified** for both services. Neither account ran out during the test.

**Live Claude automatic compaction passed.** The test set the context limit to 100,000 and lowered the resumed client's automatic compaction threshold with `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE=6`. Claude initially reported `too_few_groups`. After one inbox read it recorded one automatic boundary at 20,903 tokens. A second code came only from the compact hook. The native history showed no occurrence before the boundary, one additional-context entry and exactly one reference to the code-bearing message in the first subsequent request. The answer contained both codes.

The preliminary runs used local model replies and live subscription checks. One test incorrectly expected a manual operator on a quota pause, and one supplied an unsupported Codex retry flag. After correcting the test setup both rehearsals passed. The four isolated [compaction protocol checks](../tests/compaction.cjs) also passed.

#### Earlier checks

On 14 December 2026 UTC (20:09:38.131–20:10:05.328), the [first conversation](usage.md#start-here) passed once on clean build `cfe8ef3`. Claude Code 2.1.346 used the live service and reported `claude-haiku-4-5-20251001` on both turns (requested Haiku 4.5, fixed effort, configured as medium). The agent opened a private thread with the user, asked for the city and became idle. The user's message woke the same session. The agent replied in that thread with the requested city, marked the incoming message handled and closed. Both initialization events, the saved membership, messages, fetch receipt and mark were checked. The disposable project stayed empty. No helpers or retries ran. Cumulative token counts of 114,473 and 331,735 matched the two provider results, including cache reads and writes.

During the preceding local rehearsal, a synthetic client omitted Claude's initialization event and repeated the first turn. The rehearsal passed after the fixture emitted that event. The live check compared the session ID in each initialization event with the saved session. A preallocated ID alone would not prove a resume.

On 14 December 2026 UTC, one live Codex CLI 0.177.3 run of [the single-model check](../tests/live.cjs) passed at clean commit `45ee296` (15:34:54.041–15:35:35.224). Both native turn records showed `gpt-6-sol` at low effort as requested. A message waited while the agent was closed. Reopening restored membership in the active thread, and the same session wrote the random first-turn code. The cumulative counts were 38,886 tokens after the first turn and 101,462 after the second. There was one attempt. This exercise used the original client session.

Separately, eight loopback checks passed at clean commit `8f7e428` (15:29:33.564–15:29:54.883 UTC). Codex CLI 0.177.3 and Claude Code 2.1.346 each resumed from a recovered transcript and sent the earlier response on the second request. Both clients passed the manual and automatic compaction checks. Claude also passed the direct and acom background-input checks. These results use local replies. The recovery test did not contact a live model.

Live service, 13 December 2026 UTC. Each row is one attempt on a clean build. Claude Code 2.1.346 resolved Haiku 4.5 to `claude-haiku-4-5-20251001` (fixed effort, configured as medium). Codex CLI 0.177.3 recorded the requested `gpt-6-luna` at low effort. The [clarification check](development.md#manual-behavior-checks) used the same task each time. Tokens include cache reads and writes. Totals matched the clients' reports for acom turns and exclude standalone compaction commands.

| Commit | UTC | Check | Tokens | Result |
| --- | --- | --- | ---: | --- |
| `9bf577a` | 13:30:32.229–13:32:01.343 | Claude clarification, manual compaction | 427,629 | Partial. Editing guidance woke the agent. Both files and the mark were correct. The reference appeared only in Activity. |
| `9bf577a` | 13:30:32.286–13:32:31.708 | Codex clarification | 327,488 | Passed. A separate manual compaction without acom hooks preserved the task. |
| `9bf577a` | 13:32:29.331–13:33:28.669 | Claude streaming input | 236,639 | Passed. One reply 4.02 seconds after sending, while the 50-second job was running. One notification and three provider results in one turn. |
| `9bf577a` | 13:32:58.135–13:33:14.456 | Codex reopen, automatic compaction | 61,945 | Passed. Same session, one hook instruction, one reply with the reference and file contents. |
| `5b15587` | 13:34:54.127–13:35:46.670 | Codex clarification | 155,250 | Partial. No extra wake. Both files and the reply were correct. The agent marked its own question and left the incoming answer new. |
| `5b15587` | 13:34:54.191–13:35:53.092 | Claude clarification, manual compaction | 394,453 | Passed. No extra wake. The agent corrected rejected commands, included the reference in the thread and handled the answer. |
| `17c7e8e` | 13:38:54.800–13:39:49.365 | Codex clarification | 185,876 | Passed. The deferred wait survived the edit. Both files, lock release, reply and incoming mark were verified. |

On 13 December 2026 UTC, using synthetic loopback replies on the working tree based on `289ccd3`, each of these checks passed once. The direct client checks cover two types of compaction per provider and a Claude background job. No live model usage was measured.

| UTC | Client | Observed model and effort | Evidence |
| --- | --- | --- | --- |
| 13:12:06.396–06.615 | Claude Code 2.1.346 | Sonnet 4.6 high | Two replies before a background job ended |
| 13:12:06.400–06.839 | Claude Code 2.1.346 | Sonnet 4.6 high | Automatic and manual compaction each delivered guidance once |
| 13:12:06.848–07.731 | Codex 0.177.3 | gpt-6-sol medium | Both compaction checks passed. Two stdin fragments reached exec in one prompt after EOF |
| 13:12:06.626–14.019 | Claude Code 2.1.346 via acom | Sonnet 4.6 low | One background message summary, one notification without a fetch, three replies totaling 32 input and 32 output tokens in one completed turn |

Only the last check explicitly requested an effort. Codex exec still uses post-tool delivery and later turns.

On 2026-12-12 UTC, installed clients used synthetic loopback replies based on `tests/compaction.cjs` at `f08d26c` during catalog development. Each row starts a fresh session and resumes it for each remaining effort. All 20 turns completed with the requested model ID. These checks do not verify account access.

| Time | Client | Model | Efforts in order |
|---|---|---|---|
| 12:09:09.736–12:09:10.341 | Claude Code 2.1.346 | claude-opus-4-6 | low, medium, high, max |
| 12:09:09.736–12:09:10.456 | Claude Code 2.1.346 | claude-mythos-5 | low, medium, high, xhigh, max |
| 12:09:09.735–12:09:11.267 | Codex 0.177.3 | gpt-6.3-astra | low, medium, high, xhigh, max, ultra, persistent |
| 12:09:28.272–12:09:29.014 | Codex 0.177.3 | gpt-6.3-astra | persistent, max, ultra, persistent |

Claude sent the requested efforts. Codex sent low through max unchanged to the loopback backend, `xhigh` for ultra and `disabled` for persistent. In the last run, the native turn context recorded all four requested settings and the first request included persistent-mode instructions.

These compaction checks used the in-development changes based on `89a2ff0` on 2026-12-11. All times are UTC. Each row records one run.

| Time | Client and scenario | Model / effort | Evidence and outcome |
|---|---|---|---|
| 08:56:28.568–08:56:40.041 | Codex 0.167.1, manual | gpt-6-luna / low, confirmed by CLI | Live service passed. One hook fetch; the first answer after compaction returned the unique code. Three completed operations including compaction. Reported 27,806 tokens, including 14,336 cached input and 18 output. |
| 08:57:28.765–08:57:29.388 | Claude 2.1.296, automatic mid-turn | claude-sonnet-4-6 / provider default, high observed | CLI-loopback passed. Marker counts in initial, summary and continuation requests: 0, 0, 1. |
| 08:57:29.402–08:57:29.786 | Claude 2.1.296, manual | claude-sonnet-4-6 / provider default, high observed | CLI-loopback passed, counts 0, 0, 1. |
| 08:57:29.800–08:57:30.174 | Codex 0.167.1, automatic mid-turn | gpt-6-sol / provider default, medium observed | CLI-loopback passed, counts 0, 0, 1. |
| 08:57:30.183–08:57:30.472 | Codex 0.167.1, manual | gpt-6-sol / provider default, medium observed | CLI-loopback passed, counts 0, 0, 1. |

On the same worktree, the four CLI-loopback cases were repeated with 9,800 UTF-8 bytes of guidance (19,292 serialized JSON bytes). Each passed with the complete text and end marker in the first post-compaction request, including quotes, backslash, tabs, newlines and Unicode. On 2026-12-11 UTC the intervals were 09:01:41.303–41.981 (Claude automatic), 09:01:41.995–42.447 (Claude manual), 09:01:42.461–42.919 (Codex automatic), and 09:01:42.929–43.357 (Codex manual).

During initial fixture setup, the manual Codex check failed because its standalone app-server had not trusted the synthetic session hook. The automatic threshold also triggered a second compaction. The manual fixture now trusts only its generated hook and isolates the manual threshold. See the [development evidence](development.md#development) for earlier native recovery, failure and accounting observations.

Live manual checks at clean commit `9dd16ea` on 2026-12-12 UTC used disposable sessions and the built hook against a synthetic project endpoint. Each client completed three operations in one attempt, recalled the fictional assignment and returned the fresh hook code on its first reply after compaction. These checks do not measure long-term adherence.

| UTC | Client and observed model | Delivery and recorded evidence |
|---|---|---|
| 21:29:53.429–21:30:12.152 | Claude Code 2.1.346, claude-haiku-4-5-20251001, fixed | Hook during compaction. Readable summary and one additional-context record. Reported output across operations 566 tokens. |
| 21:29:53.431–21:30:19.058 | Codex CLI 0.177.3, gpt-6-luna, low | Hook at the next turn. Encrypted history item and one developer guidance record. Reported total 20,022 tokens including 8,192 cached input. |
