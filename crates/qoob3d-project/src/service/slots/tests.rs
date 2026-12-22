//! The runtime folder of the worker budget (WS-PRE-06).

use std::path::PathBuf;

use super::{BUDGET_FILE, Slots, usable};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("qoob3d-slots-{name}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).expect("create a scratch folder");
    dir
}

#[test]
fn ws_pre_06_only_a_folder_of_this_user_holds_the_slots() {
    // In a shared temporary folder another user could make the folder
    // first and hold every slot.
    let me = rustix::process::geteuid().as_raw();
    let dir = scratch("own");
    assert_eq!(usable(&dir, me), Ok(()));
    let foreign = usable(&dir, me + 1).expect_err("a folder of another user");
    assert!(foreign.contains("owned by"), "{foreign}");

    let link = dir.with_extension("link");
    std::fs::remove_file(&link).ok();
    std::os::unix::fs::symlink(&dir, &link).expect("symlink");
    let linked = usable(&link, me).expect_err("a symlink");
    assert!(linked.contains("not a folder"), "{linked}");

    let file = dir.join("file");
    std::fs::write(&file, b"").expect("write a file");
    assert!(usable(&file, me).is_err(), "a file");
}

#[test]
fn ws_pre_06_a_runtime_folder_that_was_cleaned_up_is_made_again() {
    // Temporary folders are cleaned while a service runs. That must not
    // look like a busy budget: every job would wait forever.
    let dir = scratch("cleaned");
    let slots = Slots { dir: Some(dir.clone()) };
    std::fs::remove_dir_all(&dir).expect("remove the folder");
    let slot = slots.try_take().expect("no slot is busy").expect("a slot with its lock");
    assert!(dir.join("slot-0.lock").is_file(), "the lock is a file in the folder again");
    assert_eq!(usable(&dir, rustix::process::geteuid().as_raw()), Ok(()));
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(&dir).expect("the folder").permissions(),
    );
    assert_eq!(mode & 0o777, 0o700, "private to the user");
    // The budget counts again.
    std::fs::write(dir.join(BUDGET_FILE), r#"{"max_busy_workers": 1}"#).expect("budget");
    assert!(slots.try_take().is_none(), "the only slot is held");
    drop(slot);
    assert!(slots.try_take().is_some_and(|slot| slot.is_some()), "and free again");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ws_pre_06_a_runtime_folder_that_cannot_hold_locks_means_no_budget() {
    let dir = scratch("blocked");
    std::fs::remove_dir_all(&dir).expect("remove the folder");
    std::fs::write(&dir, b"a file").expect("a file in its place");
    let slots = Slots { dir: Some(dir.clone()) };
    assert!(slots.try_take().is_some_and(|slot| slot.is_none()), "work without a slot");
    std::fs::remove_file(&dir).ok();
}
