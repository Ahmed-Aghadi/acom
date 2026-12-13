use crate::{PageArgs, call_root, encode, explicit_project, owner_cli};
use clap::Subcommand;
use serde_json::json;

#[derive(Subcommand)]
pub(crate) enum Command {
    /// List grouped issues. Use --project UUID to narrow the scope.
    List {
        #[arg(long, default_value="open", value_parser=["open","acknowledged","resolved","all"])]
        state: String,
        #[arg(long)]
        agent_id: Option<i64>,
        #[command(flatten)]
        page: PageArgs,
    },
    /// Show one issue, including operational evidence.
    Read { id: i64 },
    /// Mark the inspected version reviewed without deleting evidence.
    Acknowledge {
        id: i64,
        #[arg(long)]
        version: i64,
    },
    /// Return the inspected version to the open list.
    Reopen {
        id: i64,
        #[arg(long)]
        version: i64,
    },
}

impl Command {
    pub(crate) fn run(self) {
        owner_cli::require_owner();
        let project = explicit_project()
            .map(|value| format!("&project={}", encode(value)))
            .unwrap_or_default();
        let result = match self {
            Self::List {
                state,
                agent_id,
                page,
            } => {
                let mut query = format!("/issues?state={state}&{}{project}", page.query());
                if let Some(id) = agent_id {
                    query.push_str(&format!("&agent_id={id}"));
                }
                call_root("GET", &query, None)
            }
            Self::Read { id } => call_root(
                "GET",
                &format!("/issues/{id}?max_bytes=16000{project}"),
                None,
            ),
            Self::Acknowledge { id, version } | Self::Reopen { id, version } => {
                let action = if matches!(self, Self::Acknowledge { .. }) {
                    "acknowledge"
                } else {
                    "reopen"
                };
                let mut body = json!({"version":version});
                if let Some(project) = explicit_project() {
                    body["project"] = json!(project);
                }
                call_root("POST", &format!("/issues/{id}/{action}"), Some(body))
            }
        };
        owner_cli::emit(result);
    }
}
