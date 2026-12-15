# Development

[README](../README.md)

Read [AGENTS.md](../AGENTS.md) for contributor rules and [SPEC.md](../SPEC.md) for behavioral contracts, including [request validation and outcomes](../SPEC.md#request-validation-and-outcomes). These apply to CLI, server and UI changes.

The [state-machine map](state-machines.md) identifies state spread across database rows, workers and browser requests, who advances it, and the failure boundaries to test when changing it.

The only browser library is a pinned local Markdown parser; its [dependency review, digests and licenses](../src/vendor/README.md) document what ships. No npm installation is needed to build or run acom. Updates require renewed artifact/source/dependency/advisory review and the injection, fallback, copy, paging and polling regressions; never replace it with a CDN or floating version.

The server rejects unknown request fields/query parameters, duplicate keys and malformed supplied values before applying an action; CLI/UI checks are additional safeguards. Defaults apply only to documented omissions/nulls. Failures return an HTTP error and a nonzero CLI exit status. A successful registration or queued action is not a completed event or provider turn: inspect its receipt and subsequent status. If a write's result is uncertain, inspect state before retrying.

Request bodies are capped at 16 MiB after transfer decoding. A [narrow local tiny_http patch](../vendor/tiny_http/ACOM_PATCH.md) bounds unread-body discard allocation and rejects truncated chunks; retain its provenance and regressions when updating the dependency. The handler rejects invalid origins/media types before reading, but the library can prebuffer small bodies. Body draining still waits for data/disconnection: this is not general slow-client or denial-of-service protection.

Harness diagnostics are not necessarily terminal failures. Codex's [JSON event interface](https://learn.chatgpt.com/docs/non-interactive-mode) distinguishes `error`, `turn.failed` and `turn.completed`; CLI 0.164.0 observations also establish recoverable generic errors and native `task_complete.error`. Codex CLI 0.167.1 can report workspace credit exhaustion as a code-less `turn.failed` on stdout and as `task_complete.error.codex_error_info = "usage_limit_exceeded"` in the rollout. Both feed the limit-pause path. Parser regressions use synthetic fixtures, not private sessions. Reconcile both output sources before final classification, keep authoritative failures sticky, and use one reason across details, history and recovery prompts.

Native recovery checks use synthetic conversations and empty provider homes. With Claude Code 2.1.296, a headless `--resume` accepted the restored session on a stream-JSON initialization request with no prompt, and rejected a missing ID. With Codex CLI 0.167.1, app-server `thread/resume` and `thread/turns/list` returned the original user and assistant messages from a restored rollout, including after migration to paginated history. Repeat these checks alongside byte-level verification when provider persistence changes.

Token reports have different scopes. Claude's [accounting contract](https://code.claude.com/docs/en/agent-sdk/cost-tracking) requires message-ID deduplication and cumulative stream deltas for output; `result.usage` is per invocation, unlike session-wide `modelUsage`. Codex CLI 0.164.0 observations establish that stdout and native usage snapshots share cumulative session scope. Preserve missing values, partial coverage and interruptions; test repeated reports, final reconciliation, resumes and source ordering without using private transcripts as fixtures.

Project IDs are UUIDs; numeric entities are project-local. Carry the full project context through delayed callbacks, process ownership, cursors, permissions, API requests and browser caches. Tests must deliberately reuse numeric IDs across projects. Do not restore the old root database/API as a test convenience; fixture-only helpers select the real scoped routes.

Core and shared-account writes use SQLite `journal_mode=DELETE` and `synchronous=EXTRA` for both the main and attached databases so attached-database writes can commit together. Optional metrics are a separate WAL database, never attached to core: failures or history cleanup must not erase accounting or break coordination. SQLite documents the constraints on [attached transactions](https://www.sqlite.org/lang_attach.html) and [multi-file atomic commits](https://www.sqlite.org/atomiccommit.html). Project exports snapshot SQLite databases using the rusqlite backup API with bounded retries. Plain and Zstandard-compressed tar archives share the same entry and size checks.

Treat source observation time, a local sampling/check attempt, and successful checks as different evidence. Keep exact counters as decimal strings on history endpoints, preserve unknowns, quality, corrections and origin boundaries, and never claim that a clock estimate proves recovery. Imported recording segments must be identified exactly, not inferred from second-resolution timestamps. Archive validation must compare exact schemas before querying application tables, then validate storage types, typed payloads and references: SQLite column affinity does not guarantee a value's type. Imports must never resurrect processes, locks or pending starts. Once an archive is published or cleanup applied, later audit/durability failures are warnings, not rejection or an invitation to repeat the mutation.

## Activity and transcript storage

After a harness upgrade, run `acom check-activity PATH` against an installation, project, log directory or individual journal. It reads compressed frames offline and reports counts by event type and classification. The Codex native follower also records a type-only `native_shape_sample` for each unfamiliar native event shape, at most 32 distinct shapes and one overflow marker per turn. These counts show sampled presence, not event frequency; old journals lack these samples. Records larger than 32 MiB count as unknown in this report. Raw export streams complete provider stdout but excludes native samples. Review unfamiliar types with a synthetic fixture before exposing new fields. `acom export-output FILE` reconstructs captured stdout and can contain private data. Keep real streams and recovered transcripts outside the repository.

Run `cargo test page_sizes -- --ignored --nocapture` with an isolated build to compare 1, 2 and 4 KiB SQLite pages. The fixtures measure allocated blocks after capture, validate activity snapshots and recover the native transcript. One run on a filesystem with 4 KiB blocks gave the following results.

| Synthetic capture | 4 KiB pages | 2 KiB pages |
| --- | ---: | ---: |
| One activity reply | 36 KiB | 20 KiB |
| 128 activity replies | 76 KiB | 60 KiB |
| 1 KiB repetitive native transcript | 24 KiB | 12 KiB |
| 2 MiB incompressible native transcript | 2,072 KiB | 2,072 KiB |

The 2 KiB setting balances short-session overhead and larger captures. In the same run 1 KiB pages used 12 KiB for a single reply and 64 KiB for 128 replies. Workloads and filesystem allocation vary. Existing stores keep their page size.

Run `cargo test benchmark_repeated_guidance -- --ignored --nocapture` to compare input storage. In a 256-turn synthetic journal, recording the guide once used 148 KiB, repeating a 512-character rule used 242 KiB and repeating the entire guide used 3,442 KiB. Real sizes depend on the text and turn content. Keep the full briefing for fresh sessions and keep recurring guidance short.

Large tool payloads are indexed inside the compressed activity stream. Native recovery has independent retention and works when activity is excluded from an archive or deleted. A synthetic comparison of 2,048 paired tool records with 128 KiB frames found that replacing shared text with references saved 20% of the compressed bytes at 25% overlap and 42% at 75% overlap. Expanding a referenced result required a second frame lookup. This comparison assumes a matching native payload is already durable. Independent stores also handle stdout-only records and provider rewrites without dangling references.

### Claude background delivery

The optional streaming writer is in [input.rs](../src/run/input.rs). To check both the client protocol and the owner-to-client path, run `ACOM_CLAUDE_PROTOCOL_TEST=1 node --test tests/claude-streaming.cjs` with `ACOM_BINARY` pointing to an isolated build. The client runs a short synthetic job in a temporary home. The integration test checks the message receipt, a second reply before completion, final background notification, per-reply counts and clean exit. Keep each restart suite on a fixed copy of its binary when other builds run concurrently.

## Licenses and releases

Keep the project's MIT [LICENSE](../LICENSE) unchanged when updating third-party notices. [THIRD_PARTY_NOTICES.txt](../THIRD_PARTY_NOTICES.txt) is generated from the reviewed [Rust inventory](../licenses/rust.json) and existing Markdown notices. It includes build dependencies and bundled native-source notices conservatively, not a claim that every listed source file is linked. `acom licenses` embeds and prints the project's license followed by these notices without using a server, provider or data directory.

After fetching/building the locked dependencies, check without network access or output changes:

```sh
node scripts/licenses.cjs --check
```

The check also verifies full-file hashes of the locally patched tiny_http source pinned in the Rust inventory; [patch provenance](../vendor/tiny_http/ACOM_PATCH.md) records the upstream comparison. Review any vendored source change before updating its pins.

Dependency or feature changes require license review before editing the inventory: verify upstream license choices, applicable native/file-level copyrights and NOTICE files, then update the manifest/lock hashes, exact package versions, selected terms, file hashes and any source-header ranges/hashes. The generator refuses unreviewed changes; it does not choose licenses or update the inventory. Regenerate with `node scripts/licenses.cjs --write`, inspect the diff, rebuild, and run `node --test tests/licenses.cjs` with `ACOM_BINARY` pointing at that isolated build. License extraction only reads already-fetched package files; it adds no tools or build hooks and executes no package scripts. License text content is retained, with line endings normalized in the combined file.

Build release binaries from a complete source checkout with the lockfile and `vendor/tiny_http` intact. A root `cargo package` archive omits that nested crate and cannot reproduce the reviewed local patch. To distribute source, include the entire tracked tree and verify the extracted copy with the same build, notice and HTTP tests.

The reviewed dependency graphs are the default aarch64 and x86_64 GNU Linux builds. The notice generator checks each graph against the inventory and includes each distinct package once across both targets. It rejects conflicting sources for one name and version and entries unused by every target. Before publishing binaries, check the actual release features, target, compiler/standard-library and bundled system libraries; those toolchain/platform components are not covered by Cargo.lock. Include their matching licenses/notices as well as LICENSE and THIRD_PARTY_NOTICES.txt in the release package, or otherwise supply the required readable materials with the executable. Rust toolchains provide standard-library notices under `share/doc/rust/COPYRIGHT-library.html` in `rustc --print sysroot`. A different build configuration requires renewed coverage review; do not assume this inventory covers it. None of this changes acom's own MIT license.

## Tests

Deterministic regression tests use fake clients and require Node with `node:sqlite` (Node 24+ is a suitable choice).

When developing beside a running instance, use a separate `CARGO_TARGET_DIR` and point `ACOM_BINARY` at that build; do not replace binaries used by live agents. Test fixtures use isolated data directories. Direct SQLite fixture connections sharing a running server need a busy timeout. For delivery receipts recorded after a response flush, wait for the receipt with a bounded deadline.

Build historical revisions in separate source and target directories. Two trees with the same package and version can reuse a stale binary if they share a Cargo target. Check each executable before comparing results. Rebuild after editing `docs/usage.md`, `SPEC.md`, `src/guide.md`, `src/models.md` or UI assets. The binary embeds these files.

To rehearse an upgrade from `c02dacd`, build that revision and the candidate separately. The test creates both installations from synthetic data. It never needs a path to an existing installation.

```sh
ACOM_PREVIOUS_BINARY=/absolute/path/to/c02dacd/acom \
ACOM_BINARY=/absolute/path/to/candidate/acom \
node --test tests/release-rehearsal.cjs
```

The test freezes the stopped earlier installation and runs the candidate on a copy under startup hold. It checks isolation between projects with overlapping IDs, messages, drafts, a closed agent with a waiting message and recovery before and after a synthetic session rewrite. The old export must fail the candidate’s exact schema check. The candidate’s own export must import into a fresh home with both revisions intact. Rollback starts the earlier executable against another copy of the frozen installation and compares the original file digests. This covers the named starting revision only.

The rehearsal passed on 15 December 2026 with `c02dacd` and `723a9b6` built in separate target directories. All database integrity checks passed and the frozen installation remained byte-identical. Keep the old executable with its stopped data and archives for rollback.

```sh
cargo test
cargo test --locked --offline -p tiny_http --lib
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo build && node --test tests/server.cjs tests/pagination.cjs tests/thread-access.cjs tests/wait-watch.cjs tests/subscriptions.cjs
node --test tests/backup-revisions.cjs tests/startup-recovery.cjs
node --test tests/storage.cjs tests/http-boundaries.cjs tests/process-cleanup.cjs
node --test tests/failure-reporting.cjs
node --test tests/token-usage.cjs tests/live-scope.cjs
node --test tests/cli-context.cjs tests/controls.cjs tests/owner-cli.cjs tests/owner-watch.cjs
node --test tests/search.cjs tests/agent-sort.cjs
node --test tests/licenses.cjs
node --test tests/docs.cjs
cargo audit
```

Use `benchmark_warm_overview` to time 100 unchanged polls against two synthetic projects containing 1,000 agents and 2,000 messages together. The timer excludes setup and the first load. `benchmark_native_revision_space` compares logical bytes, compressed payloads and the SQLite allocation after append, rewrite and truncation. Use the same profile, storage and fixture sizes when comparing revisions.

Run `ACOM_CRASH_TEST=1 node --test tests/startup-recovery.cjs` with an isolated `ACOM_BINARY` and at least 1 GiB of free temporary space to exercise a real process interruption. The opt-in test kills its own held fixture server after a live compaction has written at least 16 MiB of rollback journal. It checks the journal survives offline inspection, verifies 2,048 payloads by checksum after restart, checks database integrity and verifies scratch cleanup and Issues. The operating system remains running throughout, so this does not simulate a power cut.

Additional opt-in fixtures measure different costs. Use a disposable disk-backed test directory for I/O comparisons. Keep the profile and load comparable.

| Fixture | Workload |
| --- | --- |
| `benchmark_native_boundary_io` (Linux) | Captures a synthetic transcript through an append, early insertion, rewrite and truncation, verifies recovery and reports CPU, allocation and process I/O. The alternative chunk boundaries are a payload model. Set `ACOM_BENCH_COLD=1` to sync and request eviction of just the disposable source and backup files before each capture. This is advisory. Compare `io.read_bytes` (charged reads, possibly zero) with `io.rchar` (logical reads). |
| `compact_multi_gib_core_in_background` | Cancels a snapshot of a synthetic core above 2 GiB, confirms a fresh review and checks the retained data after publication. Allow at least 9 GiB of free space. |
| `compact_large_core` | Compacts a synthetic core above 512 MiB and checks all 540 MiB of retained payload by length. Allow at least 2.5 GiB of free space. |
| `retained_oversized_value_is_supported_only_on_small_cores` | Checks rejection of a multi-column record above the large-database limit and retention of a 65 MiB value on a small core. |
| `bench_counter_origin_totals` | Reads five counters over 16 projects, changes counters, reopens a project and measures the first total. |
| `bench_subscription_ticks` | Compares catch-up, quiet, unrelated-event and delivery ticks over 500 subscriptions. |
| `bench_subscription_ticks_burst` | Measures 500 distinct single-agent watches through 2,000 unrelated status changes, 500 matching transitions and the next pass over delivery events. Verifies delivery counts. |
| `ACOM_PERMISSION_BENCH=1 node --test --test-name-pattern='bulk permission preview benchmark' tests/thread-access.cjs` | Exercises cold starts, repeated permission previews, churn, stale checks and application to large synthetic groups. |

Run the synthetic benchmarks separately with `cargo test --locked --offline -- --ignored --test-threads=1 --nocapture` in an isolated build. `benchmark_permissions_shared_ancestry` reads a helper's 256 issued grants 50 times and verifies the reported owner source. `benchmark_bounded_page_size_accounting` compares how many bytes the two sizing methods serialize for the same metrics page. Timings depend on the build profile and machine.

Browser tests for the UI (optional; no model turns or provider login):

```sh
npm install --no-save --package-lock=false playwright
npx playwright install chromium
node --test tests/ui.cjs tests/dashboard.cjs
node --test tests/charts.cjs tests/project-data.cjs tests/permission-options.cjs
node --test tests/backup-history.cjs tests/issues-ui.cjs
ACOM_BROWSER_TEST=1 node --test tests/backup-revisions.cjs tests/storage.cjs tests/http-boundaries.cjs
ACOM_BROWSER_TEST=1 node --test tests/controls.cjs tests/subscriptions.cjs
ACOM_BROWSER_TEST=1 node --test tests/server.cjs
ACOM_BROWSER_TEST=1 node --test tests/search.cjs tests/agent-sort.cjs
```

The [browser launcher](../tests/browser.cjs) defaults to Chromium. Set `ACOM_UI_BROWSER=webkit` for the UI suites and the optional browser paths on a disposable server. The chart drag simulation uses the Chromium DevTools Protocol. Both engines run touch and keyboard checks.

```sh
npx playwright install webkit
ACOM_UI_BROWSER=webkit node --test tests/ui.cjs tests/dashboard.cjs tests/charts.cjs tests/project-data.cjs tests/permission-options.cjs tests/backup-history.cjs tests/issues-ui.cjs
ACOM_UI_BROWSER=webkit ACOM_BROWSER_TEST=1 node --test tests/server.cjs tests/backup-revisions.cjs tests/controls.cjs tests/storage.cjs tests/search.cjs tests/agent-sort.cjs tests/subscriptions.cjs tests/http-boundaries.cjs
```

For the real-server browser dashboard, project setup, settings and filter flows:

```sh
ACOM_BROWSER_TEST=1 ACOM_BROWSER_TEST_ONLY=1 node --test --test-name-pattern='single server' tests/server.cjs
```

Set `ACOM_SCREENSHOT_DIR` on that command to capture empty and populated dashboard views at desktop and phone widths.

Run the whole workspace suite with `node --test tests/ui.cjs` or a focused file such as `node --test tests/ui/disk.cjs`. The runner imports the feature files explicitly. Register a new file there as well as checking it individually. [The shared helpers](../tests/ui/helpers.cjs) provide page actions and the [synthetic API fixture](../tests/ui-fixture.cjs). Keep each case independent of registration order and data from prior cases.

The browser shell is [ui.html](../src/ui.html). Its stylesheet and numbered JavaScript sections are in [src/ui](../src/ui/). [The asset registry](../src/server/assets.rs) compiles those sections into a single classic script in source order. They share one lexical scope. Keep independently mounted features in their own scripts. No runtime files or JavaScript build tools are needed. The HTTP fixture checks the served bytes against the browser test sources, including section order.

Use the shared tab component in `src/ui-navigation.js` for section navigation; preserve panel DOM and drafts, reveal invalid hidden fields and scope asynchronous reads to the visible subject. Use `acomNavigation.pollVisible` for periodic workspace reads. It checks that a page is still visible and ready on the next rendering frame. Load `ui-navigation.js` before the chart history panel. Keep UI surfaces, text and controls on the shared theme tokens in `src/ui.html`, including the chart and archive modules. Check both themes, empty/populated views and narrow layouts; metadata must stay readable and live updates must preserve selection and reading position. Design review follows [Unslop](https://github.com/heydamir/unslop/blob/main/skills/unslop/SKILL.md) by Damir Sokolovsky, licensed under CC BY 4.0; no external UI code, fonts or assets are bundled from it.

`tests/docs.cjs` checks local Markdown links, heading anchors, README images and the first-conversation examples using the bundled parser. It needs neither the executable nor Playwright. `tests/owner-cli.cjs` compares every offline topic with its actual Markdown section. Keep level 2 and 3 titles plain, unique and descriptive, with letters, digits, spaces, hyphens and commas. Use triple backticks for code blocks. Rebuild when the manual changes.

The [browser reader](../src/ui/help.html) loads the same embedded manual at `/assets/user-guide.md` when someone opens `/help`. It shares the workspace theme and bundled Markdown parser. The agent instructions at `/guide` are separate. Run `ACOM_BROWSER_TEST=1 node --test tests/http-boundaries.cjs` to compare the browser index with the CLI and exercise both desktop and phone navigation. Set `ACOM_SCREENSHOT_DIR` to save disposable review captures.

## Real-provider tests

The [provider contract and evidence record](providers.md) covers required capabilities, observed versions, compaction protocol checks, and outstanding live verification.

These spend provider usage. Run only with explicit approval for the selected tests/models; never as part of routine checks.

The single-model Codex check uses your installed login and a temporary project and data folder. It runs only the selected model (default `gpt-6-sol`) at low effort. One agent writes a file, closes, receives a message and reopens in the same session to recall a random code. The runner checks both turns’ model and effort in the native history. It disables retries and extra agents. Each turn has two minutes, with shutdown requested after 270 seconds at the latest. A session can remain in your Codex profile.

```sh
ACOM_LIVE_TEST=1 node --test tests/live.cjs
```

Set `ACOM_LIVE_MODEL` to the approved model. To check the runner without spending usage, run `node --test tests/live-scope.cjs`. That test places a synthetic client and a copy of the test binary in a private directory and limits the search path to that directory.

To test every known Claude and Codex model using the installed logins (also spends usage):

```sh
cargo build
ACOM_MODEL_LIVE_TEST=1 node --test tests/models-live.cjs
```

Each model gets an isolated project, a medium-effort turn, then a same-session Reopen at max effort when supported (otherwise medium). There are at most two turns per model, no automatic retries, and a two-minute deadline per turn. The test preserves its temporary data, logs, and `results.json`; unavailable models, quota pauses, and failures are reported separately and are not passes. Set `ACOM_MODEL_FILTER=codex:gpt-6-sol` to select matching provider/model names; comma-separated filters are also supported. Without the opt-in, only local helper tests run.

### Manual behavior checks

After major guide or lifecycle changes, give the agent an outcome without command examples. Use a fresh temporary project and separate acom data per scenario. Agree on models, efforts, attempts, turn limits, runtime and concurrency in advance. Disable retries, fallback models and unneeded helpers. Keep these checks out of CI.

For the clarification check, require two small files. Have the agent create the first, ask a question in a private thread and end its turn idle. Edit only compaction guidance and verify it stays idle. For compaction runs, supply a unique reference only through that hook. Reply without tags, adding a second question. Verify both files, a lock around the second write, one complete reply in the same thread, the work mark on the incoming message and the final state. Check receipts and session continuity independently of the agent's claims.

For [quota recovery](providers.md#automatic-compaction-and-quota-recovery-on-15-december-2026), distinguish a simulated rejection from a service refusal. A low-cost rehearsal can replay the installed client's terminal error events from a local HTTP 429 when a message wakes the agent between two live turns. Use a fresh client profile with no real credentials for the local endpoint. Leave account checks and the two model turns on their normal service connections. Verify the limit pause, a successful usage check started after the rejection, one automatic resume and recall of a random code in the original session.

To verify a genuine cutoff, collect the same evidence when ordinary work reaches the provider limit. Record the provider rejection, any unavailable or still-exhausted readings and the first confirmed recovery. A configured percentage threshold, a reset time or an operator resuming the agent cannot establish that the provider restored access and acom resumed it automatically.

Keep a private record per attempt with the revision, prompt hash, timing, requested and observed settings, usage and evidence paths. Preserve partial results, skipped checks and failures. Publish only [sanitized findings](providers.md#recorded-checks).

## Screenshots

The README images show the actual dark-mode server/UI with synthetic sample data: the installation dashboard, project overview, agent details, project settings, a conversation and project-wide message search. The dashboard uses a sample usage reading and global lock. The browser substitutes `/workspace/` for temporary project paths in the capture. Keep the registry and recovery index intact when adding sample projects. No model turns run. The script uses a temporary data directory, an empty client PATH and isolated provider configuration; it never reads your acom database. It requires the optional Playwright setup above and a built binary.

```sh
node scripts/screenshots.cjs
```

Set `ACOM_BINARY` to an isolated binary when developing beside a running server. `PLAYWRIGHT_MODULE` and `PLAYWRIGHT_CHROMIUM` can select an existing Playwright installation/browser. The script writes `dashboard.png`, `overview.png`, `agent.png`, `settings.png`, `threads.png` and `search.png` under `docs/images`; set `ACOM_SCREENSHOT_DIR` for disposable review captures. Inspect the captures before committing; passing functional checks does not establish readable screenshots.

## Permission changes

[Permission grants](../SPEC.md#delegated-controls) and the [owner workflow](usage.md#assign-and-review-permissions) cover direct use, delegated issuance and revocation. The project database creates the delegation table on startup. The portable archive validator compares exact schemas. Keep an earlier build with its archives and test changes in a new home.

Use the real CLI and browser fixture to exercise committed grants and revalidation, including a changed branch between review and confirmation.

```sh
cargo test --locked --offline app::controls
cargo test --locked --offline app::preferences
ACOM_BROWSER_TEST=1 node --test tests/controls.cjs tests/thread-access.cjs
node --test tests/permission-options.cjs
```
