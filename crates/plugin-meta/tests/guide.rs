// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The manifest in the tutorial for plugin authors must be valid.

use ferrosky_plugin_meta::PluginManifest;

#[test]
fn the_manifest_of_the_tutorial_is_valid() {
    let guide = include_str!("../../../docs/plugins/tutorial.md").replace('\r', "");
    let manifest = guide
        .split("```toml\n")
        .filter_map(|part| part.split("```").next())
        .find(|block| block.starts_with("id = "))
        .unwrap();
    let manifest = PluginManifest::parse_validated(manifest).unwrap();
    assert_eq!(manifest.id, "dew-warning");
    // The program in the same page offers these names.
    for name in ["\"wait-for-dry-air\"", "\"dew\"", "\"main\""] {
        assert_eq!(guide.matches(name).count(), 2, "{name}");
    }
}
