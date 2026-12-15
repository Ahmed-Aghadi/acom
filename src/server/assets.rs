use super::Reply;

// Keep the classic script's lexical scope and initialization order. The browser
// needs one request and the binary needs no runtime files or JS build tools.
const WORKSPACE: &str = concat!(
    include_str!("../ui/01-runtime.js"),
    include_str!("../ui/02-requests.js"),
    include_str!("../ui/03-overview.js"),
    include_str!("../ui/03-storage-details.js"),
    include_str!("../ui/03-storage.js"),
    include_str!("../ui/04-agents-and-locks.js"),
    include_str!("../ui/05-conversation.js"),
    include_str!("../ui/05-message-search.js"),
    include_str!("../ui/05-read-progress.js"),
    include_str!("../ui/05-reading-layout.js"),
    include_str!("../ui/05-thread-window.js"),
    include_str!("../ui/06-agent-details.js"),
    include_str!("../ui/07-permissions.js"),
    include_str!("../ui/08-activity.js"),
    include_str!("../ui/09-configuration.js"),
    include_str!("../ui/10-commands.js"),
    include_str!("../ui/11-launch-and-resume.js"),
    include_str!("../ui/12-forms-and-navigation.js"),
);

pub(super) fn get(name: &str) -> Option<Reply> {
    Some(match name {
        "workspace.css" => Reply::Style(include_str!("../ui/workspace.css")),
        "workspace.js" => Reply::Script(WORKSPACE),
        "user-guide.md" => Reply::Text(crate::manual::MANUAL),
        "markdown-it-15.0.3.min.js" => {
            Reply::Script(include_str!("../vendor/markdown-it-15.0.3.min.js"))
        }
        "markdown-NOTICES.txt" => Reply::Text(include_str!("../vendor/NOTICES.txt")),
        "dashboard.js" => Reply::Script(include_str!("../dashboard.js")),
        "permission-review.js" => Reply::Script(include_str!("../permission-review.js")),
        "permission-options.js" => Reply::Script(include_str!("../permission-options.js")),
        "ui-navigation.js" => Reply::Script(include_str!("../ui-navigation.js")),
        "charts.js" => Reply::Script(include_str!("../charts.js")),
        "project-data.js" => Reply::Script(include_str!("../project-data.js")),
        "issues.js" => Reply::Script(include_str!("../issues.js")),
        "backup-history.js" => Reply::Script(include_str!("../backup-history.js")),
        _ => return None,
    })
}
