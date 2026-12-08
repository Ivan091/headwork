//! The one rule that decides whether the epic runner starts a child (`child_refusal`): any project headwork runs, a kind
//! its own project allows.
#![expect(clippy::unwrap_used, reason = "tests fail loudly on a bad config")]

use headwork_core::Config;
use headwork_core::backlog::child_refusal;

const CONFIG: &str = "[machine]
host = \"wmux\"

[project.alpha]
main = \"S:/alpha\"
main_only = [\"code\"]

[project.beta]
main = \"S:/beta\"
";

#[test]
fn a_child_of_any_project_headwork_runs_may_start_and_its_own_project_decides_its_kind() {
    let config = Config::parse(CONFIG, "test").unwrap();
    let cases = [
        ("alpha", Some("explore"), None),
        ("beta", Some("code"), None),
        ("beta", None, None),
        ("beta", Some("explore"), None),
        ("alpha", Some("code"), Some("main-only")),
        ("gamma", Some("code"), Some("not a project headwork runs")),
        ("beta", Some("review"), Some("never started")),
        ("beta", Some("scene"), Some("[epics] kinds")),
    ];
    for (project, kind, expected) in cases {
        let refusal = child_refusal(&config, project, kind);
        match expected {
            None => assert_eq!(refusal, None, "{project} {kind:?}"),
            Some(part) => assert!(
                refusal.as_deref().is_some_and(|why| why.contains(part)),
                "{project} {kind:?}: {refusal:?}"
            ),
        }
    }
}
