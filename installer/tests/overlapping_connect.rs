mod common;

use busyholm_installer::{Component, InstallError, Installer};
use common::*;
use std::sync::{Arc, Barrier};

const SETTINGS: &str = "{\r\n\t\"env\":{\"EXAMPLE\":\"synthetic-only\"},\r\n\t\"statusLine\":{\"padding\":1,\"command\":\"printf hello\",\"type\":\"command\"},\r\n\t\"hooks\":{\"Stop\":[{\"hooks\":[{\"type\":\"command\",\"command\":\"echo mine\"}]}]}\r\n}";
const CODEX: &str = "{\t\"hooks\" : { \"SessionStart\" : [ ], \"Stop\" : [{\"hooks\":[{\"type\":\"command\",\"command\":\"echo mine\"}]}] } }";

#[test]
fn overlapping_connect_applies_only_one_stale_preview() {
    let mut one_kept_out = 0;
    for _ in 0..24 {
        let sb = sandbox();
        sb.write_settings(SETTINGS.as_bytes());
        std::fs::write(sb.layout.codex_hooks(), CODEX).unwrap();
        sb.install(&[Component::OpencodePlugin]);

        let inst = sb.installer();
        let claude = inst.plan_install(&[Component::ClaudeHooks, Component::ClaudeStatusline], &sb.sources).unwrap();
        let codex = inst.plan_install(&[Component::CodexHooks], &sb.sources).unwrap();
        let gate = Arc::new(Barrier::new(2));
        let threads = [claude, codex].map(|plan| {
            let layout = sb.layout.clone();
            let gate = gate.clone();
            std::thread::spawn(move || {
                let inst = Installer::new(layout);
                gate.wait();
                inst.apply(&plan)
            })
        });
        let results = threads.map(|h| h.join().unwrap());
        let winners = results.iter().filter(|r| r.is_ok()).count();
        assert_eq!(winners, 1, "exactly one stale preview may apply: {results:?}");
        let loser = results.iter().find_map(|r| r.as_ref().err()).expect("one preview must be stale");
        assert!(
            matches!(loser, InstallError::ChangedSincePreview { path } if path == &sb.layout.manifest_path()),
            "the loser must be refused at the manifest, not partially applied: {loser:?}"
        );

        sb.disconnect(&[]);
        assert_eq!(sb.read_settings(), SETTINGS.as_bytes());
        assert_eq!(std::fs::read(sb.layout.codex_hooks()).unwrap(), CODEX.as_bytes());
        assert!(sb.manifest().entries.is_empty());
        assert!(!sb.layout.data_dir.join("install.lock").exists());
        if winners == 1 {
            one_kept_out += 1;
        }
    }
    assert_eq!(one_kept_out, 24);
}
