//! The agent's folder changed after an install (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`). Installing again has to take
//! our entries out of the old folder before it puts them in the new one, and must never lose track of the old
//! ones on the way. Temp folders only.
mod common;
use busyholm_contracts::install_manifest::InstallTarget;
use busyholm_installer::{Component, InstallError, Installer};
use common::*;
use std::path::{Path, PathBuf};

const OLD: &[u8] = b"{\n  \"model\": \"stand-in\",\n  \"statusLine\": { \"type\": \"command\", \"command\": \"echo mine\", \"padding\": 1 }\n}\n";
const NEW: &[u8] = b"{\n    \"theme\": \"dark\",\n    \"hooks\": { \"Stop\": [] }\n}\n";
const BOTH: [Component; 2] = [Component::ClaudeHooks, Component::ClaudeStatusline];

/// Claude's hooks and status line are installed in the first folder, then the layout names `new` instead.
/// Returns the old settings file.
fn installed_then_moved_to(sb: &mut Sandbox, new: &Path) -> PathBuf {
    sb.write_settings(OLD);
    sb.install(&BOTH);
    let old = sb.settings();
    sb.layout.claude_dir = new.to_path_buf();
    old
}

fn new_folder(sb: &Sandbox, settings: Option<&[u8]>) -> PathBuf {
    let dir = sb.tmp.path().join("other");
    std::fs::create_dir_all(&dir).unwrap();
    if let Some(bytes) = settings {
        std::fs::write(dir.join("settings.json"), bytes).unwrap();
    }
    dir
}

/// Where each Claude part is recorded.
fn recorded(sb: &Sandbox) -> Vec<(InstallTarget, PathBuf)> {
    let m = sb.manifest();
    m.entries.iter().filter(|e| e.target != InstallTarget::ShimBinary).map(|e| (e.target, PathBuf::from(&e.path))).collect()
}

fn ours(bytes: &[u8], tag: &str) -> usize {
    count_ours(&parse(bytes), tag)
}

#[test]
fn installing_in_another_folder_cleans_the_old_one_first() {
    let mut sb = sandbox();
    let new = new_folder(&sb, Some(NEW));
    let old = installed_then_moved_to(&mut sb, &new);
    let tag = tag_of(&sb);
    let connected = std::fs::read(&old).unwrap();

    let plan = sb.installer().plan_install(&BOTH, &sb.sources).unwrap();
    assert_eq!(std::fs::read(&old).unwrap(), connected, "a plan writes nothing");
    let paths: Vec<&Path> = plan.files.iter().map(|f| f.path.as_path()).collect();
    assert_eq!(paths, [old.as_path(), &sb.settings()], "the preview shows both files, the old one first");
    sb.installer().apply(&plan).unwrap();

    assert_eq!(std::fs::read(&old).unwrap(), OLD, "the old file is as the user had it");
    assert_eq!(ours(&sb.read_settings(), &tag), CLAUDE_EVENTS.len());
    assert_eq!(recorded(&sb), [(InstallTarget::ClaudeHooks, sb.settings()), (InstallTarget::ClaudeStatusline, sb.settings())]);

    sb.disconnect(&[]);
    assert_eq!(sb.read_settings(), NEW);
    assert!(!sb.layout.manifest_path().exists() && !sb.layout.shim_path().exists() && !sb.layout.backups_dir().exists());
}

#[test]
fn a_part_that_is_not_chosen_stays_recorded_in_the_old_folder() {
    let mut sb = sandbox();
    let new = new_folder(&sb, None);
    let old = installed_then_moved_to(&mut sb, &new);
    let tag = tag_of(&sb);
    sb.install(&[Component::ClaudeHooks]);
    assert_eq!(ours(&std::fs::read(&old).unwrap(), &tag), 0);
    assert_eq!(recorded(&sb).iter().find(|r| r.0 == InstallTarget::ClaudeStatusline).unwrap().1, old);
    sb.disconnect(&[]);
    assert_eq!(std::fs::read(&old).unwrap(), OLD);
    assert!(!sb.settings().exists(), "a file Busyholm created goes away again");
}

/// People move their folder and then set the variable, so the new file already has our entries in it.
#[test]
fn a_folder_that_was_copied_or_moved_gives_the_status_line_back() {
    for gone in [false, true] {
        let mut sb = sandbox();
        let new = new_folder(&sb, None);
        let old = installed_then_moved_to(&mut sb, &new);
        std::fs::copy(&old, sb.settings()).unwrap();
        if gone {
            std::fs::remove_file(&old).unwrap();
        }
        sb.install(&BOTH);
        if !gone {
            assert_eq!(std::fs::read(&old).unwrap(), OLD);
        }
        assert!(recorded(&sb).iter().all(|r| r.1 == sb.settings()));
        sb.disconnect(&[]);
        assert_eq!(String::from_utf8(sb.read_settings()).unwrap(), String::from_utf8(OLD.to_vec()).unwrap(), "old file gone: {gone}");
    }
}

#[test]
fn a_status_line_left_by_another_install_is_not_taken_for_a_copy() {
    let mut sb = sandbox();
    let new = new_folder(&sb, Some(b"{ \"statusLine\": { \"type\": \"command\", \"command\": \"echo other\" } }\n"));
    let first = sb.layout.claude_dir.clone();
    let old = installed_then_moved_to(&mut sb, &new);
    // The first folder is on a disk that is away while the second one is connected.
    let away = sb.tmp.path().join("away.json");
    std::fs::rename(&old, &away).unwrap();
    sb.install(&BOTH);
    std::fs::rename(&away, &old).unwrap();

    let second = sb.settings();
    sb.layout.claude_dir = first;
    let before = (sb.manifest(), sb.read_settings(), std::fs::read(&second).unwrap());
    let err = sb.installer().plan_install(&BOTH, &sb.sources).expect_err("only the first install knows this status line").to_string();
    assert!(err.contains("another install"), "{err}");
    assert_eq!((sb.manifest(), sb.read_settings(), std::fs::read(&second).unwrap()), before);
}

#[test]
fn an_old_file_that_cannot_be_cleaned_stops_the_install_and_stays_recorded() {
    let mut sb = sandbox();
    let new = new_folder(&sb, Some(NEW));
    let old = installed_then_moved_to(&mut sb, &new);
    let before = sb.manifest();
    std::fs::write(&old, b"{ \"hooks\": ").unwrap();
    let err = sb.installer().plan_install(&BOTH, &sb.sources).expect_err("the old entries are still there").to_string();
    assert!(err.contains(old.to_str().unwrap()), "{err}");
    assert_eq!(sb.manifest(), before);
    assert_eq!(sb.read_settings(), NEW);

    // The saved copy of the user's status line is lost: that part cannot come out, so it cannot move either.
    let mut sb = sandbox();
    let new = new_folder(&sb, Some(NEW));
    let old = installed_then_moved_to(&mut sb, &new);
    let before = sb.manifest();
    std::fs::remove_dir_all(sb.layout.backups_dir()).unwrap();
    let err = sb.installer().plan_install(&BOTH, &sb.sources).expect_err("the status line is still there").to_string();
    assert!(err.contains("status line"), "{err}");
    assert_eq!((sb.manifest(), sb.read_settings()), (before, NEW.to_vec()));
    assert!(old.exists());
}

#[test]
fn an_old_file_changed_after_the_preview_is_not_written() {
    let mut sb = sandbox();
    let new = new_folder(&sb, Some(NEW));
    let old = installed_then_moved_to(&mut sb, &new);
    let plan = sb.installer().plan_install(&BOTH, &sb.sources).unwrap();
    let before = sb.manifest();
    let mut edited = std::fs::read(&old).unwrap();
    edited.push(b'\n');
    std::fs::write(&old, &edited).unwrap();
    assert!(matches!(sb.installer().apply(&plan), Err(InstallError::ChangedSincePreview { path }) if path == old));
    assert_eq!((sb.manifest(), std::fs::read(&old).unwrap(), sb.read_settings()), (before, edited, NEW.to_vec()));
}

#[cfg(unix)]
#[test]
fn a_write_that_fails_halfway_never_strands_an_entry() {
    use std::os::unix::fs::PermissionsExt;
    let lock = |dir: &Path, mode: u32| std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();

    // The old folder cannot be written: nothing happens, and the old entries stay recorded.
    let mut sb = sandbox();
    let new = new_folder(&sb, Some(NEW));
    let old = installed_then_moved_to(&mut sb, &new);
    let before = sb.manifest();
    let plan = sb.installer().plan_install(&BOTH, &sb.sources).unwrap();
    lock(old.parent().unwrap(), 0o500);
    let failed = sb.installer().apply(&plan);
    lock(old.parent().unwrap(), 0o700);
    assert!(failed.is_err());
    assert_eq!((sb.manifest(), sb.read_settings()), (before, NEW.to_vec()));
    sb.disconnect(&[]);
    assert_eq!(std::fs::read(&old).unwrap(), OLD);

    // The new folder cannot be written: the old one is clean by then.
    let mut sb = sandbox();
    let new = new_folder(&sb, Some(NEW));
    let old = installed_then_moved_to(&mut sb, &new);
    let plan = sb.installer().plan_install(&BOTH, &sb.sources).unwrap();
    lock(&new, 0o500);
    let failed = sb.installer().apply(&plan);
    lock(&new, 0o700);
    assert!(failed.is_err());
    assert_eq!((std::fs::read(&old).unwrap(), sb.read_settings()), (OLD.to_vec(), NEW.to_vec()));
    assert_eq!(recorded(&sb), [], "nothing is installed anywhere, and the record says so");
    sb.install(&BOTH);
    sb.disconnect(&[]);
    assert_eq!((std::fs::read(&old).unwrap(), sb.read_settings()), (OLD.to_vec(), NEW.to_vec()));
}

#[test]
fn codex_hooks_and_the_opencode_plugin_move_too() {
    let mut sb = sandbox();
    let parts = [Component::CodexHooks, Component::OpencodePlugin];
    sb.install(&parts);
    let old: Installer = sb.installer();
    sb.layout.codex_dir = sb.tmp.path().join("codex 2");
    sb.layout.opencode_dir = sb.tmp.path().join("opencode 2");
    std::fs::create_dir_all(&sb.layout.codex_dir).unwrap();
    std::fs::create_dir_all(&sb.layout.opencode_dir).unwrap();
    sb.install(&parts);
    assert!(!old.layout.codex_hooks().exists() && !old.layout.opencode_plugin().exists());
    assert_eq!(ours(&std::fs::read(sb.layout.codex_hooks()).unwrap(), &tag_of(&sb)), CODEX_EVENTS.len());
    assert!(sb.layout.opencode_plugin().exists());
    sb.disconnect(&[]);
    assert!(!sb.layout.codex_hooks().exists() && !sb.layout.opencode_plugin().exists());
}

/// The same folder under another name is not another folder.
#[cfg(unix)]
#[test]
fn a_link_to_the_same_folder_changes_nothing() {
    let mut sb = sandbox();
    let link = sb.tmp.path().join("link");
    std::os::unix::fs::symlink(&sb.layout.claude_dir, &link).unwrap();
    sb.write_settings(OLD);
    sb.install(&[Component::ClaudeHooks]);
    let old = sb.settings();
    sb.layout.claude_dir = link;
    assert!(sb.installer().plan_install(&[Component::ClaudeHooks], &sb.sources).unwrap().is_noop());
    // A second part joins the first one, so both come out of the file together.
    sb.install(&[Component::ClaudeStatusline]);
    assert!(recorded(&sb).iter().all(|r| r.1 == old), "{:?}", recorded(&sb));
    sb.disconnect(&[]);
    assert_eq!(std::fs::read(&old).unwrap(), OLD);
}
