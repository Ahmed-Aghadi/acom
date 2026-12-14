//! The offline topic index follows the headings of the shipped user manual.
use super::*;

pub const MANUAL: &str = include_str!("../docs/usage.md");

#[derive(serde::Serialize)]
struct Topic<'a> {
    id: String,
    title: &'a str,
    #[serde(skip)]
    text: &'a str,
}

// The manual uses plain level 2/3 headings and triple-backtick code blocks.
// The CLI integration test checks these boundaries against the Markdown parser.
fn topics(source: &str) -> Vec<Topic<'_>> {
    let mut headings = Vec::new();
    let mut fenced = false;
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        if line.starts_with("```") {
            fenced = !fenced;
        } else if !fenced
            && let Some(title) = line
                .strip_prefix("## ")
                .or_else(|| line.strip_prefix("### "))
        {
            headings.push((offset, title.trim()));
        }
        offset += line.len();
    }
    headings.push((source.len(), ""));
    headings
        .windows(2)
        .map(|pair| {
            let (start, title) = pair[0];
            Topic {
                id: title.to_lowercase().replace(',', "").replace(' ', "-"),
                title,
                text: source[start..pair[1].0].trim_end(),
            }
        })
        .collect()
}

fn section(query: &str) -> &'static str {
    let mut matches = Vec::new();
    for topic in topics(MANUAL) {
        if topic.id == query {
            return topic.text;
        }
        if topic.id.split('-').any(|word| word == query) {
            matches.push(topic);
        }
    }
    match matches.as_slice() {
        [only] => only.text,
        [] => die("Unknown topic. Run acom usage --list or search with acom usage --list TEXT"),
        _ => {
            let choices = matches
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            die(&format!(
                "Several topics match. Choose one of {choices} or run acom usage --list"
            ))
        }
    }
}

pub fn show(input: Option<&str>, list: bool) {
    let query = input.map(|value| value.trim().to_lowercase());
    if query.as_deref() == Some("") {
        die("Enter a topic or run acom usage --list");
    }
    if list {
        let mut entries = topics(MANUAL);
        if let Some(phrase) = query {
            entries.retain(|topic| topic.text.to_lowercase().contains(&phrase));
        }
        if cli_options().json {
            output_json(&json!({"topics":entries}));
        } else if entries.is_empty() {
            println!("No matching sections. Run acom usage --list to see all topics.");
        } else {
            println!("Read a section with acom usage TOPIC\n");
            for topic in entries {
                println!("  {:<40} {}", topic.id, topic.title);
            }
        }
        return;
    }
    let selected = query.as_deref().map(|key| format!("{}\n", section(key)));
    let usage = selected.as_deref().unwrap_or(MANUAL);
    if cli_options().json {
        output_json(&json!({"usage":usage}));
    } else {
        print!("{usage}");
    }
}
