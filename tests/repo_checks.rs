//! Repository checks performed when the broker starts.

mod common;

use common::TestRepo;

#[test]
fn broker_posts_gitignore_warning_to_general_room() {
    let repo = TestRepo::new("gitignore-warning", false);

    repo.start();

    let warning = repo.events().into_iter().find(|event| {
        event["body"]["text"].as_str().is_some_and(|text| text.contains("added the .agentmesh/ lines to .gitignore"))
    });
    let warning = warning.expect("broker startup warning should be recorded");
    assert_eq!(warning["kind"], "system");
    assert_eq!(warning["room"], "general");
    assert_eq!(warning["from"], "system");
    assert!(std::fs::read_to_string(repo.dir.join(".gitignore")).unwrap().contains(".agentmesh/*"));

    repo.ok(&["stop"]);
}
