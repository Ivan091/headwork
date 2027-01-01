//! The analyzer's report (`docs/backlog.md`, section 15, idea flow F2): the verdict, the report's checks, the verdict
//! checks against the item, and the plan file's fixed headings.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use headwork_core::backlog::{
    AnalysisReport, Closing, ClosingRefusal, GoQuestion, GrillAnswer, GrillPick, ItemKind,
    MAX_QUESTIONS, PlanView, ReportRefusal, Verdict, VerdictFacts, VerdictRefusal, check_verdict,
    disposition_pick, meta_digest, plan_meta, previous_digest, ready_note, render_plan,
    verdict_line,
};
use proptest::prelude::*;

fn report(questions: &[&str]) -> AnalysisReport {
    let questions: Vec<String> = questions.iter().map(|q| (*q).to_owned()).collect();
    AnalysisReport::new("It asks for X.", "S, 1M tokens", &questions).unwrap()
}

#[test]
fn a_verdict_reads_and_writes_its_three_words() {
    for (word, verdict) in [
        ("single", Verdict::Single),
        ("epic", Verdict::Epic),
        ("reject", Verdict::Reject),
    ] {
        assert_eq!(word.parse::<Verdict>().unwrap(), verdict, "{word}");
        assert_eq!(verdict.to_string(), word, "{word}");
    }
    assert!("Single".parse::<Verdict>().is_err(), "case matters");
    assert!("partial".parse::<Verdict>().is_err(), "no partial verdict");
}

#[test]
fn a_report_needs_a_summary_an_estimate_and_at_most_five_questions_none_empty() {
    let many: Vec<String> = (0..=MAX_QUESTIONS).map(|n| format!("q{n}")).collect();
    let cases: [(&str, &str, Vec<String>, ReportRefusal); 6] = [
        ("  ", "S", vec![], ReportRefusal::EmptySummary),
        ("sum", "\n", vec![], ReportRefusal::EmptyEstimate),
        (
            "sum",
            "S",
            many,
            ReportRefusal::TooManyQuestions { count: 6 },
        ),
        (
            "sum",
            "S",
            vec!["ok".to_owned(), " \t".to_owned()],
            ReportRefusal::EmptyQuestion { number: 2 },
        ),
        (
            "sum\n## Verdict\nsneaky",
            "S",
            vec![],
            ReportRefusal::HeadingLine { field: "summary" },
        ),
        (
            "sum",
            "S",
            vec!["## Why".to_owned()],
            ReportRefusal::HeadingLine { field: "questions" },
        ),
    ];
    for (summary, estimate, questions, refusal) in cases {
        assert_eq!(
            AnalysisReport::new(summary, estimate, &questions),
            Err(refusal.clone()),
            "{refusal}"
        );
    }
    let five: Vec<String> = (1..=MAX_QUESTIONS)
        .map(|n| format!(" q{n}\n more "))
        .collect();
    let ok = AnalysisReport::new("  sum  ", " S ", &five).unwrap();
    assert_eq!(ok.summary(), "sum");
    assert_eq!(ok.estimate(), "S");
    assert_eq!(ok.questions()[0], "q1 more", "folded to one line");
    assert_eq!(ok.questions().len(), MAX_QUESTIONS);
}

#[test]
fn a_verdict_is_checked_against_the_item_s_kind_brief_and_children() {
    let item = |has_brief| VerdictFacts {
        kind: ItemKind::Item,
        has_brief,
        open_children: 0,
    };
    let epic = |open_children| VerdictFacts {
        kind: ItemKind::Epic,
        has_brief: false,
        open_children,
    };
    let rows = [
        (Verdict::Single, item(true), Ok(())),
        (Verdict::Single, item(false), Err(VerdictRefusal::NoBrief)),
        (Verdict::Single, epic(2), Err(VerdictRefusal::SingleForEpic)),
        (Verdict::Epic, item(true), Err(VerdictRefusal::NotEpic)),
        (Verdict::Epic, epic(0), Err(VerdictRefusal::NoChildren)),
        (Verdict::Epic, epic(3), Ok(())),
        (Verdict::Reject, item(false), Ok(())),
        (Verdict::Reject, epic(0), Ok(())),
    ];
    for (verdict, facts, expected) in rows {
        assert_eq!(
            check_verdict(verdict, facts),
            expected,
            "{verdict} {facts:?}"
        );
    }
    assert!(
        VerdictRefusal::NoBrief
            .to_string()
            .contains("`analysis_brief` first")
    );
    assert!(
        VerdictRefusal::NotEpic
            .to_string()
            .contains("`analysis_split` first")
    );
    assert!(
        VerdictRefusal::NoChildren
            .to_string()
            .contains("`plan_add`")
    );
    assert!(
        VerdictRefusal::SingleForEpic
            .to_string()
            .contains("it is an epic: verdict `epic` or `reject`")
    );
}

#[test]
fn the_verdict_line_and_the_ready_note() {
    assert_eq!(verdict_line(Verdict::Single, 0), "single");
    assert_eq!(verdict_line(Verdict::Epic, 3), "epic: 3 children");
    assert_eq!(verdict_line(Verdict::Reject, 2), "reject");
    assert_eq!(
        ready_note("epic: 3 children"),
        "analysis ready: epic: 3 children"
    );
}

#[test]
fn render_writes_the_fixed_sections_first_and_keeps_the_title_and_the_free_sections() {
    let existing = "# Idea 7\n\nintro line\n\n## What and why\n\nBecause.\n\n## summary\n\nold summary\n\n\
                    ## Risks\n\n- one\n- two\n\n## Questions\n\n1. old?\n";
    let text = render_plan(
        existing,
        &report(&["Which project?", "Who reviews?"]),
        "single",
    );
    assert_eq!(
        text,
        "# Idea 7\n\nintro line\n\n## Summary\n\nIt asks for X.\n\n## Verdict\n\nsingle\n\n## Estimate\n\n\
         S, 1M tokens\n\n## Questions\n\n1. Which project?\n2. Who reviews?\n\n## Answers\n\nnone\n\n\
         ## What and why\n\nBecause.\n\n\
         ## Risks\n\n- one\n- two\n"
    );
    assert!(!text.contains("old summary"), "{text}");
    assert!(!text.contains("old?"), "{text}");
}

#[test]
fn render_of_an_empty_file_and_no_questions_says_none() {
    let text = render_plan("", &report(&[]), "reject");
    assert_eq!(
        text,
        "## Summary\n\nIt asks for X.\n\n## Verdict\n\nreject\n\n## Estimate\n\nS, 1M tokens\n\n## Questions\n\nnone\n\n\
         ## Answers\n\nnone\n"
    );
}

#[test]
fn render_writes_the_grill_s_answers_and_pick_after_the_questions() {
    let answers = vec![
        GrillAnswer::new("Which\n project?", "headwork"),
        GrillAnswer::new("Who reviews?", "  the user,\n  then CI "),
    ];
    let report = report(&[]).with_grill(answers, Some(GrillPick::Park));
    let existing = "# t\n\n## Answers\n\n1. old \u{2014} gone\n\n## Risks\n\nnone\n";
    let text = render_plan(existing, &report, "single");
    assert!(
        text.contains(
            "## Questions\n\nnone\n\n## Answers\n\n1. Which project? \u{2014} headwork\n\
             2. Who reviews? \u{2014} the user, then CI\n\nPick: park\n\n## Risks\n\nnone\n"
        ),
        "{text}"
    );
    assert!(!text.contains("old"), "{text}");
    assert_eq!(render_plan(&text, &report, "single"), text);
    let picked_only = report_with_pick_only();
    let text = render_plan("", &picked_only, "reject");
    assert!(
        text.ends_with("## Answers\n\nnone\n\nPick: drop\n"),
        "{text}"
    );
}

fn report_with_pick_only() -> AnalysisReport {
    report(&[]).with_grill(Vec::new(), Some(GrillPick::Drop))
}

#[test]
fn the_digest_holds_the_fixed_sections_of_an_earlier_plan() {
    let plan = render_plan(
        "## Children\n\n1. a\n",
        &report(&["Which project?"]),
        "epic: 2 children",
    );
    let digest = previous_digest(&plan).unwrap();
    for part in [
        "## Summary\n\nIt asks for X.",
        "## Verdict\n\nepic: 2 children",
        "## Estimate",
        "## Questions\n\n1. Which project?",
    ] {
        assert!(digest.contains(part), "{part:?} in {digest}");
    }
    assert!(!digest.contains("Children"), "{digest}");
    assert_eq!(
        previous_digest("# t\n\n## QUESTIONS\n\n1. q\n").as_deref(),
        Some("## Questions\n\n1. q\n")
    );
    assert_eq!(previous_digest("# t\n\n## Notes\n\nfree\n"), None);
    assert_eq!(previous_digest(""), None);
}

fn line() -> impl Strategy<Value = String> {
    prop_oneof![
        "[a-z ]{0,12}".prop_map(|s| s),
        Just("## Summary".to_owned()),
        Just("## Notes".to_owned()),
        Just("## questions".to_owned()),
        Just("# Title".to_owned()),
        Just(String::new()),
        Just("### sub".to_owned()),
    ]
}

proptest! {
    #[test]
    fn rendering_twice_gives_the_same_text(lines in prop::collection::vec(line(), 0..20), n in 0..=MAX_QUESTIONS) {
        let existing = lines.join("\n");
        let questions: Vec<String> = (0..n).map(|i| format!("question {i}")).collect();
        let report = AnalysisReport::new("sum", "est", &questions).unwrap();
        let once = render_plan(&existing, &report, "single");
        let twice = render_plan(&once, &report, "single");
        prop_assert_eq!(&once, &twice);
        prop_assert!(once.contains("## Summary\n\nsum\n"), "{}", once);
    }
}

#[test]
fn render_keeps_the_indent_of_a_free_section_s_first_line() {
    let existing = "## Sketch\n\n    fn main() {}\n    more\n\n";
    let text = render_plan(existing, &report(&[]), "single");
    assert!(
        text.ends_with("## Sketch\n\n    fn main() {}\n    more\n"),
        "{text}"
    );
    assert_eq!(render_plan(&text, &report(&[]), "single"), text);
}

#[test]
fn the_plan_meta_keeps_the_fixed_fields_and_reads_back_as_the_view_and_the_digest() {
    let report = report(&["Which project?"]).with_grill(
        vec![GrillAnswer::new("Scope?", "small")],
        Some(GrillPick::Go),
    );
    let meta = plan_meta(&report, "epic: 2 children", &[(3, "first"), (4, "second")]);
    assert_eq!(meta["verdict"], serde_json::json!("epic: 2 children"));
    assert_eq!(meta["pick"], serde_json::json!("go"));
    assert_eq!(
        meta["children"],
        serde_json::json!([{ "id": 3, "title": "first" }, { "id": 4, "title": "second" }])
    );
    let view = PlanView::from_meta(&meta).unwrap();
    let text = render_plan("", &report, "epic: 2 children");
    assert_eq!(view.summary, "It asks for X.");
    assert_eq!(view.verdict, "epic: 2 children");
    assert_eq!(view.questions, ["Which project?"]);
    assert_eq!(view.answers, ["Scope? \u{2014} small"]);
    assert!(
        text.contains("## Answers\n\n1. Scope? \u{2014} small\n\nPick: go\n"),
        "{text}"
    );
    assert_eq!(
        meta_digest(&meta).unwrap(),
        previous_digest(&text).unwrap(),
        "the meta and the text give one digest"
    );
    assert_eq!(PlanView::from_meta(&serde_json::json!({})), None);
    assert_eq!(meta_digest(&serde_json::json!({ "size": 3 })), None);
}

#[test]
fn decided_proposals_come_before_the_plain_answers() {
    use headwork_core::backlog::{plan_meta, render_answers_decided};
    let answers = vec![GrillAnswer::new("Which project?", "headwork")];
    let decided = "1. Use X \u{2014} accepted\n2. Use Y \u{2014} took B: Z";
    assert_eq!(
        render_answers_decided(decided, &answers, Some(GrillPick::Go), None),
        "1. Use X \u{2014} accepted\n2. Use Y \u{2014} took B: Z\n\n1. Which project? \u{2014} headwork\n\nPick: go"
    );
    assert_eq!(
        render_answers_decided(decided, &[], None, None),
        decided,
        "no `none` next to decisions"
    );
    assert_eq!(render_answers_decided("none", &[], None, None), "none");
    let report = report(&[]).with_decisions(decided);
    let meta = plan_meta(&report, "single", &[]);
    assert_eq!(meta["decisions"].as_array().unwrap().len(), 2);
}

#[test]
fn only_a_question_about_the_item_with_park_and_drop_picks() {
    type Row<'a> = (
        &'a str,
        &'a [&'a str],
        bool,
        &'a str,
        Option<Option<GrillPick>>,
    );
    let table: &[Row<'_>] = &[
        (
            "#7?",
            &["Fix", "Park", "Drop"],
            false,
            "Drop",
            Some(Some(GrillPick::Drop)),
        ),
        (
            "#7?",
            &["Fix", "Park", "Drop"],
            false,
            "Park",
            Some(Some(GrillPick::Park)),
        ),
        ("#7?", &["Fix", "Park", "Drop"], false, "Fix", Some(None)),
        (
            "#7?",
            &["Fix", "Park", "Drop"],
            false,
            "Drop the test",
            Some(None),
        ),
        ("#77?", &["Fix", "Park", "Drop"], false, "Drop", None),
        (
            "Close PR #7?",
            &["Fix", "Park", "Drop"],
            false,
            "Drop",
            None,
        ),
        (
            "Merge pull request #7?",
            &["Fix", "Park", "Drop"],
            false,
            "Drop",
            None,
        ),
        (
            "#7 overlaps #9: what of #9?",
            &["Keep", "Park", "Drop"],
            false,
            "Drop",
            None,
        ),
        ("The flag?", &["Keep", "Park", "Drop"], false, "Drop", None),
        ("#7?", &["Keep", "Drop"], false, "Drop", None),
        ("#7?", &["Fix", "Park", "Drop"], true, "Drop", None),
    ];
    for (question, options, multi_select, answer, want) in table {
        let options: Vec<String> = options.iter().map(|label| (*label).to_owned()).collect();
        let asked = GoQuestion {
            multi_select: *multi_select,
            options: &options,
            picked: &[],
        };
        assert_eq!(
            disposition_pick(&asked, (question, answer), 7),
            *want,
            "{question} {answer}"
        );
    }
}

#[test]
fn a_closing_reason_is_checked() {
    assert_eq!(Closing::new(7, Verdict::Reject, None, None), Ok(None));
    assert_eq!(
        Closing::new(7, Verdict::Reject, Some(" run  12 "), None),
        Ok(Some(Closing::Done("run 12".to_owned())))
    );
    assert_eq!(
        Closing::new(7, Verdict::Reject, None, Some(8)),
        Ok(Some(Closing::Duplicate(8)))
    );
    let refused = [
        (Verdict::Reject, Some("#1"), Some(8), ClosingRefusal::Both),
        (
            Verdict::Reject,
            Some("done"),
            None,
            ClosingRefusal::NoEvidence,
        ),
        (Verdict::Reject, None, Some(7), ClosingRefusal::Itself(7)),
        (Verdict::Single, None, Some(8), ClosingRefusal::NotRejected),
    ];
    for (verdict, done_by, duplicate_of, want) in refused {
        assert_eq!(Closing::new(7, verdict, done_by, duplicate_of), Err(want));
    }
}
