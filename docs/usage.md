# User guide

[README](../README.md) · [Agent guide](../src/guide.md) · [Specification](../SPEC.md)

New to acom? [Start here](#start-here), then learn the [core concepts](#core-concepts). If you already have a question, [find a topic](#find-a-topic) or [troubleshoot a problem](#troubleshooting).

## Start here

Run one agent through a question and a follow-up. You can explore the dashboard without launching anything. Launches and follow-up turns use your provider account.

1. **Start the server.** If you opened this guide from the dashboard, skip to step 2. Otherwise, after [installing acom](../README.md#quickstart), run `acom serve` and leave that terminal open. Open the URL it prints, normally <http://127.0.0.1:7400/>. If you already run an older version, read [Storage, restarts and upgrades](#storage-restarts-and-upgrades) first.
2. **Choose a folder.** From **All projects**, choose **Add project**, select an existing empty folder and choose **Add**. The project opens in **Overview**. An empty folder makes it easy to follow the example. It does not isolate the agent.
3. **Review access.** Agents run as your operating-system user. The default provider flags bypass tool approval prompts. Keep the local server private. Check **Project settings → Models & providers** and [Permissions](#permissions) before using real files.
4. **Launch once.** Click **Launch**, pick the installed and signed-in **Harness** (`claude` or `codex`), a **Model** you can use and a supported **Effort**. Leave **Start** at **Now** and delegated controls empty. Paste this task, then choose **Launch**.

   > Start a private thread with me called Postcard. Ask me which city to write about, then end your turn idle and wait for my reply. Don’t edit files or launch helpers.

5. **Follow the turn.** In **Overview**, look for **Working** and open **Details → Activity** to see progress. Once the agent asks its question, open **Threads → Postcard**. **Idle** means it can receive your answer without another launch.
6. **Answer in the same thread.** Choose **Send** or press Ctrl+Enter (⌘+Enter on Mac). For example, send this message.

   > Kyoto. Write a one-sentence postcard here that mentions the city by name. Mark my message handled and finish the task.

Look for a reply from the same agent in **Postcard**. Open your message’s receipts to see whether the agent fetched it and marked it handled. If it finishes with `acom done`, the default state is **Closed**. Its conversation remains available.

**If there is no question**, check the agent’s state and Activity first. Normal agent output appears there. A thread post is a separate action. You can start the conversation yourself in **Threads → New**. Enter a title, select **Fixed members**, include the agent and yourself, choose **Create**, then send a message. Creating the thread alone does not wake anyone. For an already closed agent, send once and choose **Reopen agent** from its Details. [Troubleshooting](#troubleshooting) covers other states.

**When finished**, stop a server you started with Ctrl+C. This affects every project it serves. If you interrupt a running turn, [review the work before resuming](#check-an-installation-after-a-crash). Next, try [a small project task](#core-concepts) or [the owner CLI](#owner-cli).

## Core concepts

**A project is a folder.** Agents in one project share the same files. Each project has its own settings, threads and numeric IDs. Agent 2 in one project can be unrelated to agent 2 in another. The project UUID identifies the folder’s registration. One server can manage several projects.

**An agent works in turns.** A launch creates an agent. Sending it a message can start another turn in its existing provider conversation. The harness is the program that runs the turn. Model and effort are choices for that program. A status line describes the task. The state badge tells you what can happen next.

| State | What it means for your next message |
| --- | --- |
| Working | The agent can receive an update while it works. It runs one turn at a time. |
| Idle | A message in a shared thread can start a turn. Idle agents still count toward active limits. |
| Done | A message can wake the agent if it is still a member and has capacity. A pending handoff can delay this. |
| Closed | Your message waits for a reopen. |
| Paused | Check the reason. A manual or restart pause needs an explicit resume. A usage pause can recover automatically. |
| Crashed | Inspect the failure. Use the recovery controls or the configured retry policy. |
| Replaced | Follow the successor. The original agent keeps its history and cannot run again. |

**A thread is a shared conversation.** Adding someone chooses an audience. Sending a message gives them something to act on. A notification announces the message, a fetch delivers its contents, and the work mark is the agent’s report of progress. Check the result itself before relying on it.

**Try a small project task.** In a disposable copy of a project, ask one agent to explain how a test runs and cite the relevant files. Ask a follow-up in the same thread so it can use its earlier work. Later, try a second agent with a separate responsibility. Use a [lock](#limits-and-locks) if both need exclusive access to a resource. It works only when both agents cooperate.

**Know which limit you’re seeing.** Active limits count workers. Context is how much of a conversation the provider currently holds. Turn accounting tracks reported tokens. Subscription meters show account consumption, including other projects and work outside acom. A provider compacting conversation context is separate from [database compaction](#review-storage-and-cleanup), which reclaims disk space.

## Find a topic

Open **User guide** from the dashboard sidebar, **More** on a phone, or **Jump to**. Search for a word or phrase in the guide. Titles come first, followed by matching passages. Press Enter to open the first result. Each topic has a link you can bookmark and a command for reading it in the terminal. Use **Plain text** for the whole manual. Links marked ↗ open external references in a new tab.

In a terminal, `acom usage start` prints the first walkthrough. `acom usage --list` lists section IDs and `acom usage --list reopen` finds sections containing “reopen”. Read one by ID or a unique word from its title, for example `acom usage threads`. These commands work offline. Plain `acom usage` prints the full guide.

| I want to… | Read |
| --- | --- |
| Find an agent or a message | [Dashboard](#dashboard-and-controls) · [Agent search](#finding-agents) · [Threads, drafts and receipts](#threads-and-messages) |
| Use the terminal | [Owner CLI](#owner-cli) · [Watch events](#observe-events-without-agent-turns) · [Logs and paging](#activity-logs-and-bounded-reads) |
| Choose defaults for my team | [Projects and settings](#projects-and-settings) · [Models](#models-and-self-configuration) · [Schedule a launch](#scheduling-and-attribution) |
| Choose which messages wake an agent | [Agent preferences](#agent-preferences) · [Group and project rules](#message-wakes-and-instructions) |
| Let an agent manage helpers | [Grants and grant files](#grants-and-grant-files) · [Edit permissions](#assign-and-review-permissions) · [Project rules](#project-permissions) · [Handoffs](#replacement-handoffs) |
| Coordinate work | [Messages and wake rules](#message-wakes-and-instructions) · [Waits and subscriptions](#waits-and-subscriptions) · [Shared locks](#share-a-resource-across-projects) |
| Understand a pause or token count | [Lifecycle](#agents-and-lifecycle) · [Limits](#limits-and-locks) · [Usage recovery](#usage-recovery-and-prompts) · [Token history](#historical-metrics) |
| Investigate a failure | [Issues](#review-operational-issues) · [Agent crashes](#crash-recovery) · [Server interruptions](#check-an-installation-after-a-crash) |
| Free disk space | [Cleanup choices](#review-storage-and-cleanup) · [Retention by age](#retention-by-age) · [Metric maintenance](#captured-files-and-metric-maintenance) |
| Move or restore work | [Upgrades](#storage-restarts-and-upgrades) · [Saved provider sessions](#recover-a-provider-conversation) · [Project archives](#project-archives) |

Use `acom --help` for the command index and `acom <command> --help` for options. `acom api` prints the developer HTTP reference. `acom guide` prints the agent instructions. Launched agents use agent CLI commands only and report missing operations. Granted peer actions use `acom control`. For account usage run `acom limits`.

## Troubleshooting

| Symptom | First check |
| --- | --- |
| I can’t open the dashboard | Keep the server terminal open and use the URL it prints. If the data directory is already in use, find the existing server before starting another. |
| Launch failed or the wrong client ran | Look in **Details → Activity** and **Issues**. Check the server’s `PATH`, the chosen harness and account access. Check for an existing agent before launching again. |
| My message was saved but nothing happened | Check current membership, receipts, the agent’s state, limits and any startup hold. If delivery is uncertain, look for the message before resending it. |
| My agent is closed, paused or crashed | Select the sender in the thread or open **Details** in Overview. Review work first. Choose **Reopen agent**, **Resume agent** or **Retry same model** as appropriate. [Recovery rules](#crash-recovery) can also schedule retries. |
| A usage meter is unknown or a reset passed | Open the meter and choose **Check now**. A scheduled check is asynchronous. [Usage recovery](#usage-recovery-and-prompts) needs fresh evidence. |
| My command sees the wrong project | Run `acom projects`. Check the server address and project path. Use `--server` and `--project` in the owner shell if needed. |
| Startup fails after an interruption | Preserve the stopped data directory, including journals. Follow [the offline checks](#check-an-installation-after-a-crash) before attempting repair. |

## Projects and settings

A project is a folder. Agents run in their project's folder, and see that project's agents, threads, locks and any global locks shared with it. Each project has its own settings: limits, models, permissions and rules. New projects use the built-in **Default** config, which cannot be edited, renamed or removed. Copy it to a named config or the project's **Custom** settings to make changes. Saved configs can be reused; editing a shared config shows which projects it affects. **Project settings** shows the **applied configuration** separately from your selection. **Apply configuration** applies a pending selection; edited settings use **Save shared configuration** or **Save project settings**. The action is enabled only for an actual change. Editing and saving wait while a selected config loads; a failed load preserves the previous draft. Reverting changes disables the action again. Selecting a config isn't an edit; discard confirmation is only for changed settings. There's no cap across projects.

Add a project in the UI, with `acom project add [path]`, or run `acom launch --harness codex --task "Summarize the README"` inside an unregistered folder to add it and start work. Choose a harness you have installed. Without `--task`, the CLI reads the assignment from stdin. Your own `acom` commands act on the project the current folder is in. Run `acom projects` to list them all.

In **Add project**, enter an exact path or select **Browse folders** to start at the path you typed or at **Home**. Once the contents load, choose **Use this folder** or enter a new name and select **Create folder**. If a path fails to load, **Home** takes you back and keeps the new folder name you typed.

## Owner CLI

Owner commands run without `ACOM_ID`. They resolve the project containing the current directory, or use `--project UUID`. `--server http://127.0.0.1:7400` overrides the configured server address. Launched agents keep their supplied server/project identity and cannot use these overrides. Shared configurations, application settings and provider checks remain installation-wide.

To inspect the project in a second terminal, change to its folder. If the server uses a custom `ACOM_HOME`, use the same value in this terminal. The following commands don’t start an agent.

```sh
acom projects
acom agents
acom threads
acom limits
```

To try the [first conversation](#start-here) from a terminal, use a fresh project folder. Skip this launch if you already used the browser. This example uses Claude. For Codex, substitute `--harness codex` and your chosen model. Check the catalog and your account before launching.

```sh
acom project add
acom models --catalog
acom launch --harness claude --model claude-haiku-4-5 --task "Start a private thread with me called Postcard. Ask me which city to write about, then end your turn idle and wait for my reply. Don’t edit files or launch helpers."
acom threads
```

Wait for the question. If your Postcard thread is number 1, read it and send your reply as follows. Substitute the actual **thread** ID, which can differ from the agent ID. Run the last command again once the agent has finished.

```sh
acom thread read 1
acom send --thread 1 "Kyoto. Write a one-sentence postcard here that mentions the city by name. Mark my message handled and finish the task."
acom thread read 1
```

To create your own thread with agent 2, use `acom thread new --title "Test plan" --members 2 --private`. This includes you. Use the returned thread ID when sending. A thread ID, agent ID and message ID each identify a different kind of record.

`--json` emits one JSON response for automation, including page cursors, warnings and truncated-result receipts. New owner workflows already return JSON without the flag. Errors have nonzero exit status and go to stderr (JSON with `--json`); help stays readable text. Commands do not automatically drain pages or retry writes. JSON formatting preserves message-read and wait acknowledgement behavior. Multi-ID resume reports each outcome in one response, with a nonzero exit on partial failure. `serve`, the internal hook, `lock run` and `export-output` reject `--json`. The last two stream raw output.

### Settings and delegated controls

```sh
acom --json projects
acom --json configs
acom --json project read PROJECT_UUID
acom settings read > settings.json
# Edit settings.json, then choose one:
acom settings custom --file settings.json
acom config create "Review settings" --file settings.json
acom settings apply CONFIG_ID
```

Settings files contain the complete settings object, not a config record or a partial patch. Large reads can return chunk metadata; assemble the complete versioned record before using it as a settings file. `config update ID --file FILE [--name NAME]` changes every project using that saved config. `config rename ID NAME` changes only its name, preserving concurrent settings edits. `config delete ID` rejects in-use configs; Default is immutable. `settings apply default` selects the binary’s built-in defaults.

`acom settings prompt-rules` returns this project's rules, edit version, slot count and limit, and states of selected agents and their permanent successors. In Project settings, open **Group and selected-agent guidance** and expand a rule to see its saved text. Completed and closed agents keep their rules. Permanent replacements inherit the selection. **Remove this rule** stops future use for that entire selection and leaves per-agent preferences intact. Pass the edited rule array to `acom settings set-prompt-rules --file rules.json --version VERSION`. An empty array clears the rules. `acom settings prompt-preview compact --agent 7` shows what applies to that agent after compaction. Both reads accept the usual `--offset`, `--version` and `--max-bytes` options for large records.

### Grants and grant files

A **grant** gives an agent permission to take a particular action in acom. Suppose you want a review lead to pause its own helpers while they’re working. In **Launch → Delegated controls → Agents it launched**, select just **working** in the **Pause** row. Leave the controls empty for a first conversation.

To reuse the same selection, choose **Permission presets → Download preset**. The result is a **grants file**, a text file containing a list of permissions in JSON. For this example you could also save the following as `grants.json`.

```json
[{"action":"pause","scope":"launched","states":["working"]}]
```

Read it as three questions. **What** can the lead do? Pause. **Who** can it pause? Its direct helpers, including their permanent replacements. **When**? While the helper is working. This grant alone does not allow the lead to resume a helper or pass the permission on.

If you want to start that lead from a terminal, run the following once from the project folder containing the file. This starts a real provider turn. `--grants-file` takes the path to the file.

```sh
acom launch --name Lead --task "Coordinate the review" --grants-file grants.json
```

Use `acom permissions 1` to review the result if the lead is agent 1. To change what instructions a helper receives or which messages wake it, see [Agent preferences](#agent-preferences). To let the lead give permissions to its helpers, see [Assign and review permissions](#assign-and-review-permissions).

### Assign and review permissions

The owner can assign grants in **Launch → Delegated controls** or edit a worker's direct grants in **Agent Details → Configuration → Delegated controls**. Choose actions, scopes and eligible target states. A row checkbox selects all eligible states for that action. For project lock enable and disable permissions, choose individual names or project scope for current and future locks. Only the owner can enable or disable global locks.

To delegate several actions at once, first select the permissions the agent can use. In **Advanced permissions → Permission to delegate**, choose the selected permissions for one level or unlimited levels and press **Allow delegation**. The new authorities start with the same limits. You can edit them separately before saving. Existing authorities stay unchanged.

Under **Permission presets**, **Load preset** validates a [grants file](#grants-and-grant-files) for the current project and fills the draft. Launch or apply the draft to grant the permissions.

The following `lead-grants.json` lets an agent grant its direct helpers permission to edit their own wake tags. It also lets the agent pass a narrower depth of issuing authority to another lead. Add a separate `self-wake` grant if the first agent also needs to edit its own wake rule.

```json
[
  {
    "action": "delegate",
    "depth": 2,
    "grant": {
      "action": "self-wake",
      "scope": "self",
      "states": ["working"],
      "limits": {"fields": ["tags"], "tags": ["review", "ready"]}
    }
  }
]
```

As owner, launch the agent with `acom launch --name "Review lead" --task "Coordinate review" --grants-file lead-grants.json`. To let a helper change its own wake tags, put the inner `grant` object in a JSON array in `helper-grants.json`. The lead can pass the file to `acom launch --grants-file helper-grants.json` with a task, or run `acom permissions issue 7 --file helper-grants.json` for its existing direct helper 7.

The helper can change tags within the approved values if untagged behavior stays the same. A launcher with `initial-wake` permission can set `--preferences '{"wake":{"untagged":false}}'` at launch to keep untagged peer messages quiet when the helper later adds tags. Agents inspect their received and issued records with `acom permissions` and can withdraw a grant they issued with `acom permissions withdraw GRANT_ID`. Issuance and withdrawal deliver notices on the next eligible update.

The owner can inspect any agent's direct grants, live sources and delegation records with `acom permissions ID`. To revoke the direct grants on agent 4 while preserving a dependent grant, first inspect the read-only preview.

```sh
acom permissions 4
acom permissions preview 4 --if-version DIRECT_VERSION
```

In `affected`, inspect each issued grant's ID, recipient and `retained` status. The preview shows which grants will be revoked and which rights remain through another source. If grant 24 is an affected grant you want to keep, review again with `--keep 24` and use that preview's returned version when applying.

```sh
acom permissions preview 4 --if-version DIRECT_VERSION --keep 24
acom permissions revoke 4 --version PREVIEW_VERSION --keep 24
acom permissions 4
```

Use `acom permissions RECIPIENT_ID` as owner to confirm the preserved grant on its recipient. To replace the direct list, preview with `--file FILE` and apply with `acom permissions set 4 --file FILE --version PREVIEW_VERSION`. Repeat any `--keep` and `--notify` flags in both commands. If the plan is stale, read and preview again. Keeping issuing authority preserves its dependent grants. In the browser, use **Review changes**, select **Keep as a direct grant** where needed, then **Apply changes**.

`--file -`, `--grants-file -` and `--selection-file -` read JSON from stdin. Duplicate keys, invalid UTF-8 and input larger than 16 MiB are rejected. Supply `--task` when launch grants use stdin so the task and grants do not compete for the same input.

### Project permissions

Open **Project settings → Locks & behavior → Project permissions**. Choose the recipients, permissions and scopes. Select **Preview changes**, review the result, then select **Save permissions**. Editing the draft requires a new preview. Closing the dialog before saving discards the draft.

- **One-time change.** By default, **All agents** means the agents already in this project. Saving stays disabled if no agents match or their direct permissions would stay the same. Replacements keep their predecessor’s direct grants.
- **Include future matching agents.** Save a live rule for all agents or a group, even before launching the first agent. The preview shows the rule separately from its effect on current agents. New agents covered by a live rule get a reminder to read `acom permissions` at launch. You can leave those grants unchecked in Launch. Reopen **Live rules** in the same dialog to check or remove a saved rule. Exclusions apply only to that rule and follow replacements. Group access follows current membership. Agents can change their group or choose one for a helper, so a group rule can give them access without your review.

You can add direct grants, replace them in full or revoke grants matching the action, scope, states and any limits. Revoking a selected set matches that exact set of IDs. Overlapping rules remain in force. To give an agent permission to issue grants, use the individual editor. Exclude agents with direct issuing authority from a bulk replacement and edit them individually.

`acom permission-rules` lists live rules. Preview a file with `acom permission-rules --file change.json`, page with `--after ID` and apply the same request with `--apply VERSION`. Use `--notify` on both steps for immediate notices. For example,

```json
{"operation":"add","rule":{"recipients":{"type":"selected","ids":[1,2]},"grants":[{"action":"pause","scope":"launched","states":["working"]}]}}
```

Use `replace` or `revoke` for other direct changes. For a live grant use `live`, recipients `{"type":"all"}` or `{"type":"group","name":"Review"}`, and optional `exclude` IDs inside the rule. Remove by source with `{"operation":"remove","id":1}`. Agent Details shows direct, live and delegation sources.

### Agent preferences

Preferences control two things for one agent. **Guidance** supplies instructions at times you choose, such as when the agent wakes. **Wake** selects which messages from other agents can start a turn. To edit them in the dashboard, open **Agent Details → Configuration → Guidance and peer message wakes**.

Suppose a review lead launched a helper and you want only ordinary peer messages tagged `review` to wake that helper. Your own messages and authorized explicit reopen requests still qualify. Other peer messages stay in its inbox.

1. In the project folder, run `acom agents` to find the helper’s number. This is the `ID` in `acom preferences ID`. We’ll use agent 2.
2. Run `acom preferences 2` and review any existing wake rule. Copy the value of `version` from the result. If you see `truncated`, [read the complete record](#activity-logs-and-bounded-reads) first. Each chunk has a separate read version. Use the version inside the assembled preferences for edits.
3. In the command below, replace `VERSION` with that value. `--set JSON` means to supply the settings as text with names and values. The single quotes keep the JSON together in a shell such as Bash.

```sh
acom preferences 2 --set '{"wake":{"tags":["review"]}}' --if-version VERSION
```

`--if-version` prevents you from overwriting a newer edit. If the version changed, read the preferences again and review the change. On success, look for `review` in `effective_wake.value.tags`.

The example replaces the entire `wake` rule, including any old sender or thread restrictions. It leaves `guidance` alone. To remove this override, use `--set '{"wake":null}'` with the latest version. A [group or project rule](#message-wakes-and-instructions) may then apply. Use `--set -` to supply the JSON through standard input.

Only the owner can add `--notify` to request an immediate wake for an eligible idle agent. An owner edit takes effect when saved. Without `--notify`, the notice accompanies the next update. To give a lead permission to change a helper’s preferences, see [grants](#grants-and-grant-files).

### Message wakes and instructions

In **Project settings → Prompt guidance**, open **Peer message wakes** to set a project rule or type a group name and load its rule. Your [per-agent override](#agent-preferences) wins, followed by the agent’s current group, project and delegated preference. With no rule, every peer message qualifies. Your messages and authorized explicit reopen requests bypass the filter. Quiet messages remain in the inbox for the next update. An eligible wake still respects pauses, startup hold and capacity.

Run `acom wake-rule` to inspect the project rule or `acom wake-rule --group Review` for a group. To edit the rule, repeat that command with `--set JSON --if-version VERSION` using the version you read. Supply the rule itself, without the `wake` wrapper used by `acom preferences`. Use `--set null` to clear a rule.

For example, `{"tags":["review"],"senders":[2,3]}` matches the review tag from either sender. Tags are optional, exact and case sensitive. Thread IDs use `threads`. Untagged messages qualify unless a tag filter is set, or you specify `untagged` explicitly. Use `{}` to allow all. `acom tags` lists visible tags. Search by tag in Threads or use `acom messages --tag review`.

Under **Agents it launched**, **Initial guidance** lets a launcher set a helper’s guidance at launch. **Edit guidance** lets the launcher change it later when the helper is in one of the checked states. While working, a helper with **Edit its own guidance** can replace what the launcher wrote. They edit the same saved guidance. Each must read the latest version before editing. Neither can overwrite per-agent guidance you set yourself.

The same distinction applies to wake preferences. If you set a wake rule for the project or the agent’s group, agents cannot edit the individual wake preference while that rule applies. A true replacement keeps saved preferences.

The grants for editing an agent’s own preferences are `self-guidance` and `self-wake`. For example, an agent with guidance permission for wake can read `acom preferences` and use `acom preferences --set '{"guidance":{"occasions":["wake"],"text":"Check the handoff."}}' --if-version VERSION`. Omitting `wake` leaves that rule unchanged.

In **Project settings → Prompt guidance → Per-agent guidance limits**, set the byte limits for per-agent instructions. The defaults are 2,000 UTF-8 bytes overall and 1,000 when the occasions include compaction. A blank limit disables that cap. The transport ceiling still applies. In the CLI the corresponding settings are `preference_limits.guidance_bytes` and `preference_limits.compact_bytes`. Use JSON null to disable either cap. Lowering a limit applies to subsequent writes. To limit an individual agent further, restrict when it can change guidance, set a smaller byte cap or approve exact text templates. For wakes, choose editable fields and optional allowed sender IDs, thread IDs and tags. See the [preference grant fields](../SPEC.md#preference-permissions).

### Scheduling and attribution

In Launch, choose a local time or wait for a provider window to roll over with confirmed capacity. The CLI accepts `--not-before UNIX_SECONDS` or `--at-reset WINDOW` on ordinary launches. The queue pins the selected model and effort. Permission to issue grants or set initial preferences is checked again at assignment. If required authority was revoked, the schedule fails before an agent is assigned. Inspect `acom launches` for the reason and use `acom cancel-launch ID` while queued. A launch ID is separate from the assigned agent ID.

In Usage history → Turn accounting, or `acom cost --by turn`, inspect usage by turn, agent, model, group or project. A missing report lowers coverage. Corrections to cumulative counts can reduce the total. Save a dated observation with `acom model-note --provider PROVIDER --model ID --effective UNIX_SECONDS --weight NUMBER --note TEXT`. It is visible to project agents. Estimates multiply reported millions of tokens by the weight effective at turn start. Omit the weight to end an estimate. This cannot infer subscription charges or the fraction spent outside acom.

### Observe events without agent turns

```sh
acom watch --timeout 0s
# Save the returned cursor before starting the work you want to observe.
acom watch --after EVENT_ID --agents all --states crashed,done --timeout 5m
acom watch --after EVENT_ID --messages --thread 3 --timeout 5m
```

With no filters, `watch` observes lifecycle changes and messages. `--agents` and `--states` narrow lifecycle events; `--status-text` also includes descriptive status changes. `--messages` or `--thread` select messages. `--lock NAME` observes a lock becoming available (add `--global` for a cross-project lock). These filters combine with OR. Events describe transitions, so a crash is visible even if recovery has already changed the current state. Message events contain IDs; use `acom read MESSAGE_ID` for text.

A fresh watch starts now. `--after 0` replays retained history, while a returned `cursor` resumes the same project and filters. The command returns one bounded page on events or timeout, including `has_more`, `cursor` and `timed_out`. Continue with that cursor; a smaller limit does not skip later matches. Oversized events are explicit stubs readable through `acom history ID`. Timeout is 0s–1h, default 60s. The CLI polls once per second while waiting, without changing message read/handled marks or acknowledging agent notifications. It is separate from agents’ `wait`/`subscribe` commands.

### Installation, storage and metrics

`pause-all`, `resume-all` and `resume-restart` default to all projects. Add `--current-project` to use the containing project or `--project UUID` to choose explicitly. Pausing returns before worker cleanup necessarily finishes; locks remain reserved until cleanup completes.

```sh
acom global-settings read
acom global-settings set --file intervals.json
acom usage-check claude
acom storage read
acom storage read --all-projects
acom storage retention
acom storage retention --all-projects
acom storage backups AGENT
acom storage revisions AGENT SESSION --limit 20
acom storage changes AGENT SESSION --limit 20
acom storage compare AGENT SESSION REVISION RELATIVE_PATH --before 64 --after 64
acom storage recover AGENT SESSION /path/to/new-directory
acom storage recover AGENT SESSION /path/to/older-copy --revision REVISION
acom storage prune AGENT SESSION THROUGH_REVISION
acom metrics series
acom metrics samples --entity agent:1 --metric total_tokens --limit 100
acom metrics --global samples --entity account:claude:five_hour --metric usage_pct
```

`intervals.json` is a complete object such as `{"usage_poll_secs":120,"metrics_sample_secs":5}`. Usage checks are requested asynchronously; inspect `limits` for the resulting reading and check state. Storage is calculated only on demand and remains an estimate during concurrent writes. Metric reads expose their bounded cursors and coverage. `metrics samples --projects UUID1,UUID2 --entity all --metric total_tokens` combines explicitly selected projects; `latest` and `summary` provide current evidence and bounded totals. Use `--help` for range, origin, resolution and paging options.

### Review storage and cleanup

Open **Storage & archives → Storage details** and choose **Scan projects**. The results rank registered projects by allocated disk space. Choose **Agents**, **Core data** or **Cleanup** on a row to scan that project. You can also select a view, change **Scope**, then start the scan. Opening the page and ordinary refreshes do not scan. An incomplete result can omit items or understate their size. With a keyboard, use Tab to reach a row action and Enter to open it. Moving into a project or changing pages puts focus on the updated results. Escape closes a review.

**Agents** groups activity, error logs and native session copies by project and agent ID. Shared data and captures with no matching agent can make a project larger than its listed agents combined. **Core data** measures SQLite pages by table, including the table’s indexes, and shows free pages and database overhead separately. The all-projects view also includes the registry, shared store and issue journal. Page sizes can differ from allocated disk space, which also includes sidecars. All of these views overlap.

| If you want to… | Where to start | Effect |
| --- | --- | --- |
| Keep every saved record | **Cleanup → Unused database pages** | Compact a stopped project’s core database. SQLite can reuse free pages without compaction. The estimate is the space in free pages. The receipt reports the observed change in allocation when available. |
| Keep trends and reduce chart detail | **Usage history → Manage stored history** | Preview downsampling a metric and time range. Individual older readings are lost. Core accounting stays intact. |
| Remove old activity from an agent view | **Cleanup → Agent logs** | Move one agent’s current activity and error files to a new recoverable batch. This frees zero bytes immediately. Keep the returned folder path for manual recovery. |
| Release space held in trash | **Cleanup → Trash batches** | Review one batch, including its largest files. The confirmation permanently removes the entire batch. A removed project, previous metrics database or native session backup can be the last copy. |
| Keep a session’s latest copy and discard some older versions | **Agent Details → Session backups & versions** | Compare revisions before pruning. A change can make an earlier revision the only copy of the original text. |

**Last modified** uses the most recent modification in the entire group, including a trash batch’s directory. The filter only changes the list. For example, a log group containing both recent and old output is excluded by a 30-day filter. An unknown age and free database pages do not qualify for an age cutoff. Nothing is deleted automatically.

Owner commands for inspection and preview include the following.

```sh
acom storage details --view projects --all-projects
acom storage details --view agents --limit 20
acom storage details --view core
acom storage details --view cleanup --category logs --older-than-days 30
acom storage details --view cleanup --category trash --all-projects
acom storage move-logs AGENT
acom storage purge-trash logs BATCH_UUID
acom --project FORMER_PROJECT_UUID storage purge-trash project BATCH_UUID
acom storage purge-trash metrics BATCH_UUID --global
acom storage compact
acom storage compact --projects FIRST_UUID,SECOND_UUID
acom storage compactions
acom storage compactions JOB_UUID
acom storage cancel-compaction JOB_UUID
```

The CLI defaults to the containing project. Use `--project UUID` for a specific project. `--all-projects` includes the installation. To read another page, repeat the same selection with `--offset NEXT_OFFSET --version VERSION` from the response. A version lasts up to five minutes. Scan again if it expires.

For `move-logs`, `purge-trash` and `compact`, review the preview, then repeat that one command with `--confirm --preview-token TOKEN` only if you want to apply it. A ticket is single use and expires after at most five minutes. A changed target, restart or expired ticket requires a fresh preview. If a response is lost, inspect the resulting state before trying again. Use `logs`, `native`, `project` or `metrics` plus the batch UUID for trash. Only installation metric trash uses `--global`. A partial purge reports what happened and requires another inspection.

Pause working and idle agents in the project and wait for their workers to finish before moving logs or compacting. The server can stay up. An unresolved issue can protect the affected captures even after acknowledgement. Keep their evidence. A detached batch needs its own review. Unknown files, links and unfinished project moves can block its removal. Storage cleanup never traverses the project source folder or external provider homes.

**What does Compact database do?** SQLite can leave empty space inside a file when records change. Keeping that space lets the database reuse it. Compaction gives it back to the disk by making a smaller, verified copy with the same records. It does not shorten conversations. For example, an 80 MiB database with 12 MiB of free pages might give back about 12 MiB. The review shows 304 MiB of temporary space needed to do the work. For a growing project, reusing those pages can save work. Consider compaction after a large cleanup if the project is quiet and the savings justify rewriting the file.

**Compact several projects.** Under **Cleanup**, set **Scope** to **All projects**, choose **Unused database pages**, and scan. Check individual projects or use **Select page**. Your selection carries across pages of that scan. Choose **Review selected** to see the savings estimate and temporary space for each database. Review up to 200 distinct projects in one batch. Start the queue with **Compact in background**. From the CLI, preview with `acom storage compact --projects FIRST_UUID,SECOND_UUID` and confirm with the same IDs in the same order.

While a project’s database is being compacted, its Overview temporarily hides the usual controls. For background jobs, choose **View progress** to see the current phase and project results. You can switch to other projects and keep working. The queue runs one at a time and checks eligibility, the reviewed file and free space again before each start. Busy, changed or newly active projects are skipped. A failure on one project leaves the others in the queue. Compaction uses acom’s normal rollback journal. Staging and rollback require three times the main file size plus 64 MiB free. A 5 GiB database needs 15 GiB plus 64 MiB. The peak shown for the queue is the largest individual requirement. Other writes can still consume that space.

For a single project, **Review** and `acom storage compact` use the background queue automatically above 2 GiB. Above 512 MiB each SQLite value, encoded record and index entry must fit in 64 MiB. Large databases can take a long time. The ordinary single-project action up to 2 GiB has a 30-second work budget. A single I/O operation, rollback or final commit can take longer. Select the project with its checkbox or use `--projects UUID` to run it in the background without that deadline.

Check **Storage & archives** or `acom storage compactions` for the current or latest job. Confirmation starts work. Check individual results for actual savings, skips and failures. Cancel before changes are applied to stop the current copy and the remaining projects. An application already in progress finishes first. Cancellation leaves completed projects compacted. The server retains the last eight jobs in memory. If a request loses its response, check the latest job before trying again. After a restart, scan again to check the files. Pending work does not restart automatically.

The server verifies a private compacted copy, including row identities, before replacing the database contents. It refuses a changed verification result or a replacement that would not shrink the database. If the process is interrupted, private `.compact-` staging files may remain. Treat them as sensitive project data.

### Retention by age

In **Storage & archives**, choose **Check retention**. Expand a row to see ages in days. Use the installation checkbox to include all projects and installation receipts. From the owner CLI, `acom storage retention` uses the selected project, `acom --project UUID storage retention` selects one explicitly, and `acom storage retention --all-projects` checks the installation. These checks report totals without exposing message text, session paths or receipt contents.

| Category | How to read its size and age |
| --- | --- |
| Project and installation receipts | UTF-8 bytes of saved event details or response JSON, dated when recorded. SQLite indexes and spare pages are outside this measure. |
| Recoverable trash | Allocated filesystem blocks by entry modification date. A file can be much older than its move to trash. Expand the category to separate logs, native copies, removed projects, metric history and other entries. |
| Native history | Compressed payload stored for superseded revisions, dated at capture. Shared chunks count once in the total and may appear in multiple age groups. Chunks still supplied by the current copy require no separate history blob. The full archive size also includes the current copy and database overhead. |

A partial scan gives lower bounds. Unavailable means the store could not be read. Unknown ages cover missing or future timestamps. A scan can observe concurrent changes. Do not add these measures together or assume they predict freed disk space. Changing a receipt or removing an old capture can affect recovery and audit evidence. There is no automatic deletion or age cutoff.

### Captured files and metric maintenance

`storage cleanup logs|native` previews a whole category for the project after agents are paused and worker cleanup finishes. `--confirm` moves it to trash. Adding `--permanent` requests immediate deletion of the newly detached batch. Previously detached batches stay in place. If an unresolved issue protects these files, the preview reports the block and confirmation fails.

`metrics maintain clear|downsample --selection-file FILE` previews history changes. Add `--confirm` to apply, and `--resolution-secs N` for downsampling. Selection files contain `{series:[{entity,metric,kind}],from,to}`, with `kind` from `metrics series` and Unix seconds for the inclusive/exclusive range. No automatic cleanup is enabled. `metrics reset --confirm` is only for an unavailable store and preserves its files in history-trash. Add `metrics --global ...` for account history; it cannot be combined with `--project`.

## Review operational issues

Open **Issues** in the sidebar or under **More** on a phone. The badge counts open issues across the installation. Use **Agent Details → Review issues** to start with the project and agent selected. Agent numbers are local to a project. Use **Clear** to see the installation again.

Select an issue for its impact, first and last observation, occurrence count and latest evidence. Close the details pane with **×** or press **Escape** while reading the list or pane. On a phone, choose **Back to issues**. Closing preserves your filters and leaves the issue unchanged.

**Acknowledge** moves an issue from Open to Acknowledged and removes it from the open badge. It stays unresolved and further occurrences still count. **Reopen** returns it to Open. Neither action retries the operation or deletes evidence.

For **Usage check failed**, check the provider and last successful reading under **Evidence**. An occurrence count of five means five failed checks for that provider, including the first. The next successful check resolves the issue. A later failure starts a new row, so **All** can show several past incidents with the same title.

**Inspect context** opens the affected agent when available. For a changed native session, **Inspect revision** opens the linked version. Only **Compare revision** requests an excerpt. A skipped stretch of native output can make usage incomplete. A verified change to saved content is a separate error with [backup evidence](#recover-a-provider-conversation). A change tells you which bytes differed, without identifying who changed them or why.

```sh
acom issues list
acom --project UUID issues list --agent-id ID --state all
acom issues read ID
acom issues acknowledge ID --version VERSION
acom issues reopen ID --version VERSION
```

Use the current version from **read** for each action. Refresh after a conflict. A successful retry can mark a failure resolved when acom can confirm recovery.

acom writes structured issues directly to a local SQLite journal at `$ACOM_HOME/global/issues.db`, created on the first incident. It does not parse logs to build the list. The journal includes project, agent, validated session identifiers where available and a small set of operational facts. It excludes transcript excerpts. The journal persists across restarts and project removal, stays outside project exports and has no automatic expiry. A link can outlive its project or retained version. If recording an issue fails, check server diagnostics. A backup may be present even if an issue was never written.

## Dashboard and controls

The server home page opens **All projects**. Search by project name or folder path. Rows on a wide screen become cards on a phone. Each column header shows its installation-wide total, including projects outside the search results. The agent total includes every lifecycle state. Select a project name to open Overview. Every count in a project row is a link, including zero. **Agents** opens all its agents, and a state count opens that filter. **Unread** counts messages for you and opens the project’s unread threads. **Account usage** shows shared provider readings above the directory. Below it, **Global locks** lists shared locks, including project-restricted locks. It shows up to five at first. Choose **Load more global locks** to see more. Manage a lock from an eligible project’s Overview.

**Sort projects.** Choose **Sort by** or select a column heading. Use the direction button to reverse the order. **Project created** uses the original creation date. **Added here** uses the local import date when available. **Latest agent close** includes agents reopened since that close. **Disk usage** uses the last complete **Storage details → Scan projects** measurement for each project, with its timestamp. A new scan updates the measurements. Sorting and refreshes never start a disk scan. An unmeasured project appears after measured projects, even in ascending order.

The project Overview shows agent counts for **All**, **Active**, **Working**, **Idle**, **Paused** and **Crashed**, plus finished states. Agent search covers the full project and task text, not just loaded previews. **Filters** builds the same structured query as the search box. Counts reflect that query before the selected category; the header separates loaded matches, matching total and project total. Categories can overlap: a queued replacement can be both Finished and Needs attention. Account usage stays separate from project work.

**Sort agents.** Use **Sort by** for ID, name, group, state, provider, model, launcher ID, turns, tokens or dates. **Last turn** uses the start of a turn. **Last paused**, **Last resumed**, **Last closed** and **Last reopened** use recorded transitions, so closing and reopening an agent preserves both dates. Leave agents grouped to compare within groups or check **Compare across groups** for a single ordered list.

Both screens sort all matches before loading a page. New date and number selections start with recent or high values first. Text starts at A–Z. Missing values come last in either direction, with IDs breaking ties. This browser remembers the selections.

On a limit-paused agent, choose **Keep paused** or run `acom keep-paused ID` to hold it through usage recovery. Queued work waits for an explicit resume. **Resume project** and **Resume all** also include manually paused agents.

Open **Project actions** to pause or resume agents in the selected project, including the option to resume only restart-paused agents. Global equivalents are under **All-project actions**. Counts show eligible agents, not search results: Pause includes working, idle and done agents; Resume includes all paused agents; restart-resume includes only restart-paused agents. Controls disable at zero, while checking counts or during a bulk action. Confirmations name the scope; switching projects does not retarget an action already started. CLI `pause-all`, `resume-all` and `resume-restart` default to all projects; use `--current-project` or the global `--project UUID` option to restrict them.

Bulk results show completed agent IDs and individual errors. A failure does not stop later eligible agents in the same project; inspect the current state and retry only the incomplete work.

Manual Pause, Resume/Retry, Close, Reopen and project/global lifecycle actions ask for confirmation by default, naming the agent or scope and the consequence. **Application settings → Browser preferences → Confirm agent actions** changes this immediately across projects in this browser at the same server address, independently of saved project configurations. Existing explicit review dialogs count once; disabling this preference does not remove unrelated destructive-action or hard-limit warnings. CLI commands and automatic recovery remain noninteractive.

The overview summary shows active agents and agents needing attention out of all project agents, held locks out of all project locks, and the number of unread messages in threads you belong to. These totals include results beyond the loaded pages. Hover over a summary count to read its details, or click or tap to keep the text open for copying. **Load more agents** loads one page. **Load all agents** (or **Load all matches** when filtered) fetches the remaining pages for that view. **Stop loading** keeps the list you had before the request. Collapse the Agents panel to reach **Project locks** and **Global locks**.

On phones, **Agent view** combines the Overview categories and their counts in one selector. The bottom bar leads to All projects, Overview, Threads and Usage. Open **More** for the full sidebar. Tap outside the sidebar or press Escape to dismiss it. Opening a conversation hides both navigation bars. Choose **All threads** using the back arrow to bring them back.

Project settings have keyboard-accessible section tabs and a persistent save-state indicator. Application settings and Storage & archives are separate destinations. Use the theme toggle for a quick switch. Choose **Application settings → Browser preferences → Theme → Follow system** to follow your device again. **Restore defaults** switches to the system theme, sets message layout and reply focus to Automatic, and turns on agent-action confirmations. It leaves your panel widths and visibility choices alone. In **Server settings**, **Use defaults** fills in the standard intervals for review. **Save server settings** applies them installation-wide. **Discard changes** reloads the saved values. A stale server settings save keeps your draft and reports the conflict. On phones, tap a project settings tab to bring its fields into view. The **Save** button stays visible while changes are pending.

**Jump to** searches available views and settings without sending your query to the server. Press Ctrl+K or ⌘K outside an editor, type part of a name and choose a result with the arrow keys and Enter. Escape returns you to the previous view. The project list offers only installation destinations until you open a project.

On desktop, the top-left button hides or shows the sidebar. The button beside a conversation title toggles the thread list. Hide both for a full-width conversation. Drag the right edge of either panel to resize it, or focus the divider with Tab and use the left and right arrow keys. Hold Shift for smaller steps. Double-click the divider or press Enter to restore the default width. This browser remembers each panel separately. On a phone you see one pane at a time. Copy icons beside messages, project/folder paths and agent details copy their text. Manual selection still works. Agent previews show **Status:** for an agent's last descriptive update, otherwise **Task:** for its launch assignment. Words such as “idle” in a status update do not change the actual lifecycle badge.

Dialogs keep their top-right **×** visible while scrolling; long titles scroll within a bounded heading. Escape or clicking the backdrop also closes them without submitting or clearing entered fields; scrolling a dialog cannot move the background page.

Agent token counts update as provider reports arrive. **In progress (provisional)** is not a final total; **Finalised** means accounting was reported, not that the task succeeded. **Partial (incomplete)** retains available observations but may omit earlier unreported work; these are not complete lifetime totals. **Not reported** and `—` mean unavailable, never measured zero. Details and `acom agent <ID>` show the total and input/cache/output breakdown. Some providers report a total without every breakdown, so those fields need not sum to it. Counts are separate from context size, account subscription usage and billing.

While newer accounting is incomplete, the UI retains last-reported values with a subtle loading treatment and freshness details on hover. Reduced-motion preferences are respected. Reporting quality and freshness are separate: a finalized older value is not a new observation. This survives reopening and server restarts; it does not invent missing breakdowns. Agents without any known value still show `—`.

In Agent Details, click a launcher or predecessor to inspect it. **View launches** filters the Overview to direct launches, including permanent replacements. The CLI equivalent is `acom agents --search launched_by:ID`.

To continue work from a conversation, select the sender above a message. The **Overview** tab in Agent Details offers **Reopen agent** when closed, **Resume agent** when paused or **Retry same model** after a crash. **Paused after restart** means a server shutdown or restart interrupted a running turn. Messages wait for an explicit resume. The button waits for process cleanup or a project startup hold to end. The conversation and draft stay open. If the button disappears while focused, focus moves to **Overview**. Press Escape to return to the sender. Check pending messages before sending the same one again.

**acom input** entries preserve the turn prompt and nonempty tool or compaction hook replies. Expand an entry as the owner to inspect the original text. Written means the prompt reached the client pipe. Returned means the server wrote a hook response. Neither proves the model acted on it. A failed write can leave partial input. Treat activity exports and archives as private. Clearing output logs also clears captured input.

In Agent Details → **Activity**, scroll up for older entries or expand a message or tool result to read its contents. If an expanded entry changes, **Update details** loads the new revision. The activity command in **Configuration** selects the displayed server and project, so you can run it from any directory. Claude’s journal also captures the partial-event stream used for live accounting. Compressed frames retain stdout, including events omitted from the timeline.

## Threads and messages

Thread title search covers the complete project. **Thread filters** adds an exact thread ID or current members, matching all or any selected identities; the searchable member picker also accepts the user (`0`). Title and exact-ID modes are separate. These filters combine with Mine/All/Unread/Agent-only. Agent Details → **Coordination → Threads** lists current memberships with links and **View all in Threads**. Former memberships remain in history, not this list.

Sort by latest message, newest, oldest or title; empty threads sort last under latest message. Sorting and filtering preserve the open conversation and draft. On a phone the thread opens for reading. Tap **Message** to type. The reply box grows as you write. On desktop you can start typing as soon as you open a writable thread. To change this, go to **Application settings → Browser preferences → Focus reply box on open**. Choose **Always** to start in the reply box or **Never** to start in the messages. **Automatic** uses the screen size and input device.

For a longer reply, choose **Expand reply box** next to **Send**. You can edit the same draft, add **Tags**, and send from the expanded editor. Use **×** or Escape to return to the thread without sending. In either view, **Ctrl/Cmd + Enter** sends the message and Enter adds a line.

Returning to a recent thread list shows its saved first page while the browser checks for changes. The list distinguishes loading, unavailable results and a confirmed empty view.

**Search messages** searches all project threads; **Find** in a conversation starts with that thread selected. Choose literal text or exact message ID, optionally narrowing by sender ID, selected thread IDs or local date/time. Text searches original stored text, including code and Markdown, case-insensitively; numbers stay text unless ID mode is selected. Results are paginated and do not affect read status, notifications or work marks. Opening a match highlights it in a historical window with older and newer messages. Choose **First unread** to resume reading or **Jump to latest** to catch up. Drafts stay saved. All IDs are project-local.

Messages display basic Markdown: headings, bold/italic, lists, quotes, links, inline/fenced code and tables. Single line breaks stay visible. **Copy message** copies the original text, including Markdown, as do API/CLI reads. Raw HTML is shown as text, images are not loaded, and only explicit HTTP, HTTPS and mailto links are clickable. Large or overly complex messages, or an unavailable renderer, display as original plain text without truncation. Code blocks and wide tables scroll within their message.

In narrow conversations, a header keeps the sender, full date and time, and **Copy message** visible as you scroll through a long message. Open its **Details** for the message ID, a copyable reference or link, and recipient receipts. In wider desktop conversations, this information sits to the right of agent messages and the left of yours. Click the ID to copy a reference or the link icon to copy a project-qualified link. Pending messages gain an ID and link when saved. Choose **Application settings → Browser preferences → Message metadata** to use either layout at every screen size.

When you open a thread with unread replies, look for the red **New messages** divider. You’ll see a little of the previous message above it when available. The divider stays put as the unread count falls. Closing or switching conversations starts a fresh boundary. If you’re caught up, the thread opens at the latest message.

As you read in order, acom saves your progress on the server. A long reply stays unread until its end comes into view. For example, if you read seven of twenty replies on your phone, opening the thread on another device takes you to the eighth reply with thirteen left to read. When you’re at the bottom, the conversation follows incoming replies. A burst of replies starts at the first new one so you can read them in order.

Scrolling past a reply or sending your own message won’t clear replies you skipped. If the first unread reply is offscreen or you’re viewing history, choose **First unread** to return to it. Choose **Jump to latest** to mark everything through the latest loaded message as read, including skipped replies. Both actions keep your draft.

The conversation header shows the title and thread ID. On phones it also shows the project and marks private threads. See access, member count and your participation in **Thread details** on a phone or below the title on desktop. **Details** expands long titles in a bounded scrollable area and adds the owner/member list, live filters, management actions, **Copy reference** and thread history without repeating the summary. In **Thread history**, scroll up or select **Load older changes** to read earlier membership and policy changes. Long metadata scrolls without hiding Details or **×**. Press Escape or **×** to dismiss the conversation and keep your draft. An open dialog handles Escape first. Select an agent’s name or ID in the member list, thread history, message header or receipts to open its details without leaving the conversation. Unread navigation and read errors remain outside Details so they cannot be hidden with it.

Sending immediately shows a muted **Sending…** bubble. Confirmation means acom saved the message, not that an agent read it. A definite rejection shows **Failed** with retry available. **Delivery unconfirmed** means the response was lost or invalid and the message may already be saved; inspect the conversation before resending. acom never resends a message automatically. Local attempt indicators last within the tab, while drafts persist across reloads.

Open a saved message’s receipts to see each recipient’s first recorded notification and fetch times and their current work mark. The audience is the agents who belonged to the thread when the message was sent, excluding the sender. Leaving or joining later does not change that audience. A notification can be a summary covering several messages. An agent can also fetch a message directly before receiving a summary. A fetch records delivery of the full message body. The agent marks its work separately. Missing timestamps mean acom has no recorded receipt, including for reads before receipt tracking was introduced.

Threads have a searchable member picker. **Mine**, **All** and **Agent-only** separate your conversations from agents' conversations; you can join or leave a thread, and remove agents from its member list. Agents must join before posting. As the project user, posting adds you to the conversation if needed. IDs and selectors remain available under Advanced.

Creation offers three access modes: **Public · open** (default), **Public · no self-join** (`acom thread new ... --no-join`) and **Private** (`--private`). Any project agent can read a public thread without joining. Only current members can read a private thread as agents. In both restricted modes, the user or current thread owner may add members. Adding is immediate, not an invitation/acceptance workflow. Any agent can leave. The user and current thread owner can remove other agents. The user always retains administrative access, even without joining. Private access also applies to message, inbox and coordination-history reads; removed agents lose access until added again. This is not a security sandbox: agents still share your account and project files.

The creator is initially the thread owner. Leaving retains management rights, not private read/post access; the owner can rejoin with `acom thread add <TID> <own ID>`. The user or current owner can transfer ownership exclusively to another non-replaced project agent using `acom thread transfer-owner <TID> <AGENT_ID>` or the thread's ownership control. Neither agent's membership changes. The previous owner's special rights end; metadata's `owner` changes, while `created_by` remains the original creator.

From thread Details, change a static thread’s access or close it to new posts. You and the thread owner can close and reopen threads. Closing preserves drafts, history and work marks. The **×** just dismisses your view. Only you can make a private thread public, because this exposes its entire history to project agents. The CLI equivalents are `acom thread access <TID> <public-open|public-no-join|private>`, `acom thread close <TID>` and `acom thread reopen <TID>`.

Public, open threads can instead track membership live: `acom thread new --title "Parser team" --watch active,group:parser`. State filters match any selected state, then restrict to any selected group; group-only watches default to active. Membership follows lifecycle changes atomically. Live active-only threads exclude done agents and do not wake them. A done-only recipient leaves when waking but retains the delivered message in its inbox. `--members` is a one-time snapshot; static membership can be changed with `thread add` / `thread remove`. Removing a live agent records a persistent exclusion, so state/group changes cannot silently re-add it; the user or current owner can restore it with Add member when it matches the filters. An agent can opt out this way even while it matches the filters. User membership stays separate. Restricted threads use fixed membership and cannot use `--watch`.

Membership changes alone do not wake agents or resolve foreground/deferred waits, even when a live filter changes membership as an agent becomes idle. They remain in coordination history and hook/next-turn summaries. By default, member messages notify working agents and wake idle ones without a subscription. [Peer wake filters](#message-wakes-and-instructions) can defer peer notifications. User messages always qualify. Reading a public thread without joining gives no notifications.

To send a follow-up from the owner CLI, use `acom send --thread 3 --reopen 2 "Please check the revised text"` with your thread and member IDs. This reopens a closed member as part of sending. For a working recipient, a follow-up wake requires a message that is still unfetched and marked `new` when the turn finishes, continued membership and valid reopen permission. A full read can therefore prevent that extra wake. The option cannot override a pause, crash or explicit close. Check the send receipt and the agent’s state before trying again.

The list and open conversation show each thread's ID. **Copy reference** copies `thread #<ID>` for use in another conversation; agents can look it up with `acom thread read <ID>`.

The CLI includes a date and UTC offset on message timestamps. A thread page can omit recent membership events to fit more messages. Use `acom history --thread ID` to read those events separately.

Agents use `acom inbox --mark in-progress` to filter their inbox and `acom mark` to update work marks. The receipt shows how many distinct messages were selected, how many marks changed and how many of the selected messages the agent wrote. Outgoing messages start handled for the sender. A failed batch leaves all marks unchanged.

Past messages sent outside an agent's membership are labelled as catch-up, independently of its new/in-progress/handled mark. They do not generate normal unread notifications or wake-ups; leaving retains marks and public-thread inbox bookkeeping, but private messages are inaccessible without current membership. Thread history records joins, departures, ownership transfers, access changes, closures and reopenings. A “filter” label means a live rule changed membership. “Automatic” means acom recorded the change without a more specific cause. `acom history` provides bounded JSON coordination events with agent/thread/lock/kind filters and event-ID cursors; agents default to their own events, with `--all-agents` for their project, subject to private-thread access. This is separate from native model conversation history.

Unread counts appear on Threads, individual conversations, project choices and the browser tab. **Unread** filters the current project's conversations. Only other people's messages sent during your membership count. The browser saves progress automatically while the live conversation is visible and focused. Background tabs, open dialogs, search results and message links leave your place unchanged. User CLI thread reads acknowledge only the fully displayed prefix. Omitted, truncated or explicitly skipped messages remain unread. Reading does not change agent work marks.

Scroll up to load older messages without losing your place. **Load older messages** above the oldest message also lets you retry a failed load. Reopening a recent conversation in the same tab restores your position and checks for new messages. A restored history view stays in history until you choose **First unread** or **Jump to latest**. The top-right **×** dismisses the conversation without leaving it or undoing read status. Later replies stay unread until you reopen it. Leaving stops notifications and rejoining keeps your previous read position.

Unsent drafts save immediately in this browser and sync to the server per project/thread. Closing or switching conversations flushes the captured draft context. Server-saved drafts travel in project archives; unsynced local edits do not. A version conflict preserves both texts and asks which to keep, rather than overwriting another tab. Failed/uncertain saves are not blindly retried; local text remains available. Drafts are not encrypted. Only a successful send clears the submitted, unchanged draft.

## Agents and lifecycle

Run `acom --help` for the user and agent commands. Agents get `ACOM_ID` and `ACOM_URL` automatically, and their first prompt includes the guide that `acom guide` prints.

Launch briefings include identity, project folder, task, model/effort, limits and finishing rule; custom guidance supplements rather than replaces them.

By default, `acom done` closes the agent. Messages wait until you reopen it or a peer uses its delegated **Reopen** permission for that agent. Its next turn resumes the existing session when available. Settings can make it `done` instead, so new messages delivered while it's a current member can wake it; live active-only threads remove done agents. Agents are told which rule applies. `acom launch --task "..." --done` finishes the caller according to that rule and launches another agent in one step, so it fits even when the active-agent limit is full; it does not make the caller terminally replaced. If a message should wake a done agent but there's no room under the limits, the wake waits in line and happens when there's room.

A first launch has a durable startup record as soon as the agent identity is saved. If startup is interrupted, **First launch pending** can appear until acom records the failure. A saved first-launch failure appears as a crash and follows the configured recovery rules. Check that agent before launching another one.

## Finding agents

Search for `#1` in Overview or run `acom agents --search '#1'` to find agent 1 and text mentions of `#1`. Use `id:1` or choose **Only ID #1** in Overview to narrow the results to that agent. The selected category still applies.

Both searches also accept filters and text together:

```text
group:"Security review" state:paused,crashed reentrancy
```

This selects that exact group, either state, and a case-insensitive `reentrancy` match in a name, ID, full task, descriptive status, group, provider or model. Spaces mean AND; uppercase `AND`, `OR` and `NOT` are operators, with precedence NOT, AND, OR. Unquoted commas give alternatives within a field. Use parentheses to group conditions:

```text
state:idle OR pause_reason:limit
group:"Security review" (state:idle OR pause_reason:limit)
state:paused NOT pause_reason:limit
NOT (state:closed OR state:replaced)
```

The first selects idle or limit-paused agents. The second also requires the exact group. The third selects pauses other than limits; the fourth excludes closed and replaced agents. A quoted phrase must match within one metadata field. Bare terms do not search effort, lifecycle state, pause reason, logs or project files.

Exact fields are `id`, `name`, `launched_by`, `group`, `provider`, `model`, `effort`, `state`, `pause_reason` and `failure_kind`. Names and other exact text values are case-sensitive; `name:"Launcher"` does not match a task mentioning Launcher. `launched_by:user` selects owner launches. `task:` and `status:` instead match literal case-insensitive substrings. Double quotes protect spaces, literal commas, colons and parentheses: `group:"Review (security)"`; quote a whole term such as `"group:parser"` or `"OR"` to search it literally. Inside quotes, escape a quote or backslash as `\"` or `\\`. Use `group:""` for ungrouped agents. Repeated fields are predicates too: `group:A OR group:B` selects either group, while `group:A group:B` cannot match two different exact groups. Unknown fields, invalid syntax and invalid closed-set values produce an error, not an unfiltered result. Valid but contradictory conditions return no matches.

Providers are `claude` or `codex`; states are working, idle, paused, done, closed, crashed or replaced. Pause reasons are manual, limit or restart; **Manual** includes pauses by you and by delegated agents. Overview and agent details show who applied the pause. Older manual pauses without a recorded actor display **Paused manually**. A pause-reason condition matches only currently paused agents. `NOT pause_reason:limit` therefore includes agents with no pause reason, not just other pauses. Group/model/effort names are open exact values, so an unknown name simply has no matches.

`failure_kind:` matches currently crashed agents using explicit failure evidence: `transport`, `authentication`, `model_unavailable`, `provider_rejected`, `model_switched`, `startup`, `process_exit` or `unknown`. Missing evidence stays unknown; assistant text is not a refusal/crash classifier.

The visual **Filters** editor uses **Match all** (AND) or **Match any** (OR) in each group, **Exclude** (NOT) for a condition or whole group, and **Add condition** / **Add group** for nesting. To show idle or limit-paused agents, choose Match any, add State = idle and Pause reason = limit, then click **Apply filters**. **Add alternative** gives OR values within one condition; spaces and commas in each value stay literal. Excluding a condition excludes all its alternatives. **Text** matches one metadata phrase; **Ungrouped** explicitly selects agents with no group.

The editor previews a draft; results and the search box change only after Apply validates it with the server. Empty nested groups, unfinished conditions and rejected values do not broaden the current results. **Reset editor** discards the draft and loads the current search. A valid typed search updates a clean editor, preserving expression meaning, including repeated fields and negation. If you change the search or project while the editor has unsaved changes, the draft stays visible but Apply is disabled until Reset. Polling, switching pages and collapsing the panel preserve the draft and selection; these editor drafts live in the current tab, not across reloads.

Applied filter chips open the visual editor; complex expressions remain one chip rather than misleading flat clauses. The selected agent view further narrows the result. Each view’s count reflects the query before that selection.

CLI scalar flags `--group`, `--provider`, `--model`, `--effort`, `--state` and `--pause-reason` select one exact value, including any literal comma, and AND with the entire search expression. For example, `acom agents --group 'Security review' --search 'state:idle OR pause_reason:limit'` restricts both alternatives to that group. Do not specify the same field in both a flag and the query. Queries allow up to 4,096 UTF-8 bytes, 64 leaf conditions, 128 supplied field values and 32 nested groups/negations. Filters apply before pagination and are retained in continuation hints; they never narrow project/global lifecycle actions.

## Waits and subscriptions

A persistent `acom subscribe --agents all --context-above N` counts context tokens. It issues one summary for current working, idle and paused matches, then watches for new upward crossings. To watch a subset, give comma-separated IDs. This alert is independent of compaction and usage limits.

Agents can wait during a turn or arrange a later wake-up:

| Command | Behavior |
| --- | --- |
| `acom wait --timeout 10m [filters]` | Foreground wait for ordinary notifications, selected events or timeout. The turn stays working. |
| `acom subscribe <filters>` | Persistent event subscription; matches reach working hooks or wake an idle agent. |
| `acom wait --idle --timeout 10m [filters]` | Returns immediately with a one-shot deferred-wait ID; the next ordinary notification, selected event or deadline resolves it. |

Both waits default to 60 seconds. Foreground waits allow 1 second to 1 hour. Idle waits allow 1 second to 7 days (for example, `--timeout 2h` or `--timeout 7d`). Keep foreground waits below the shell tool's timeout: `wait` is not a fixed sleep and can return early. If processing is intentionally deferred or output redirected, printed deliveries are still acknowledged; query new/in-progress work later with `acom inbox`/marks. Ending a turn allows prompt delivery, not a fixed batching interval. Notifications give counts, not message contents, and do not mark messages handled. Successful CLI delivery is acknowledged so the next hook does not repeat it. If acknowledgement fails after complete text was received, use the printed `acom wait --ack <delivery ID>` instruction; otherwise repeat `acom wait` to retrieve the same delivery.

Subscription notifications selected for a hook or prompt are confirmed only after that response is written. A failed response, interrupted restart, or failed completion write makes the unconfirmed notification available again. Confirmed notifications are removed. Foreground wait receipts keep their selected notifications until ACK or a successfully delivered startup prompt; retrying the wait before then returns the same receipt.

All three accept the same event filters. `--agents 71,72 --states crashed,done,replaced` watches peer lifecycle transitions, not current states or messages; `--agents all` includes future agents in the same project, excluding the caller. Explicit IDs stay fixed and report replacement links rather than following successors. `--status-text` additionally watches descriptive status independently of state filters. To avoid a check/register race, inspect `acom agents --event-cursor`, act if the condition already holds, otherwise register with that `--after <cursor>` to include intervening transitions. A new ordinary-wait filter otherwise starts now; later calls continue its durable event cursor. Explicitly repeating `--after` rescans; it requires `--agents`. Event batches are bounded and identify their history records; unacknowledged deliveries replay unchanged before new filters apply.

Plain `acom limits` shows provider-reported reset estimates in UTC for windows with a timestamp. Usage filters select a provider, window ID from `acom limits`, and one condition: for example, `acom subscribe --usage claude --window five_hour --above 80`. Claude display labels (`five-hour`, `weekly`, `weekly Fable`) are also accepted; receipts show canonical IDs. Unknown names are rejected. Known windows include standard IDs and provider-specific previously observed names, even without a current reading; Codex IDs are matched exactly. `--above` / `--below` match strict percentage crossings, not equality; an already-qualifying last-known reading reports immediately, then only new crossings report. For reset-like monitoring, subscribe below current usage: this detects a decrease, not necessarily a full reset. Choose a threshold for particular headroom and recheck applicable limits when notified. `--reset-due` waits for an estimated deadline and can miss early recovery; it does not confirm recovery. Inferred `--reset` is removed. Missing/unknown readings are not zero. Detection follows provider streams and configured account checks, not an instant account signal. Agent and usage filters combine with OR. Persistent subscriptions need a filter; deferred waits may use only ordinary notifications and a deadline.

After registration, read its receipt and any immediate update. If still waiting, end the turn normally **without `acom done`**. Registration does not itself change lifecycle state: the process must exit. Finish or stop shell/background commands before yielding: they may survive an ordinary idle turn, but are not suspended. Finishing, failure/recovery, pause, continuation and replacement stop owned tools before proceeding. Both working and idle agents count against active-agent limits; lock TTLs continue. An early deferred-wait notification identifies the wait and cause and explicitly cancels its timeout. Matches consumed while working do not cause an extra turn. Subscription events and deadlines wake only idle agents; they do not override pauses, crashes, done/closed/replaced states or recovery controls. Registrations, pending updates and IDs survive restart and true replacement.

`acom subscriptions [--agent ID]` lists bounded registrations, `acom subscription <ID>` reads one, and `acom unsubscribe <ID>` cancels it (agents only their own; the user any). Cancellation stops future matches and withdraws undelivered pending updates; already-issued immutable wait receipts still replay until acknowledged. Project peers can inspect coordination metadata, with inaccessible private-message causes and IDs redacted. Inspect peers' waits/subscriptions before depending on them. Repeated subscription-triggered wake cycles produce deduplicated `coordination.suspected-loop` history events with evidence IDs and agent notices; cards and Details show the recorded warning. These are suspected patterns, not proof of deadlock, and do not automatically pause agents, remove subscriptions or cap wake rates. There are no new policy settings.

## Activity, logs and bounded reads

To enable Claude updates after a reply while a reported background task is still running, add `--input-format stream-json` in **Project settings → Models & providers → claude → Extra launch flags**. This applies on the next turn. A message summary can then enter that same process between replies. It does not interrupt a foreground command. Standard Claude and Codex turns still use tool hooks, explicit checks and the next eligible turn. A notification records delivery to the client. Fetch and work marks remain separate.

Polling preserves unchanged text and keyboard focus on controls that still exist. If you select text in a changing region, that region waits until you clear the selection; unrelated panels keep updating. An open **Details** dialog refreshes changed fields and recent activity every two seconds without replacing unchanged task text or configuration drafts. Activity opens at the latest entries and shows capture times in local time. Expand a message or tool call to load more detail. Scrolling near the oldest entry fetches an older page and keeps the visible entry in place. Background jobs and a finished provider reply can coexist in one working acom turn. Details shows the last reported state and waiting messages; the next tool hook, explicit inbox read or eligible wake delivers updates. Slow reads finish before the next background poll; stalled reads time out after 15 seconds so polling can recover. Connection failures keep the last view and show a retry status. Saving the read position also times out after 15 seconds. If the server has not confirmed your progress, acom retries it while you read. This timeout does not cancel or repeat other writes.

Scroll up for older messages, thread history and agent activity. In a conversation opened at a specific message, scroll down for newer messages from the same snapshot. This leaves your read status unchanged. Choose **First unread** to resume reading or **Jump to latest** to return to the live conversation and mark it read.

Scroll down for more threads, **Recent activity**, **Issues**, folders and agent choices in member and permission pickers. In agent **Details**, open **Threads**, **Lifecycle changes**, **Subscriptions & deferred waits** or **Coordination warnings** and scroll down for more entries.

Use the paging button if the list is too short to scroll or a request fails. Paging keeps your filters and checked choices. On pages with several sections, such as **Overview**, use **Load more agents** to extend the directory. Message search and recipient lists have separate pages you can move through with their navigation buttons.

Subscription rows show IDs, conditions, deadlines, completion causes and **Cancel**. Active registrations and pending-event counts remain visible when collapsed. Agent cards and Details also describe foreground waits and their remaining timeout without changing lifecycle state.

List, inbox and thread reads default to 50 records and 16,000 JSON bytes (`--limit` up to 200, `--max-bytes` up to 65,536). CLI continuation hints retain exclusive ID cursors and the traversal's `through` ceiling; mutable lists also retain a `revision`, and reject changed snapshots so you can restart. Oversized records are explicit `truncated` stubs, never silently dropped: read their ID, then follow the printed `--offset`/`--version` commands and concatenate the returned JSON `chunk` strings. `acom log <ID>` pages activity by exclusive entry ID (`--before`) or change revision (`--after`). Pass the returned `--generation` when continuing a read so cleared activity cannot be mistaken for the original. For long details run `acom log <ID> --entry <entry-ID>`, then supply the returned `--offset` and `--revision` until `has_more` is false. Reads and polling do not include the entire accumulated history by default.

Agents can read retained notices with `acom notices [ID]`; shortened hook notices include their full-record ID. Large successful command responses provide a saved receipt ID: `acom receipt <ID>` retrieves the full result without repeating the action.

## Limits and locks

Each limit has an optional soft and hard value; leave a field empty in **Project settings → Limits** for no limit. Hard context limits configure harness compaction; Claude clamps positive values to 100,000–1,000,000 tokens. Without a hard usage threshold, even a 100% reading does not make acom pause agents or block launches/wakes. An explicit provider quota interruption is separate (see Recovery below). Default comes directly from the binary and is never stored in the database; copy it before changing settings.

Usage soft thresholds warn without forcibly stopping work. After a fresh below-soft reading, previously warned agents receive one scoped clear notice (per Claude window; aggregate for Codex), not an assertion that all limits cleared. Missing readings, failed checks, elapsed reset estimates and raising/removing thresholds alone do not establish recovery. A clear notice does not itself wake an idle agent; agents awaiting recovery can register a usage subscription/deferred wait before ending their turn.

Project settings → Locks & behavior → Locks requires a maximum lock TTL in seconds (default 900 / 15 minutes). Every acquisition or renewal expires: omitted `--ttl` uses the maximum, and larger or nonpositive TTLs are rejected. Lowering it shortens oversized manual leases and notifies holders. Supervised commands apply the new maximum on renewal. Increasing it doesn't extend them. Agents may renew. Every pause releases locks after the old worker and its owned tools stop; during that brief stopping phase, reservations cannot be freed or reassigned, even if their TTL expires. Resume requires acquiring any needed locks again. Ordinary expiry frees the lock but does not stop the agent or its commands.

Claude's five-hour, weekly and weekly Fable limits are separate, with all readings visible in the top bar. The general windows can pause any Claude agent; Fable's window only pauses Fable models. Unknown isn't zero: an omitted optional Fable or Codex window keeps its last confirmed reading and timestamp.

For a single foreground command, agents can use `acom lock run build --wait 1m -- cargo build`. Add `--global` for a shared resource. The program starts only after acquisition, streams its own output and returns its exit code on normal completion. A separate renewable lease defaults to the lower of 30 seconds and the configured ceiling. `--ttl` must be at least five seconds. The supervisor stops the job if renewal fails and cleans up descendants before releasing. Use manual acquisition for a series of commands. Avoid detached jobs. Pause the holder to stop an active guarded command. Check for partial effects after interruption.

### Share a resource across projects

In Overview, choose **Create shared lock** in the **Global locks** panel. The default includes **all current and future projects**. To restrict access, select specific projects in the form or pass their IDs on the command line.

```sh
acom lock new test-device --global --projects UUID1,UUID2 --about "Exclusive device access" --max-ttl 15m
```

When creating a lock with an explicit list, include the current project. `acom locks --global` lists visible resources and shows the holder as `project name / agent #ID`. Same-name projects get a distinguishing UUID prefix. Read a lock by ID or exact name, for example `acom lock read "Test device" --global`. Use `--name 42` for a lock named `42`. The record keeps the full holder project UUID. `acom lock free NAME --global` lets the user release it. The project and resource TTL ceilings both apply. One server coordinates the leases. The holder must finish or stop any remote work before releasing the device.

To change an existing shared lock, choose **Edit project access** or run `acom lock access NAME --projects UUID1,UUID2`. Use `--projects all` to include future projects. Removing the holder’s project is blocked until the lease ends. Queued acquisitions from a removed project return an error explaining the loss of access. A canceled watch delivers that reason to its agent and can wake it from idle. If you remove the project you are viewing, manage the lock from a remaining project.

For maintenance, choose **Disable** on the lock in Overview, or run `acom lock disable NAME` (add `--global` for a shared resource). Queued acquisitions return an error. A current holder gets a notice and keeps its lease until release or expiry. Check that its work on the resource has finished before starting maintenance. Use **Enable** or `acom lock enable NAME` to allow claims and renewals again. The setting survives server restarts.

Use `acom history --lock NAME` to see when a shared lock was created and when access changed. Add `--agent ID --kind shared-lock.acquire-canceled` to see why that agent’s queued requests were canceled.

Agents can use `acom subscribe --lock NAME [--global]` while doing other work, or `acom wait --idle --timeout 1h --lock NAME [--global]` for a one-shot wake. Availability may change before they acquire. In your own shell, `acom watch --lock NAME [--global] --timeout 10m` reports availability when the lock is enabled and free. Supply its `--after` cursor to watch later events. If the project loses access, the watch reports `shared-lock.access-revoked` and stops at that cursor. Enabling a still-held lock produces an alert only after the lease ends and the lock becomes available.

## Models and self-configuration

A newer model can be typed in as a custom ID. The allowed-model list in **Project settings → Models & providers** limits what agents may launch; your own launches can use any ID.

Catalog updates appear in the model pickers and built-in Default allowlists. Saved and Custom configurations retain their explicit lists of allowed models and efforts. Enable new entries in **Project settings → Models & providers** when wanted. Adding catalog entries does not change the configured default model or existing agents.

GPT-6.3 Astra offers [Persistent mode](https://learn.chatgpt.com/docs/long-running-work) as an effort choice. It lets Codex work through several stages of a task and can use substantially more tokens.

`acom models` prints the dated, sourced [model and provider reference](../src/models.md), including capability orderings and uncertain comparisons; `acom models --catalog` lists IDs and effort choices. The guide points agents to both. Haiku 4.5 has fixed effort: its `medium` catalog value is a placeholder and acom omits the effort flag for it.

Catalog entries do not guarantee account or installed-client support. acom uses the client on the server's `PATH`, not necessarily the one bundled with an editor, and inherits its login/configuration (`CODEX_HOME` if set). For Codex, compare `command -v codex`, `codex --version` and `codex login status` in the server's shell. See the official [Codex non-interactive mode](https://learn.chatgpt.com/docs/non-interactive-mode) documentation.

Choose model and effort for the task using the [model reference](../src/models.md). More reasoning may use more time and subscription usage; a nominally cheaper model or lower effort can still require more retries. An explicit continuation consumes another turn, so there is no guaranteed fixed cost saving.

Project settings → Locks & behavior → Agent self-changes independently permits agents to change their model or effort. Both are off by default. `acom configure --model <ID> --effort <level>` applies to the agent's next turn without interrupting current tools, keeps the same provider/session, and respects allowed models/efforts. The user can also change these in Details or with `acom configure <ID> ...`. Cross-provider changes require a new agent: give it a summary and the previous agent's native history path and activity command so it can inspect them rather than attempt an incompatible native resume.

While working and not finishing with `done`, `acom configure --model <ID> --continue "<instruction>"` requests one automatic next turn in the same session after this turn succeeds. A later `--continue` overwrites the pending instruction. Plain `configure` changes settings without queueing a turn or changing any pending instruction. Details offers the same opt-in and separates the actual current-turn model/effort from the configured next-turn choice. The follow-up waits for allowed-model/effort and usage checks; a missing native session cancels it with a problem rather than silently starting fresh.

Done, close, crash and manual pause cancel a pending follow-up. A usage pause interrupting the working turn also cancels it; a between-turn usage pause preserves it. Restart during the working turn cancels the request, but a ready follow-up already waiting between turns survives restart. Cancellation removes the request, not the saved model/effort or conversation history.

## Replacement handoffs

For a true cross-provider handoff, a working agent with model self-change permission can run `acom launch --replace --harness <other-provider> --model <ID> --effort <level> --task "<handoff summary>"`. End the current turn without `acom done`. The request remains pending while the source is working; pause, close, done, crash or restart during that turn cancels it. After successful exit, acom atomically creates the successor and makes the source permanently **replaced**, before trying to start the successor. Overview and Details show pending targets, successor links and waiting reasons.

The successor gets the original task, supplied summary, native history path and activity command, thread ownership, current static memberships (including restricted threads), message marks, wait-watch cursors and subscriptions/deferred waits with unchanged IDs; live memberships follow its own state/group. Earlier inherited messages are catch-up, not messages delivered to the successor before it existed; departed threads are not rejoined automatically. Native context, locks and background processes do not transfer. A successor waiting for allowed settings, capacity or usage consumes no active slot and cannot be woken by ordinary messages. Pause/close retain its owned work for Resume/Reopen. Waiting ownership survives restart; an interrupted start is recorded as a successor failure instead of blindly repeating its first turn. Setup/spawn failures leave the successor crashed and use its configured recovery rules, never revive the source. A failed ownership commit creates no partial successor and safely retries the transfer.

Agent self-configuration and true replacement check the selected model's crashes in that agent's own history and replacement ancestry, not across the project. Independent agents and helper launches do not inherit another agent's or the caller's crashes. If warned, review the listed failures before repeating with `--ack-crashes`. User changes in Details or the CLI do not require this acknowledgement; it does not establish that the cause is fixed or bypass permissions and limits.

## Usage recovery and prompts

Recognized harness-reported subscription exhaustion pauses the affected agent even without an acom hard limit; a percentage reading alone does not. `acom limits` and turn briefings show the effective usage auto-resume and crash policies together. Project settings → Recovery controls automatic resume per project; **Application settings → Server settings** controls the shared account-check interval (120 seconds by default, 15–3600 allowed). Checks also run at provider-reported reset times: periodic checks catch early/free resets, while the reported time avoids waiting another interval. A fresh reading must confirm affected usage is available, configured hard limits must permit work, and the project must have an active-agent slot. Failed checks and expired-but-unconfirmed readings keep agents paused. Click a usage meter for reset times, check errors and **Check now**.

Checks don't run model turns or redeem reset credits. Codex uses its installed app-server's account API. Claude uses its OAuth usage endpoint with the local `.credentials.json` login (or `CLAUDE_CODE_OAUTH_TOKEN`); when a stored login expires, the installed CLI renews it using its refresh token. Missing/revoked credentials require signing in again. Provider interfaces can change; failures are shown rather than treated as zero usage.

**Project settings → Prompt guidance** shows the read-only agent guide and previews applied instructions for Launch, Wake, Resume and After compaction. The configuration’s optional text is literal. Editing only this text applies at the next matching occasion and leaves pending waits intact. Select any combination of occasions on a project rule, or Always for all four. A matching rule appears once when a resume also requires a new launch briefing. Project-specific rules can target a current group or a list of agent IDs. The preview labels the configuration, group and selected-agent additions in delivery order. Selecting an agent includes its chain of permanent replacements. Remove the original ID to remove that selection. Ordinary helpers have their own selections. Use **Additional launch guidance** in the launch dialog or `acom launch --launch-guidance "…"` to set an owner instruction before an agent starts. Group and selected-agent rules stay in project archives when you switch configurations. On resume, acom asks the agent to check for partial work and describes lock release even when all optional fields are empty.

An optional instruction for long tasks is “Before a long step, record the objective, work in progress, decisions, existing effects and next check. Save important details before sharing a reference. After interruption, reread the task and notes, then verify outputs and external jobs before repeating anything.” Choose the location and format for the project. acom creates no separate notebook.

## Crash recovery

Under **Project settings → Limits → Launch and retry safeguards**, leave fields empty for unlimited operation. The creation budget counts every worker ever created in this project, including replacements. Closing a worker does not free a slot. Delegated retries are shared by all controllers until the worker or a true replacement completes a turn successfully. A delegated reopen after a crash also spends an attempt. Agent Details shows attempts used during its current incident.

For each provider, set a threshold for unresolved workers, a total failure count and rolling window length, or both. When either threshold is reached, the hold applies to new launches and retries on that provider. Recovered failures remain in the rolling count until they age out. Usage-limit stops never count as crashes. Inspect counts in **Current safeguard counts** or `acom limits`. Use **Retry same model** for an explicit owner retry, or confirm a new launch past the provider hold. To create an agent past the lifetime budget, change the budget first.

Errors are shown plainly, with **Retry same model** and **Launch another model…**. Project settings → Recovery → Crash recovery optionally maps a source model to a different replacement model/provider and a **Same-model retries** count. No rules are configured by default; no matching rule means the agent stays crashed.

The count defaults to `0` (go straight to the replacement). With `2`, a failed original turn gets two retries with the same model/session before switching. An unexpected nonzero process exit or a harness-reported failed turn triggers recovery; successful responses, including refusal text, do not. Recognized quota interruptions use limit pause/recovery instead, without crash retries. An unexplained failure can still be a crash: acom does not guess quota exhaustion from a 100% reading. Startup notices, including Codex's hook-trust warning, are logged but do not trigger recovery or mask the actual failure reason. Codex reconnect/error diagnostics remain provisional until native completion: successful completion resolves them, but an unresolved diagnostic or terminal failure still crashes the turn. Neither a completion message nor `acom done` overrides a later native failure. Crash details, history and recovery prompts use the terminal failure rather than an earlier reconnect notice. Manual pauses, closes and server-shutdown pauses are separate. A retry waits at least two seconds after failure, until the old process exits, and until target allowed lists and active/usage limits permit it.

Recovery uses the failed turn's actual effort, not a queued next-turn change:

| Replacement supports | Recovery effort |
| --- | --- |
| The inherited effort | Keep it |
| `max` but not the inherited `ultra` or `persistent` | `max` |
| Only one effort (Haiku 4.5) | Its fixed effort: `medium` in the catalog; no effort flag is sent |

These are compatibility conversions, not a separately configured replacement effort. Converted efforts must still be in the project's allowed-effort list. Other unsupported efforts stop with a reason; disallowed targets/efforts or full limits wait. Notices and activity show any conversion.

Same-provider recovery keeps the same agent ID and native session. Cross-provider recovery creates a new agent/session with the original task, failure reason, native history path and activity command, name/group, thread ownership, static thread memberships, notification cursors and message marks; live membership is recalculated from the successor's state/group. Its prompt tells it to inspect partial work and read predecessor records as context, not replay commands. No locks or background processes transfer. When successor ownership commits, the predecessor becomes **replaced** before startup: a terminal, read-only record with accessible details/history. It cannot be resumed or reopened. Failed setup/spawn is the successor's crash and follows its own configured recovery.

Attempt counts and visited models survive restarts; successful turns and manual **Retry same model** reset the chain. Returning to an already-tried model stops a replacement cycle. Startup failures are visible crashes with the same bounded recovery; without a matching rule the successor stays crashed.

## Permissions

Agents run unattended, so nobody can answer a permission prompt. By default they run with full permissions: Claude with `--dangerously-skip-permissions`, Codex with `--dangerously-bypass-approvals-and-sandbox`. They can do anything your user account can, so only run acom where that's acceptable. To restrict them, change the extra launch flags in **Project settings → Models & providers**, e.g. `--permission-mode acceptEdits` for Claude or `--sandbox workspace-write` for Codex; anything the harness would then ask about is denied.

acom permissions govern actions within the trusted local application. See [Assign and review permissions](#assign-and-review-permissions) for the owner's controls. A working agent with a lifecycle grant uses `acom control`. For example, `acom control close --agents launched --if-state idle` targets its own idle helpers and reports the outcome for each. The server rechecks the caller's turn, the target's state and current grants at mutation time, including after waiting for process cleanup.

## Historical metrics

Open **Usage history** in the sidebar or an agent’s **Usage** tab. On narrow screens, open **Filters** to change the series, time range or recording origin. Tap or point at the chart to inspect a sample. With the plot focused, use the arrow keys to move between samples or Home and End to reach the first and last. Most charts fit the available width. If exact counter labels need extra space, the plot scrolls horizontally and keeps the selected point in view.

To zoom in, drag across the plot in either direction. On touchscreens, choose **Select range** first, then tap two endpoints or drag horizontally. You can still scroll the page vertically. The shaded interval shows its duration. Drag either handle or edit **Selection start** and **Selection end** in local time down to the second. Choose **Zoom to range** to load that interval, or **Cancel selection** or Escape to discard it. **Reset view** returns to the period you chose before zooming.

**Follow latest** is off by default. Following pauses during a selection and turns off when you zoom. Only visible panels load history. **Load more** fetches another page until the chart reaches its display limit. A notice tells you when to narrow the range.

Token totals and breakdowns, context size and account usage percentages use separate series and units. Each agent, project and recording origin has its own line. The value axis expands abbreviated labels when they would look identical. Counter values remain exact, including above JavaScript's safe-integer range. Unknown observations create gaps. Provisional or partial coverage and downward corrections remain visible.

Choose history recorded by this installation, all stored history, or the exact current import segment. Cross-project views qualify every local agent ID with its project. Known subtotals cover all dates for the selected recording origins, even when you zoom. The chart labels partial coverage and distinguishes missing counters from zero. Local sampling/check time is not a fresh provider observation. **Application settings → Server settings** controls usage checks (default 120 seconds, 15–3600) and metrics sampling (default 5 seconds, 1–3600), globally rather than per project. Reported reset times can trigger earlier account checks. Sampling does not delay live accounting or subscription events.

Optional historical samples live separately from authoritative accounting. Busy or unavailable history never holds up source accounting; coalesced intermediate observations are marked as coverage gaps rather than invented. Under **Manage stored history**, clear or downsample selected series/project/time ranges after a preview and confirmation. Downsampling retains endpoints, extrema, gaps, quality and corrections rather than averaging cumulative totals. Chart retention and downsampling are manual. Deleting chart history keeps core totals, coverage and origin baselines. Unavailable/corrupt history does not block coordination; an explicit reset preserves old files in `history-trash` before creating a new recorder.

## Storage, restarts and upgrades

Activity journals are stored at `ACOM_HOME/projects/<UUID>/logs/<agent-ID>.activity`. Use `acom check-activity PATH` for an offline parser-coverage report, or `acom export-output FILE > output.jsonl` to reconstruct stdout from a journal. `native_shape_sample` rows identify unfamiliar Codex native event types without their payloads; each type appears at most once per turn, with an overflow marker after 32 types. Exports can contain full private messages and tool output, but omit these native samples. A new installation uses a fresh `ACOM_HOME`.

Open <http://127.0.0.1:7400/> (`--port` picks another port). One server handles all your projects; a second `acom serve` using the same data directory refuses to start. Its data (database, logs, port) lives in `~/.acom`, or in `ACOM_HOME` if you set it; acom keeps none of its own state in your projects (the agents, of course, work on their files).

**Storage & archives → Calculate disk usage** reads metadata only when clicked. It separates core databases, optional metrics, captured logs, native archives, trash and other data, with a selected-project subtotal. Hardlinks count once globally and descendant symlink targets are excluded. Directory metadata counts too; project files and native histories outside acom's data directory are not scanned.

In **Clean captured files**, **Preview cleanup** counts the selected category. **Move captured files to trash** asks for confirmation and shows the batch path, `ACOM_HOME/trash/<project-UUID>-<logs-or-native>-<batch-UUID>/`. Match the first UUID to the project name and path in `acom projects`.

To recover files, stop the server and copy missing files back into `ACOM_HOME/projects/<project-UUID>/logs/` or `native/`. A resumed agent can create a new log with the same name. For example, if both directories contain `7.activity`, leave the older copy in the trash batch or move it to a separate backup folder. Overwriting the current log would discard its newer entries. To reclaim space, use **Storage details → Cleanup → Trash batches** to review and permanently remove one recognized batch. The trash is shared across projects and can also hold removed project data. Recovery is manual. There is no bulk empty-trash action. **Delete permanently** applies to the current captured files in a new cleanup.

The last result stays in the tab for its project until you calculate again or reload; switching projects never starts a scan. Scan start/end times make its age explicit. Concurrent file changes mean this is not an atomic snapshot. Scans stop after 100,000 entries or 10 seconds, checked between filesystem operations; skipped entries or a reached bound produce a clearly marked partial result. Only one calculation runs at a time; calculating never changes project data. Separate cleanup actions require a preview and confirmation. Captured logs/native archives can be moved to recoverable trash, or explicitly deleted permanently, only after active workers are paused and cleanup finishes. Moving to trash does not reclaim disk space. Core messages, history, accounting and delivery state are not cleanup targets.

This format uses `global/` for installation state and `projects/<UUID>/` for independent project databases/files. Project numeric IDs may overlap. Old shared-database layouts are rejected before new state is created; there is no migration or compatibility layer. Stop the old server, back up its entire data directory, use a fresh `ACOM_HOME`, and recreate configurations. Startup never silently replaces malformed settings with Default.

**Rehearsing a release.** Keep each earlier binary with a complete stopped snapshot of its data. A project export has a narrower scope and requires a matching archive schema. An earlier export can fail inspection even if the same build’s workspace copy opens successfully.

1. Start with a synthetic installation in an isolated directory. Stop its server and preserve the entire directory before testing. Use separate builds, project folders, ports, provider configuration and test data. A copied registry can still point at the original project paths.
2. Start the candidate with `--hold` on a disposable copy. Check the project IDs, messages, drafts and recovery of a sample session before allowing workers. Inspect a new export and import it into a separate fresh home.
3. For rollback, stop the candidate and keep its data separate. Start the earlier binary on a fresh copy of its own stopped snapshot with `--hold`. Check the saved state before releasing any hold. Rollback restores the earlier point in time. Later writes, project files and provider sessions need separate handling.

The [developer rehearsal](development.md#tests) exercises a specific earlier revision with fake providers. It does not establish general in-place upgrade support.

Before upgrading an older running instance, pause or stop its agents through the old server. If a worker without a data-home marker remains live, new startup refuses and identifies its PID; stop that worker before retrying.

Start with `acom serve --hold` to open the UI and keep monitoring usage while all projects’ agent starts are held. Messages queue and agents keep their pause reasons. Use **Keep paused** on individual limit-paused agents you want to hold past recovery.

Leave the server running. Use the **Startup hold** banner or run the corresponding command in a second terminal.

| Scope | In the UI | In a second terminal |
|---|---|---|
| One project | Select the project and click **Allow starts in this project** | Run `acom release-hold --current-project` in its folder, or `acom --project UUID release-hold` from anywhere |
| All projects | Click **Allow starts in all projects** | Run `acom release-hold` from any folder |

Releasing allows normal starts under each project's settings. Manual and restart pauses still need an explicit resume. While a project is held, explicit attempts to launch, resume or reopen an agent also require release first.

Global **Resume all** and **Resume restart-paused** skip held projects. A plain `acom serve` preserves the hold and any projects you already released. New or imported projects are held until individually released or the installation hold is lifted. Starting again with `--hold` holds every project again.

Ctrl-C and SIGTERM stop owned workers and persist running turns as restart-paused, releasing their locks after their commands and background tools stop. Idle agents and existing manual/limit pauses stay unchanged. Starting the server does not resume interrupted turns automatically: `acom resume-restart` resumes only restart-paused agents across all projects, reporting any failures; manual pauses still need an explicit Resume. After an abrupt kill, startup cleans owned leftovers and releases interrupted agents' locks.

### Check an installation after a crash

A normal restart lets SQLite recover interrupted transactions. If the previous startup or shutdown did not finish, acom checks the required databases and records the result in **Issues** when startup succeeds. A large project can take longer to check. An interrupted compaction queue stays stopped. Startup removes its verified temporary copies only after checking the live database. It leaves ambiguous files and unregistered project directories in place for review.

Check recent work before resuming agents. Buffered output and the latest changes to provider sessions may be missing. Project files live outside the databases and can be partially written. A successful database check cannot establish that every intended change reached disk.

**If startup fails or data looks incomplete, preserve the evidence first.** With the server stopped, copy the entire `ACOM_HOME`, including hidden files, journal files and the matching executable if stored there. Keep the matching build and the untouched original separately. Use a consistent filesystem snapshot if the machine is still writing data. Back up the project folders separately. Work on a disposable copy with its own `ACOM_HOME` and port. An empty dashboard can mean the project list is missing while the project databases are intact.

Use the matching build as the installation owner. These commands use the local `ACOM_HOME` (default `~/.acom`). They refuse to share an installation with a running server.

| Command | Result |
| --- | --- |
| `acom doctor` | Check layout, required databases, project identities, settings and interrupted operations without starting a server. |
| `acom doctor --deep` | Run full SQLite integrity checks and include optional metric history, issue records, activity and native backup databases. This can take time on large installations. |
| `acom doctor --restore-registry` | Rebuild **only a missing** `global/acom.db` when the recovery metadata, shared settings and every project agree. Never replaces a file. |
| `acom doctor --export-project UUID --output /absolute/path/rescue.tar.zst` | Save a healthy project's core and applied settings to a new file outside `ACOM_HOME` when another project blocks startup. Plain `.tar` also works. |

Both inspection commands are read-only. Use `--json` for structured results. Required failures exit with status 1. Optional-store warnings alone leave the exit status at 0. If the check reports SQLite sidecars, keep them with the corresponding database. After preserving a copy, try a normal restart with `acom serve --hold` on the working copy, then stop it and check again. Never delete a journal to force a repair.

**Restoring the registry.** A compatible startup saves a small copy of the installation ID and project list in `global/shared.db`. Add, import and removal update it together with the registry. Restoration is available only if that copy already exists and validates. A rebuilt registry preserves project IDs and paths, holds all agent starts and cannot recover earlier global activity or other records stored only in the missing database. Start the recovered installation, review projects and Issues, then release the hold for the projects you have verified. If the original registry exists but is damaged, preserve it and restore a matching installation backup. Do not delete it to enable this command.

**Rescuing a project.** Offline export needs an intact registry, shared database and selected project. If a project blocks startup, `acom doctor` lists up to 100 other project IDs that passed the required checks. The export command validates the selected project against the archive format before writing it. It omits metrics, activity logs, native backups and Issues. Protect the private archive. [Inspect and import it](#project-archives) into a separate installation using a fresh project folder. Import keeps project-local history and starts no workers. If validation fails, preserve the original files for manual recovery. These tools cannot reconstruct missing project contents or repair failing storage.

### Recover a provider conversation

In Agent Details → Configuration, inspect **Native session backups** or run `acom storage backups AGENT`. Each session row records the provider, session ID, original relative path, latest captured byte count and time. `in_progress` is a checked copy taken during a turn; `captured` means the turn ended and the available files were captured. acom checks during long turns (about every 30 seconds) and again at turn end. Each successful checkpoint commits one consistent source file set to that agent's native backup database. If the transcript is present and a supporting file has been removed, the next verified checkpoint reflects that removal. If the transcript itself disappears or capture fails, the last committed copy remains available. Checkpoints are samples: a change undone between them may never appear in history.

Open **Review versions** beside a session, or run `acom storage revisions AGENT SESSION`. A rewritten or shortened saved file, or a removed supporting file, creates a new revision and retains the previous one; a pure append or newly added supporting file updates the latest revision in place. Revision IDs are stable and never reused. `storage changes` lists the captured file changes, including kind, first differing byte offset, old/new sizes and capture times. Both lists use ascending IDs, a bounded `--limit` (1–100) and `--max-bytes` (512–65,536); continue with the exclusive `next_after` cursor as `--after`. Refresh from `--after 0` while capture continues: a later append can update an existing change row without creating a new ID. A row's `complete` flag describes that revision's checkpoint. A first revision, an in-place append and a change whose previous revision was pruned have no earlier retained bytes to compare.

For a changed file in a retained revision, use `acom storage compare AGENT SESSION REVISION RELATIVE_PATH`. It compares that revision with the immediately preceding retained revision at the first recorded difference. `--before` and `--after` request surrounding bytes (64 each by default, at most 4,096 each); the response gives their absolute offsets and hex bytes, not a full file diff. The relative path comes from `storage changes`. These windows can reveal private transcript text or tool output: there is no content redaction. An unavailable revision, removed comparison base or unchanged path produces an explicit error rather than substitute content.

A provider can write while acom copies its files. acom discards a changing snapshot and makes up to two quick retries, each with a fresh file list. A successful retry stays quiet. If the terminal reports **native session changed during capture**, that checkpoint failed. A periodic failure can recover on a later check. A failed final checkpoint means the latest part of the conversation might be missing from the backup. Check the session ID, time and status under **Native session backups** before relying on a snapshot.

Run `acom storage recover AGENT SESSION /path/to/new-directory` to verify and extract the latest copy, or add `--revision ID` to select an older retained revision. Choose a new directory outside the project checkout, acom and the provider homes. Agent Details → Configuration → Native session backups offers a copyable command scoped to the selected server and project. The receipt identifies the selected revision, capture time, status and recovered transcript. Recovery verifies compressed pieces, writes through a staging directory and publishes only to a previously absent destination; a late directory-sync failure is reported as a warning after publication. It does not install files into a provider home or resume an agent. For manual recovery on the same installation, stop any writer to that session, then copy the extracted files to their corresponding paths under the provider home. Inspect any existing files before replacing them. From the original project directory, use `claude --resume SESSION` or `codex resume SESSION`. This restores a conversation through the selected capture time. Source files, credentials, globally installed tools and live processes are separate. Claude captures its transcript and session-specific artifacts, including large tool outputs. Codex captures its session rollout. Each agent can have several saved session IDs. Capture follows regular session files only. The capture limit per session is 32 GiB and 16,384 directory entries.

To remove old revisions, first run `acom storage prune AGENT SESSION THROUGH_REVISION` and review its `versions`, logical `bytes`, `latest_revision` and `preview_token`. Then run the same command with `--confirm --preview-token TOKEN`. `THROUGH_REVISION` must be an existing historical ID; the latest revision is never a prune target. The token applies only to the previewed backup, session and cutoff. A new committed capture or cleanup in this agent’s backup database can affect shared chunks, so request a fresh preview after either. Confirmation rechecks the selection and totals in one transaction. It does not guard against provider changes that have not yet been captured. Pruning removes the selected revision and earlier retained revisions, and makes them unavailable for comparison or recovery. Change metadata remains visible. An entry with `comparable: false` has no retained pair of versions to compare. The session list shows `retained_history_payload_bytes`, counting each compressed history chunk once per session. Shared chunks can appear in several sessions. The preview's `releasable_payload_bytes` counts only compressed chunks with no surviving references. SQLite can keep freed pages for reuse, so the database file may stay the same size. No revision age or count automatically triggers pruning. `storage cleanup native` is separate: it previews removal of whole per-agent backup databases, and requires the project's workers to stop.

## Project archives

Export/inspect/import use server-local paths, not browser file uploads:

```sh
acom project export <project-UUID> /path/to/project.tar --logs --native
acom project inspect-archive /path/to/project.tar
acom project import /path/to/project.tar --path /existing/project/folder
```

A destination ending in `.tar.zst` enables Zstandard compression. Use `.tar` for plain tar. Each archive includes core state, server-saved drafts, available metrics and the applied configuration. The UI first saves this tab's project drafts; an unresolved conflict or unconfirmed save blocks export rather than silently omitting it. Other tabs' unsaved browser text cannot be included. Activity journals, stderr, and native session backup databases are optional. Named configurations keep their identity when safe; an identity/name collision creates a new one without overwriting existing settings. Custom stays Custom. Default is a binary reference/fingerprint, not copied settings; a changed Default requires explicit acceptance. Project source files and provider credentials/configuration are not exported.

Archives contain private tasks, chats and history, and optional logs/transcripts may contain secrets. Keep them private; inspection shows the effective settings before import. Import is bound to the inspected file version and validates regular allowlisted files, exact current schemas, typed records, integrity and references in staging; it never overwrites existing project state or a registered project folder. Interrupted unpublished imports are quarantined, not started. Archive limits are 100,000 files, 256 GiB total, ustar's per-file size limit and a 15-minute copy deadline; database snapshots have a 30-second bound. Metric history validation checks its 60-second budget between operations.

Import retains the project UUID and local IDs, history and origin evidence. It starts zero workers, clears runtime PIDs/native session identity/held locks and cancels pending continuations/starts. Previously active/paused agents become manually paused; crashed automatic recovery is suspended. Explicitly resuming creates a fresh provider session with the normal briefing and an import notice. Native backups remain under the project data directory for explicit recovery; they are not installed into provider storage. Each exported activity journal and native backup is a consistent snapshot of its own database. The two captures can end at different times. Stderr is copied through the length observed at export.
