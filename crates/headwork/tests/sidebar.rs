//! `headwork sidebar install` against a fake release source and a temporary home.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use headwork::ops::sidebar::{PLUGIN_SHA256, PLUGIN_URL, install, install_pinned, layout_text};
use headwork_adapters::release::{Asset, FakeReleases, ReleaseInfo};

const PLUGIN: &[u8] = b"plugin";

fn releases() -> FakeReleases {
    let releases = FakeReleases::new();
    releases.publish(
        ReleaseInfo {
            tag: "v0.12.0".to_owned(),
            published_at: String::new(),
            assets: vec![Asset {
                name: "zj_radar.wasm".to_owned(),
                url: PLUGIN_URL.to_owned(),
            }],
        },
        vec![(PLUGIN_URL.to_owned(), PLUGIN.to_vec())],
    );
    releases
}

#[test]
fn a_wrong_checksum_installs_nothing() {
    let home = common::tempdir();
    let error = install(home.path(), &releases()).unwrap_err();
    assert!(error.to_string().contains(PLUGIN_SHA256), "{error:#}");
    let left = std::fs::read_dir(home.path().join("zellij"))
        .unwrap()
        .count();
    assert_eq!(left, 0);
}

#[test]
fn installing_twice_downloads_once_and_writes_the_layout() {
    let home = common::tempdir();
    let releases = releases();
    let file = home.path().join("plugin");
    std::fs::write(&file, PLUGIN).unwrap();
    let hash = headwork::ops::update::sha256_file(&file).unwrap();
    let first = install_pinned(home.path(), &releases, &hash).unwrap();
    let second = install_pinned(home.path(), &releases, &hash).unwrap();
    assert!(first.downloaded && !second.downloaded);
    assert_eq!(releases.downloads(), [PLUGIN_URL]);
    assert_eq!(std::fs::read(&first.plugin).unwrap(), PLUGIN);
    let layout = std::fs::read_to_string(&first.layout).unwrap();
    assert_eq!(layout, layout_text(&first.plugin));
    let plugin = first.plugin.display().to_string().replace('\\', "/");
    assert!(layout.contains(&format!("location=\"file:{plugin}\"")));
    for wanted in [
        "session_tree \"false\"",
        "naming \"off\"",
        "notify \"false\"",
        "density \"comfortable\"",
        "zellij:status-bar",
    ] {
        assert!(layout.contains(wanted), "{wanted}");
    }
    assert_eq!(layout.matches("density \"comfortable\"").count(), 3);
    let blocks: Vec<&str> = layout
        .split(&format!("location=\"file:{plugin}\""))
        .skip(1)
        .map(|rest| rest.split('}').next().unwrap())
        .collect();
    assert_eq!(blocks.len(), 3);
    for block in blocks {
        assert!(block.contains("header \"false\""), "{block}");
        assert!(block.contains("ledger \"false\""), "{block}");
        assert!(block.contains("glyphs \"nerd\""), "{block}");
    }
    assert_eq!(layout.matches("pane size=\"23%\" {").count(), 3);
    assert!(!layout.contains("pane size=\"23%\" borderless"));
    assert!(!layout.contains("tab-bar") && !layout.contains("//\n") && !layout.contains("// "));
    assert!(!layout.contains(&format!("{}plugin{}", '{', '}')));
}
