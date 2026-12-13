use super::*;

// Membership intervals use the last message at each boundary, so a later
// reader or a replacement cannot retroactively become a recipient.
const AUDIENCE: &str = "SELECT DISTINCT i.agent_id id FROM member_intervals i
    WHERE i.thread_id=?2 AND i.agent_id>0 AND i.agent_id<>?3 AND ?1>i.start_after
    AND (i.end_after IS NULL OR ?1<=i.end_after)";
const ELIGIBLE: &str = "m.sender<>?1 AND EXISTS(SELECT 1 FROM member_intervals i
    WHERE i.thread_id=m.thread_id AND i.agent_id=?1 AND m.id>i.start_after
    AND (i.end_after IS NULL OR m.id<=i.end_after))";

#[derive(Clone, Debug)]
pub(crate) struct NotificationRange {
    pub thread: i64,
    pub after: i64,
    pub through: i64,
}

struct Chunk {
    resource: String,
    version: String,
    start: i64,
    end: i64,
    total: i64,
}

pub(crate) struct FetchEvidence {
    agent: i64,
    messages: Vec<i64>,
    chunk: Option<Chunk>,
}

impl FetchEvidence {
    pub(crate) fn from_source(agent: i64, source: &Value) -> Option<Self> {
        if agent == 0 {
            return None;
        }
        let page = source.get("messages").unwrap_or(source);
        let rows = page["items"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(source));
        let messages: Vec<_> = rows
            .iter()
            .filter(|row| {
                row["text"].is_string()
                    && row["truncated"] != true
                    && row["outside_membership"] != true
                    && row["sender"] != agent
            })
            .filter_map(|row| row["id"].as_i64())
            .collect();
        if messages.is_empty() {
            return None;
        }
        Some(Self {
            agent,
            messages,
            chunk: None,
        })
    }

    pub(crate) fn bounded(mut self, response: &Value, resource: String) -> Option<Self> {
        if response["truncated"] == true {
            return None;
        }
        if response.get("chunk").is_some() {
            self.chunk = Some(Chunk {
                resource,
                version: response["version"].as_str()?.to_owned(),
                start: response["offset"].as_i64()?,
                end: response["next_offset"].as_i64()?,
                total: response["total_bytes"].as_i64()?,
            });
        }
        Some(self)
    }
}

impl St {
    pub(crate) fn confirm_notifications(&self, agent: i64, ranges: &[NotificationRange]) -> R<()> {
        let mut record=self.db.prepare_cached(&format!("INSERT INTO message_receipts(message_id,agent_id,notified_at)
            SELECT m.id,?1,?5 FROM messages m WHERE m.thread_id=?2 AND m.id>?3 AND m.id<=?4 AND {ELIGIBLE}
            ON CONFLICT(message_id,agent_id) DO UPDATE SET notified_at=excluded.notified_at WHERE notified_at IS NULL"))?;
        let at = now();
        for range in ranges {
            record.execute(params![agent, range.thread, range.after, range.through, at])?;
        }
        Ok(())
    }

    pub(super) fn wait_notification_ranges(
        &self,
        delivery: i64,
        agent: i64,
    ) -> R<Vec<NotificationRange>> {
        let mut query=self.db.prepare("SELECT thread_id,after_id,through_id FROM wait_message_receipts WHERE delivery_id=?1 AND agent_id=?2")?;
        let ranges = query
            .query_map(params![delivery, agent], |r| {
                Ok(NotificationRange {
                    thread: r.get(0)?,
                    after: r.get(1)?,
                    through: r.get(2)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(ranges)
    }

    pub(super) fn receipt_summary(&self, mid: i64, tid: i64, sender: i64) -> R<Value> {
        let sql = format!(
            "SELECT count(*),count(r.notified_at),count(r.fetched_at),
                count(CASE WHEN r.notified_at IS NOT NULL AND r.fetched_at IS NOT NULL THEN 1 END)
             FROM ({AUDIENCE}) a LEFT JOIN message_receipts r ON r.message_id=?1 AND r.agent_id=a.id"
        );
        Ok(self
            .db
            .prepare_cached(&sql)?
            .query_row(params![mid, tid, sender], |row| {
                Ok(
                    json!({"total":row.get::<_,i64>(0)?, "notified":row.get::<_,i64>(1)?,
                "fetched":row.get::<_,i64>(2)?, "both":row.get::<_,i64>(3)?}),
                )
            })?)
    }

    // Record disjoint pieces separately: requesting the last byte first is not
    // evidence of a complete fetch. Only merge overlapping or adjacent spans.
    fn completed_chunks(&self, agent: i64, chunk: &Chunk) -> R<bool> {
        let Chunk {
            resource,
            version,
            start,
            end,
            total,
        } = chunk;
        if start == end {
            return Ok(false);
        }
        // Keep overlapping readers independent, while bounding abandoned
        // versions of a mutable thread page or message record.
        self.db.execute("DELETE FROM message_chunk_ranges WHERE agent_id=?1 AND resource=?2 AND version IN (
            SELECT version FROM message_chunk_ranges WHERE agent_id=?1 AND resource=?2 AND version<>?3
            GROUP BY version ORDER BY max(rowid) DESC LIMIT -1 OFFSET 7)",params![agent,resource,version])?;
        let args = params![agent, resource, version, start, end];
        let (low,high):(i64,i64)=self.db.query_row("SELECT min(?4,coalesce(min(start_byte),?4)),max(?5,coalesce(max(end_byte),?5))
            FROM message_chunk_ranges WHERE agent_id=?1 AND resource=?2 AND version=?3 AND start_byte<=?5 AND end_byte>=?4",args,|r| Ok((r.get(0)?,r.get(1)?)))?;
        self.db.execute("DELETE FROM message_chunk_ranges WHERE agent_id=?1 AND resource=?2 AND version=?3 AND start_byte<=?5 AND end_byte>=?4",args)?;
        if low == 0 && high == *total {
            return Ok(true);
        }
        self.db.execute("INSERT INTO message_chunk_ranges(agent_id,resource,version,start_byte,end_byte) VALUES(?1,?2,?3,?4,?5)",params![agent,resource,version,low,high])?;
        Ok(false)
    }
}

impl App {
    pub(crate) fn finish_delivery(
        &self,
        agent: i64,
        ranges: &[NotificationRange],
        delivery: &UpdateDelivery,
        written: bool,
    ) -> R<()> {
        if ranges.is_empty() && delivery.token.is_none() && delivery.receipt.is_none() {
            return Ok(());
        }
        self.lock()
            .atomic(|st| st.finish_delivery_inner(agent, ranges, delivery, written))
    }

    pub(crate) fn confirm_fetch(&self, evidence: FetchEvidence) -> R<()> {
        let FetchEvidence {
            agent,
            messages,
            chunk,
        } = evidence;
        self.lock().atomic(|st| {
            if let Some(chunk) = chunk {
                let mut already = st.db.prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM message_receipts
                     WHERE message_id=?1 AND agent_id=?2 AND fetched_at IS NOT NULL)",
                )?;
                let mut outstanding = false;
                for id in &messages {
                    if !already.query_row(params![id, agent], |row| row.get::<_, bool>(0))? {
                        outstanding = true;
                        break;
                    }
                }
                if !outstanding || !st.completed_chunks(agent, &chunk)? {
                    return Ok(());
                }
            }
            let sql = format!(
                "INSERT INTO message_receipts(message_id,agent_id,fetched_at)
                SELECT m.id,?1,?3 FROM messages m WHERE m.id=?2 AND {ELIGIBLE}
                ON CONFLICT(message_id,agent_id) DO UPDATE SET fetched_at=excluded.fetched_at
                WHERE fetched_at IS NULL"
            );
            let mut record = st.db.prepare_cached(&sql)?;
            let at = now();
            for id in messages {
                record.execute(params![agent, id, at])?;
            }
            Ok(())
        })
    }
}

impl St {
    pub(crate) fn finish_delivery_inner(
        &self,
        agent: i64,
        ranges: &[NotificationRange],
        delivery: &UpdateDelivery,
        written: bool,
    ) -> R<()> {
        if written {
            self.confirm_notifications(agent, ranges)?;
        } else {
            // Restore only an unconfirmed tail of the same membership. Never rewind
            // past a later delivery, a completed inbox read or a rejoin.
            for range in ranges {
                self.db.execute("UPDATE members SET last_notified=?3 WHERE agent_id=?1 AND thread_id=?2
                    AND last_notified>=?4 AND EXISTS(SELECT 1 FROM member_intervals WHERE agent_id=?1 AND thread_id=?2 AND end_after IS NULL AND start_after<=?3)
                    AND NOT EXISTS(SELECT 1 FROM messages m WHERE m.thread_id=?2 AND m.id>?4 AND m.id<=members.last_notified AND m.sender<>?1)
                    AND NOT EXISTS(SELECT 1 FROM message_receipts r JOIN messages m ON m.id=r.message_id WHERE r.agent_id=?1 AND m.thread_id=?2 AND m.id>?3 AND m.id<=?4)",
                    params![agent,range.thread,range.after,range.through])?;
            }
        }
        subscriptions::finish_claims(self, agent, delivery.token.as_deref(), written)?;
        if written && let Some(receipt) = delivery.receipt {
            let current: Option<i64> = self
                .db
                .query_row(
                    "SELECT id FROM update_deliveries WHERE agent_id=?1 AND text IS NOT NULL",
                    [agent],
                    |r| r.get(0),
                )
                .optional()?;
            if current == Some(receipt) {
                self.db.execute(
                    "DELETE FROM wait_message_receipts WHERE delivery_id=?1",
                    [receipt],
                )?;
                self.db.execute(
                    "UPDATE update_deliveries SET text=NULL WHERE id=?1",
                    [receipt],
                )?;
                self.db.execute(
                    "DELETE FROM subscription_updates WHERE delivery_id=?1",
                    [receipt],
                )?;
            }
        }
        Ok(())
    }
}

impl App {
    pub(super) fn message_page_tables(actor: i64) -> &'static [&'static str] {
        if actor == 0 {
            &[
                "messages",
                "members",
                "member_intervals",
                "thread_access",
                "user_reads",
                "marks",
                "message_receipts",
            ]
        } else {
            &[
                "messages",
                "members",
                "member_intervals",
                "thread_access",
                "user_reads",
                "marks",
            ]
        }
    }

    pub fn message_receipts(&self, id: i64, q: PageQuery) -> R<Value> {
        let st = self.lock();
        let (tid, sender) = st
            .db
            .query_row(
                "SELECT thread_id,sender FROM messages WHERE id=?1",
                [id],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?
            .ok_or_else(|| not_found("no such message"))?;
        let sql = format!(
            "SELECT s.id,CASE WHEN length(a.name)>36 THEN substr(a.name,1,35)||'…' ELSE a.name END name,
            r.notified_at,r.fetched_at,coalesce(k.mark,'new') mark,
            q.source AS quiet_source,
            (f.message IS NOT NULL AND r.fetched_at IS NULL AND coalesce(k.mark,'new')='new') AS followup_pending
            FROM ({AUDIENCE}) s JOIN agents a ON a.id=s.id
            LEFT JOIN message_receipts r ON r.message_id=?1 AND r.agent_id=s.id
            LEFT JOIN marks k ON k.message_id=?1 AND k.agent_id=s.id
            LEFT JOIN quiet_messages q ON q.message=?1 AND q.agent=s.id
            LEFT JOIN reopen_requests f ON f.message=?1 AND f.agent=s.id"
        );
        self.select_page(
            &st,
            &q,
            &[
                "message_receipts",
                "member_intervals",
                "marks",
                "agents",
                "quiet_messages",
                "reopen_requests",
            ],
            &format!("message-receipts:{id}"),
            &sql,
            &[id.into(), tid.into(), sender.into()],
            true,
        )?
        .finish(&q)
    }

    pub fn thread_receipts(&self, tid: i64, raw: &str, since: Option<&str>) -> R<Value> {
        let mut ids = BTreeSet::new();
        for (index, part) in raw.split(',').enumerate() {
            let id = part
                .parse::<i64>()
                .ok()
                .filter(|id| *id > 0)
                .ok_or_else(|| bad("ids must contain positive message IDs"))?;
            if index >= 64 {
                return Err(bad("ids supports at most 64 message IDs"));
            }
            ids.insert(id);
        }
        let st = self.lock();
        Self::thread_project(&st, tid)?;
        let revision = self.view_revision(
            &st,
            &["messages", "message_receipts", "member_intervals", "marks"],
            &format!("receipts:{tid}:{ids:?}"),
        )?;
        if Some(revision.as_str()) == since {
            return Ok(json!({"unchanged":true,"revision":revision}));
        }
        let mut items = Vec::new();
        let mut sender = st
            .db
            .prepare_cached("SELECT sender FROM messages WHERE thread_id=?1 AND id=?2")?;
        for id in ids {
            let from = sender
                .query_row(params![tid, id], |r| r.get(0))
                .optional()?
                .ok_or_else(|| not_found(format!("no message {id} in thread {tid}")))?;
            items.push(json!({"id":id,"receipts":st.receipt_summary(id,tid,from)?}));
        }
        Ok(json!({"items":items,"revision":revision}))
    }
}
