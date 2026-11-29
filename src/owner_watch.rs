use clap::Args as ClapArgs;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(ClapArgs)]
#[command(
    about = "Wait for project lifecycle changes, messages or lock availability without consuming agent notifications",
    after_help = "With no filters, watches all lifecycle changes and messages. --agents/--states/--status-text select lifecycle events; --messages/--thread select messages. A --lock filter checks availability on the initial snapshot and matches transitions to enabled and free after a cursor. Removing project access to a global lock ends that watch at its revocation event. Filters combine with OR. States filter transition destinations, not current states. Messages include their IDs, not bodies; use acom read ID. Oversized event stubs can be read with acom history EVENT_ID.\n\nWithout --after, starts at the current event cursor. --after 0 replays retained history. Reuse the returned cursor with the same project and filters. A timeout returns an empty events array and a cursor. This command never marks messages read or handled, and never acknowledges agent notifications."
)]
pub struct Args {
    /// Return when this lock is enabled and free.
    #[arg(long)]
    lock: Option<String>,
    /// Watch the shared lock of this name across participating projects.
    #[arg(long, requires = "lock")]
    global: bool,
    /// Lifecycle agents: all or comma-separated project-local IDs.
    #[arg(long)]
    agents: Option<String>,
    /// Lifecycle destination states, separated by commas.
    #[arg(long, value_delimiter = ',', value_parser = crate::app::STATES)]
    states: Option<Vec<String>>,
    /// Include custom-status changes alongside lifecycle changes.
    #[arg(long)]
    status_text: bool,
    /// Watch messages (from agents and user).
    #[arg(long)]
    messages: bool,
    /// Watch messages in this thread only.
    #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
    thread: Option<i64>,
    /// Exclusive event cursor returned by a previous watch; 0 replays history.
    #[arg(long, value_parser = clap::value_parser!(i64).range(0..))]
    after: Option<i64>,
    /// Maximum wait: 0s checks once, up to 1h. Always returns a bounded JSON page.
    #[arg(long, default_value = "60s")]
    timeout: String,
    #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(i64).range(1..=200))]
    limit: i64,
    #[arg(long, default_value_t = 16000, value_parser = clap::value_parser!(i64).range(512..=65536))]
    max_bytes: i64,
}

pub fn run(args: Args) {
    if crate::my_id().is_some() {
        crate::die("watch is an owner command; agents use wait or subscribe");
    }
    let seconds = crate::duration(&args.timeout);
    if seconds > 3600 {
        crate::die("watch timeout must be between 0s and 1h");
    }
    let lifecycle = args.agents.is_some() || args.states.is_some() || args.status_text;
    let messages = args.messages || args.thread.is_some();
    let defaults = !lifecycle && !messages && args.lock.is_none();
    let mut path = format!(
        "/watch?lifecycle={}&messages={}&status_text={}&limit={}&max_bytes={}",
        u8::from(lifecycle || defaults),
        u8::from(messages || defaults),
        u8::from(args.status_text),
        args.limit,
        args.max_bytes
    );
    if let Some(name) = args.lock {
        path += &format!(
            "&lock={}&global={}",
            crate::encode(&name),
            u8::from(args.global)
        );
    }
    if let Some(agents) = args.agents {
        path += &format!("&agents={}", crate::encode(&agents));
    }
    if let Some(states) = args.states {
        path += &format!("&states={}", crate::encode(&states.join(",")));
    }
    if let Some(thread) = args.thread {
        path += &format!("&thread={thread}");
    }
    let deadline = Instant::now() + Duration::from_secs(seconds);
    if crate::project_here_with_timeout(Some(request_timeout(deadline))).is_none() {
        crate::die(
            "this folder isn't in an acom project; select --project UUID or use acom project add",
        );
    }
    let mut cursor = args.after;
    loop {
        let query = cursor.map_or_else(|| path.clone(), |id| format!("{path}&after={id}"));
        let mut value =
            crate::request_with_timeout("GET", &query, None, Some(request_timeout(deadline)))
                .unwrap_or_else(|(_, error)| {
                    crate::die(&format!(
                        "{error}{}",
                        cursor
                            .map(|id| format!("; resume this watch with --after {id}"))
                            .unwrap_or_default()
                    ))
                });
        let next = value["cursor"]
            .as_i64()
            .filter(|id| *id >= cursor.unwrap_or(0));
        let events = value["events"].as_array();
        if next.is_none() || events.is_none() || value["has_more"].as_bool().is_none() {
            crate::die("invalid watch response; retain the previous cursor");
        }
        cursor = next;
        if !events.unwrap().is_empty() || value["lock_available"] == true {
            output(&value);
            return;
        }
        if Instant::now() >= deadline {
            value["timed_out"] = json!(true);
            output(&value);
            return;
        }
        std::thread::sleep(
            deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_secs(1)),
        );
    }
}

fn output(value: &Value) {
    crate::write_stdout(format_args!("{value}\n"));
}

fn request_timeout(deadline: Instant) -> Duration {
    deadline
        .saturating_duration_since(Instant::now())
        .min(Duration::from_secs(10))
        .max(Duration::from_secs(1))
}
