#![cfg(unix)]
mod common;

use busyholm_installer::{Component, InstallError};
use common::*;
use std::os::unix::fs::PermissionsExt;

#[test]
fn applying_a_preview_never_undoes_tighter_settings_permissions() {
    let sb = sandbox();
    sb.write_settings(b"{}");
    let mode = |bits| std::fs::set_permissions(sb.settings(), std::fs::Permissions::from_mode(bits)).unwrap();
    mode(0o644);
    let inst = sb.installer();
    let plan = inst.plan_install(&[Component::ClaudeHooks], &sb.sources).unwrap();
    mode(0o600);
    assert!(matches!(inst.apply(&plan), Err(InstallError::ChangedSincePreview { path }) if path == sb.settings()));
    assert_eq!(std::fs::metadata(sb.settings()).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(sb.read_settings(), b"{}");
    assert!(!sb.layout.manifest_path().exists());
}

#[test]
fn read_only_settings_are_neither_replaced_nor_deleted() {
    for connected in [false, true] {
        let sb = sandbox();
        if connected {
            sb.install(&[Component::CodexHooks]);
        } else {
            std::fs::write(sb.layout.codex_hooks(), b"{}").unwrap();
        }
        let path = sb.layout.codex_hooks();
        let before = std::fs::read(&path).unwrap();
        let manifest = sb.manifest();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        let inst = sb.installer();
        let plan = if connected {
            inst.plan_disconnect(&[])
        } else {
            inst.plan_install(&[Component::CodexHooks], &sb.sources)
        };
        assert!(plan.and_then(|p| inst.apply(&p)).is_err());
        assert_eq!(std::fs::read(path).unwrap(), before);
        assert_eq!(sb.manifest(), manifest);
    }
}

#[test]
fn startup_and_reconnect_repair_a_helper_that_lost_execute_permission() {
    for startup in [true, false] {
        let sb = sandbox();
        let parts = [Component::ClaudeHooks, Component::CodexHooks];
        sb.install(&parts);
        let settings = sb.read_settings();
        let hooks = std::fs::read(sb.layout.codex_hooks()).unwrap();
        let helper = sb.layout.shim_path();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o644)).unwrap();

        if startup {
            assert!(sb.installer().refresh_shim(&sb.sources).unwrap());
        } else {
            sb.install(&parts);
        }
        assert_ne!(std::fs::metadata(&helper).unwrap().permissions().mode() & 0o100, 0);
        assert_eq!(sb.read_settings(), settings);
        assert_eq!(std::fs::read(sb.layout.codex_hooks()).unwrap(), hooks);
        assert!(!sb.installer().refresh_shim(&sb.sources).unwrap());
        assert!(sb.installer().plan_install(&parts, &sb.sources).unwrap().is_noop());
    }
}
