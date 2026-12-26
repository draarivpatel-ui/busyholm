#![cfg(unix)]
mod common;

use busyholm_installer::Component;
use common::*;
use std::os::unix::fs::PermissionsExt;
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
