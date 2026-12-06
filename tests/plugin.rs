//! The Claude Code plugin (`skills/` as the plugin folder) and the
//! repository's marketplace file stay loadable and agree with each other.

use serde_json::Value;
use std::path::Path;

fn json(rel: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{rel}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn the_plugin_and_its_marketplace_entry_agree() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let plugin = json("skills/.claude-plugin/plugin.json");
    let market = json(".claude-plugin/marketplace.json");
    let entry = &market["plugins"][0];

    // An install is `<entry name>@<marketplace>`; skills are prefixed with
    // the manifest name. Different names make the plugin unfindable.
    assert_eq!(plugin["name"], "navigera");
    assert_eq!(entry["name"], plugin["name"]);

    let source = entry["source"].as_str().expect("a relative source");
    let folder = root.join(source);
    assert!(folder.join(".claude-plugin/plugin.json").is_file(), "{source} holds no plugin");

    // The directory lists nothing without a README of 40 words and a license.
    let readme = std::fs::read_to_string(folder.join("README.md")).expect("plugin README");
    assert!(readme.split_whitespace().count() >= 40);
    assert_eq!(plugin["license"], env!("CARGO_PKG_LICENSE"));

    // A plugin with a version stays at it until the version changes, and
    // its skill must match the binary the skill installs (the latest
    // release): the release commit bumps both.
    assert_eq!(
        plugin["version"],
        env!("CARGO_PKG_VERSION"),
        "bump `version` in skills/.claude-plugin/plugin.json with Cargo.toml"
    );

    // Every skills path is inside the plugin folder and holds the skill.
    for path in plugin["skills"].as_array().expect("skills") {
        let path = path.as_str().unwrap();
        assert!(path.starts_with("./") && !path.contains(".."), "{path}");
        assert!(folder.join(path).join("navigera/SKILL.md").is_file(), "{path}");
    }

    // The directory reads the listing's icon from this key, a path inside
    // the plugin folder; without the key the listing has no icon.
    let icon = plugin["icon"].as_str().expect("an `icon` path in plugin.json");
    assert!(icon.starts_with("./") && !icon.contains(".."), "{icon}");
    assert!(folder.join(icon).is_file(), "{icon} is not a file in the plugin folder");

    // No component that runs code: the plugin is text only (its README says so).
    for key in ["hooks", "mcpServers", "lspServers", "commands", "agents"] {
        assert!(plugin.get(key).is_none(), "{key} in plugin.json");
    }
    for name in ["hooks", "bin", ".mcp.json", ".lsp.json"] {
        assert!(!folder.join(name).exists(), "{name} in the plugin folder");
    }
}

/// The icon is stored as the bytes it was drawn as: `skills/**` is text
/// with LF endings for the files the binary embeds, and that rule once
/// rewrote the bytes of a PNG.
#[test]
fn the_plugin_icon_is_a_whole_square_png() {
    let plugin = json("skills/.claude-plugin/plugin.json");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("skills").join(plugin["icon"].as_str().unwrap());
    let bytes = std::fs::read(path).unwrap();
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "not a PNG: was it stored as text?");
    let be = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    let (width, height) = (be(16), be(20));
    assert_eq!(width, height);
    assert!((512..=2048).contains(&width), "the plugin directory takes 512 to 2048 px, this is {width}");
    assert_eq!(&bytes[bytes.len() - 8..bytes.len() - 4], b"IEND");
}

/// The directory bundle (`plugin/`) is the text-only variant the Claude
/// plugin directory reviews: it teaches navigera's own launched browser
/// only. Its manifest agrees with the crate, and its text carries none
/// of the shapes the directory's policy scan refuses: attaching to the
/// user's signed-in browser, copying sign-ins, anti-bot evasion, or a
/// download-and-run setup step. The full skill in `skills/` keeps
/// teaching those; this bundle must not drift into them.
#[test]
fn the_directory_bundle_stays_inside_directory_policy() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let folder = root.join("plugin");
    let plugin = json("plugin/.claude-plugin/plugin.json");

    assert_eq!(plugin["name"], "navigera");
    assert_eq!(
        plugin["version"],
        env!("CARGO_PKG_VERSION"),
        "bump `version` in plugin/.claude-plugin/plugin.json with Cargo.toml"
    );
    assert_eq!(plugin["license"], env!("CARGO_PKG_LICENSE"));
    for key in ["privacyPolicyUrl", "termsOfServiceUrl"] {
        let url = plugin[key].as_str().unwrap_or_else(|| panic!("{key} in plugin.json"));
        assert!(url.starts_with("https://"), "{key}: {url}");
    }
    let icon = plugin["icon"].as_str().expect("an `icon` path in plugin.json");
    assert!(icon.starts_with("./") && !icon.contains(".."), "{icon}");
    assert!(folder.join(icon).is_file(), "{icon} is not a file in the plugin folder");

    // Text only, like the skills bundle: no component that runs code.
    for key in ["hooks", "mcpServers", "lspServers", "commands", "agents"] {
        assert!(plugin.get(key).is_none(), "{key} in plugin.json");
    }
    for name in ["hooks", "bin", ".mcp.json", ".lsp.json"] {
        assert!(!folder.join(name).exists(), "{name} in the plugin folder");
    }
    for path in plugin["skills"].as_array().expect("skills") {
        let path = path.as_str().unwrap();
        assert!(path.starts_with("./") && !path.contains(".."), "{path}");
        assert!(folder.join(path).join("navigera/SKILL.md").is_file(), "{path}");
    }

    // The refused shapes, matched on word boundaries so ordinary prose
    // ("confirm", a node "attached" to the tree) does not trip them.
    fn worded(text: &str, needle: &str) -> bool {
        let bytes = text.as_bytes();
        text.match_indices(needle).any(|(at, _)| {
            let before = at.checked_sub(1).map(|i| bytes[i]);
            let after = bytes.get(at + needle.len());
            let boundary = |b: Option<u8>| b.is_none_or(|c| !c.is_ascii_alphanumeric());
            boundary(before) && boundary(after.copied())
        })
    }
    fn walk(dir: &Path, found: &mut Vec<String>) {
        const TRIGGERS: &[&str] = &[
            "auto-connect",
            "--attach",
            "attach to",
            "stealth",
            "passkey",
            "state save",
            "state load",
            "--natural",
            "curl",
            "irm",
            "| sh",
            "| iex",
        ];
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.extension().is_some_and(|e| e == "md" || e == "json") {
                let text = std::fs::read_to_string(&path).unwrap().to_lowercase();
                for trigger in TRIGGERS {
                    if worded(&text, trigger) {
                        found.push(format!("{}: {trigger}", path.display()));
                    }
                }
            }
        }
    }
    let mut found = Vec::new();
    walk(&folder, &mut found);
    assert!(found.is_empty(), "directory-policy triggers in plugin/: {found:?}");
}

/// The plugin's text sends an agent to no environment variable: the
/// directory holds a plugin whose instructions read a secret from the
/// user's environment for a reviewer, and settings belong in flags.
#[test]
fn the_plugin_names_no_environment_variable() {
    fn walk(dir: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.extension().is_some_and(|e| e == "md" || e == "json") {
                let text = std::fs::read_to_string(&path).unwrap();
                for word in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$')) {
                    let name = word.trim_start_matches('$');
                    let upper = name.len() >= 3 && name.bytes().all(|b| b.is_ascii_uppercase() || b == b'_');
                    if (word.starts_with('$') && upper) || name.starts_with("NAVIGERA_") {
                        found.push(format!("{}: {word}", path.display()));
                    }
                }
            }
        }
    }
    let mut found = Vec::new();
    walk(&Path::new(env!("CARGO_MANIFEST_DIR")).join("skills"), &mut found);
    assert!(found.is_empty(), "environment variables in the plugin: {found:?}");
}
