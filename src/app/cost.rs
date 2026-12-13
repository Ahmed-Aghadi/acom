use super::*;

pub(super) const SCHEMA:&str="
CREATE TABLE IF NOT EXISTS turn_costs(
 id INTEGER PRIMARY KEY,agent INTEGER NOT NULL,turn INTEGER NOT NULL,launcher INTEGER NOT NULL,
 started INTEGER NOT NULL,ended INTEGER,grp TEXT,provider TEXT NOT NULL,model TEXT NOT NULL,effort TEXT NOT NULL,
 cause TEXT NOT NULL,quality TEXT NOT NULL DEFAULT 'open',
 fresh_in INTEGER,cache_write INTEGER,cache_read INTEGER,output INTEGER,total_tokens INTEGER,
 UNIQUE(agent,turn));
CREATE INDEX IF NOT EXISTS cost_time ON turn_costs(started);
CREATE TABLE IF NOT EXISTS model_notes(
 id INTEGER PRIMARY KEY,provider TEXT NOT NULL,model TEXT NOT NULL,effective INTEGER NOT NULL,
 weight REAL,note TEXT NOT NULL,at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS dated_notes ON model_notes(provider,model,effective DESC,id DESC);";

#[derive(Debug, Default)]
pub struct CostQuery {
    pub agent: Option<i64>,
    pub group: Option<String>,
    pub model: Option<String>,
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub by: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModelNote {
    provider: String,
    model: String,
    effective: i64,
    weight: Option<f64>,
    note: String,
}

impl ModelNote {
    fn validate(&self) -> R<()> {
        if !crate::harness::KNOWN.contains(&self.provider.as_str())
            || self.model.is_empty()
            || self.model.len() > 256
            || self.model.contains(char::is_whitespace)
        {
            return Err(bad("give a known provider and a model ID of 1–256 bytes"));
        }
        if self.effective < 0
            || self
                .weight
                .is_some_and(|w| !w.is_finite() || !(0.0..=1_000_000.0).contains(&w))
            || self.note.len() > 2000
        {
            return Err(bad(
                "use a nonnegative Unix time, a weight from 0 to 1000000 or null, and up to 2000 bytes of notes",
            ));
        }
        Ok(())
    }
}

pub(super) fn validate_archive(db: &Connection) -> R<()> {
    let mut notes = db.prepare("SELECT provider,model,effective,weight,note FROM model_notes")?;
    for note in notes.query_map([], |r| {
        Ok(ModelNote {
            provider: r.get(0)?,
            model: r.get(1)?,
            effective: r.get(2)?,
            weight: r.get(3)?,
            note: r.get(4)?,
        })
    })? {
        note?.validate()?;
    }
    if db.query_row("SELECT EXISTS(SELECT 1 FROM turn_costs c LEFT JOIN agents a ON a.id=c.agent WHERE a.id IS NULL OR c.turn<=0 OR c.turn>a.turns OR c.started<0 OR c.quality NOT IN ('open','final','partial','unknown','correction') OR (c.quality='open' AND c.ended IS NOT NULL) OR (c.quality='final' AND c.ended IS NULL))",[],|r|r.get::<_,bool>(0))?{
        return Err(bad("archive contains invalid turn accounting"));
    }
    Ok(())
}

pub(crate) fn start(st: &St, a: &Agent, turn: i64, cause: &str) -> R<()> {
    st.db.execute("INSERT INTO turn_costs(agent,turn,launcher,started,grp,provider,model,effort,cause) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![a.id,turn,a.launched_by,now(),a.grp,a.harness,a.model,a.effort,cause])?;
    Ok(())
}

pub(super) fn finish(
    db: &Connection,
    agent: i64,
    values: [Option<i64>; 5],
    complete: bool,
    ended: Option<i64>,
) -> R<()> {
    let quality = if values.iter().flatten().any(|v| *v < 0) {
        "correction"
    } else if ended.is_some() && complete && values[4].is_some() {
        "final"
    } else if values.iter().any(Option::is_some) {
        "partial"
    } else {
        "unknown"
    };
    db.execute("UPDATE turn_costs SET ended=?2,quality=?3,fresh_in=?4,cache_write=?5,cache_read=?6,output=?7,total_tokens=?8
        WHERE agent=?1 AND turn=(SELECT turns FROM agents WHERE id=?1) AND quality='open'",
        params![agent,ended,quality,values[0],values[1],values[2],values[3],values[4]])?;
    Ok(())
}

impl App {
    pub fn add_model_note(&self, note: ModelNote) -> R<Value> {
        note.validate()?;
        self.lock().atomic(|st| {
            st.db.execute("INSERT INTO model_notes(provider,model,effective,weight,note,at) VALUES(?1,?2,?3,?4,?5,?6)",params![note.provider,note.model,note.effective,note.weight,note.note,now()])?;
            let id = st.db.last_insert_rowid();
            st.event(
                1,
                None,
                None,
                "project.model-note",
                "user",
                json!({"id":id,"model":note.model,"effective":note.effective}),
            )?;
            Ok(json!({"id":id}))
        })
    }

    pub fn model_notes(&self, q: PageQuery) -> R<Value> {
        let st = self.lock();
        self.select_page(
            &st,
            &q,
            &["model_notes"],
            "model-notes",
            "SELECT * FROM model_notes",
            &[],
            true,
        )?
        .finish(&q)
    }

    pub fn cost(&self, filter: CostQuery, q: PageQuery) -> R<Value> {
        let st = self.lock();
        if let Some(id) = filter.agent {
            st.agent(id)?;
        }
        if filter.from.zip(filter.to).is_some_and(|(a, b)| a > b)
            || filter.model.as_ref().is_some_and(|s| s.trim().is_empty())
        {
            return Err(bad("give a model ID and an ordered time range"));
        }
        let by = filter.by.as_deref().unwrap_or("agent");
        let (fields, group) = match by {
            "agent" => ("c.agent,c.launcher", "c.agent"),
            "group" => ("c.grp AS 'group'", "c.grp"),
            "model" => ("c.provider,c.model,c.effort", "c.provider,c.model,c.effort"),
            "turn" => (
                "c.agent,c.turn,c.launcher,c.started,c.ended,c.grp AS 'group',c.provider,c.model,c.effort,c.cause,c.quality,n.weight,n.id AS weight_revision",
                "c.id",
            ),
            "project" => ("1 AS project", "c.agent IS NOT NULL"),
            _ => return Err(bad("by must be project, group, model, agent or turn")),
        };
        let sql=format!("SELECT max(c.id) AS id,{fields},count(*) AS turns,
            sum(c.cause IN ('message','wake')) AS wakes,sum(c.launcher>0) AS helper_turns,
            sum(c.quality='final') AS final_turns,sum(c.quality='correction') AS corrections,
            count(c.total_tokens) AS measured,sum(c.total_tokens) AS total_tokens,
            sum(c.fresh_in) AS fresh_in,sum(c.output) AS output,sum(c.cache_read) AS cache_read,sum(c.cache_write) AS cache_write,
            count(c.fresh_in) AS fresh_samples,count(c.output) AS output_samples,count(c.cache_read) AS read_samples,count(c.cache_write) AS write_samples,
            count(c.total_tokens*n.weight) AS weighted_turns,sum(c.total_tokens*n.weight)/1000000.0 AS weighted_millions
            FROM turn_costs c LEFT JOIN model_notes n ON n.id=(SELECT id FROM model_notes WHERE provider=c.provider AND model=c.model AND effective<=c.started ORDER BY effective DESC,id DESC LIMIT 1)
            WHERE (?1 IS NULL OR c.agent=?1) AND (?2 IS NULL OR coalesce(c.grp,'')=?2) AND (?3 IS NULL OR c.model=?3)
              AND (?4 IS NULL OR c.started>=?4) AND (?5 IS NULL OR c.started<=?5) GROUP BY {group}");
        let scope = format!("cost:{filter:?}");
        let args = [
            filter.agent.into(),
            filter.group.into(),
            filter.model.into(),
            filter.from.into(),
            filter.to.into(),
        ];
        self.select_page(
            &st,
            &q,
            &["turn_costs", "model_notes"],
            &scope,
            &sql,
            &args,
            true,
        )?
        .finish(&q)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{TokenSource, TokenUsage};
    #[test]
    fn turns_reconcile_revisions_missing_samples_and_new_sessions() {
        let tmp = crate::archive::Stage::new(&std::env::temp_dir()).unwrap();
        let app = App::open(tmp.0.clone(), "http://localhost:1".into()).unwrap();
        {
            let st = app.lock();
            st.db.execute_batch("INSERT INTO projects(id,path,name,created_at) VALUES(1,'/synthetic','synthetic',0);
             INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(1,1,'worker','synthetic','codex','first','low','working',0,0),(2,1,'helper','synthetic','claude','second','medium','working',1,0);").unwrap();
            for (id, turn, session, value) in [
                (1, 1, "a", Some(100)),
                (1, 2, "a", Some(150)),
                (1, 3, "a", Some(147)),
                (1, 4, "b", Some(10)),
                (1, 5, "b", None),
                (2, 1, "c", Some(30)),
                (2, 2, "c", Some(0)),
            ] {
                tokens::begin(&st, id, Some(session)).unwrap();
                st.db
                    .execute("UPDATE agents SET turns=?2 WHERE id=?1", params![id, turn])
                    .unwrap();
                start(
                    &st,
                    &st.agent(id).unwrap(),
                    turn,
                    if turn == 1 { "launch" } else { "message" },
                )
                .unwrap();
                if let Some(total) = value {
                    tokens::record(
                        &st,
                        id,
                        TokenUsage {
                            counts: [Some(total), None, None, None],
                            total: Some(total),
                            source: if id == 1 {
                                TokenSource::CodexSession { finalized: true }
                            } else {
                                TokenSource::ClaudeResult { trusted: true }
                            },
                        },
                    )
                    .unwrap();
                }
                tokens::finish(&st, id).unwrap();
                tokens::finish(&st, id).unwrap();
                if id == 1 && turn == 1 {
                    st.db
                        .execute(
                            "UPDATE agents SET model='second',grp='Review' WHERE id=1",
                            [],
                        )
                        .unwrap();
                }
            }
        }
        let summary = |by: &str| {
            app.cost(
                CostQuery {
                    by: Some(by.into()),
                    ..Default::default()
                },
                PageQuery::default(),
            )
            .unwrap()["items"]
                .clone()
        };
        let project = summary("project");
        assert_eq!(project[0]["total_tokens"], 187);
        assert_eq!(project[0]["measured"], 6);
        assert_eq!(project[0]["helper_turns"], 2);
        assert_eq!(project[0]["corrections"], 1);
        assert_eq!(project[0]["wakes"], 5);
        assert_eq!(project[0]["cache_write"], Value::Null);
        assert_eq!(project[0]["weighted_millions"], Value::Null);
        assert_eq!(summary("group").as_array().unwrap().len(), 2);
        assert_eq!(summary("model").as_array().unwrap().len(), 3);
        let turns = summary("turn");
        assert_eq!(turns[0]["total_tokens"], 0);
        assert_eq!(turns[2]["quality"], "unknown");
        assert_eq!(turns[4]["total_tokens"], -3);
        app.add_model_note(ModelNote {
            provider: "codex".into(),
            model: "first".into(),
            weight: Some(2.0),
            effective: 0,
            note: "Synthetic".into(),
        })
        .unwrap();
        assert_eq!(summary("project")[0]["weighted_millions"], 0.0002);
        assert_eq!(summary("project")[0]["total_tokens"], 187);
    }
}
