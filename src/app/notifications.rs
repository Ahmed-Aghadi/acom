use super::*;

impl St {
    pub(super) fn next_message(
        &self,
        agent: i64,
        deadline: Option<i64>,
        tag: Option<&str>,
    ) -> R<Option<Value>> {
        let sql=format!("SELECT m.id,m.thread_id,m.sender {PENDING_MESSAGES}
            AND NOT EXISTS(SELECT 1 FROM quiet_messages q WHERE q.agent=?1 AND q.message=m.id)
            AND (?2 IS NULL OR m.at<?2)
            AND (m.sender=0 OR ?3 IS NULL OR EXISTS(SELECT 1 FROM message_tags g WHERE g.message_id=m.id AND g.tag=?3))
            ORDER BY m.id LIMIT 1");
        Ok(self.db.prepare_cached(&sql)?.query_row(params![agent,deadline,tag],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"thread_id":r.get::<_,i64>(1)?,"sender":r.get::<_,i64>(2)?}))).optional()?)
    }

    pub(super) fn has_pending_messages(&self, agent: i64) -> R<bool> {
        if self.db.query_row("SELECT EXISTS(SELECT 1 FROM notices n JOIN agents a ON a.id=n.agent_id WHERE n.agent_id=?1 AND n.shown=0 AND (n.delivery='followup' OR (n.delivery='wake' AND a.state='idle')))",[agent],|r|r.get::<_,bool>(0))?{return Ok(true)}
        if let Some(waiting) = self.waiting_updates.get(&agent) {
            return Ok(self
                .next_message(
                    agent,
                    None,
                    waiting
                        .watch
                        .as_ref()
                        .and_then(|w| w.message_tag.as_deref()),
                )?
                .is_some());
        }
        let mut waits=self.db.prepare_cached("SELECT DISTINCT json_extract(watch,'$.message_tag') FROM subscriptions WHERE agent=?1 AND mode='once' AND state='active'")?;
        let mut filtered = false;
        for tag in waits.query_map([agent], |r| r.get::<_, Option<String>>(0))? {
            filtered = true;
            if self.next_message(agent, None, tag?.as_deref())?.is_some() {
                return Ok(true);
            }
        }
        Ok(!filtered && self.next_message(agent, None, None)?.is_some())
    }

    #[cfg(test)]
    pub(super) fn pending(&self, agent: i64) -> R<Vec<(i64, i64)>> {
        let mut s = self.db.prepare(&format!(
            "SELECT m.id, m.sender {PENDING_MESSAGES} ORDER BY m.id"
        ))?;
        let v = s
            .query_map([agent], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        Ok(v)
    }

    pub(super) fn mark_notified(&self, agent: i64) -> R<()> {
        self.db.execute(
            "UPDATE members SET last_notified=(SELECT coalesce(max(id),0) FROM messages WHERE thread_id=members.thread_id)
             WHERE agent_id=?1",
            [agent],
        )?;
        Ok(())
    }

    pub(super) fn pending_delivery(&self, agent: i64) -> R<Option<(i64, String)>> {
        Ok(self
            .db
            .query_row(
                "SELECT id,text FROM update_deliveries WHERE agent_id=?1 AND text IS NOT NULL",
                [agent],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// Recover an unacknowledged wait receipt at startup, then drain fresh updates.
    /// Startup's surrounding transaction restores the receipt if spawning fails.
    #[cfg(test)]
    pub fn take_updates(&mut self, agent: i64) -> R<String> {
        let (text, ranges, delivery) = self.take_updates_inner(agent, false)?;
        self.finish_delivery_inner(agent, &ranges, &delivery, true)?;
        Ok(text)
    }

    pub fn take_turn_updates(
        &mut self,
        agent: i64,
    ) -> R<(String, Vec<NotificationRange>, UpdateDelivery)> {
        self.take_updates_inner(agent, true)
    }

    fn take_updates_inner(
        &mut self,
        agent: i64,
        starting: bool,
    ) -> R<(String, Vec<NotificationRange>, UpdateDelivery)> {
        subscriptions::process(self)?;
        let Some((id, previous)) = self.pending_delivery(agent)? else {
            let UpdateBatch {
                text,
                subscriptions: updates,
                ranges,
                token,
            } = self.take_updates_batch(agent, 11000, starting)?;
            if starting {
                subscriptions::record_wake(self, agent, &updates)?;
            }
            return Ok((
                text,
                ranges,
                UpdateDelivery {
                    token,
                    receipt: None,
                },
            ));
        };
        let mut delivered: Vec<i64> = rows(
            &self.db,
            "SELECT id FROM subscription_updates WHERE agent=?1 AND delivery_id=?2",
            params![agent, id],
        )?
        .iter()
        .filter_map(|v| v["id"].as_i64())
        .collect();
        let previous = format!(
            "[acom] Recovered delivery #{id} (same batch; ignore if already received).\n{previous}"
        );
        let remaining = 14900usize.saturating_sub(json!({"text":previous}).to_string().len());
        let UpdateBatch {
            text: fresh,
            subscriptions: updates,
            mut ranges,
            token,
        } = self.take_updates_batch(agent, remaining, true)?;
        ranges.extend(self.wait_notification_ranges(id, agent)?);
        delivered.extend(updates);
        if starting {
            subscriptions::record_wake(self, agent, &delivered)?;
        }
        Ok((
            [previous, fresh]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
            ranges,
            UpdateDelivery {
                token,
                receipt: Some(id),
            },
        ))
    }

    pub(super) fn coordination_updates(
        &mut self,
        agent: i64,
    ) -> R<(String, Vec<NotificationRange>, UpdateDelivery)> {
        let (updates, ranges, delivery) = self.take_updates_inner(agent, false)?;
        let summary = self.coordination_summary(agent, false)?;
        Ok((
            [updates, summary]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
            ranges,
            delivery,
        ))
    }

    /// Never includes message content: only bounded notices, counts and senders.
    pub(super) fn take_updates_batch(
        &mut self,
        agent: i64,
        max_bytes: usize,
        starting: bool,
    ) -> R<UpdateBatch> {
        let mut ranges = Vec::new();
        if max_bytes < 512 {
            return Ok(UpdateBatch::default());
        }
        // Reserve room for the remaining-notice and message-count lines below.
        let has_subscription_updates: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM subscription_updates WHERE agent=?1 AND delivered=0)",
            [agent],
            |r| r.get(0),
        )?;
        if !starting && !has_subscription_updates && !self.has_pending_messages(agent)? && !self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM notices WHERE agent_id=?1 AND shown=0 AND delivery<>'next')",[agent],|r|r.get::<_,bool>(0))? {
            return Ok(UpdateBatch::default());
        }
        let reserve = if has_subscription_updates {
            (max_bytes / 2).min(4500)
        } else {
            0
        };
        let notice_budget = max_bytes.saturating_sub(512 + reserve).min(10000);
        let mut lines = Vec::new();
        let mut s = self
            .db
            .prepare("SELECT id,substr(text,1,600),length(text)>600 FROM notices WHERE agent_id=?1 AND shown=0 ORDER BY id LIMIT 25")?;
        let notes: Vec<(i64, String, bool)> = s
            .query_map([agent], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        drop(s);
        for (id, text, truncated) in notes {
            lines.push(if truncated {format!("[acom] {text}… [Notice #{id} shortened; read `acom notices {id}` for the full notice.]")}else{format!("[acom] {text}")});
            if json!({"text":lines.join("\n")}).to_string().len() > notice_budget {
                lines.pop();
                break;
            }
            self.db
                .execute("UPDATE notices SET shown=1 WHERE id=?1", [id])?;
        }
        let left: i64 = self.db.query_row(
            "SELECT count(*) FROM notices WHERE agent_id=?1 AND shown=0",
            [agent],
            |r| r.get(0),
        )?;
        if left > 0 {
            lines.push(format!("[acom] {left} more notices waiting. Read `acom notices`; further hooks also deliver them."));
        }
        let eligible = PENDING_MESSAGES;
        let count: i64 =
            self.db
                .query_row(&format!("SELECT count(*) {eligible}"), [agent], |r| {
                    r.get(0)
                })?;
        if count > 0 {
            let first = rows(
                &self.db,
                &format!(
                    "SELECT m.sender id,min(m.id) first_seen {eligible} GROUP BY m.sender ORDER BY first_seen LIMIT 7"
                ),
                [agent],
            )?;
            let mut senders: Vec<i64> = first.iter().map(|v| v["id"].as_i64().unwrap()).collect();
            if senders.len() > 6 {
                senders.truncate(5);
                let mut last = rows(
                    &self.db,
                    &format!(
                        "SELECT m.sender id,min(m.id) first_seen {eligible} GROUP BY m.sender ORDER BY first_seen DESC LIMIT 2"
                    ),
                    [agent],
                )?;
                last.reverse();
                senders.extend(last.iter().map(|v| v["id"].as_i64().unwrap()));
            }
            lines.push(format!(
                "[acom] {} new message{} from {}. Read them with `acom inbox` when you're ready.",
                count,
                if count == 1 { "" } else { "s" },
                sender_list(&senders)
            ));
            let mut groups=self.db.prepare(&format!("SELECT m.thread_id,b.last_notified,max(m.id) {eligible} GROUP BY m.thread_id,b.last_notified"))?;
            ranges = groups
                .query_map([agent], |r| {
                    Ok(NotificationRange {
                        thread: r.get(0)?,
                        after: r.get(1)?,
                        through: r.get(2)?,
                    })
                })?
                .collect::<Result<_, _>>()?;
            self.mark_notified(agent)?;
        }
        let remaining =
            max_bytes.saturating_sub(json!({"text":lines.join("\n")}).to_string().len() + 128);
        let (updates, ids, token) = subscriptions::take(self, agent, remaining.min(4500))?;
        if !updates.is_empty() {
            lines.push(updates);
        }
        Ok(UpdateBatch {
            text: lines.join("\n"),
            subscriptions: ids,
            ranges,
            token,
        })
    }

    /// Nonzero coordination counts only. Consumed with the turn-start transaction,
    /// so a failed spawn does not acknowledge changes that no agent received.
    pub fn coordination_summary(&self, agent: i64, full: bool) -> R<String> {
        let cursor: i64 = self.db.query_row(
            "SELECT coalesce((SELECT event_id FROM summary_cursors WHERE agent_id=?1),0)",
            [agent],
            |r| r.get(0),
        )?;
        let latest: i64 = self
            .db
            .query_row("SELECT coalesce(max(id),0) FROM events", [], |r| r.get(0))?;
        let changed: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE agent=?1 AND id>?2
            AND (kind IN ('thread.joined','thread.left') OR kind LIKE 'lock.%'))",
            params![agent, cursor],
            |r| r.get(0),
        )?;
        if !full && !changed {
            return Ok(String::new());
        }
        let count = |sql: &str| -> R<i64> {
            Ok(self
                .db
                .query_row(sql, params![agent, cursor], |r| r.get(0))?)
        };
        let mut parts = Vec::new();
        for (label, n) in [
            ("threads", count("SELECT count(*) FROM members WHERE agent_id=?1 AND ?2>=0")?),
            ("joined", count("SELECT count(*) FROM events WHERE agent=?1 AND id>?2 AND kind='thread.joined'")?),
            ("left", count("SELECT count(*) FROM events WHERE agent=?1 AND id>?2 AND kind='thread.left'")?),
            ("pending", count("SELECT count(*) FROM messages m
                LEFT JOIN marks k ON k.agent_id=?1 AND k.message_id=m.id WHERE m.sender<>?1 AND coalesce(k.mark,'new')='new'
                AND (NOT EXISTS(SELECT 1 FROM thread_access p WHERE p.thread_id=m.thread_id AND p.private=1) OR EXISTS(SELECT 1 FROM members b WHERE b.thread_id=m.thread_id AND b.agent_id=?1))
                AND ?2>=0 AND EXISTS(SELECT 1 FROM member_intervals i WHERE i.thread_id=m.thread_id AND i.agent_id=?1
                  AND m.id>i.start_after AND (i.end_after IS NULL OR m.id<=i.end_after))")?),
            ("locks", self.db.query_row(
                "SELECT (SELECT count(*) FROM locks WHERE holder=?1) +
                        (SELECT count(*) FROM global.shared_locks WHERE holder_project=?2 AND holder=?1)",
                params![agent,self.project_key], |r|r.get(0))?),
        ] {
            if n>0 { parts.push(format!("{label} {n}")); }
        }
        self.db.execute(
            "INSERT INTO summary_cursors(agent_id,event_id) VALUES(?1,?2)
            ON CONFLICT(agent_id) DO UPDATE SET event_id=excluded.event_id",
            params![agent, latest],
        )?;
        Ok(if parts.is_empty() {
            String::new()
        } else {
            format!(
                "[acom] Coordination: {}. Details: `acom history` / `acom inbox`.",
                parts.join("; ")
            )
        })
    }
}
