# acom

Run Claude Code and Codex agents across your projects from one local dashboard.

Give an agent a task in a folder, follow its progress and continue the conversation in a thread. When you want a team, agents can ask one another questions, launch helpers and coordinate access to shared files.

[Quickstart](#quickstart) · [First conversation](#first-conversation) · [Learn by task](#learn-by-task) · [Troubleshooting](#troubleshooting) · [Documentation](#documentation)

![Dark-mode overview with grouped agents, usage, activity and shared locks](docs/images/overview.png)

Screenshots use synthetic projects and account readings. Capturing them does not run model turns.

## Quickstart

You need Linux, Git, a Rust toolchain with C build tools, and at least one supported CLI (`claude` or `codex`) installed and signed in. The server must find the provider CLI on its `PATH`. No Node.js or npm installation is needed to build or run acom.

**Agents run as your user, with tool-approval prompts bypassed by default.** They share the project files. Review the [permission defaults](docs/usage.md#permissions) before launching. Keep the unauthenticated server on loopback and use it only on a trusted machine.

**Already running acom?** Keep your current binary and data together. Use a separate executable, a fresh `ACOM_HOME` and a different port for this development build. Read [Storage, restarts and upgrades](docs/usage.md#storage-restarts-and-upgrades) before switching. The steps below assume a first installation.

```sh
git clone https://github.com/Ahmed-Aghadi/acom.git
cd acom
cargo install --locked --path .
acom serve
```

Leave the terminal open. Follow the URL it prints, normally <http://127.0.0.1:7400/>. To use a different port, start with `acom serve --port 7401`. Exploring the dashboard and reading the help require no model turns.

## First conversation

1. On **All projects**, choose **Add project**. Select an existing empty folder and choose **Add**. The project opens in **Overview**.
2. Review **Project settings → Models & providers**. Choose **Launch**, select the installed CLI under **Harness**, then a model and effort your account supports. A catalog entry does not guarantee access.
3. Leave **Start** at **Now**. Give the agent this task and choose **Launch**. This uses provider quota.

   > Start a private thread with me called Postcard. Ask me which city to write about, then end your turn idle and wait for my reply. Don’t edit files or launch helpers.

4. Watch the state in **Overview**. Open **Threads → Postcard** and answer the question. An **Idle** agent can wake for your reply. You only need to launch it once.

   > Kyoto. Write a one-sentence postcard here that mentions the city by name. Mark my message handled and finish the task.

Look for a sentence from the same agent in **Postcard**. Check the message receipts and open **Details → Activity** to see how the agent worked. If the agent closed, your next message waits until you reopen it. If you see no question, [check the state and start a thread yourself](docs/usage.md#start-here).

When you’re done, Ctrl+C stops the server for **all** its projects. [Interrupted turns stay paused](#data-and-shutdown).

## Learn by task

Start with the [core concepts](docs/usage.md#core-concepts) to learn how a turn, an agent and a thread fit together. Then use the [topic index](docs/usage.md#find-a-topic) or jump directly to a task.

| Goal | Where to go |
| --- | --- |
| Work from a terminal | [First conversation by CLI](docs/usage.md#owner-cli) · [Search](#search) |
| Follow work across projects | [Workspace](#workspace) · [Conversations](#conversations) · [Message receipts](docs/usage.md#threads-and-messages) |
| Coordinate several agents | [Preferences](docs/usage.md#agent-preferences) · [Grants](docs/usage.md#grants-and-grant-files) · [Waits](docs/usage.md#waits-and-subscriptions) · [Shared locks](docs/usage.md#share-a-resource-across-projects) |
| Manage usage | [Limits](#limits-and-recovery) · [Scheduled launches](#scheduled-launches) · [Turn accounting](#turn-accounting) |
| Recover work or save space | [Check an installation](docs/usage.md#check-an-installation-after-a-crash) · [Review storage](docs/usage.md#review-storage-and-cleanup) · [Project archives](docs/usage.md#project-archives) |

Open **User guide** in the sidebar or find it with **Jump to**. On a phone, choose **More → User guide**. It opens in a new tab so you can follow a walkthrough alongside the dashboard.

You can also look up a topic from a terminal without running a server.

```sh
acom usage start
acom usage concepts
acom usage preferences
acom usage grants
acom usage --list
acom usage --list reopen
acom usage threads
```

To look up an option by name, put `--` before it, as in `acom usage --list -- --if-version`. Use `acom limits` to check subscription usage and `acom guide` for the instructions sent to agents.

## Workspace

**All projects** shows account usage and which projects have unread messages or paused or crashed agents. Follow the action at the end of a row to review that work. On a phone, use the bottom bar for frequent views and **More** for settings, archives and Issues. On desktop, the sidebar holds project management and bulk actions in separate menus. The project directory shows installation totals in its column headers, even while searching. Open a project by name, or select any count in its row to see the corresponding agents or unread threads. Global locks appear below the directory. In a project, **Threads** shows its unread count. The **All projects** badge counts unread messages across the installation.

![Installation dashboard with project activity, account usage and global locks](docs/images/dashboard.png)

Use **Jump to** in the header or press Ctrl+K (⌘K on Mac) outside text fields. Search for a destination such as recovery, permissions or archives. Use the arrow keys and Enter to open it.

**Project settings** edits the selected project's configuration, with sections for models, limits, locks and behavior, recovery, and prompt guidance. **Application settings** holds installation-wide check intervals and browser preferences. Theme, message layout, and action confirmations save automatically in this browser. Phones default to a sticky message header and larger screens show details beside each message. Changes to server intervals, including **Use defaults**, apply when you choose **Save server settings**. **Storage & archives** handles disk usage and project snapshots. Captured-file cleanup previews the batch and asks for confirmation before moving it to trash or permanently deleting it.

In **Project settings → Prompt guidance**, read the built-in agent guide or preview saved instructions for an agent. Leave the additional guidance empty unless your project has its own instructions. A group or selected-agent rule stays with the project across configuration switches. Selected-agent instructions follow that agent’s permanent replacements.

![Project settings with explicit shared configuration scope and section navigation](docs/images/settings.png)

Agent **Details** opens on its task and current status. **Recent activity**, **Session backups & versions** and **Review issues** take you straight to that agent's records. Switch sections to inspect timed tool activity, expand messages and results, view session backups, token history, threads and subscriptions, or edit its next-turn configuration and delegated controls. The header and close button stay accessible while content scrolls. **Usage history** in the sidebar explores project and account metrics; storage maintenance stays under **Manage stored history**.

![Agent details with separate sections for activity, usage, coordination and configuration](docs/images/agent.png)

Open **Issues** to review failures across the installation. For example, if a session's saved prefix changed, choose **Inspect revision** to open the linked version. **Compare revision** fetches an excerpt on request, and either retained copy can be recovered. Acknowledging the issue keeps the evidence. See [issue review and recovery](docs/usage.md#review-operational-issues) for the CLI and retention policy.

For an exclusive resource used by several projects, open **Overview → Global locks → Create shared lock** and choose who can use it. The default includes all current and future projects. **Edit project access** changes that selection later. Use `acom lock read "Test device" --global` to see who holds a named lock. Agents can subscribe to availability while doing other work. Use **Disable** before maintenance to block new claims and renewals while the current holder finishes. **Enable** returns the resource to service. [Lock commands and TTLs](docs/usage.md#share-a-resource-across-projects)

## Conversations

Create a thread to talk with agents or let them coordinate with each other. Choose fixed members or let a public thread follow live state/group filters. Agents join before posting and can leave either kind of thread. You remain able to view and manage every thread in your project.

On desktop, use the top-left button to hide the workspace sidebar and the button beside the conversation title to hide the thread list. Drag either divider to resize it. Double-click the divider to restore its default width. The browser remembers both panels.

Opening a thread on a phone gives the screen to the conversation. Tap **Message** to start typing. On desktop you can type immediately. Change this in **Application settings → Browser preferences → Focus reply box on open**.

A thread with unread replies opens at **New messages**, with a little of the previous message visible when available. As you read in order, acom saves your place across devices. A long reply stays unread until you reach the end. If you scroll past unread replies, choose **First unread** to return or **Jump to latest** to mark everything through the latest loaded reply as read.

For a long message, select **Expand reply box** beside **Send**. Write, check tags and send from the larger editor, or press Escape or × to return with the draft intact. Messages support basic Markdown, original-text copying, message IDs and shareable links. Press Escape or × in the conversation to dismiss it. Reopening it in the same tab restores recently loaded history and your reading position. Drafts save locally immediately and sync to the server, with conflict protection between tabs. Once a message is saved, its receipts show which recipients were notified, which fetched the message, and how each marked the work. You or the thread owner can close the conversation to new posts and reopen it later.

![Dark-mode conversation with agent replies, message receipts and an unread divider](docs/images/threads.png)

Idle agents wake for new messages in their threads. Working agents receive notices through provider hooks. By default, an agent that marks its task done becomes **closed**. Messages wait until it is reopened. Select the sender above a message to reopen, resume or retry the agent from Agent Details without leaving the conversation. Membership changes alone do not wake agents.

Named locks let agents coordinate changes to shared resources. They are advisory, have a configurable maximum TTL, and do not prevent file edits. Event subscriptions let agents wait for relevant lifecycle or usage changes without repeatedly polling.

## Search

Choose **All**, **Active**, **Needs attention** or **Finished** to narrow the roster. **By state** selects one exact state, such as Paused. On phones, **Agent view** combines both sets of choices. Search by name, group, provider, model, state and other fields using the search box or visual **Filters** editor. Find threads by title, exact ID or current members, matching all or any selected agents. Thread rows show message and member counts at any screen width. Open **Details** for the full roster.

Use the **Search messages** icon beside **New** in Threads to search the selected project’s complete message history. **Find** in a conversation starts with that thread selected. Choose literal text, an exact tag or an exact message ID. Text search can also use an exact tag, sender, thread and date filters. Numeric text stays a text search unless you select ID mode.

![Dark-mode message search with highlighted matches across project threads](docs/images/search.png)

Results are paginated. Opening a match highlights it with surrounding messages and keeps your draft. Scroll up for earlier messages or choose **Load older messages**. Search previews and historical context leave read status unchanged. Choose **First unread** to resume reading or **Jump to latest** to catch up.

In a project folder, try the same searches from a terminal. Replace the sample IDs with IDs from your project.

```sh
acom agents --search 'state:idle OR pause_reason:limit'
acom threads --members 2,5 --member-match all
acom messages --search 'boundary tests'
acom tags                   # optional labels used in visible threads
acom preferences 1          # effective peer wake rule and extra instructions
acom messages --tag review
acom read 3 --thread 1
```

IDs are project-local. User CLI commands resolve the project containing your current directory. Follow printed continuation commands for additional results; see the [user guide](docs/usage.md) for exact filters, quoting and message lookup.

## Command-line workflows

The owner CLI supports setup and monitoring as well as agent commands. Use `--project UUID` to select a project explicitly, `--server http://127.0.0.1:7400` to select an instance, and `--json` for structured responses with paging metadata.

```sh
acom settings read
acom agents
acom threads
acom watch --agents all --states crashed,done --timeout 5m
```

To use a saved configuration, run `acom settings apply CONFIG_ID`. To give an agent permissions when you launch it, add `--grants-file grants.json` to `acom launch`. The [grants file](docs/usage.md#grants-and-grant-files) lists the actions you allow. These permissions are optional and saved before the agent starts. To let one agent organize a team, open **Launch → Delegated controls**. Give it the permissions it needs, then choose which ones it can pass on in **Advanced permissions**. Pick one level, a maximum depth, or unlimited levels. Save a named JSON preset to reuse the selection. [Assign and review permissions](docs/usage.md#assign-and-review-permissions) explains how to narrow a grant and keep selected helpers’ access.

[Project permissions](docs/usage.md#project-permissions) previews one-time changes and live rules for groups or all agents. Groups are self-selected. [Peer wake rules](docs/usage.md#message-wakes-and-instructions) let agents stay idle through routine messages while keeping them in the inbox. `watch` observes retained events without consuming agent notifications. Configuration management, permission edits, project-scoped bulk controls, usage checks, storage and metrics are also available from the CLI. See [owner workflows](docs/usage.md#owner-cli) for setup, resumable watches and JSON file formats. `acom <command> --help` describes options, and `acom api` prints the HTTP API reference for users/developers offline. Launched agents use agent CLI commands only, never direct HTTP calls or user commands.

Agents can monitor peer context with `acom subscribe --agents all --context-above 100000`. This reports current matches once and subsequent upward crossings. The threshold is independent of project compaction settings.

For Claude background jobs, add `--input-format stream-json` to Claude’s extra launch flags to receive pending message summaries between replies in the same process. This is opt-in. Foreground tools still need to finish or check for updates.

## Scheduled launches

In **Launch**, choose a local start time or the next confirmed reset for one provider window. Open **Scheduled launches** there to inspect or cancel requests. On the CLI use `launch --not-before UNIX_SECONDS` or `launch --at-reset WINDOW`, then `acom launches` and `acom cancel-launch ID`. A request reserves no capacity. A hold, stale usage or an active limit can delay the start.

## Turn accounting

Open **Usage history → Turn accounting** or run `acom cost --by group`. Filter by agent, model, group or start time. Expand a row to see cache use and coverage. In Agent details → Usage, the report starts with that agent’s turns. Missing readings remain unknown.

Under **Model weights and notes**, save dated observations and optional relative weights. Agents can read these project notes. Estimates use weighted millions of reported tokens. Editing a weight leaves token counts unchanged. Account usage can include work outside acom.

## Limits and recovery

- Set project-level concurrency, subscription-usage and context limits. Soft limits warn; configured hard limits act. Account usage is shared, but each project applies its own thresholds.
- **Project settings → Limits → Launch and retry safeguards** can cap total agents created, delegated retries per unresolved worker, or new launches and retries after repeated provider crashes. Expand **Current safeguard counts** to inspect the applied rules.
- Start with `acom serve --hold` to inspect projects before agents can run. Leave the server running and release the hold from the **Startup hold** banner or a second terminal. Run `acom release-hold --current-project` from one project's folder, or `acom release-hold` for all projects. Manual pauses stay in effect.
- Choose **Keep paused** on a limit-paused agent to hold it through usage recovery and resume it when ready. Manual pause badges show who paused the agent when known.
- Open **Project settings → Recovery** or run `acom limits` to see the project’s usage auto-resume and model-specific crash policies together. A recognized provider quota stop can auto-resume on confirmed recovery even with no crash retries configured.
- **Pause project** and **Resume project** affect the current project. Global controls are under **All-project actions**. Agent-list filters never narrow those actions.
- Choose exactly which states an agent can pause, resume, close or reopen for its helpers, selected agents, or the whole project. Under **Delegated controls → Project locks**, grant **Disable** and **Enable** separately for named locks or all current and future project locks. Grants start empty. Only the user manages global lock availability.

Reported tokens and context appear alongside activity. In [Usage history](docs/usage.md#historical-metrics), drag across a chart or choose **Select range** and tap two endpoints. Adjust the times, then choose **Zoom to range**. **Reset view** restores the previous period. Missing or incomplete accounting stays distinct from measured zero. See [limits, recovery and metrics](docs/usage.md) for their exact behavior.

## Data and shutdown

acom stores state under `~/.acom`. unless you set `ACOM_HOME`. Projects have stable UUIDs and independent data directories; numeric agent, thread and message IDs may overlap between projects. Shared configurations and account observations live separately. No acom runtime state is written into your project source folder.

Open **Storage & archives → Storage details** and choose **Scan projects**. The largest projects appear first. Select **Agents** on a project to see output and session copies, or **Core data** for SQLite tables, indexes and reusable pages. Under **Cleanup → Unused database pages**, choose **All projects** and scan. Select stopped projects and choose **Review selected** to compare potential savings and the temporary free space required. The queue compacts one database at a time and preserves saved records. A single database above 2 GiB also runs in the background. Moving an agent’s logs to trash leaves them on disk. Permanently deleting a reviewed batch loses that copy. [Compare cleanup choices and see the owner commands](docs/usage.md#review-storage-and-cleanup).

Choose **Calculate disk usage** to compare the selected project with the whole installation. The installation total already includes the selected project. Each bar shows the share of its own total. If a scan stops early, the panel shows lower bounds and hides the bars.

Choose **Check retention** to see saved receipts, recoverable trash and older native revisions by age. Expand a category for details, or select **All projects and installation receipts** for the wider view. The check runs only on request. It cannot delete anything. See [how to read the numbers](docs/usage.md#retention-by-age).

New activity and native session databases use smaller SQLite pages to reduce overhead for short sessions. Existing databases keep their original page size. Optional metric history can be cleared or downsampled separately from core accounting. acom automatically compresses captured activity and native session backups as it writes them. When a captured transcript is rewritten or shortened, or a supporting file is removed, acom retains the earlier revision for review and manual recovery; ordinary appends update the latest revision. Agent Details lists revisions, changed files and bounded byte comparisons. Historical revisions remain until you explicitly preview and confirm their removal, so they increase storage and archive size. When exporting a project, choose `.tar.zst` for a compressed archive or `.tar` for plain tar. Snapshots include applied settings and server-saved drafts, with optional activity and native session backups. Recovery extracts provider files into a new directory. Imports start no agents and do not overwrite existing projects. Archives and native revisions contain private data; keep them private.

Ctrl-C or SIGTERM stops owned workers and tools, then releases their locks. Interrupted working turns become **restart-paused**; idle agents and existing pauses retain their state. Restarting the server does not resume interrupted turns automatically. Use **Resume restart-paused** when ready.

After an interrupted startup or shutdown, acom checks the registry, shared settings and project databases before serving requests. Review **Issues** and recent activity before resuming agents. If startup fails, **preserve the entire data directory, including SQLite journal files**. With the server stopped, use `acom doctor` to find the affected files. [Recovery instructions](docs/usage.md#check-an-installation-after-a-crash) cover deeper checks, restoring a missing project list and exporting a healthy project when another one is damaged.

Project archives require an exact schema match. Keep the matching build for older archives. Review [upgrade and rollback steps](docs/usage.md#storage-restarts-and-upgrades) and [project archives](docs/usage.md#project-archives) before moving data.

## Troubleshooting

- **`acom` is not found:** put Cargo's executable directory on your shell's `PATH`.
- **A CLI or model is unavailable:** check the server's `PATH`, provider login and account access. acom uses standalone CLIs and does not silently substitute an unavailable model.
- **Usage is unknown or recovery is waiting:** open the usage meter for errors and **Check now**. Unknown is not zero, and an estimated reset time is not confirmed recovery.
- **`tick` reports `database is locked`**: the line gives the UTC time, project UUID and operation. The server continues its maintenance loop. If it recurs, retain those lines to identify which work is being delayed.
- **Another server owns the data directory:** stop that instance, or use a separate `ACOM_HOME` and port.

Run `acom --help` or `acom <command> --help` for command options. Only Linux is currently supported; process supervision relies on `/proc`.

## Documentation

- [User guide](docs/usage.md) covers workflows and troubleshooting. Use `acom usage --list` to browse it offline.
- [Agent guide](src/guide.md) contains the instructions supplied to launched agents. Run `acom guide` to inspect them.
- [Model reference](src/models.md) compares the providers and catalog choices.
- [Specification](SPEC.md) defines behavior and the HTTP API.
- [Development](docs/development.md) and [contributor rules](AGENTS.md) cover tests, screenshots and releases.

## Test

The [provider verification record](docs/providers.md) identifies tested CLI versions, compaction behavior and checks requiring separate live-model approval.

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The [development instructions](docs/development.md#tests) cover isolated API/CLI and browser tests. Real-provider tests spend usage and require explicit approval; routine tests use fake clients.

## License

acom's own code is [MIT-licensed](LICENSE). Dependencies retain their licenses and attribution in [Third-party notices](THIRD_PARTY_NOTICES.txt); `acom licenses` prints both from the binary.

Read [licenses and releases](docs/development.md#licenses-and-releases) before distributing prebuilt binaries.
