//! Owner workflows share the same HTTP validation and receipts as the browser.
use crate::*;

#[derive(Subcommand)]
pub enum SettingsCommand {
    /// Read the effective project settings as an editable JSON object.
    Read {
        #[command(flatten)]
        record: RecordArgs,
    },
    /// Read this project's group and selected-agent prompt rules and their edit version.
    PromptRules {
        #[command(flatten)]
        record: RecordArgs,
    },
    /// Replace this project's prompt rules using the version from prompt-rules.
    SetPromptRules {
        /// JSON rule array, or - for stdin.
        #[arg(long)]
        file: String,
        #[arg(long)]
        version: String,
    },
    /// Preview built-in instructions and saved owner additions for a prompt occasion.
    PromptPreview {
        #[arg(value_parser = ["launch", "wake", "resume", "compact"])]
        occasion: String,
        #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
        agent: Option<i64>,
        #[command(flatten)]
        record: RecordArgs,
    },
    /// Apply Default or a saved configuration to this project.
    Apply {
        #[arg(value_parser = config_key)]
        config: String,
    },
    /// Save a complete settings object as this project's Custom settings.
    Custom {
        /// JSON settings object, or - for stdin.
        #[arg(long)]
        file: String,
    },
}

#[derive(Subcommand)]
pub enum ConfigCommand {
    /// Create a named configuration from a complete JSON settings object.
    Create {
        name: String,
        #[arg(long)]
        file: String,
    },
    /// Update a saved configuration. Applies to every project using it.
    Update {
        #[arg(value_parser = config_key)]
        id: String,
        #[arg(long)]
        file: String,
        #[arg(long)]
        name: Option<String>,
    },
    /// Rename without overwriting the configuration's settings.
    Rename {
        #[arg(value_parser = config_key)]
        id: String,
        name: String,
    },
    /// Delete an unused saved configuration. Default cannot be deleted.
    Delete {
        #[arg(value_parser = config_key)]
        id: String,
    },
}

#[derive(Subcommand)]
pub enum PermissionCommand {
    /// Replace direct grants. Review affected delegations first with permissions preview.
    Set {
        #[arg(value_parser = clap::value_parser!(i64).range(1..))]
        id: i64,
        /// JSON grant array or - for stdin.
        #[arg(long)]
        file: String,
        #[command(flatten)]
        edit: PermissionEdit,
    },
    /// Remove all direct grants. Affected delegations require a reviewed version.
    Revoke {
        #[arg(value_parser = clap::value_parser!(i64).range(1..))]
        id: i64,
        #[command(flatten)]
        edit: PermissionEdit,
    },
    /// Review a direct grant edit or, without --file, revocation of all direct grants.
    Preview {
        #[arg(value_parser = clap::value_parser!(i64).range(1..))]
        id: i64,
        #[arg(long)]
        file: Option<String>,
        /// Current direct version from permissions ID.
        #[arg(long)]
        if_version: String,
        #[command(flatten)]
        options: PermissionOptions,
        #[command(flatten)]
        record: RecordArgs,
    },
    /// Issue grants to one of your own direct helpers under delegation authority.
    Issue {
        #[arg(value_parser = clap::value_parser!(i64).range(1..))]
        id: i64,
        /// JSON grant array or - for stdin.
        #[arg(long)]
        file: String,
    },
    /// Withdraw one issued grant and dependent grants as its issuer or the user.
    Withdraw {
        #[arg(value_parser = clap::value_parser!(i64).range(1..))]
        grant_id: i64,
    },
}

#[derive(clap::Args)]
pub struct PermissionOptions {
    /// Keep affected issued grant IDs as independent direct grants from the user.
    #[arg(long, value_delimiter = ',', value_parser = clap::value_parser!(i64).range(1..))]
    keep: Vec<i64>,
    /// Notify idle recipients of the change.
    #[arg(long)]
    notify: bool,
}

#[derive(clap::Args)]
pub struct PermissionEdit {
    /// Version from permissions ID, or from the preview when a branch changes.
    #[arg(long)]
    version: String,
    #[command(flatten)]
    options: PermissionOptions,
}

#[derive(Subcommand)]
pub enum GlobalCommand {
    /// Read installation-wide usage polling and local metrics sampling intervals.
    Read,
    /// Save both intervals from a complete JSON object. This affects every project.
    Set {
        /// {"usage_poll_secs":120,"metrics_sample_secs":5}, or - for stdin.
        #[arg(long)]
        file: String,
    },
}

#[derive(Subcommand)]
pub enum StorageCommand {
    /// List verified copies of an agent's native session files (timestamps are Unix seconds).
    Backups {
        #[arg(value_parser = clap::value_parser!(i64).range(1..))]
        agent: i64,
        #[arg(long, value_parser = clap::value_parser!(i64).range(0..))]
        after: Option<i64>,
        #[arg(long, default_value_t=20, value_parser=clap::value_parser!(i64).range(1..=100))]
        limit: i64,
        #[arg(long, default_value_t=16000, value_parser=clap::value_parser!(i64).range(512..=65536))]
        max_bytes: i64,
    },
    /// List retained revisions of one native session.
    Revisions {
        #[arg(value_parser = clap::value_parser!(i64).range(1..))]
        agent: i64,
        session: String,
        #[arg(long, value_parser = clap::value_parser!(i64).range(0..))]
        after: Option<i64>,
        #[arg(long, default_value_t=20, value_parser=clap::value_parser!(i64).range(1..=100))]
        limit: i64,
        #[arg(long, default_value_t=16000, value_parser=clap::value_parser!(i64).range(512..=65536))]
        max_bytes: i64,
    },
    /// List recorded changes in one native session.
    Changes {
        #[arg(value_parser = clap::value_parser!(i64).range(1..))]
        agent: i64,
        session: String,
        #[arg(long, value_parser = clap::value_parser!(i64).range(0..))]
        after: Option<i64>,
        #[arg(long, default_value_t=20, value_parser=clap::value_parser!(i64).range(1..=100))]
        limit: i64,
        #[arg(long, default_value_t=16000, value_parser=clap::value_parser!(i64).range(512..=65536))]
        max_bytes: i64,
    },
    /// Compare a file at a revision with its previous retained revision.
    Compare {
        #[arg(value_parser = clap::value_parser!(i64).range(1..))]
        agent: i64,
        session: String,
        #[arg(value_parser = clap::value_parser!(i64).range(1..))]
        revision: i64,
        path: String,
        #[arg(long, default_value_t=64, value_parser=clap::value_parser!(i64).range(0..=4096))]
        before: i64,
        #[arg(long, default_value_t=64, value_parser=clap::value_parser!(i64).range(0..=4096))]
        after: i64,
    },
    /// Verify and extract a saved session into a new directory for manual recovery.
    Recover {
        #[arg(value_parser = clap::value_parser!(i64).range(1..))]
        agent: i64,
        session: String,
        destination: String,
        /// An explicit retained revision; omitted selects latest.
        #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
        revision: Option<i64>,
    },
    /// Preview revision removal, then confirm with the preview token.
    Prune {
        #[arg(value_parser = clap::value_parser!(i64).range(1..))]
        agent: i64,
        session: String,
        #[arg(value_parser = clap::value_parser!(i64).range(1..))]
        through: i64,
        #[arg(long, requires = "preview_token")]
        confirm: bool,
        #[arg(long, requires = "confirm")]
        preview_token: Option<String>,
    },
    /// Calculate allocated disk usage now. Concurrent writes can affect the estimate.
    Read {
        /// Report installation totals without selecting a project.
        #[arg(long)]
        all_projects: bool,
    },
    /// Preview retained receipts, trash and native revision history by age.
    Retention {
        /// Include all projects and installation receipts.
        #[arg(long)]
        all_projects: bool,
    },
    /// Inspect bounded project, agent, cleanup or core storage details.
    Details {
        #[arg(long, value_parser = ["projects", "agents", "cleanup", "core"])]
        view: Option<String>,
        /// Include all projects; core then reports the installation database.
        #[arg(long)]
        all_projects: bool,
        #[arg(long, value_parser = clap::value_parser!(i64).range(1..=100))]
        limit: Option<i64>,
        #[arg(long, requires = "version", value_parser = clap::value_parser!(i64).range(0..))]
        offset: Option<i64>,
        #[arg(long, requires = "offset", value_parser = clap::builder::NonEmptyStringValueParser::new())]
        version: Option<String>,
        /// Cleanup detail category.
        #[arg(long, value_parser = ["logs", "trash", "compact"])]
        category: Option<String>,
        /// Cleanup detail age threshold.
        #[arg(long, value_parser = clap::value_parser!(i64).range(0..=36500))]
        older_than_days: Option<i64>,
    },
    /// Preview moving one agent's captured logs to trash, then confirm with its token.
    MoveLogs {
        #[arg(value_parser = clap::value_parser!(i64).range(1..))]
        agent: i64,
        #[arg(long, requires = "preview_token")]
        confirm: bool,
        #[arg(long, requires = "confirm", value_parser = clap::builder::NonEmptyStringValueParser::new())]
        preview_token: Option<String>,
    },
    /// Preview purging one trash batch, then confirm with its token.
    PurgeTrash {
        #[arg(value_parser = ["project", "native", "logs", "metrics"])]
        category: String,
        #[arg(value_parser = project_uuid)]
        batch: String,
        /// Select installation metrics trash; valid only for metrics.
        #[arg(long)]
        global: bool,
        #[arg(long, requires = "preview_token")]
        confirm: bool,
        #[arg(long, requires = "confirm", value_parser = clap::builder::NonEmptyStringValueParser::new())]
        preview_token: Option<String>,
    },
    /// Preview compacting the project's storage, then confirm with its token.
    Compact {
        /// Queue one or more explicit project UUIDs in the given order, comma-separated.
        #[arg(long, value_delimiter = ',', value_parser = project_uuid)]
        projects: Option<Vec<String>>,
        #[arg(long, requires = "preview_token")]
        confirm: bool,
        #[arg(long, requires = "confirm", value_parser = clap::builder::NonEmptyStringValueParser::new())]
        preview_token: Option<String>,
    },
    /// Show the latest background compaction, or inspect a job by UUID.
    Compactions {
        #[arg(value_parser = project_uuid)]
        job: Option<String>,
    },
    /// Stop a background compaction at a safe point. A copy being applied finishes first.
    CancelCompaction {
        #[arg(value_parser = project_uuid)]
        job: String,
    },
    /// Preview logs/native cleanup; --confirm moves files to trash, --permanent deletes them.
    Cleanup {
        #[arg(value_parser = ["logs", "native"])]
        category: String,
        #[arg(long)]
        confirm: bool,
        #[arg(long, requires = "confirm")]
        permanent: bool,
    },
}

#[derive(Args)]
pub struct MetricPage {
    #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(i64).range(1..=2000))]
    limit: i64,
    #[arg(long, default_value_t = 16000, value_parser = clap::value_parser!(i64).range(2048..=65536))]
    max_bytes: i64,
}
impl MetricPage {
    fn query(&self) -> String {
        format!("limit={}&max_bytes={}", self.limit, self.max_bytes)
    }
}

#[derive(Args)]
pub struct MetricDiscoveryPage {
    #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(i64).range(1..=200))]
    limit: i64,
    #[arg(long, default_value_t = 16000, value_parser = clap::value_parser!(i64).range(2048..=65536))]
    max_bytes: i64,
}
impl MetricDiscoveryPage {
    fn query(&self) -> String {
        format!("limit={}&max_bytes={}", self.limit, self.max_bytes)
    }
}

#[derive(Subcommand)]
pub enum MetricsCommand {
    /// Read time-series samples. Keep filters and returned cursor while paging.
    Samples {
        /// agent:N, all, account:provider:window, or check:provider.
        #[arg(long)]
        entity: String,
        /// Comma-separated canonical metric IDs (discover with metrics series).
        #[arg(long)]
        metric: String,
        #[arg(long)]
        from: Option<i64>,
        #[arg(long)]
        to: Option<i64>,
        #[arg(long, default_value = "recorded_here", value_parser = ["all", "recorded_here", "since_import"])]
        scope: String,
        #[arg(long)]
        resolution_secs: Option<u32>,
        #[arg(long, default_value = "asc", value_parser = ["asc", "desc"])]
        order: String,
        /// JSON cursor returned in next. Pass as one quoted argument.
        #[arg(long)]
        cursor: Option<String>,
        /// Combine 1–16 explicit project UUIDs. Entities must be project agents.
        #[arg(long)]
        projects: Option<String>,
        #[command(flatten)]
        page: MetricPage,
    },
    /// Discover stored series and metric IDs (at most 200 per page).
    Series {
        #[arg(long)]
        entity: Option<String>,
        #[arg(long)]
        after: Option<i64>,
        #[command(flatten)]
        page: MetricDiscoveryPage,
    },
    /// Read bounded project totals with coverage and uncertainty.
    Summary {
        #[arg(long)]
        agent: Option<i64>,
        #[arg(long, default_value = "recorded_here", value_parser = ["all", "recorded_here", "since_import"])]
        scope: String,
        #[arg(long)]
        after: Option<i64>,
        #[command(flatten)]
        page: MetricDiscoveryPage,
    },
    /// Latest evidence for one entity/metric, including archived recording origins.
    Latest {
        #[arg(long)]
        entity: String,
        #[arg(long)]
        metric: String,
        #[arg(long)]
        after: Option<String>,
        #[command(flatten)]
        page: MetricDiscoveryPage,
    },
    /// Preview selected history maintenance. Only --confirm applies it.
    Maintain {
        #[arg(value_parser = ["clear", "downsample"])]
        action: String,
        /// JSON {series:[{entity,metric,kind}],from,to}. kind is counter or gauge.
        #[arg(long)]
        selection_file: String,
        #[arg(long)]
        resolution_secs: Option<u32>,
        #[arg(long)]
        confirm: bool,
    },
    /// Preserve an unavailable metrics store in history-trash and create a fresh recorder.
    Reset {
        #[arg(long, required = true)]
        confirm: bool,
    },
}

pub fn show_doctor(home: &std::path::Path, report: &Value) {
    println!("ACOM_HOME  {}", home.display());
    if report["restored"] == true {
        println!(
            "Recovered {} projects. Agent starts are held. {}",
            report["projects"],
            report["notes"].as_str().unwrap()
        );
        if let Some(warning) = report["warning"].as_str() {
            println!("{warning}");
        }
        return;
    }
    if let Some(archive) = report["archive"].as_str() {
        println!("Saved {archive}\n{}", report["notes"].as_str().unwrap());
        for warning in report["warnings"].as_array().into_iter().flatten() {
            println!("{}", warning.as_str().unwrap());
        }
        return;
    }
    println!(
        "Checked {} databases across {} projects.",
        report["checked"]["databases"], report["checked"]["projects"]
    );
    if report["unclean_shutdown"] == true {
        println!(
            "Previous startup or shutdown did not finish. The next startup will check core databases."
        );
    }
    for issue in report["issues"].as_array().unwrap() {
        println!(
            "{}  {}  {}\n  {}",
            issue["severity"].as_str().unwrap(),
            issue["path"].as_str().unwrap(),
            issue["error"].as_str().unwrap(),
            issue["guidance"].as_str().unwrap()
        );
    }
    if report["issue_overflow"] != 0 {
        println!("{} additional findings omitted.", report["issue_overflow"]);
    }
    if report["ok"] == true {
        println!("Required database checks passed.");
    } else {
        println!(
            "Preserve the entire installation, including SQLite journals, before attempting recovery."
        );
    }
    if report["registry_recovery"]["available"] == true {
        println!(
            "A verified registry copy is available. Run acom doctor --restore-registry to restore the project list with agent starts held. Previous global activity cannot be recovered this way."
        );
    } else if let Some(reason) = report["registry_recovery"]["reason"].as_str() {
        println!("Registry recovery unavailable. {reason}");
    }
    if let Some(projects) = report["export_candidates"].as_array() {
        println!(
            "These projects passed the core checks. Offline export validates each archive separately."
        );
        for project in projects {
            println!("  {}", project.as_str().unwrap());
        }
        if report["export_candidates_omitted"] != 0 {
            println!(
                "{} more projects passed.",
                report["export_candidates_omitted"]
            );
        }
        println!(
            "Use acom doctor --export-project UUID --output /absolute/path/rescue.tar.zst to save a project's core and settings."
        );
    }
}

pub fn require_owner() {
    if my_id().is_some() {
        die("this command is for the user; launched agents must use their delegated commands");
    }
}

pub fn project() -> String {
    project_here().unwrap_or_else(|| die("choose --project UUID or run inside an acom project"))
}

pub fn read_json(file: &str) -> Value {
    let input: Box<dyn Read> = if file == "-" {
        Box::new(std::io::stdin())
    } else {
        Box::new(
            std::fs::File::open(file)
                .unwrap_or_else(|e| die(&format!("can't read JSON file: {e}"))),
        )
    };
    let text = read_input_text(input, "JSON input");
    server::parse_json(&text).unwrap_or_else(|e| die(&e.1))
}

pub fn grants_file(file: &str) -> Value {
    let value = read_json(file);
    serde_json::from_value::<Vec<app::PermissionGrant>>(value.clone())
        .unwrap_or_else(|e| die(&format!("invalid grants: {e}")));
    value
}

pub fn emit(value: Value) {
    write_stdout(format_args!(
        "{}\n",
        serde_json::to_string_pretty(&value).unwrap()
    ));
}

pub fn settings(cmd: SettingsCommand) {
    match cmd {
        SettingsCommand::Read { record } => {
            let value = get(&format!("/settings?{}", record.query()));
            emit(value);
        }
        SettingsCommand::PromptRules { record } => {
            require_owner();
            emit(get(&format!("/prompt-rules?{}", record.query())));
        }
        SettingsCommand::SetPromptRules { file, version } => {
            require_owner();
            emit(call(
                "PUT",
                "/prompt-rules",
                Some(json!({"version":version,"rules":read_json(&file)})),
            ));
        }
        SettingsCommand::PromptPreview {
            occasion,
            agent,
            record,
        } => {
            require_owner();
            let mut route = format!("/prompt-preview?occasion={occasion}&{}", record.query());
            if let Some(id) = agent {
                route.push_str(&format!("&id={id}"));
            }
            emit(get(&route));
        }
        SettingsCommand::Apply { config } => {
            require_owner();
            emit(call(
                "PUT",
                &format!("/projects/{}/config", project()),
                Some(json!({"config":config})),
            ));
        }
        SettingsCommand::Custom { file } => {
            require_owner();
            let settings = read_json(&file);
            emit(call(
                "PUT",
                &format!("/projects/{}/config", project()),
                Some(json!({"custom":settings})),
            ));
        }
    }
}

pub fn config(cmd: ConfigCommand) {
    require_owner();
    let (method, path, body) = match cmd {
        ConfigCommand::Create { name, file } => (
            "POST",
            "/configs".into(),
            json!({"name":name,"settings":read_json(&file)}),
        ),
        ConfigCommand::Update { id, file, name } => {
            let mut body = json!({"settings":read_json(&file)});
            if let Some(name) = name {
                body["name"] = json!(name);
            }
            ("PUT", format!("/configs/{id}"), body)
        }
        ConfigCommand::Rename { id, name } => {
            ("PUT", format!("/configs/{id}"), json!({"name":name}))
        }
        ConfigCommand::Delete { id } => ("POST", format!("/configs/{id}/remove"), json!({})),
    };
    emit(call(method, &path, Some(body)));
}

pub fn permissions(cmd: PermissionCommand) {
    let (id, file, version, options, preview) = match cmd {
        PermissionCommand::Issue { id, file } => {
            let issuer = me();
            emit(post(
                &format!("/agents/{id}/permissions/issue"),
                json!({"agent":issuer,"grants":grants_file(&file)}),
            ));
            return;
        }
        PermissionCommand::Withdraw { grant_id } => {
            emit(post(
                &format!("/controls/delegations/{grant_id}/withdraw"),
                json!({"agent":my_id().unwrap_or(0)}),
            ));
            return;
        }
        PermissionCommand::Preview {
            id,
            file,
            if_version,
            options,
            record,
        } => (id, file, if_version, options, Some(record)),
        PermissionCommand::Set { id, file, edit } => {
            (id, Some(file), edit.version, edit.options, None)
        }
        PermissionCommand::Revoke { id, edit } => (id, None, edit.version, edit.options, None),
    };
    require_owner();
    let grants = file
        .as_deref()
        .map(grants_file)
        .unwrap_or_else(|| json!([]));
    let mut body = json!({"grants":grants,"version":version});
    if options.notify {
        body["notify"] = json!(true);
    }
    if !options.keep.is_empty() {
        body["keep"] = json!(options.keep);
    }
    let path = format!("/agents/{id}/permissions");
    if let Some(record) = preview {
        let result = post(&format!("{path}/preview?{}", record.query()), body);
        let mut command = format!(
            "acom permissions preview {id} --if-version {}",
            shell_word(&version)
        );
        if let Some(file) = file {
            command += &format!(" --file {}", shell_word(&file));
        }
        if options.notify {
            command += " --notify";
        }
        if !options.keep.is_empty() {
            command += &format!(
                " --keep {}",
                options
                    .keep
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
            );
        }
        if !record_output(&result, &record, &command) {
            emit(result);
        }
    } else {
        emit(call("PUT", &path, Some(body)));
    }
}

pub fn global(cmd: GlobalCommand) {
    match cmd {
        GlobalCommand::Read => emit(get("/global-settings")),
        GlobalCommand::Set { file } => {
            require_owner();
            emit(call(
                "PUT",
                "/global-settings",
                Some(json!({"settings":read_json(&file)})),
            ));
        }
    }
}

pub fn storage(cmd: StorageCommand) {
    require_owner();
    match cmd {
        StorageCommand::Backups {
            agent,
            after,
            limit,
            max_bytes,
        } => {
            let mut route = format!("/agents/{agent}/backups?limit={limit}&max_bytes={max_bytes}");
            if let Some(after) = after {
                add(&mut route, "after", after)
            }
            emit(get(&route));
        }
        StorageCommand::Revisions {
            agent,
            session,
            after,
            limit,
            max_bytes,
        } => {
            let mut route = format!(
                "/agents/{agent}/backups/{}/revisions?limit={limit}&max_bytes={max_bytes}",
                encode(&session)
            );
            if let Some(after) = after {
                add(&mut route, "after", after);
            }
            emit(get(&route));
        }
        StorageCommand::Changes {
            agent,
            session,
            after,
            limit,
            max_bytes,
        } => {
            let mut route = format!(
                "/agents/{agent}/backups/{}/changes?limit={limit}&max_bytes={max_bytes}",
                encode(&session)
            );
            if let Some(after) = after {
                add(&mut route, "after", after);
            }
            emit(get(&route));
        }
        StorageCommand::Compare {
            agent,
            session,
            revision,
            path,
            before,
            after,
        } => {
            emit(get(&format!(
                "/agents/{agent}/backups/{}/compare?revision={revision}&path={}&before={before}&after={after}",
                encode(&session),
                encode(&path)
            )));
        }
        StorageCommand::Recover {
            agent,
            session,
            destination,
            revision,
        } => {
            let mut body = json!({"session":session,"destination":absolute_path(&destination)});
            if let Some(revision) = revision {
                body["revision"] = json!(revision);
            }
            emit(post(&format!("/agents/{agent}/backups/recover"), body));
        }
        StorageCommand::Prune {
            agent,
            session,
            through,
            confirm,
            preview_token,
        } => {
            let mut body = json!({"through":through,"confirm":confirm});
            if let Some(token) = preview_token {
                body["preview_token"] = json!(token);
            }
            emit(post(
                &format!("/agents/{agent}/backups/{}/prune", encode(&session)),
                body,
            ));
        }
        StorageCommand::Read { all_projects } | StorageCommand::Retention { all_projects } => {
            if all_projects && explicit_project().is_some() {
                die("--all-projects conflicts with --project");
            }
            let route = if matches!(cmd, StorageCommand::Retention { .. }) {
                "/storage/retention"
            } else {
                "/storage"
            };
            let query = if all_projects {
                String::new()
            } else {
                format!("?project={}", project())
            };
            emit(call_root("GET", &format!("{route}{query}"), None));
        }
        StorageCommand::Details {
            view,
            all_projects,
            limit,
            offset,
            version,
            category,
            older_than_days,
        } => {
            if all_projects && explicit_project().is_some() {
                die("--all-projects conflicts with --project");
            }
            if (category.is_some() || older_than_days.is_some())
                && view.as_deref() != Some("cleanup")
            {
                die("--category and --older-than-days require --view cleanup");
            }
            let mut query = Vec::new();
            if !all_projects {
                query.push(format!("project={}", encode(&project())));
            }
            for (key, value) in [("view", view), ("version", version), ("category", category)] {
                if let Some(value) = value {
                    query.push(format!("{key}={}", encode(&value)));
                }
            }
            for (key, value) in [
                ("limit", limit),
                ("offset", offset),
                ("older_than_days", older_than_days),
            ] {
                if let Some(value) = value {
                    query.push(format!("{key}={value}"));
                }
            }
            let route = if query.is_empty() {
                "/storage/details".to_string()
            } else {
                format!("/storage/details?{}", query.join("&"))
            };
            emit(call_root("GET", &route, None));
        }
        StorageCommand::MoveLogs {
            agent,
            confirm,
            preview_token,
        } => {
            let mut body = json!({"action":"logs","project":project(),"agent":agent});
            storage_confirmation(&mut body, confirm, preview_token);
            emit(call_root("POST", "/storage/manage", Some(body)));
        }
        StorageCommand::PurgeTrash {
            category,
            batch,
            global,
            confirm,
            preview_token,
        } => {
            if global && category != "metrics" {
                die("--global is only valid for metrics trash");
            }
            if global && explicit_project().is_some() {
                die("--global conflicts with --project");
            }
            let mut body = json!({"action":"trash","category":category,"batch":batch});
            if !global {
                body["project"] = json!(project());
            }
            storage_confirmation(&mut body, confirm, preview_token);
            emit(call_root("POST", "/storage/manage", Some(body)));
        }
        StorageCommand::Compact {
            projects,
            confirm,
            preview_token,
        } => {
            let (path, mut body) = if let Some(projects) = projects {
                if explicit_project().is_some() {
                    die("--projects conflicts with --project");
                }
                ("/storage/compactions", json!({"projects":projects}))
            } else {
                (
                    "/storage/manage",
                    json!({"action":"compact","project":project()}),
                )
            };
            storage_confirmation(&mut body, confirm, preview_token);
            emit(call_root("POST", path, Some(body)));
        }
        StorageCommand::Compactions { job } => {
            if explicit_project().is_some() {
                die("compactions is installation-wide. Omit --project");
            }
            let mut path = "/storage/compactions".to_owned();
            if let Some(id) = job {
                path.push('/');
                path.push_str(&id);
            }
            emit(call_root("GET", &path, None));
        }
        StorageCommand::CancelCompaction { job } => {
            if explicit_project().is_some() {
                die("cancel-compaction is installation-wide. Omit --project");
            }
            emit(call_root(
                "POST",
                &format!("/storage/compactions/{job}/cancel"),
                Some(json!({})),
            ));
        }
        StorageCommand::Cleanup {
            category,
            confirm,
            permanent,
        } => {
            emit(post(
                &format!("/projects/{}/cleanup", project()),
                json!({"category":category,"confirm":confirm,"permanent":permanent}),
            ));
        }
    }
}

fn storage_confirmation(body: &mut Value, confirm: bool, preview_token: Option<String>) {
    if confirm {
        body["confirm"] = json!(true);
        body["preview_token"] =
            json!(preview_token.unwrap_or_else(|| die("--confirm requires --preview-token")));
    }
}

fn add(query: &mut String, key: &str, value: impl ToString) {
    query.push_str(&format!("&{key}={}", encode(&value.to_string())));
}

pub fn metrics(cmd: MetricsCommand, global: bool) {
    if global && explicit_project().is_some() {
        die("--global conflicts with --project");
    }
    let (method, path, body, combined) = match cmd {
        MetricsCommand::Samples {
            entity,
            metric,
            from,
            to,
            scope,
            resolution_secs,
            order,
            cursor,
            projects,
            page,
        } => {
            let mut q = page.query();
            for (k, v) in [
                ("entity", Some(entity)),
                ("metric", Some(metric)),
                ("scope", Some(scope)),
                ("order", Some(order)),
                ("cursor", cursor),
                ("projects", projects.clone()),
            ] {
                if let Some(v) = v {
                    add(&mut q, k, v);
                }
            }
            for (k, v) in [
                ("from", from),
                ("to", to),
                ("resolution_secs", resolution_secs.map(i64::from)),
            ] {
                if let Some(v) = v {
                    add(&mut q, k, v);
                }
            }
            if projects.is_some() {
                require_owner();
            }
            if projects.is_some() && (global || explicit_project().is_some()) {
                die("--projects conflicts with --global and --project");
            }
            (
                "GET",
                format!(
                    "/metrics{}?{q}",
                    if projects.is_some() { "/projects" } else { "" }
                ),
                None,
                projects.is_some(),
            )
        }
        MetricsCommand::Series {
            entity,
            after,
            page,
        } => {
            let mut q = page.query();
            if let Some(v) = entity {
                add(&mut q, "entity", v);
            }
            if let Some(v) = after {
                add(&mut q, "after", v);
            }
            ("GET", format!("/metrics/series?{q}"), None, false)
        }
        MetricsCommand::Summary {
            agent,
            scope,
            after,
            page,
        } => {
            let mut q = page.query();
            add(&mut q, "scope", scope);
            if let Some(v) = agent {
                add(&mut q, "agent", v);
            }
            if let Some(v) = after {
                add(&mut q, "after", v);
            }
            ("GET", format!("/metrics/summary?{q}"), None, false)
        }
        MetricsCommand::Latest {
            entity,
            metric,
            after,
            page,
        } => {
            let mut q = page.query();
            add(&mut q, "entity", entity);
            add(&mut q, "metric", metric);
            if let Some(v) = after {
                add(&mut q, "after", v);
            }
            ("GET", format!("/metrics/latest?{q}"), None, false)
        }
        MetricsCommand::Maintain {
            action,
            selection_file,
            resolution_secs,
            confirm,
        } => {
            require_owner();
            let mut b = json!({"action":if confirm {action.clone()}else{format!("preview_{action}")},"selection":read_json(&selection_file),"confirm":confirm});
            if let Some(v) = resolution_secs {
                b["resolution_secs"] = json!(v);
            }
            ("POST", "/metrics/maintenance".into(), Some(b), false)
        }
        MetricsCommand::Reset { confirm } => {
            require_owner();
            (
                "POST",
                "/metrics/reset".into(),
                Some(json!({"confirm":confirm})),
                false,
            )
        }
    };
    emit(if global || combined {
        call_root(method, &path, body)
    } else {
        call(method, &path, body)
    });
}

/// Scan only exact journal locations; do not follow links or inspect unrelated project files.
pub fn activity_coverage(path: &std::path::Path) -> std::io::Result<Value> {
    use std::{collections::BTreeMap, fs, io};
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let is_dir = |p: &std::path::Path| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir());
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_file() {
        files.push(path.to_owned());
    } else if !metadata.is_dir() {
        return Err(io::Error::other(
            "expected a regular activity file or directory",
        ));
    } else if is_dir(&path.join("projects")) {
        for project in fs::read_dir(path.join("projects"))? {
            let project = project?;
            if project.file_type()?.is_dir() && is_dir(&project.path().join("logs")) {
                dirs.push(project.path().join("logs"));
            }
        }
    } else {
        dirs.push(if is_dir(&path.join("logs")) {
            path.join("logs")
        } else {
            path.to_owned()
        });
    }
    for dir in dirs {
        for file in fs::read_dir(dir)? {
            let file = file?;
            if file.file_type()?.is_file()
                && file.path().extension().is_some_and(|ext| ext == "activity")
            {
                files.push(file.path());
            }
        }
    }
    let mut totals: BTreeMap<String, [u64; 3]> = BTreeMap::new();
    for file in &files {
        for row in crate::activity::coverage(file)?
            .as_array()
            .into_iter()
            .flatten()
        {
            let count = totals
                .entry(row["event"].as_str().unwrap_or("unknown").into())
                .or_default();
            for (i, key) in ["displayed", "omitted", "unknown"].iter().enumerate() {
                count[i] += row[key].as_u64().unwrap_or(0);
            }
        }
    }
    let events: Vec<_> = totals.into_iter().map(|(event,[displayed,omitted,unknown])|json!({ "event":event,"displayed":displayed,"omitted":omitted,"unknown":unknown })).collect();
    Ok(json!({"files":files.len(),"events":events}))
}

#[cfg(test)]
mod storage_cli_tests {
    use super::*;

    #[test]
    fn management_preview_omits_confirmation_fields() {
        let mut preview = json!({"action":"logs","project":"project-id","agent":1});
        storage_confirmation(&mut preview, false, None);
        assert!(preview.get("confirm").is_none());
        assert!(preview.get("preview_token").is_none());

        storage_confirmation(&mut preview, true, Some("fingerprint".into()));
        assert_eq!(preview["confirm"], true);
        assert_eq!(preview["preview_token"], "fingerprint");
    }
}
