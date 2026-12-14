use super::*;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Audience {
    All,
    Group { name: String },
    Selected { ids: Vec<i64> },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rule {
    recipients: Audience,
    #[serde(default)]
    exclude: Vec<i64>,
    pub(super) grants: Vec<PermissionGrant>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "lowercase", deny_unknown_fields)]
enum Change {
    Add { rule: Rule },
    Replace { rule: Rule },
    Revoke { rule: Rule },
    Live { rule: Rule },
    Remove { id: i64 },
}

impl Rule {
    fn validate(&mut self, db: &Connection, project: i64, live: bool) -> R<()> {
        let mut recipients = vec![];
        match &mut self.recipients {
            Audience::Selected { ids: chosen } => {
                if live {
                    return Err(bad("live permissions require a group or all agents"));
                }
                ids(chosen)?;
                recipients.extend(chosen.iter().copied());
            }
            Audience::Group { name } if name.trim().is_empty() || name.len() > 256 => {
                return Err(bad("choose a group name of 1–256 bytes"));
            }
            _ => {}
        }
        if !self.exclude.is_empty() {
            ids(&mut self.exclude)?;
            recipients.extend(&self.exclude);
        }
        for id in recipients {
            if !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM agents WHERE id=?1 AND project=?2)",
                params![id, project],
                |r| r.get::<_, bool>(0),
            )? {
                return Err(bad(format!("unknown agent {id} in this project")));
            }
        }
        self.grants = normalize_rules(db, 0, project, std::mem::take(&mut self.grants))?;
        if self
            .grants
            .iter()
            .any(|g| matches!(g, PermissionGrant::Delegate(_)))
        {
            return Err(bad("grant delegation authority to an individual agent"));
        }
        if self.grants.is_empty() || json!(self).to_string().len() > 32768 {
            return Err(bad("choose grants fitting in 32 KiB"));
        }
        Ok(())
    }

    pub(super) fn matches(&self, st: &St, a: &Agent) -> R<bool> {
        self.matches_parts(st, a.id, a.grp.as_ref(), a.state == "replaced")
    }

    fn matches_parts(&self, st: &St, id: i64, grp: Option<&String>, replaced: bool) -> R<bool> {
        let included = match &self.recipients {
            Audience::All => true,
            Audience::Group { name } => grp == Some(name),
            Audience::Selected { ids } => ids.contains(&id),
        };
        Ok(included && !replaced && (self.exclude.is_empty() || !selected(st, &self.exclude, id)?))
    }
}

pub(super) fn live_rules(db: &Connection, project: i64) -> R<Vec<(i64, Rule)>> {
    let mut result = vec![];
    let mut s=db.prepare_cached("SELECT id,CASE WHEN length(CAST(rule AS BLOB))<=32768 THEN rule END FROM permission_rules WHERE project=?1 ORDER BY id LIMIT 65")?;
    let mut entries = s.query([project])?;
    while let Some(row) = entries.next()? {
        if result.len() >= 64 {
            return Err(bad("at most 64 live permission rules"));
        }
        let body: String = row.get(1)?;
        result.push((
            row.get(0)?,
            serde_json::from_value(crate::server::parse_json(&body)?)
                .map_err(|_| bad("invalid live permission rule"))?,
        ));
    }
    Ok(result)
}

pub(super) fn validate_archive(db: &Connection) -> R<()> {
    for (_, mut rule) in live_rules(db, 1)? {
        rule.validate(db, 1, true)?;
    }
    Ok(())
}

pub(super) fn for_recipient(rules: &[PermissionGrant], id: i64) -> Vec<PermissionGrant> {
    rules
        .iter()
        .cloned()
        .filter_map(|mut rule| {
            if let PermissionGrant::Lifecycle(grant) = &mut rule
                && let Some(targets) = &mut grant.agents
            {
                targets.retain(|t| *t != id);
                if targets.is_empty() {
                    return None;
                }
            }
            Some(rule)
        })
        .collect()
}

pub(super) fn sources(st: &St, id: i64) -> R<Vec<Value>> {
    let a = st.agent(id)?;
    let mut sources = vec![];
    for (key, rule) in live_rules(&st.db, a.project)? {
        if rule.matches(st, &a)? {
            sources.push(json!({"id":key,"recipients":rule.recipients,"grants":for_recipient(&rule.grants,id)}));
        }
    }
    Ok(sources)
}

pub(super) fn effective(st: &St, id: i64) -> R<Vec<PermissionGrant>> {
    let a = st.agent(id)?;
    if a.state == "replaced" {
        return Ok(vec![]);
    }
    let mut result = grants(st, id)?;
    result.extend(delegation::effective_issued(st, id)?);
    for (_, rule) in live_rules(&st.db, a.project)? {
        if rule.matches(st, &a)? {
            result.extend(for_recipient(&rule.grants, id));
        }
    }
    Ok(result)
}

fn update_direct(
    before: &[PermissionGrant],
    change: &Change,
    rules: Vec<PermissionGrant>,
) -> Vec<PermissionGrant> {
    match change {
        Change::Replace { .. } => rules,
        Change::Add { .. } => {
            let mut after = before.to_vec();
            for rule in rules {
                if !after.contains(&rule) {
                    after.push(rule);
                }
            }
            after
        }
        Change::Revoke { .. } => {
            let mut after = before.to_vec();
            for rule in rules {
                after.retain_mut(|current| match (current, &rule) {
                    (PermissionGrant::Lifecycle(old), PermissionGrant::Lifecycle(remove))
                        if old.action == remove.action
                            && old.scope == remove.scope
                            && old.agents == remove.agents
                            && old.limits == remove.limits =>
                    {
                        old.states.retain(|s| !remove.states.contains(s));
                        !old.states.is_empty()
                    }
                    (
                        PermissionGrant::Lock(LockGrant::Selected { action, locks }),
                        PermissionGrant::Lock(LockGrant::Selected {
                            action: other,
                            locks: remove,
                        }),
                    ) if action == other => {
                        locks.retain(|l| !remove.contains(l));
                        !locks.is_empty()
                    }
                    (old, remove) => old != remove,
                });
            }
            after
        }
        _ => before.to_vec(),
    }
}

pub(super) fn write_direct(
    st: &St,
    id: i64,
    rules: &[PermissionGrant],
    by: &str,
    notify: bool,
) -> R<()> {
    if rules.is_empty() {
        st.db
            .execute("DELETE FROM control_grants WHERE agent=?1", [id])?;
    } else {
        st.db.execute(
            "INSERT OR REPLACE INTO control_grants VALUES(?1,?2)",
            params![id, json!(rules).to_string()],
        )?;
    }
    st.event(
        st.agent(id)?.project,
        Some(id),
        None,
        "agent.permissions",
        by,
        json!({"grants":rules}),
    )?;
    st.log_for(id, by, &format!("updated agent {id} delegated permissions"))?;
    notice(st, id, notify)
}

fn notice(st: &St, id: i64, notify: bool) -> R<()> {
    st.notify_change(
        id,
        "The user changed your delegated controls. Read acom permissions.",
        if notify { "wake" } else { "next" },
    )
}

impl App {
    pub fn permission_rules(&self) -> R<Value> {
        let st = self.lock();
        let list = live_rules(&st.db, 1)?
            .into_iter()
            .map(|(id, rule)| json!({"id":id,"rule":rule}))
            .collect::<Vec<_>>();
        Ok(json!({"items":list}))
    }

    pub fn change_permissions(
        &self,
        input: &Value,
        notify: bool,
        expected: Option<&str>,
        after: i64,
        limit: usize,
    ) -> R<Value> {
        let change: Change = serde_json::from_value(input.clone())
            .map_err(|e| bad(format!("invalid permission change: {e}")))?;
        let mut st = self.lock();
        let result = st.atomic(|st| {
            let live = live_rules(&st.db, 1)?;
            let persistent = matches!(change, Change::Live { .. } | Change::Remove { .. });
            let mut rule = match &change {
                Change::Add { rule } | Change::Replace { rule } | Change::Revoke { rule } => rule.clone(),
                Change::Live { rule } => {
                    if live.len() >= 64 {
                        return Err(conflict("at most 64 live permission rules"));
                    }
                    rule.clone()
                }
                Change::Remove { id } => live
                    .iter()
                    .find(|(key, _)| key == id)
                    .ok_or_else(|| not_found("no such live permission rule"))?
                    .1
                    .clone(),
            };
            rule.validate(&st.db, 1, persistent)?;
            if matches!(change, Change::Live { .. }) && live.iter().any(|(_, r)| json!(r) == json!(rule)) {
                return Err(conflict("this live permission rule already exists"));
            }
            let source = if expected.is_some() {
                match &change {
                    Change::Live { .. } => {
                        st.db.execute(
                            "INSERT INTO permission_rules(project,rule) VALUES(1,?1)",
                            [json!(rule).to_string()],
                        )?;
                        Some(st.db.last_insert_rowid())
                    }
                    Change::Remove { id } => {
                        st.db
                            .execute("DELETE FROM permission_rules WHERE id=?1", [id])?;
                        Some(*id)
                    }
                    _ => None,
                }
            } else {
                None
            };
            let mut preview = vec![];
            let mut count = 0;
            let mut changed = 0;
            let mut next = None;
            let mut fingerprint_parts = vec![fingerprint(format!(
                "{}:{input}:{notify}:{}",
                self.home.display(),
                json!(live)
            ))];
            let (all, group) = match &rule.recipients {
                Audience::All => (true, None),
                Audience::Group { name } => (false, Some(name.as_str())),
                Audience::Selected { .. } => (false, None),
            };
            let mut cursor = st
                .db
                .prepare("SELECT a.id,a.name,a.grp,a.launched_by,g.grants FROM agents a
                          LEFT JOIN control_grants g ON g.agent=a.id AND (?1 OR a.grp=?2)
                          WHERE a.project=1 AND a.state<>'replaced' ORDER BY a.id")?;
            let candidates = cursor.query_map(params![all, group], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })?;
            for row in candidates {
                let (id, name, grp, launched_by, stored) = row?;
                fingerprint_parts.push(fingerprint((id, &grp, launched_by)));
                if !rule.matches_parts(st, id, grp.as_ref(), false)? {
                    continue;
                }
                count += 1;
                let before = if matches!(rule.recipients, Audience::Selected { .. }) {
                    grants(st, id)?
                } else {
                    parse_grants(stored)?
                };
                fingerprint_parts.push(fingerprint(json!(before).to_string()));
                let supplied = for_recipient(&rule.grants, id);
                if supplied.is_empty() && !persistent {
                    return Err(bad(format!(
                        "agent {id} would only target itself. Exclude it or choose another target"
                    )));
                }
                if matches!(change, Change::Replace { .. }) && before.iter().any(|g| matches!(g,PermissionGrant::Delegate(_))) {
                    return Err(bad(format!("agent {id} holds delegation authority. Use the individual editor to replace these grants or exclude this agent")));
                }
                let updated = update_direct(&before, &change, supplied.clone());
                let updated = normalize_rules(&st.db, id, 1, updated)?;
                let different = if persistent {
                    !supplied.is_empty()
                } else {
                    before != updated
                };
                if different {
                    changed += 1;
                }
                if expected.is_some() && different {
                    if persistent {
                        st.event(
                            1,
                            Some(id),
                            None,
                            "agent.permission-rule",
                            "user",
                            json!({"operation":input["operation"],"source":source}),
                        )?;
                        notice(st, id, notify)?;
                    } else {
                        write_direct(st, id, &updated, "user", notify)?;
                    }
                }
                if expected.is_none() && id > after {
                    if preview.len() < limit {
                        let mut remaining = vec![];
                        for (key, existing) in &live {
                            if existing.matches_parts(st, id, grp.as_ref(), false)?
                                && !matches!(&change,Change::Remove{id:old} if key==old)
                            {
                                remaining.push(*key);
                            }
                        }
                        preview.push(json!({"id":id,"name":name,"changed":different,"direct":before,"after":updated,"remaining_rules":remaining,"applicable":supplied}));
                    } else {
                        next = preview.last().and_then(|r| r["id"].as_i64());
                    }
                }
            }
            drop(cursor);
            let version = fingerprint(fingerprint_parts);
            if let Some(expected) = expected {
                if version != expected {
                    return Err(conflict(
                        "permission preview changed; preview again before applying",
                    ));
                }
                st.event(1,None,None,"project.permissions","user",json!({"operation":input["operation"],"source":source,"rule":rule,"changed":changed,"notify":notify}))?;
                return Ok(json!({"applied":true,"changed":changed,"recipients":count,"source":source}));
            }
            Ok(
                json!({"version":version,"items":preview,"recipients":count,"changed":changed,"next_after":next,"rule":rule}),
            )
        })?;
        if expected.is_some() {
            self.cv.notify_all();
        }
        Ok(result)
    }
}
