use super::*;

pub(in crate::app) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS permission_delegations (
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 project INTEGER NOT NULL REFERENCES projects(id),
 recipient INTEGER NOT NULL REFERENCES agents(id),
 issuer INTEGER REFERENCES agents(id),
 source INTEGER REFERENCES permission_delegations(id) DEFERRABLE INITIALLY DEFERRED,
 grant TEXT NOT NULL,
 CHECK ((source IS NULL) = (issuer IS NULL)),
 CHECK (issuer IS NULL OR issuer <> recipient)
);
CREATE INDEX IF NOT EXISTS permission_delegations_received ON permission_delegations(recipient,id);
CREATE INDEX IF NOT EXISTS permission_delegations_issued ON permission_delegations(issuer,id);
CREATE INDEX IF NOT EXISTS permission_delegations_source ON permission_delegations(source,id) WHERE source IS NOT NULL;
CREATE INDEX IF NOT EXISTS permission_delegations_project ON permission_delegations(project,id) WHERE source IS NOT NULL;
";

const MAX_GRANT_BYTES: i64 = 512 * 1024;
const MAX_ISSUED_BYTES: i64 = 4 * 1024 * 1024;
const MAX_AGENT_BYTES: i64 = 512 * 1024;
const MAX_ISSUED: i64 = 4096;
const MAX_RECEIVED: i64 = 64;
const MAX_OUTGOING: i64 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DelegateAction {
    #[serde(rename = "delegate")]
    Delegate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "WireDepth", into = "WireDepth")]
pub enum Depth {
    Levels(u8),
    Unlimited,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(untagged)]
enum WireDepth {
    Levels(u8),
    Label(DepthLabel),
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum DepthLabel {
    Unlimited,
}

impl TryFrom<WireDepth> for Depth {
    type Error = &'static str;

    fn try_from(value: WireDepth) -> Result<Self, Self::Error> {
        match value {
            WireDepth::Levels(n @ 1..=64) => Ok(Self::Levels(n)),
            WireDepth::Label(DepthLabel::Unlimited) => Ok(Self::Unlimited),
            _ => Err("delegation depth must be 1–64 or unlimited"),
        }
    }
}

impl From<Depth> for WireDepth {
    fn from(depth: Depth) -> Self {
        match depth {
            Depth::Levels(n) => Self::Levels(n),
            Depth::Unlimited => Self::Label(DepthLabel::Unlimited),
        }
    }
}

impl Depth {
    fn covers(self, child: Self, strict: bool) -> bool {
        match (self, child) {
            (Self::Unlimited, _) => true,
            (Self::Levels(parent), Self::Levels(child)) => {
                child < parent || !strict && child == parent
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Value")]
pub struct Authority {
    pub action: DelegateAction,
    pub grant: Value,
    pub depth: Depth,
}

impl TryFrom<Value> for Authority {
    type Error = String;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            action: DelegateAction,
            grant: Value,
            depth: Depth,
        }

        if !value.is_object() {
            return Err("delegation authority must be an object".into());
        }
        let Fields {
            action,
            grant,
            depth,
        } = serde_json::from_value(value).map_err(|error| error.to_string())?;
        let authority = Self {
            action,
            grant,
            depth,
        };
        authority.plain().map_err(|error| error.1)?;
        Ok(authority)
    }
}

impl Authority {
    fn plain(&self) -> R<PermissionGrant> {
        if !self.grant.is_object() {
            return Err(bad(
                "a delegation authority must contain one plain grant object",
            ));
        }
        if self.grant["action"] == "delegate" {
            return Err(bad("a delegation authority must contain one plain grant"));
        }
        PermissionGrant::deserialize(&self.grant).map_err(|error| {
            bad(format!(
                "invalid grant inside delegation authority: {error}"
            ))
        })
    }
}

pub(in crate::app) fn normalize_authority(
    db: &Connection,
    _recipient: i64,
    project: i64,
    authority: &mut Authority,
) -> R<()> {
    Depth::try_from(WireDepth::from(authority.depth)).map_err(bad)?;
    // The eventual holder can grant someone else control over the holder.
    // Only the recipient of a plain control grant is subject to the self-target check.
    let rules = normalize_rules(db, 0, project, vec![authority.plain()?])?;
    authority.grant = json!(&rules[0]);
    Ok(())
}

fn selected_covers(db: &Connection, parent: &[i64], child: &[i64]) -> R<bool> {
    if child.iter().all(|id| parent.contains(id)) {
        return Ok(true);
    }
    // An explicitly selected worker remains covered by its original selection after replacement.
    Ok(db.query_row(
        "WITH parents(id) AS MATERIALIZED (SELECT value FROM json_each(?1))
         SELECT NOT EXISTS(
           SELECT 1 FROM json_each(?2) child
           WHERE child.value NOT IN (SELECT id FROM parents)
             AND NOT EXISTS(SELECT 1 FROM control_lineage
                            WHERE agent=child.value AND ancestor IN (SELECT id FROM parents))
         )",
        params![json!(parent).to_string(), json!(child).to_string()],
        |row| row.get(0),
    )?)
}

fn scope_covers(db: &Connection, parent: &LifecycleGrant, child: &LifecycleGrant) -> R<bool> {
    match (parent.scope.as_str(), child.scope.as_str()) {
        ("self", "self") | ("launched", "launched") => Ok(true),
        ("project", "project" | "launched" | "selected") => Ok(true),
        ("selected", "selected") => selected_covers(
            db,
            parent.agents.as_deref().unwrap_or_default(),
            child.agents.as_deref().unwrap_or_default(),
        ),
        _ => Ok(false),
    }
}

fn plain_covers(db: &Connection, parent: &PermissionGrant, child: &PermissionGrant) -> R<bool> {
    match (parent, child) {
        (PermissionGrant::Lifecycle(parent), PermissionGrant::Lifecycle(child)) => {
            Ok(parent.action == child.action
                && child
                    .states
                    .iter()
                    .all(|state| parent.states.contains(state))
                && preferences::covers_limits(parent.limits.as_ref(), child.limits.as_ref())
                && scope_covers(db, parent, child)?)
        }
        (
            PermissionGrant::Lock(LockGrant::Project { action: a }),
            PermissionGrant::Lock(
                LockGrant::Project { action: b } | LockGrant::Selected { action: b, .. },
            ),
        ) => Ok(a == b),
        (
            PermissionGrant::Lock(LockGrant::Selected {
                action: a,
                locks: parent,
            }),
            PermissionGrant::Lock(LockGrant::Selected {
                action: b,
                locks: child,
            }),
        ) => Ok(a == b && child.iter().all(|name| parent.contains(name))),
        _ => Ok(false),
    }
}

fn authority_covers(
    db: &Connection,
    parent: &Authority,
    child: &Authority,
    strict: bool,
) -> R<bool> {
    Ok(parent.depth.covers(child.depth, strict)
        && plain_covers(db, &parent.plain()?, &child.plain()?)?)
}

fn permits(db: &Connection, source: &PermissionGrant, grant: &PermissionGrant) -> R<bool> {
    let PermissionGrant::Delegate(source) = source else {
        return Ok(false);
    };
    match grant {
        PermissionGrant::Delegate(grant) => authority_covers(db, source, grant, true),
        grant => plain_covers(db, &source.plain()?, grant),
    }
}

#[derive(Clone, Debug, Serialize)]
struct Entry {
    id: i64,
    #[serde(skip)]
    project: i64,
    recipient: i64,
    issuer: Option<i64>,
    source: Option<i64>,
    grant: PermissionGrant,
}

fn read_entries(db: &Connection, clause: &str, params: impl rusqlite::Params) -> R<Vec<Entry>> {
    // Each caller supplies a fixed predicate and bound. Suppress oversized archive values
    // before SQLite copies them into a Rust string.
    let mut query = db.prepare_cached(&format!(
        "SELECT id,project,recipient,issuer,source,
                CASE WHEN length(CAST(grant AS BLOB))<={MAX_GRANT_BYTES} THEN grant END
         FROM permission_delegations WHERE {clause}"
    ))?;
    let mut rows = query.query(params)?;
    let mut entries = vec![];
    while let Some(row) = rows.next()? {
        let raw: Option<String> = row.get(5)?;
        let raw = raw.ok_or_else(|| bad("delegation grant exceeds 512 KiB"))?;
        entries.push(Entry {
            id: row.get(0)?,
            project: row.get(1)?,
            recipient: row.get(2)?,
            issuer: row.get(3)?,
            source: row.get(4)?,
            grant: serde_json::from_value(crate::server::parse_json(&raw)?)
                .map_err(|error| bad(format!("invalid saved delegation grant: {error}")))?,
        });
    }
    Ok(entries)
}

fn roots(db: &Connection, id: i64) -> R<Vec<Entry>> {
    read_entries(
        db,
        "recipient=?1 AND source IS NULL ORDER BY id LIMIT 65",
        [id],
    )
}

fn received(db: &Connection, id: i64) -> R<Vec<Entry>> {
    read_entries(
        db,
        "recipient=?1 AND source IS NOT NULL ORDER BY id LIMIT 65",
        [id],
    )
}

fn outgoing(db: &Connection, id: i64) -> R<Vec<Entry>> {
    read_entries(db, "issuer=?1 ORDER BY id LIMIT 257", [id])
}

fn insert(
    db: &Connection,
    project: i64,
    recipient: i64,
    issuer: Option<i64>,
    source: Option<i64>,
    grant: &PermissionGrant,
) -> R<i64> {
    db.execute(
        "INSERT INTO permission_delegations(project,recipient,issuer,source,grant)
         VALUES(?1,?2,?3,?4,?5)",
        params![project, recipient, issuer, source, json!(grant).to_string()],
    )?;
    Ok(db.last_insert_rowid())
}

fn insert_root(st: &St, project: i64, recipient: i64, grant: &PermissionGrant, by: &str) -> R<i64> {
    let id = insert(&st.db, project, recipient, None, None, grant)?;
    st.event(
        project,
        Some(recipient),
        None,
        "agent.delegation-authorized",
        by,
        json!({ "id":id,"recipient":recipient,"grant":grant }),
    )?;
    Ok(id)
}

fn require_transaction(st: &St) -> R<()> {
    if st.db.is_autocommit() {
        return Err(Fail(500, "delegation writes require a transaction".into()));
    }
    Ok(())
}

pub(in crate::app) fn sync_initial(st: &St, recipient: i64, rules: &[PermissionGrant]) -> R<()> {
    let project = st.agent(recipient)?.project;
    for rule in rules {
        if matches!(rule, PermissionGrant::Delegate(_)) {
            require_transaction(st)?;
            insert_root(st, project, recipient, rule, "user")?;
        }
    }
    Ok(())
}

pub(in crate::app) fn inherit(st: &St, old: i64, new: i64) -> R<()> {
    let involved: bool = st.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM permission_delegations WHERE issuer=?1 OR recipient=?1)",
        [old],
        |row| row.get(0),
    )?;
    if !involved {
        return Ok(());
    }
    require_transaction(st)?;
    let received = st.db.execute(
        "UPDATE permission_delegations SET recipient=?2 WHERE recipient=?1",
        [old, new],
    )?;
    let issued = st.db.execute(
        "UPDATE permission_delegations SET issuer=?2 WHERE issuer=?1",
        [old, new],
    )?;
    st.event(
        st.agent(new)?.project,
        Some(new),
        None,
        "agent.delegation-transferred",
        "acom",
        json!({"predecessor":old,"received":received,"issued":issued}),
    )
}

pub(in crate::app) fn effective_issued(st: &St, recipient: i64) -> R<Vec<PermissionGrant>> {
    Ok(received(&st.db, recipient)?
        .into_iter()
        .map(|entry| entry.grant)
        .collect())
}

// Resolve a shared source once per read or issue. Owner edits can move branches
// between requests, so the results must stay local to this operation.
fn with_root(db: &Connection, entry: &Entry, by_source: &mut HashMap<i64, i64>) -> R<Value> {
    let source = entry.source.unwrap_or(entry.id);
    let root = if let Some(&id) = by_source.get(&source) {
        id
    } else {
        let id = db
            .prepare_cached(
                "WITH RECURSIVE path(id,source) AS (
                   SELECT id,source FROM permission_delegations WHERE id=?1
                   UNION
                   SELECT grants.id,grants.source FROM permission_delegations grants
                   JOIN path ON grants.id=path.source
                 )
                 SELECT id FROM path WHERE source IS NULL",
            )?
            .query_row([source], |row| row.get(0))?;
        by_source.insert(source, id);
        id
    };
    let mut result = json!(entry);
    result["root"] = json!(root);
    Ok(result)
}

pub(in crate::app) fn permissions(st: &St, recipient: i64) -> R<Value> {
    let mut by_source = HashMap::new();
    let mut incoming = vec![];
    let mut issued = vec![];
    for entry in received(&st.db, recipient)? {
        incoming.push(with_root(&st.db, &entry, &mut by_source)?);
    }
    for entry in outgoing(&st.db, recipient)? {
        issued.push(with_root(&st.db, &entry, &mut by_source)?);
    }
    Ok(json!({"authorities":roots(&st.db, recipient)?,"issued":issued,"received":incoming}))
}

fn active_issuer(st: &St, issuer: i64, initial: bool) -> R<Agent> {
    if issuer <= 0 {
        return Err(denied("delegation requires an agent issuer"));
    }
    let agent = st.agent(issuer)?;
    if !(agent.state == "working" || initial && agent.state == "idle")
        || st.shutting_down
        || st.stopping_agents.contains(&issuer)
        || st.procs.get(&issuer).is_some_and(|proc| proc.stopping)
    {
        return Err(denied(
            "only a current working agent can issue or withdraw grants",
        ));
    }
    Ok(agent)
}

fn denied(message: &str) -> Fail {
    Fail(403, message.into())
}

fn direct_helper(db: &Connection, issuer: i64, recipient: i64) -> R<bool> {
    // A replacement's launcher can be its own predecessor. Only the original
    // worker's launch creates a helper relationship.
    Ok(db.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM agents a
           WHERE a.id=coalesce((SELECT min(ancestor) FROM control_lineage WHERE agent=?2),?2)
             AND a.launched_by < a.id
             AND (a.launched_by=?1 OR EXISTS(
               SELECT 1 FROM control_lineage WHERE agent=?1 AND ancestor=a.launched_by
             ))
         )",
        params![issuer, recipient],
        |row| row.get(0),
    )?)
}

fn check_recipient(st: &St, issuer: &Agent, target: i64) -> R<()> {
    let recipient = st.agent(target)?;
    if target == issuer.id
        || issuer.project != recipient.project
        || recipient.state == "replaced"
        || !direct_helper(&st.db, issuer.id, target)?
    {
        return Err(denied(
            "grants may be issued only to the agent's own direct helpers",
        ));
    }
    Ok(())
}

#[derive(Default)]
struct Budget {
    records: i64,
    bytes: i64,
}

impl Budget {
    fn read(db: &Connection, clause: &str, id: i64) -> R<Self> {
        Ok(db.query_row(
            &format!(
                "SELECT count(*),coalesce(sum(bytes),0) FROM (
                   SELECT length(CAST(grant AS BLOB)) AS bytes
                   FROM permission_delegations WHERE {clause} LIMIT {MAX_ISSUED}+1
                 )"
            ),
            [id],
            |row| {
                Ok(Self {
                    records: row.get(0)?,
                    bytes: row.get(1)?,
                })
            },
        )?)
    }

    fn fits(&self, count: i64, bytes: i64) -> bool {
        self.records <= count && self.bytes <= bytes
    }

    fn add(&mut self, grant: &PermissionGrant) {
        self.records += 1;
        self.bytes += json!(grant).to_string().len() as i64;
    }
}

struct Issue {
    grant: PermissionGrant,
    source: i64,
    existing: Option<i64>,
}

fn plan_issue(
    st: &St,
    issuer: i64,
    target: i64,
    rules: Vec<PermissionGrant>,
    initial: bool,
) -> R<(i64, Vec<Issue>)> {
    let issuer = active_issuer(st, issuer, initial)?;
    check_recipient(st, &issuer, target)?;
    let existing = received(&st.db, target)?;
    let rules = normalize_rules(&st.db, target, issuer.project, rules)?;
    if rules.is_empty() {
        return Err(bad("supply at least one grant to issue"));
    }
    let mut sources = roots(&st.db, issuer.id)?;
    sources.extend(received(&st.db, issuer.id)?);
    let mut issues = Vec::with_capacity(rules.len());
    let mut additional = Budget::default();
    for grant in rules {
        // Identical requests against the same logical helper reuse their existing receipt.
        if let Some(previous) = existing
            .iter()
            .find(|entry| entry.issuer == Some(issuer.id) && entry.grant == grant)
        {
            issues.push(Issue {
                grant,
                source: previous.source.unwrap(),
                existing: Some(previous.id),
            });
            continue;
        }
        let mut chosen = None;
        for source in &sources {
            if permits(&st.db, &source.grant, &grant)? {
                chosen = Some(source.id);
                break;
            }
        }
        let Some(source) = chosen else {
            return Err(denied("no delegation authority covers a requested grant"));
        };
        additional.add(&grant);
        issues.push(Issue {
            grant,
            source,
            existing: None,
        });
    }
    if additional.records > 0 {
        let target_budget = Budget::read(&st.db, "recipient=?1 AND source IS NOT NULL", target)?;
        let issuer_budget = Budget::read(&st.db, "issuer=?1", issuer.id)?;
        let project_budget =
            Budget::read(&st.db, "project=?1 AND source IS NOT NULL", issuer.project)?;
        if !target_budget.fits(
            MAX_RECEIVED - additional.records,
            MAX_AGENT_BYTES - additional.bytes,
        ) || !issuer_budget.fits(
            MAX_OUTGOING - additional.records,
            MAX_AGENT_BYTES - additional.bytes,
        ) || !project_budget.fits(
            MAX_ISSUED - additional.records,
            MAX_ISSUED_BYTES - additional.bytes,
        ) {
            return Err(conflict("delegated grant storage limit reached"));
        }
    }
    Ok((issuer.project, issues))
}

pub(in crate::app) fn issue(
    st: &St,
    issuer: i64,
    target: i64,
    rules: Vec<PermissionGrant>,
    initial: bool,
    by: &str,
) -> R<Value> {
    require_transaction(st)?;
    let (project, issues) = plan_issue(st, issuer, target, rules, initial)?;
    let mut by_source = HashMap::new();
    let mut ids = vec![];
    let mut changed = false;
    for issue in issues {
        if let Some(id) = issue.existing {
            ids.push(id);
            continue;
        }
        let id = insert(
            &st.db,
            project,
            target,
            Some(issuer),
            Some(issue.source),
            &issue.grant,
        )?;
        let entry = Entry {
            id,
            project,
            recipient: target,
            issuer: Some(issuer),
            source: Some(issue.source),
            grant: issue.grant,
        };
        st.event(
            project,
            Some(target),
            None,
            "agent.delegation-issued",
            by,
            with_root(&st.db, &entry, &mut by_source)?,
        )?;
        ids.push(id);
        changed = true;
    }
    if changed {
        st.notify_change(
            target,
            "An agent issued you delegated controls. Read acom permissions.",
            "next",
        )?;
    }
    let mut items = vec![];
    for entry in received(&st.db, target)? {
        if ids.contains(&entry.id) {
            items.push(with_root(&st.db, &entry, &mut by_source)?);
        }
    }
    Ok(json!({"agent":target,"issued":items,"changed":changed}))
}

fn project_issues(db: &Connection, project: i64) -> R<Vec<Entry>> {
    if !Budget::read(db, "project=?1 AND source IS NOT NULL", project)?
        .fits(MAX_ISSUED, MAX_ISSUED_BYTES)
    {
        return Err(bad("project exceeds delegated grant storage limits"));
    }
    read_entries(
        db,
        "project=?1 AND source IS NOT NULL ORDER BY id",
        [project],
    )
}

fn descendants(
    entries: &[Entry],
    seeds: impl IntoIterator<Item = i64>,
    stop: &BTreeSet<i64>,
) -> BTreeSet<i64> {
    let mut children = HashMap::<i64, Vec<i64>>::new();
    for entry in entries {
        if let Some(source) = entry.source {
            children.entry(source).or_default().push(entry.id);
        }
    }
    let mut seen = BTreeSet::new();
    let mut pending: Vec<_> = seeds.into_iter().collect();
    while let Some(id) = pending.pop() {
        if stop.contains(&id) || !seen.insert(id) {
            continue;
        }
        if let Some(children) = children.get(&id) {
            pending.extend(children);
        }
    }
    seen
}

fn delete_entries(db: &Connection, ids: &BTreeSet<i64>) -> R<()> {
    if !ids.is_empty() {
        db.execute(
            "DELETE FROM permission_delegations WHERE id IN (SELECT value FROM json_each(?1))",
            [json!(ids).to_string()],
        )?;
    }
    Ok(())
}

fn notify_recipients(st: &St, recipients: BTreeSet<i64>, notify: bool) -> R<()> {
    for recipient in recipients {
        st.notify_change(
            recipient,
            "The sources of your delegated controls changed. Read acom permissions.",
            if notify { "wake" } else { "next" },
        )?;
    }
    Ok(())
}

pub(in crate::app) fn withdraw(st: &St, actor: i64, id: i64, by: &str) -> R<Value> {
    require_transaction(st)?;
    let actor = if actor == 0 {
        None
    } else {
        Some(active_issuer(st, actor, false)?)
    };
    let Some(root) = read_entries(&st.db, "id=?1 AND source IS NOT NULL", [id])?.pop() else {
        return Err(not_found("no such issued grant"));
    };
    if let Some(actor) = actor
        && (Some(actor.id) != root.issuer || actor.project != root.project)
    {
        return Err(denied(
            "only the current issuer or owner can withdraw this grant",
        ));
    }
    let entries = project_issues(&st.db, root.project)?;
    let removed = descendants(&entries, [id], &BTreeSet::new());
    let mut recipients = BTreeSet::new();
    for entry in entries.iter().filter(|entry| removed.contains(&entry.id)) {
        recipients.insert(entry.recipient);
        st.event(
            entry.project,
            Some(entry.recipient),
            None,
            "agent.delegation-withdrawn",
            by,
            json!({"entry":entry,"withdrawal":id}),
        )?;
    }
    delete_entries(&st.db, &removed)?;
    notify_recipients(st, recipients, false)?;
    Ok(json!({"id":id,"withdrawn":removed}))
}

pub(in crate::app) fn direct_version(
    st: &St,
    id: i64,
    current: &[PermissionGrant],
    namespace: &str,
) -> R<String> {
    let project = st.agent(id)?.project;
    let sources: Vec<i64> = roots(&st.db, id)?
        .into_iter()
        .map(|entry| entry.id)
        .collect();
    Ok(fingerprint((
        namespace,
        project,
        id,
        json!(current).to_string(),
        sources,
    )))
}

pub(in crate::app) struct OwnerEdit<'a> {
    pub id: i64,
    pub rules: Vec<PermissionGrant>,
    pub keep: &'a [i64],
    pub namespace: &'a str,
    pub notify: bool,
}

#[derive(Serialize)]
struct Reparent {
    id: i64,
    recipient: i64,
    source: i64,
    grant_index: usize,
}

struct OwnerPlan {
    project: i64,
    direct: Vec<PermissionGrant>,
    preserved: BTreeMap<i64, Vec<PermissionGrant>>,
    affected: Vec<Entry>,
    removed: BTreeSet<i64>,
    new_roots: Vec<usize>,
    reparented: Vec<Reparent>,
    keep: BTreeSet<i64>,
    current_version: String,
    preview: Value,
}

fn add_preserved(rules: &mut Vec<PermissionGrant>, rule: &PermissionGrant) {
    if rules.contains(rule) {
        return;
    }
    // Direct lock permissions use one grant per action. Joining selected names
    // or keeping project scope preserves both independent owner choices.
    if let PermissionGrant::Lock(LockGrant::Project { action } | LockGrant::Selected { action, .. }) =
        rule
        && let Some(current) = rules.iter_mut().find(|current| match current {
            PermissionGrant::Lock(
                LockGrant::Project { action: a } | LockGrant::Selected { action: a, .. },
            ) => a == action,
            _ => false,
        })
    {
        match (current, rule) {
            (PermissionGrant::Lock(LockGrant::Project { .. }), _) => {}
            (
                PermissionGrant::Lock(LockGrant::Selected { locks, .. }),
                PermissionGrant::Lock(LockGrant::Selected { locks: other, .. }),
            ) => {
                locks.extend(other.iter().cloned());
                locks.sort();
                locks.dedup();
            }
            (current, _) => *current = rule.clone(),
        }
        return;
    }
    rules.push(rule.clone());
}

fn preserve_direct(
    st: &St,
    recipient: i64,
    project: i64,
    mut rules: Vec<PermissionGrant>,
    extra: &[PermissionGrant],
) -> R<Vec<PermissionGrant>> {
    for grant in extra {
        add_preserved(&mut rules, grant);
    }
    normalize_rules(&st.db, recipient, project, rules)
}

fn retained(db: &Connection, available: &[PermissionGrant], needed: &PermissionGrant) -> R<bool> {
    for source in available {
        let covered = if let (PermissionGrant::Delegate(parent), PermissionGrant::Delegate(child)) =
            (source, needed)
        {
            authority_covers(db, parent, child, false)?
        } else {
            plain_covers(db, source, needed)?
        };
        if covered {
            return Ok(true);
        }
    }
    match needed {
        PermissionGrant::Lifecycle(needed) => {
            // Different sources may cover distinct states or selected workers.
            for state in &needed.states {
                let mut applicable = false;
                let mut targets = BTreeSet::new();
                for source in available {
                    let PermissionGrant::Lifecycle(source) = source else {
                        continue;
                    };
                    if source.action != needed.action
                        || !source.states.contains(state)
                        || !preferences::covers_limits(
                            source.limits.as_ref(),
                            needed.limits.as_ref(),
                        )
                    {
                        continue;
                    }
                    if scope_covers(db, source, needed)? {
                        applicable = true;
                        break;
                    }
                    if let ("selected", "selected") = (source.scope.as_str(), needed.scope.as_str())
                        && let Some(ids) = &source.agents
                    {
                        targets.extend(ids.iter().copied());
                    }
                }
                if !applicable
                    && (needed.scope != "selected"
                        || !selected_covers(
                            db,
                            &targets.into_iter().collect::<Vec<_>>(),
                            needed.agents.as_deref().unwrap_or_default(),
                        )?)
                {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        PermissionGrant::Lock(LockGrant::Selected { action, locks }) => {
            let available: HashSet<&str> = available
                .iter()
                .filter_map(|entry| match entry {
                    PermissionGrant::Lock(LockGrant::Selected {
                        action: candidate,
                        locks,
                    }) if action == candidate => Some(locks),
                    _ => None,
                })
                .flatten()
                .map(String::as_str)
                .collect();
            Ok(locks.iter().all(|name| available.contains(name.as_str())))
        }
        _ => Ok(false),
    }
}

fn owner_plan(st: &St, edit: &OwnerEdit<'_>) -> R<OwnerPlan> {
    let owner = st.agent(edit.id)?;
    if owner.state == "replaced" {
        return Err(conflict("a replaced agent cannot receive permissions"));
    }
    if edit.keep.len() as i64 > MAX_ISSUED || edit.keep.iter().any(|id| *id <= 0) {
        return Err(bad("keep must contain positive issued grant IDs"));
    }
    let keep: BTreeSet<i64> = edit.keep.iter().copied().collect();
    if keep.len() != edit.keep.len() {
        return Err(bad("keep contains duplicate issued grant IDs"));
    }
    let before = grants(st, edit.id)?;
    let rules = normalize_rules(&st.db, edit.id, owner.project, edit.rules.clone())?;
    let current_version = direct_version(st, edit.id, &before, edit.namespace)?;
    let roots = roots(&st.db, edit.id)?;
    let mut new_roots = vec![];
    for (index, rule) in rules.iter().enumerate() {
        if matches!(rule, PermissionGrant::Delegate(_))
            && !roots.iter().any(|entry| &entry.grant == rule)
        {
            new_roots.push(index);
        }
    }
    let mut reparented = vec![];
    let mut retire_seeds = vec![];
    let retiring: BTreeMap<i64, &Entry> = roots
        .iter()
        .filter(|entry| !rules.contains(&entry.grant))
        .map(|entry| (entry.id, entry))
        .collect();
    let entries = if retiring.is_empty() {
        vec![]
    } else {
        project_issues(&st.db, owner.project)?
    };
    for entry in &entries {
        let source = entry.source.unwrap();
        let Some(root) = retiring.get(&source) else {
            continue;
        };
        let PermissionGrant::Delegate(old) = &root.grant else {
            return Err(Fail(500, "delegation root lacks issuing authority".into()));
        };
        let mut replacement = None;
        for &index in &new_roots {
            let PermissionGrant::Delegate(new) = &rules[index] else {
                unreachable!()
            };
            if authority_covers(&st.db, old, new, false)?
                && permits(&st.db, &rules[index], &entry.grant)?
            {
                replacement = Some(index);
                break;
            }
        }
        if let Some(grant_index) = replacement {
            reparented.push(Reparent {
                id: entry.id,
                recipient: entry.recipient,
                source,
                grant_index,
            });
        } else {
            retire_seeds.push(entry.id);
        }
    }
    let affected_ids = descendants(&entries, retire_seeds.iter().copied(), &BTreeSet::new());
    if !keep.is_subset(&affected_ids) {
        return Err(conflict(
            "keep contains a grant outside the affected branches",
        ));
    }
    let revoked = descendants(&entries, retire_seeds, &keep);
    let mut removed = revoked.clone();
    removed.extend(retiring.keys().copied());
    let mut preserved = BTreeMap::<i64, Vec<PermissionGrant>>::new();
    let mut affected = vec![];
    for entry in entries
        .iter()
        .filter(|entry| affected_ids.contains(&entry.id))
    {
        if keep.contains(&entry.id) {
            preserved
                .entry(entry.recipient)
                .or_default()
                .push(entry.grant.clone());
            if !matches!(entry.grant, PermissionGrant::Delegate(_)) {
                removed.insert(entry.id);
            }
        }
        affected.push(entry.clone());
    }
    let mut sources_by_recipient = HashMap::<i64, Vec<&Entry>>::new();
    for entry in &entries {
        if !removed.contains(&entry.id) {
            sources_by_recipient
                .entry(entry.recipient)
                .or_default()
                .push(entry);
        }
    }
    let mut affected_by_recipient = BTreeMap::<i64, Vec<&Entry>>::new();
    for entry in &affected {
        affected_by_recipient
            .entry(entry.recipient)
            .or_default()
            .push(entry);
    }
    let mut preview_rows = BTreeMap::new();
    let mut preserved_versions = BTreeMap::new();
    let mut live_rules = None;
    for (recipient, affected) in affected_by_recipient {
        let mut available = grants(st, recipient)?;
        if let Some(extra) = preserved.get(&recipient) {
            let before = fingerprint(json!(&available).to_string());
            available = preserve_direct(st, recipient, owner.project, available, extra)?;
            preserved_versions.insert(
                recipient,
                (before, fingerprint(json!(&available).to_string())),
            );
        }
        if let Some(entries) = sources_by_recipient.get(&recipient) {
            available.extend(entries.iter().map(|entry| entry.grant.clone()));
        }
        let mut live_loaded = false;
        for entry in affected {
            let mut is_retained = retained(&st.db, &available, &entry.grant)?;
            if !is_retained && !live_loaded && !matches!(entry.grant, PermissionGrant::Delegate(_))
            {
                if live_rules.is_none() {
                    live_rules = Some(bulk::live_rules(&st.db, owner.project)?);
                }
                let agent = st.agent(recipient)?;
                for (_, rule) in live_rules.as_ref().unwrap() {
                    if rule.matches(st, &agent)? {
                        available.extend(bulk::for_recipient(&rule.grants, recipient));
                    }
                }
                live_loaded = true;
                is_retained = retained(&st.db, &available, &entry.grant)?;
            }
            let mut row = json!(entry);
            row["retained"] = json!(is_retained);
            row["kept"] = json!(keep.contains(&entry.id));
            row["revoked"] = json!(revoked.contains(&entry.id));
            preview_rows.insert(entry.id, row);
        }
    }
    let preview_rows: Vec<Value> = preview_rows.into_values().collect();
    let mut preview = json!({
        "agent":edit.id,
        "grants":rules,
        "keep":keep,
        "affected":preview_rows,
        "reparented":reparented
    });
    let version = fingerprint((
        "delegation-preview",
        &current_version,
        edit.notify,
        preview.to_string(),
        preserved_versions,
    ));
    preview["version"] = json!(version);
    Ok(OwnerPlan {
        project: owner.project,
        direct: rules,
        preserved,
        affected,
        removed,
        new_roots,
        reparented,
        keep,
        current_version,
        preview,
    })
}

pub(in crate::app) fn preview_owner_edit(st: &St, edit: &OwnerEdit<'_>) -> R<Value> {
    Ok(owner_plan(st, edit)?.preview)
}

pub(in crate::app) fn apply_owner_edit(
    st: &St,
    edit: &OwnerEdit<'_>,
    expected: Option<&str>,
    by: &str,
) -> R<Value> {
    require_transaction(st)?;
    let mut plan = owner_plan(st, edit)?;
    let needs_preview = !plan.affected.is_empty() || !plan.reparented.is_empty();
    if !(expected.is_some_and(|version| plan.preview["version"] == version)
        || !needs_preview && expected.is_none_or(|version| plan.current_version == version))
    {
        return Err(conflict(
            "delegated permissions or their affected branches changed; refresh the preview",
        ));
    }
    let mut notified = BTreeSet::new();
    if grants(st, edit.id)? != plan.direct {
        bulk::write_direct(st, edit.id, &plan.direct, by, edit.notify)?;
        notified.insert(edit.id);
    }
    for (recipient, extra) in &plan.preserved {
        let before = grants(st, *recipient)?;
        let after = preserve_direct(st, *recipient, plan.project, before.clone(), extra)?;
        if before != after {
            bulk::write_direct(st, *recipient, &after, by, edit.notify)?;
            notified.insert(*recipient);
        }
    }

    let mut new_sources = HashMap::new();
    for index in plan.new_roots {
        let grant = &plan.direct[index];
        let id = insert_root(st, plan.project, edit.id, grant, by)?;
        new_sources.insert(index, id);
    }
    let mut recipients = BTreeSet::new();
    for move_ in plan.reparented {
        let source = new_sources[&move_.grant_index];
        st.db.execute(
            "UPDATE permission_delegations SET source=?2 WHERE id=?1",
            params![move_.id, source],
        )?;
        recipients.insert(move_.recipient);
        st.event(
            plan.project,
            Some(move_.recipient),
            None,
            "agent.delegation-reparented",
            by,
            json!({"id":move_.id,"previous_source":move_.source,"source":source}),
        )?;
    }
    for entry in &plan.affected {
        if plan.keep.contains(&entry.id) {
            let mut direct_source = None;
            if matches!(entry.grant, PermissionGrant::Delegate(_)) {
                if let Some(root) = roots(&st.db, entry.recipient)?
                    .into_iter()
                    .find(|root| root.grant == entry.grant)
                {
                    st.db.execute(
                        "UPDATE permission_delegations SET source=?2 WHERE source=?1",
                        params![entry.id, root.id],
                    )?;
                    plan.removed.insert(entry.id);
                    direct_source = Some(root.id);
                } else {
                    st.db.execute(
                        "UPDATE permission_delegations SET issuer=NULL,source=NULL WHERE id=?1",
                        [entry.id],
                    )?;
                    direct_source = Some(entry.id);
                }
            }
            recipients.insert(entry.recipient);
            st.event(
                plan.project,
                Some(entry.recipient),
                None,
                "agent.delegation-preserved",
                by,
                json!({"entry":entry,"direct_source":direct_source}),
            )?;
        } else if plan.removed.contains(&entry.id) {
            recipients.insert(entry.recipient);
            st.event(
                plan.project,
                Some(entry.recipient),
                None,
                "agent.delegation-withdrawn",
                by,
                json!({"entry":entry,"owner_edit":edit.id}),
            )?;
        }
    }
    delete_entries(&st.db, &plan.removed)?;
    recipients.retain(|recipient| !notified.contains(recipient));
    notify_recipients(st, recipients, edit.notify)?;
    plan.preview["preview_version"] = plan.preview["version"].clone();
    plan.preview["version"] = json!(direct_version(st, edit.id, &plan.direct, edit.namespace)?);
    Ok(plan.preview)
}

pub(in crate::app) fn validate_archive(db: &Connection) -> R<()> {
    let invalid: bool = db.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM permission_delegations d
            LEFT JOIN agents recipient ON recipient.id=d.recipient
            LEFT JOIN agents issuer ON issuer.id=d.issuer
            LEFT JOIN permission_delegations source ON source.id=d.source
            WHERE d.id<=0 OR recipient.project IS NOT d.project OR recipient.state='replaced'
              OR (d.issuer IS NULL)<>(d.source IS NULL)
              OR (d.issuer IS NOT NULL AND (
                d.issuer=d.recipient OR issuer.project IS NOT d.project OR issuer.state='replaced'
                OR source.project IS NOT d.project OR source.recipient IS NOT d.issuer
              ))
         )",
        [],
        |row| row.get(0),
    )?;
    if invalid {
        return Err(bad(
            "archive contains invalid delegation participants or source links",
        ));
    }

    // Check both directions: a direct issuing grant needs its root, and a root
    // cannot authorize anything absent from the owner's direct grants.
    let mut direct = db.prepare(
        "SELECT agent, grants FROM control_grants
         WHERE EXISTS(SELECT 1 FROM json_each(grants) WHERE json_extract(value,'$.action')='delegate')
            OR EXISTS(SELECT 1 FROM permission_delegations WHERE recipient=agent AND source IS NULL)",
    )?;
    let mut saved = direct.query([])?;
    while let Some(row) = saved.next()? {
        let id: i64 = row.get(0)?;
        let raw: String = row.get(1)?;
        let direct: Vec<PermissionGrant> = serde_json::from_value(crate::server::parse_json(&raw)?)
            .map_err(|_| bad("invalid archive direct grants"))?;
        let expected: Vec<_> = direct
            .iter()
            .filter(|rule| matches!(rule, PermissionGrant::Delegate(_)))
            .collect();
        let actual = roots(db, id)?;
        if expected.len() != actual.len()
            || expected
                .iter()
                .any(|grant| actual.iter().filter(|entry| &&entry.grant == grant).count() != 1)
        {
            return Err(bad("archive delegation roots differ from the owner grants"));
        }
    }
    let orphan_root = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM permission_delegations d
         WHERE d.source IS NULL AND NOT EXISTS(SELECT 1 FROM control_grants WHERE agent=d.recipient))",
        [],
        |row| row.get::<_, bool>(0),
    )?;
    if orphan_root {
        return Err(bad("archive delegation root has no owner grant"));
    }

    let mut projects =
        db.prepare("SELECT DISTINCT project FROM permission_delegations WHERE source IS NOT NULL")?;
    let mut projects = projects.query([])?;
    while let Some(row) = projects.next()? {
        let project: i64 = row.get(0)?;
        let entries = project_issues(db, project)?;
        let by_id: HashMap<i64, &Entry> = entries.iter().map(|entry| (entry.id, entry)).collect();
        let mut root_ids = BTreeSet::new();
        let mut issuers = HashMap::<i64, Budget>::new();
        let mut recipients = HashMap::<i64, Budget>::new();
        let mut identities = BTreeSet::new();
        for entry in &entries {
            let issuer = entry.issuer.unwrap();
            let source_id = entry.source.unwrap();
            let root;
            let source = if let Some(source) = by_id.get(&source_id) {
                *source
            } else {
                root = read_entries(db, "id=?1 AND source IS NULL", [source_id])?
                    .pop()
                    .ok_or_else(|| bad("archive delegation lacks an issuing source"))?;
                root_ids.insert(root.id);
                &root
            };
            let logical_helper = direct_helper(db, issuer, entry.recipient)?;
            let checked = normalize_rules(db, entry.recipient, project, vec![entry.grant.clone()])?;
            if !logical_helper
                || checked[0] != entry.grant
                || !permits(db, &source.grant, &entry.grant)?
                || !identities.insert((issuer, entry.recipient, json!(entry.grant).to_string()))
            {
                return Err(bad(
                    "archive contains a grant outside its delegation source",
                ));
            }
            let budget = issuers.entry(issuer).or_default();
            budget.add(&entry.grant);
            if !budget.fits(MAX_OUTGOING, MAX_AGENT_BYTES) {
                return Err(bad(
                    "archive exceeds an issuer's delegated grant storage limit",
                ));
            }
            let budget = recipients.entry(entry.recipient).or_default();
            budget.add(&entry.grant);
            if !budget.fits(MAX_RECEIVED, MAX_AGENT_BYTES) {
                return Err(bad(
                    "archive exceeds a recipient's delegated grant storage limit",
                ));
            }
        }
        let expected = entries.len() + root_ids.len();
        if descendants(&entries, root_ids, &BTreeSet::new()).len() != expected {
            return Err(bad(
                "archive contains a delegation cycle or a branch without an owner source",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
