use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS prompt_rules (
 project INTEGER PRIMARY KEY REFERENCES projects(id), rules TEXT NOT NULL);";

pub const COMPACT: &str = "[acom] Normal output appears in Recent activity. Send the complete reply, including any requested details, with acom send in the original thread. Run acom guide as needed.";
const RULE_LIMIT: usize = 128;
const INTERRUPTED: &str = "Commands may be partial. Unsaved work may be lost. Don't wait for old tools or monitors. Check outputs and external jobs before retrying. Previous locks released. Reacquire required locks before protected work.";

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Occasion {
    Launch,
    Wake,
    Resume,
    Compact,
}

impl Occasion {
    pub fn parse(value: &str) -> R<Self> {
        serde_json::from_value(json!(value))
            .map_err(|_| bad("occasion must be launch, wake, resume or compact"))
    }
    fn addition(self, prompts: &Prompts) -> &str {
        match self {
            Self::Launch => &prompts.launch,
            Self::Wake => &prompts.wake,
            Self::Resume => &prompts.resume,
            Self::Compact => &prompts.compact,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum Audience {
    Group { name: String },
    Agents { ids: Vec<i64> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptRule {
    occasions: Vec<Occasion>,
    audience: Audience,
    text: String,
}

fn stored(db: &Connection, project: i64) -> R<String> {
    Ok(db
        .query_row(
            "SELECT rules FROM prompt_rules WHERE project=?1",
            [project],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or_else(|| "[]".into()))
}

fn decode(data: &str) -> R<Vec<PromptRule>> {
    serde_json::from_str(data).map_err(|e| bad(format!("invalid prompt rules: {e}")))
}

pub(super) fn validate_occasions(values: &[Occasion]) -> R<()> {
    if values.is_empty()
        || values.len() > 4
        || values
            .iter()
            .enumerate()
            .any(|(i, v)| values[..i].contains(v))
    {
        return Err(bad("choose one or more distinct guidance occasions"));
    }
    Ok(())
}

fn validate(db: &Connection, project: i64, rules: &[PromptRule]) -> R<String> {
    let data = serde_json::to_string(rules).map_err(|e| bad(e.to_string()))?;
    if rules.len() > RULE_LIMIT || data.len() > 524288 {
        return Err(bad(format!(
            "project guidance is limited to {RULE_LIMIT} rules and 512 KiB"
        )));
    }
    let mut group_bytes = BTreeMap::new();
    let mut agent_bytes = BTreeMap::new();
    let mut lookup = db.prepare("SELECT coalesce((SELECT min(ancestor) FROM control_lineage WHERE agent=a.id), a.id) FROM agents a WHERE a.project=?1 AND a.id=?2")?;
    for r in rules {
        if r.text.trim().is_empty() || r.text.len() > 20000 {
            return Err(bad("each guidance rule needs 1–20000 bytes of text"));
        }
        validate_occasions(&r.occasions)?;
        let size = if r.occasions.contains(&Occasion::Compact) {
            r.text.len() + 2
        } else {
            0
        };
        match &r.audience {
            Audience::Group { name } => {
                if name.trim().is_empty() {
                    return Err(bad("group must be a nonempty name"));
                }
                *group_bytes.entry(name).or_insert(0) += size;
            }
            Audience::Agents { ids } => {
                let distinct: BTreeSet<_> = ids.iter().collect();
                if ids.is_empty() || ids.len() > 200 || distinct.len() != ids.len() {
                    return Err(bad("choose 1–200 distinct project agents"));
                }
                let mut workers = BTreeSet::new();
                for id in ids {
                    let root = lookup
                        .query_row(params![project, id], |r| r.get::<_, i64>(0))
                        .optional()?
                        .ok_or_else(|| bad(format!("agent {id} is not in this project")))?;
                    workers.insert(root);
                }
                for worker in workers {
                    *agent_bytes.entry(worker).or_insert(0) += size;
                }
            }
        }
    }
    // Group may change on any turn. A true successor keeps its oldest selected ancestor's chain.
    if group_bytes.values().max().unwrap_or(&0) + agent_bytes.values().max().unwrap_or(&0) > 5500 {
        return Err(bad(
            "after-compaction rules matching one worker and group must fit in 5500 bytes, including separators",
        ));
    }
    Ok(data)
}

pub(super) fn validate_archive(db: &Connection) -> R<()> {
    let mut stmt=db.prepare("SELECT project,CASE WHEN length(CAST(rules AS BLOB))<=524288 THEN rules END FROM prompt_rules")?;
    let entries = stmt.query_map([], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))
    })?;
    for row in entries {
        let (project, data) = row?;
        validate(
            db,
            project,
            &decode(&data.ok_or_else(|| bad("archive prompt rules exceed 512 KiB"))?)?,
        )?;
    }
    Ok(())
}

fn lineage(st: &St, id: i64) -> R<BTreeSet<i64>> {
    let mut out = BTreeSet::from([id]);
    let mut statement = st
        .db
        .prepare("SELECT ancestor FROM control_lineage WHERE agent=?1")?;
    for result in statement.query_map([id], |r| r.get(0))? {
        out.insert(result?);
    }
    Ok(out)
}

#[derive(Serialize)]
struct Addition {
    source: String,
    text: String,
}

fn additions(
    st: &St,
    project: i64,
    agent: Option<&Agent>,
    occasion: Occasion,
    alongside_launch: bool,
) -> R<Vec<Addition>> {
    let settings = st.settings_for(Some(project));
    let mut result = vec![Addition {
        source: "Configuration".into(),
        text: occasion.addition(&settings.prompts).to_string(),
    }];
    if let Some(a) = agent {
        let rules = decode(&stored(&st.db, project)?)?;
        if !rules.is_empty() {
            let ancestors = lineage(st, a.id)?;
            let mut selected = Vec::new();
            for (index, r) in rules.into_iter().enumerate().filter(|(_, r)| {
                r.occasions.contains(&occasion)
                    && !(alongside_launch && r.occasions.contains(&Occasion::Launch))
            }) {
                match r.audience {
                    Audience::Group { name } if a.grp.as_ref() == Some(&name) => {
                        result.push(Addition {
                            source: format!("Group {name} · rule {}", index + 1),
                            text: r.text,
                        })
                    }
                    Audience::Agents { ids } if ids.iter().any(|id| ancestors.contains(id)) => {
                        selected.push(Addition {
                            source: format!("Selected agents · rule {}", index + 1),
                            text: r.text,
                        })
                    }
                    _ => {}
                }
            }
            result.extend(selected);
        }
        if let Some((source, text)) = preferences::addition(st, a.id, occasion, alongside_launch)? {
            result.push(Addition {
                source: source.clone(),
                text: format!("[{source}] {text}"),
            });
        }
    }
    result.retain(|s| !s.text.trim().is_empty());
    Ok(result)
}

fn with_additions(mut base: String, additions: Vec<Addition>) -> String {
    if !additions.is_empty() {
        if !base.is_empty() {
            base.push_str("\n\n");
        }
        base.push_str("## Guidance\n\n");
        base.push_str(
            &additions
                .iter()
                .map(|a| a.text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n"),
        );
    }
    base
}

pub(super) fn compose(st: &St, id: i64, occasion: Occasion, base: String) -> R<String> {
    let a = st.agent(id)?;
    // A fresh conversation gets a full launch briefing alongside its wake or resume.
    let alongside_launch = fresh_session(st, id, occasion)?;
    Ok(with_additions(
        base,
        additions(st, a.project, Some(&a), occasion, alongside_launch)?,
    ))
}

fn fresh_session(st: &St, id: i64, occasion: Occasion) -> R<bool> {
    Ok(matches!(occasion, Occasion::Resume | Occasion::Wake)
        && st.db.query_row(
            "SELECT session_started=0 OR session_id IS NULL FROM agents WHERE id=?1",
            [id],
            |r| r.get::<_, bool>(0),
        )?)
}

fn launch_text(st: &St, project: i64, a: Option<&Agent>) -> R<String> {
    let identity = if let Some(a) = a {
        let group = a
            .grp
            .as_ref()
            .map(|g| format!(", group \"{g}\""))
            .unwrap_or_default();
        let (project, path) = st.project(project)?;
        format!(
            "You are agent {} (\"{}\"{group}) in project \"{project}\" ({path}), launched by {} through acom, running {} / {} / effort {}.",
            a.id,
            a.name,
            who(a.launched_by),
            a.harness,
            a.model,
            a.effort
        )
    } else {
        "[Agent identity, name and group, project, launcher, provider, model and effort at launch]"
            .into()
    };
    Ok(format!(
        "{identity}\n\n{GUIDE}\n## Limits and rules right now\n\n{}\n\n## Your task\n\n{}",
        st.limits_text(Some(project))?,
        a.map(|a| a.task.as_str()).unwrap_or("[Assigned task]")
    ))
}

pub(super) fn interruption(when: &str, cause: &str, resumed: &str) -> String {
    format!("[acom] Previous turn interrupted{when}: {cause}. Resumed at {resumed}.\n{INTERRUPTED}")
}

pub(crate) fn continued(prompt: &str, configuration: &str, limits: &str) -> String {
    format!(
        "{prompt}\n\n## Running configuration\n\n{configuration}\n\n## Limits and rules right now\n\n{limits}"
    )
}

impl App {
    pub fn briefing(&self, st: &St, id: i64) -> R<String> {
        let a = st.agent(id)?;
        Ok(with_additions(
            launch_text(st, a.project, Some(&a))?,
            additions(st, a.project, Some(&a), Occasion::Launch, false)?,
        ))
    }

    pub fn compaction_guidance(&self, id: i64) -> R<String> {
        compose(&self.lock(), id, Occasion::Compact, COMPACT.into())
    }

    pub fn guidance_preview(
        &self,
        project: i64,
        agent: Option<i64>,
        occasion: Occasion,
    ) -> R<Value> {
        let st = self.lock();
        st.project(project)?;
        let agent = agent.map(|id| st.agent(id)).transpose()?;
        let a = agent.as_ref();
        if a.is_some_and(|a| a.project != project) {
            return Err(bad("agent is not in this project"));
        }
        let alongside_launch = a
            .map(|a| fresh_session(&st, a.id, occasion))
            .transpose()?
            .unwrap_or(false);
        let launch = if alongside_launch {
            launch_text(&st, project, a)?
        } else {
            String::new()
        };
        let base = match occasion {
            Occasion::Launch => launch_text(&st, project, a)?,
            Occasion::Compact => COMPACT.into(),
            Occasion::Wake => launch,
            Occasion::Resume => format!(
                "{launch}\n{}",
                interruption(
                    " at [interruption time]",
                    "[recorded reason]",
                    "[resume time]"
                )
            ),
        };
        let mut extras = if alongside_launch {
            additions(&st, project, a, Occasion::Launch, false)?
        } else {
            Vec::new()
        };
        extras.extend(additions(&st, project, a, occasion, alongside_launch)?);
        let mut text = base;
        if occasion != Occasion::Compact {
            text.push_str("\n[Pending updates and current coordination summary, when present]");
            if matches!(occasion, Occasion::Wake | Occasion::Resume) && !alongside_launch {
                let config = a
                    .map(|a| format!("{} / {} / effort {}", a.harness, a.model, a.effort))
                    .unwrap_or_else(|| "[Current provider / model / effort]".into());
                text = continued(&text, &config, &st.limits_text(Some(project))?);
            }
        }
        Ok(json!({"builtin":text.trim(),"additions":extras}))
    }

    pub fn prompt_rules(&self, project: i64) -> R<Value> {
        let st = self.lock();
        st.project(project)?;
        let data = stored(&st.db, project)?;
        let rules = decode(&data)?;
        let selected: BTreeSet<i64> = rules
            .iter()
            .filter_map(|r| match &r.audience {
                Audience::Agents { ids } => Some(ids.as_slice()),
                _ => None,
            })
            .flatten()
            .copied()
            .collect();
        let mut chains: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
        let mut agent_states: BTreeMap<i64, String> = BTreeMap::new();
        if !selected.is_empty() {
            let selected_json = json!(selected).to_string();
            let mut selected_stmt = st.db.prepare(
                "SELECT id,state FROM agents
                 WHERE project=?1 AND id IN (SELECT value FROM json_each(?2))",
            )?;
            for row in selected_stmt.query_map(params![project, selected_json], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })? {
                let (id, state) = row?;
                agent_states.insert(id, state);
            }
            let mut stmt = st.db.prepare(
                "SELECT l.ancestor,l.agent,a.state FROM control_lineage l
                 JOIN agents a ON a.id=l.agent
                 WHERE a.project=?1 AND l.ancestor IN (SELECT value FROM json_each(?2))
                 ORDER BY l.agent",
            )?;
            for row in stmt.query_map(params![project, selected_json], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })? {
                let (ancestor, successor, state) = row?;
                chains.entry(ancestor).or_default().push(successor);
                agent_states.insert(successor, state);
            }
        }
        let rule_count = rules.len();
        Ok(
            json!({"rules":rules,"version":fingerprint(data),"successors":chains,"agent_states":agent_states,"rule_count":rule_count,"rule_limit":RULE_LIMIT}),
        )
    }

    pub fn set_prompt_rules(&self, project: i64, expected: &str, rules: Vec<PromptRule>) -> R<()> {
        let mut st = self.lock();
        st.project(project)?;
        st.atomic(|st| {
            if fingerprint(stored(&st.db, project)?) != expected {
                return Err(conflict(
                    "project guidance changed; reopen the editor before saving",
                ));
            }
            write(st, project, &rules)
        })
    }
}

fn write(st: &St, project: i64, rules: &[PromptRule]) -> R<()> {
    let data = validate(&st.db, project, rules)?;
    st.db.execute("INSERT INTO prompt_rules(project,rules) VALUES(?1,?2) ON CONFLICT(project) DO UPDATE SET rules=excluded.rules",params![project,data])?;
    st.log(Some(project), "user", "updated project prompt guidance")?;
    Ok(())
}

pub(super) fn at_launch(st: &St, id: i64, text: String) -> R<()> {
    let project = st.agent(id)?.project;
    let mut rules = decode(&stored(&st.db, project)?)?;
    rules.push(PromptRule {
        occasions: vec![Occasion::Launch],
        audience: Audience::Agents { ids: vec![id] },
        text,
    });
    write(st, project, &rules)
}
