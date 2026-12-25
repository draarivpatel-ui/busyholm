mod common;

use busyholm_installer::{Component, InstallError};
use common::*;

#[test]
fn disconnect_rechecks_files_that_had_no_entries_at_preview() {
    for during_preview in [None, Some(""), Some("{}")] {
        let sb = sandbox();
        sb.write_settings(br#"{"statusLine":{"type":"command","command":"echo mine"}}"#);
        sb.install(&[Component::ClaudeHooks, Component::ClaudeStatusline]);
        let connected = sb.read_settings();
        let manifest = sb.manifest();
        match during_preview {
            Some(text) => sb.write_settings(text.as_bytes()),
            None => std::fs::remove_file(sb.settings()).unwrap(),
        }
        let inst = sb.installer();
        let plan = inst.plan_disconnect(&[]).unwrap();
        sb.write_settings(&connected);
        assert!(matches!(inst.apply(&plan), Err(InstallError::ChangedSincePreview { path }) if path == sb.settings()));
        assert_eq!(sb.manifest(), manifest);
        assert!(sb.layout.shim_path().exists());
        sb.disconnect(&[]);
        assert_eq!(parse(&sb.read_settings())["statusLine"]["command"], "echo mine");
    }
}

#[test]
fn disconnect_rechecks_a_restored_plugin_or_helper_before_removing_any_file() {
    for plugin in [false, true] {
        let sb = sandbox();
        sb.install(&[Component::OpencodePlugin, Component::CodexHooks]);
        let path = if plugin { sb.layout.opencode_plugin() } else { sb.layout.shim_path() };
        let installed = std::fs::read(&path).unwrap();
        std::fs::write(&path, b"changed").unwrap();
        let inst = sb.installer();
        let plan = inst.plan_disconnect(&[]).unwrap();
        std::fs::write(&path, installed).unwrap();
        assert!(matches!(inst.apply(&plan), Err(InstallError::ChangedSincePreview { path: p }) if p == path));
        assert!(sb.layout.codex_hooks().is_file());
    }
}
