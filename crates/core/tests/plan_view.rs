//! The plan file's fixed sections as the dashboard's Review panel reads them (`docs/dashboard.md`, section 7b).

#![expect(clippy::unwrap_used, reason = "tests")]

use headwork_core::backlog::{AnalysisReport, plan_view, render_plan};

#[test]
fn a_rendered_plan_reads_back_into_its_four_sections() {
    let report = AnalysisReport::new(
        "Do it in two steps.",
        "M, 2-4M tokens",
        &["Which project?".to_owned(), "By when?".to_owned()],
    )
    .unwrap();
    let text = render_plan("# Title\n\n## Risks\n\nnone\n", &report, "epic: 2 children");
    let view = plan_view(&text);
    assert_eq!(view.summary, "Do it in two steps.", "summary");
    assert_eq!(view.verdict, "epic: 2 children", "verdict");
    assert_eq!(view.estimate, "M, 2-4M tokens", "estimate");
    assert_eq!(view.questions, ["Which project?", "By when?"], "questions");
}

#[test]
fn no_questions_and_a_missing_section_read_as_empty() {
    let report = AnalysisReport::new("Small.", "S", &[]).unwrap();
    let view = plan_view(&render_plan("", &report, "single"));
    assert!(view.questions.is_empty(), "none is no question");
    let bare = plan_view("# Only a title\n");
    assert_eq!(bare.summary, "", "an absent section is empty");
    assert!(
        bare.questions.is_empty(),
        "no questions without the section"
    );
}
