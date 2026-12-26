//! Reconnecting after another tool has edited the agent's settings.
mod common;

use busyholm_installer::Component;
use common::*;

#[test]
fn connecting_another_agent_rechecks_the_already_installed_files() {
    for part in [Component::ClaudeHooks, Component::OpencodePlugin] {
        for change_helper in [false, true] {
            let sb = sandbox();
            sb.install(&[part]);
            let before = sb.manifest();
            let inst = sb.installer();
            let plan = inst.plan_install(&[part, Component::CodexHooks], &sb.sources).unwrap();
            let changed = if change_helper { sb.layout.shim_path() } else { sb.layout.path_of(part) };
            std::fs::remove_file(&changed).unwrap();
            assert!(matches!(inst.apply(&plan), Err(busyholm_installer::InstallError::ChangedSincePreview { path }) if path == changed));
            assert!(!sb.layout.codex_hooks().exists());
            assert_eq!(sb.manifest(), before);
        }
    }
}

#[test]
fn adding_the_other_part_while_reselecting_the_first_preserves_both() {
    let parts = [Component::ClaudeHooks, Component::ClaudeStatusline];
    let original = br#"{"statusLine":{"type":"command","command":"echo mine"}}"#;
    for first in parts {
        let sb = sandbox();
        sb.write_settings(original);
        sb.install(&[first]);
        let tag = tag_of(&sb);
        sb.install(&parts);
        let connected = parse(&sb.read_settings());
        assert_eq!(count_ours(&connected, &tag), CLAUDE_EVENTS.len());
        assert!(connected["statusLine"]["command"].as_str().unwrap().contains(&tag));
        sb.disconnect(&[]);
        assert_eq!(sb.read_settings(), original);
    }
}

#[test]
fn reconnect_repairs_a_missing_hook_without_duplicating_the_others() {
    let sb = sandbox();
    let parts = [Component::CodexHooks];
    sb.install(&parts);
    let path = sb.layout.codex_hooks();
    let tag = tag_of(&sb);
    let mut settings = parse(&std::fs::read(&path).unwrap());
    settings["hooks"].as_object_mut().unwrap().remove("Stop");
    let mine = serde_json::json!({"hooks":[{"type":"command","command":"echo mine"}]});
    settings["hooks"]["SessionStart"].as_array_mut().unwrap().push(mine.clone());
    std::fs::write(&path, settings.to_string()).unwrap();

    sb.install(&parts);
    let repaired = parse(&std::fs::read(&path).unwrap());
    assert_eq!(repaired["hooks"]["Stop"].as_array().unwrap().len(), 1);
    assert_eq!(count_ours(&repaired, &tag), CODEX_EVENTS.len());
    sb.disconnect(&[]);
    assert_eq!(parse(&std::fs::read(path).unwrap()), serde_json::json!({"hooks":{"SessionStart":[mine]}}));
}

#[test]
fn reconnect_preview_distinguishes_replacing_an_edited_hook_from_adding_a_missing_one() {
    let sb = sandbox();
    let parts = [Component::ClaudeHooks];
    sb.install(&parts);
    let mut doc = parse(&sb.read_settings());
    doc["hooks"]["Stop"][0]["hooks"][0]["timeout"] = 7.into();
    doc["hooks"].as_object_mut().unwrap().remove("Notification");
    sb.write_settings(doc.to_string().as_bytes());

    let plan = sb.installer().plan_install(&parts, &sb.sources).unwrap();
    let note = plan.files[0].note.as_deref().unwrap();
    assert!(note.contains("replaces") && note.contains("Stop"), "{note}");
    assert!(note.contains("adds") && note.contains("Notification"), "{note}");
    assert!(!note.contains("SessionStart"), "unchanged hook listed as new: {note}");
    assert_eq!(parse(&sb.read_settings()), doc);
}
