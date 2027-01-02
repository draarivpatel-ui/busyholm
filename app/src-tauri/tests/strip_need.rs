//! The Only when needed predicate follows the shared Snapshot fixtures: waiting, error and
//! limited count as attention, while ordinary working and your-turn states do not.
use busyholm_app::strip_need::needed;
use busyholm_contracts::Snapshot;
use std::path::PathBuf;

fn fixture(name: &str) -> Snapshot {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/contracts/snapshot.v2/valid")
        .join(name);
    busyholm_contracts::from_json(&std::fs::read_to_string(p).unwrap()).unwrap()
}

#[test]
fn waiting_error_and_limits_need_the_strip() {
    assert!(needed(&fixture("005-needs-you-permission.json")));
    assert!(needed(&fixture("008-error.json")));
    assert!(needed(&fixture("009-limited-with-reset.json")));
}

#[test]
fn calm_working_and_your_turn_do_not_need_the_strip() {
    assert!(!needed(&fixture("002-one-working-shell.json")));
    assert!(!needed(&fixture("007-your-turn.json")));
    assert!(!needed(&fixture("001-empty.json")));
}
