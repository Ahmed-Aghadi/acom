# State-machine map

This is a maintenance map of acom's interacting state machines, not a second behavioral specification. [SPEC](../SPEC.md) defines the contracts. Follow the named functions and their tests when changing a transition; a single `state` column rarely describes the whole operation.

The audit approach was inspired by [Find implicit state machines](https://kevin-wiki.vercel.app/wiki/agent-prompts/find-implicit-state-machines): identify stored state, transitions, executors and failure exits. Pure parsers, formatting and query compilation are not separate machines here.

## Workers and coordination

| Machine | State and transitions | Executor and critical boundary |
| --- | --- | --- |
| Agent lifecycle | `working`, `idle`, `done`, `paused`, `closed`, `crashed`, `replaced`, plus `rest`, `done_req`, pause reason and queued wake | [Lifecycle controls](../src/app.rs), [launch and exit](../src/app/launch.rs) and [background processing](../src/app/monitor.rs) coordinate `turn_ended`, `maybe_wake`, `drain_wakes` and `tick`. A saved lifecycle label does not prove the old process has stopped. |
| Turn startup | Durable first-start attempt → prepared child → committed turn → activated worker; failure → rollback and reap | [run.rs](../src/run.rs): `prepare_turn`, `PreparedTurn::drop`, `activate_turn`. Feed the task only after commit; rollback includes memberships and notification cursors. |
| Scheduled launch | Validated request → queued → assigned → started, failed or interrupted. A queue entry may fail before assignment. Cancellation applies only while queued. | [scheduled.rs](../src/app/scheduled.rs) pins model and effort, rechecks the launcher, limits and grant sources, and commits assignment before spawning. Missing authority can fail the request without creating a worker. |
| Background input | Replying → result with running job → waiting → next summary or close | [input.rs](../src/run/input.rs) shares the hook and wait cursors. Each later Claude init starts a fresh accounting segment after a result. |
| Process cleanup | Running → stopping → reaped/drained → cleanup committed | `StopTools`, `cleanup_ended_turn`, `finish_stop`. Process identity and owned descendants matter, not PID alone. New turns and lock release wait for cleanup. |
| Failure classification | Diagnostic, terminal failure and completion evidence → final outcome | Harness parsers, `Proc::failure_detail`, stream draining and `turn_ended`. A recovered transport diagnostic must not override completion; explicit terminal failures remain failures. |
| Continuation | Saved request → blocked or attempted → started/canceled | `configure_agent`, `continue_queued`, `failed_followup`. Only one pending instruction; ambiguous attempted starts are not replayed after restart. |
| Replacement and retries | Handoff pending → ownership committed → successor queued/started; crashes advance configured retry counters | `commit_handoff`, `commit_replacement`, `start_pending`, `retry_crashed`. Transfer memberships/authority atomically; successor startup failure does not restore the predecessor. |
| Crash safeguards | First failure opens a worker incident. A permanent replacement carries the incident and its delegated retry allowance. A successful turn closes it. | [safeguards.rs](../src/app/safeguards.rs). Lifetime creation, rolling failures and unresolved workers are separate counts. Quota pauses leave crash counts unchanged. |
| Shutdown/restart | Running server → stopping → owned tools stopped; interrupted working agents → restart-paused | `Workspace::shutdown`, `App::shutdown`, startup reconciliation. Existing pauses and idle states are distinct from interrupted turns. |
| Lock lease and queue | Enabled/disabled is independent of the lease. Disable cancels queued claims and preserves the holder until release or expiry. | `acquire`, `expire_locks`, `release_lock`, `finish_stop`. Recheck turn identity after waiting; stopping workers retain reservations until cleanup. [Cross-project leases](../src/app/shared_locks.rs) serialize claims in shared storage. The holder’s engine drives expiry and release, and eligible projects replay availability notifications. Project access edits retain the holder and cancel only the removed projects’ queued claims and lock watches. |
| Thread participation | Member ↔ absent, live-filter exclusions, transferable owner, access policy and open/closed posting state | [Thread methods](../src/app/threads.rs) and SQL triggers in `app.rs`. State/group changes update live membership in the same transaction; membership alone does not wake an idle agent. |
| Message handling | Saved message; separate notification cursor, read position and work mark | `send`, inbox/read/mark methods and delivery helpers. Receipts distinguish a notification from a full-body fetch. Each is independent of the work mark. The recipient set follows historical membership intervals. |
| Notification delivery | Pending sources → immutable receipt → acknowledged receipt | [Notification delivery](../src/app/notifications.rs), wait/hook delivery paths, `update_deliveries`. Issued receipts survive retries; truncated sources must remain pending. |
| Deferred/persistent watches | Active → resolved/canceled; persistent cursor → queued updates → delivered | [subscriptions.rs](../src/app/subscriptions.rs): registration, `process`, `enqueue`, `take`. Once-only waits resolve once, while persistent subscriptions retain later crossings. Events cannot override paused/finished lifecycle states. |
| Shared-event replay | Account/configuration journal → project cursor and local effects | [accounts.rs](../src/app/accounts.rs). Advance cursors with local effects atomically; bounded catch-up barriers prevent creating agents against stale rules. |
| Bulk permissions | Preview → checked application → direct use grants or live source | [bulk.rs](../src/app/controls/bulk.rs) binds the review to the recipient set. Authorization resolves live membership at mutation. Use an individual edit to replace direct grants on a holder of issuing authority. |
| Delegated authority | Owner root → checked issuance → audited grant → withdrawal or owner retention | [delegation.rs](../src/app/controls/delegation.rs) records one covering source per grant. It commits issuance at launch with agent creation, or later under the issuer's working identity. Preview and apply bind the direct version, affected branches and retention choices. A true replacement transfers both ends of grant relationships without changing IDs or sources. |
| Delegated controls | Request → mutation-time check → audited result | [controls.rs](../src/app/controls.rs) rechecks grants, target state and caller turn after blocking work. Project lock toggles check the action and scope in the mutation transaction. |
| Agent preferences | Versioned read → authorized edit → saved value and audit → matching prompt or peer wake decision | [preferences.rs](../src/app/preferences.rs) checks project policy, owner precedence and a complete grant per field. Self edits require an active turn and generate no notice. Wake rules apply to subsequent sends. Guidance is read when composing a matching prompt. |

## Usage, storage and settings

| Machine | State and transitions | Executor and critical boundary |
| --- | --- | --- |
| Account checks | Due → reserved → provider request → saved result or cleanup → due again | [usage.rs](../src/usage.rs): `schedule`, `complete`, `finish`. Reservations and actual workers must agree; failed observations retain prior evidence. |
| Limit response | Below threshold → soft warning or hard pause; observed recovery → notice/eligible resume | `soft_usage_notices`, `check_usage`, `quota_ready`, `resume_limited`. A manual hold removes the agent from auto-resume eligibility. Confirm recovery from observed usage. Provider interruptions and crash retries have separate paths. |
| Token accounting | Unknown/provisional observations → final or partial totals, across sessions and turns | [tokens.rs](../src/app/tokens.rs). Deduplicate cumulative evidence and preserve missing fields; final accounting does not mean successful task completion. |
| Agent activity | Output received → frames and index committed → details available | [activity.rs](../src/activity.rs). Frame and index writes share one transaction. A cursor identifies its journal. Clearing the journal invalidates that cursor. |
| Native backups | Live checkpoint → latest revision or verified change with retained history → recovery or explicit pruning | [Capture](../src/native_backup.rs) and [revision storage](../src/native_backup/versioned.rs). A changing source rolls back the checkpoint. Recovery reads one snapshot and verifies chunks before publishing. Pruning checks its preview token inside the deleting transaction. |
| Operational issues | Observed → open ↔ acknowledged → resolved on confirmed recovery | [Journal](../src/issues.rs). Repeated observations update a group. Review checks the version. Native changes reference retained evidence after commit. Diagnostic failure cannot reverse a completed action. |
| Overview polling | Initial registry generation → selected workspace and counts → current or retry | [View counters](../src/app/views.rs) and [workspace reads](../src/server/workspace_api.rs). Compare all collection dependencies before returning unchanged. |
| Optional metric capture | Dirty source generation → pending sample/checkpoint → recorded generation | [metric_history.rs](../src/app/metric_history.rs), [metrics.rs](../src/metrics.rs). Old acknowledgements cannot clear newer changes; optional-store failure must not block core accounting. |
| History maintenance | Selection/preview → transactional clear/downsample → revised cursors | Metrics maintenance methods. Preserve latest evidence and uncertainty; deleting chart history must not recreate it on an unchanged sample. |
| Configuration | Default, custom or shared selection; revisioned edits → committed rules and affected-project events | Settings methods and [globals.rs](../src/app/globals.rs). Default is immutable; installation settings and project configuration have different scope. |
| Prompt guidance | Apply saved additions at launch, wake, resume, or a provider compaction. | [guidance.rs](../src/app/guidance.rs). Resolve the current group and selected-agent replacement lineage when building the prompt. A preview leaves delivery cursors untouched. |
| Installation startup | Exclusive lock → running marker → database checks → serving → clean stop | [Recovery](../src/workspace/recovery.rs) and [startup](../src/workspace.rs). An interrupted start triggers additional checks. The registry and its recovery metadata change together. Offline checks use the same lock. Rebuilding a missing registry holds all agent starts. |
| Database compaction | Review → confirmation → verified copy → publication or cancellation | [Compaction](../src/storage/compact.rs) and [queue](../src/storage/compact/jobs.rs). Recheck eligibility before publishing. The in-memory queue does not resume on restart. Remove only verified scratch files after validating the live database. |
| Project publication/removal | Reserved/staged directory → registered project; registered → removal intent → trash → registry removal | [workspace.rs](../src/workspace.rs), [workspace/portable.rs](../src/workspace/portable.rs), [archive.rs](../src/archive.rs). Filesystem and database transitions need explicit recovery; published operations must not be reported as safely retryable failures. |
| Import normalization | Untrusted archive → validated staging → normalized inactive state → publication | [app/portable.rs](../src/app/portable.rs). Import does not resurrect processes, locks or pending launches; imported metric origins stay distinct. |

## Browser state

These live primarily in [ui.html](../src/ui.html). The browser is a separate state owner even though it polls the same database.

| Machine | Transitions and guard |
| --- | --- |
| Polling, paging and details | Loading → current/stale/error. Project, subject, request generation and collection revision must all match before applying results. A stale collection retains its last view while paging restarts. |
| Conversation navigation | Closed/latest/historical context; loading older/newer messages; unread boundary. Only visible live reading acknowledges messages, and refresh preserves the reader's position. |
| Draft synchronization | Local edit → pending CAS save → saved/conflict/blocked. Per-thread versions and request generations protect edits across tabs, navigation and late responses. See also [drafts.rs](../src/app/drafts.rs). |
| Outgoing messages | Local pending → saved and reconciled, or failed/uncertain. Pending state is scoped to project/thread; polling and send responses must converge on one message. |
| Editors and dialogs | Baseline → dirty → submitting → applied/conflict/error. Closing/reopening, project switches and subsequent edits invalidate old responses without discarding newer drafts. |
| Permission drafts and review | Project-scoped draft → optional preset load → reviewed changes → apply/conflict. Preset validation leaves grants unchanged. Changing the selection or retention choices requires a fresh preview before applying the reviewed changes. |
| Charts and maintenance | Selected scope/range → loading → current result; explicit maintenance changes history revision | [charts.js](../src/charts.js). Late results cannot cross scope changes. |
| Storage/archive controls | Idle → preview/operation → receipt/error | [project-data.js](../src/project-data.js). Capture scope before asynchronous work; changing projects must not redirect the operation or its result. |

## Audit findings and regression coverage

Two orphaned usage-check reservations were reproduced and fixed:

- Reserving one provider and then failing to reserve another previously returned before starting any workers. The earlier reservation remained busy forever. The batch now commits or rolls back together.
- A completed provider request whose result and fallback writes both failed previously exited with its reservation still busy. Cleanup now remains responsible until storage recovers or shutdown begins, without fetching again or refreshing the old observation's timestamp.

The regressions inject database failures before worker dispatch and at completion, then test storage recovery and shutdown. Other transitions have existing coverage in the Rust tests beside their implementation and the fake-provider suites: [process cleanup](../tests/process-cleanup.cjs), [subscriptions](../tests/subscriptions.cjs), [failure reporting](../tests/failure-reporting.cjs), [pagination](../tests/pagination.cjs), [UI](../tests/ui.cjs) and [project data](../tests/project-data.cjs).

For future changes, test both the successful transition and failure immediately before/after its commit boundary. Identify who retries, who cancels and what survives restart. This map and finite regression tests are not a proof of every possible interleaving or real provider behavior.
