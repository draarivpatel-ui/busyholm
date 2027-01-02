mod common;

use busyholm_installer::{Component, InstallError};
use common::*;

#[test]
fn disconnect_does_not_restore_a_damaged_status_line_copy() {
    let sb = sandbox();
    let original = br#"{"statusLine":{"type":"command","command":"echo mine"}}"#;
    sb.write_settings(original);
    sb.install(&[Component::ClaudeHooks, Component::ClaudeStatusline]);
    let wrapper = parse(&sb.read_settings())["statusLine"].clone();
    let hash = sha(br#"{"type":"command","command":"echo mine"}"#);
    let copy = sb.layout.backups_dir().join(format!("{hash}.bak"));
    let saved = std::fs::read(&copy).unwrap();
    std::fs::write(&copy, b"{}").unwrap();

    let plan = sb.disconnect(&[]);
    let current = parse(&sb.read_settings());
    assert!(current.get("hooks").is_none());
    assert_eq!(current["statusLine"], wrapper);
    assert!(plan.diff_text().contains("saved copy"));
    // Disconnect all and Delete everything show plan notes without file diffs.
    assert!(plan.notes.iter().any(|n| n.contains("saved copy") && n.contains("status line")), "{:?}", plan.notes);
    assert!(sb.layout.shim_path().exists());
    std::fs::write(copy, saved).unwrap();
    sb.disconnect(&[]);
    assert_eq!(sb.read_settings(), original);
}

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

#[test]
fn disconnect_all_warns_about_removing_edited_hooks_even_when_it_deletes_the_file() {
    for part in [Component::ClaudeHooks, Component::CodexHooks] {
        let sb = sandbox();
        sb.install(&[part]);
        let path = sb.layout.path_of(part);
        let mut doc = parse(&std::fs::read(&path).unwrap());
        let inst = sb.installer();
        // Reformatting alone does not change a hook.
        std::fs::write(&path, doc.to_string()).unwrap();
        assert!(inst.plan_disconnect(&[]).unwrap().notes.is_empty());

        doc["hooks"]["Stop"][0]["hooks"][0]["timeout"] = 7.into();
        std::fs::write(&path, doc.to_string()).unwrap();
        let plan = inst.plan_disconnect(&[]).unwrap();
        assert!(!plan.manifest_final.entries.is_empty());
        assert!(plan.notes.iter().any(|n| n.contains("Stop") && n.contains("edit") && n.contains("left in place")), "{:?}", plan.notes);
        assert_eq!(parse(&std::fs::read(&path).unwrap()), doc);

        let yes = inst.plan_disconnect_after_warning(&[]).unwrap();
        assert!(yes.files.iter().any(|f| f.path == path && f.new.is_none()));
        // The Disconnect all dialog shows plan notes, without individual diffs.
        assert!(yes.notes.iter().any(|n| n.contains("Stop") && n.contains("edit") && n.contains("remove")), "{:?}", yes.notes);
    }
}

#[test]
fn edits_to_other_hooks_do_not_trigger_the_warning_or_hide_a_changed_busyholm_hook() {
    let sb = sandbox();
    sb.install(&[Component::ClaudeHooks]);
    let mut doc = parse(&sb.read_settings());
    let other = serde_json::json!({"type": "command", "command": "echo mine"});
    let groups = doc["hooks"]["Stop"].as_array_mut().unwrap();
    groups[0]["hooks"].as_array_mut().unwrap().push(other.clone());
    groups.insert(0, serde_json::json!({"hooks": [other]}));
    sb.write_settings(doc.to_string().as_bytes());
    assert!(sb.installer().plan_disconnect(&[]).unwrap().notes.is_empty());

    doc["hooks"]["Stop"][1]["hooks"][0]["timeout"] = 7.into();
    sb.write_settings(doc.to_string().as_bytes());
    let plan = sb.disconnect(&[]);
    assert!(plan.notes.iter().any(|n| n.contains("Stop")));
    let after = parse(&sb.read_settings());
    assert_eq!(after["hooks"]["Stop"][0]["hooks"][0], other);
    assert_eq!(after["hooks"]["Stop"][1]["hooks"][0]["timeout"], 7);
    assert_eq!(after["hooks"]["Stop"][1]["hooks"][1], other);
}

#[test]
fn reconnect_keeps_the_edit_warning_specific_to_our_handler_in_a_shared_group() {
    for edited in [true, false] {
        let sb = sandbox();
        let parts = [Component::ClaudeHooks];
        sb.install(&parts);
        let mut doc = parse(&sb.read_settings());
        let handlers = doc["hooks"]["Stop"][0]["hooks"].as_array_mut().unwrap();
        if edited {
            handlers[0]["timeout"] = 7.into();
        }
        handlers.push(serde_json::json!({"type": "command", "command": "echo mine"}));
        // Repair a different event so reconnect writes the ownership record again.
        doc["hooks"].as_object_mut().unwrap().remove("Notification");
        sb.write_settings(doc.to_string().as_bytes());
        sb.install(&parts);

        let mut repaired = parse(&sb.read_settings());
        assert_eq!(repaired["hooks"]["Stop"], doc["hooks"]["Stop"]);
        if !edited {
            repaired["hooks"]["Stop"][0]["hooks"][1]["command"] = "echo changed".into();
            sb.write_settings(repaired.to_string().as_bytes());
        }
        let plan = sb.installer().plan_disconnect(&[]).unwrap();
        assert_eq!(plan.notes.iter().any(|n| n.contains("Stop")), edited, "{:?}", plan.notes);
    }
}
