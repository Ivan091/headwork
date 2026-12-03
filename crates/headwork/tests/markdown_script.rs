//! Runs the Markdown renderer of the ticket panel in node against a small fake page: hostile text stays text.

#![expect(clippy::expect_used, reason = "tests")]

use std::process::Command;

#[test]
fn the_markdown_renderer_shows_raw_html_as_text_and_keeps_only_safe_links_and_images() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let harness = format!("{dir}/tests/markdown_script.js");
    let script = format!("{dir}/../../dash/markdown.js");
    let output = Command::new("node")
        .args([&harness, &script])
        .output()
        .expect("node is needed to test the markdown renderer");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
