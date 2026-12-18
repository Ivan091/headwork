//! The headwork MCP tool hint line.

use headwork::ops::mcp_missing::hint_line;

#[test]
fn the_hint_line_carries_the_exact_select_query_and_the_missing_clause() {
    let tools = vec!["report".to_owned(), "done".to_owned()];
    let line = hint_line(&tools, "S:/bin/headwork.exe");
    assert!(line.contains("2 tools"), "{line}");
    assert!(
        line.contains(
            "`select:mcp__plugin_headwork_headwork__report,mcp__plugin_headwork_headwork__done`"
        ),
        "{line}"
    );
    assert!(line.contains("`S:/bin/headwork.exe mcp-missing`"), "{line}");
    assert!(
        line.contains("`S:/bin/headwork.exe recap --write -`"),
        "{line}"
    );
}
