//! [`ChangeLog`], which the Kotlin tests only cover through the planner feeds (`LiveUpdatesTest`, `TransferServiceTest`)

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use bnplanner::model::Id;
use bnplanner::store::ChangeLog;

fn id(text: &str) -> Id {
    Id::from(text)
}

#[test]
fn should_count_versions_from_zero() {
    let changes = ChangeLog::new();
    assert_eq!(changes.version(), 0);
    changes.mark(&id("1"), true);
    changes.mark(&id("1"), false);
    assert_eq!(changes.version(), 2);
}

#[test]
fn should_find_what_changed_since_a_version_once_in_the_order_of_their_last_change() {
    let changes = ChangeLog::new();
    for it in ["1", "2", "3", "1"] {
        changes.mark(&id(it), true);
    }

    assert_eq!(changes.find_since(0, false), [id("2"), id("3"), id("1")]);
    assert_eq!(changes.find_since(2, false), [id("3"), id("1")]);
    assert_eq!(changes.find_since(4, false), Vec::<Id>::new());
    assert_eq!(changes.find_since(99, false), Vec::<Id>::new());
}

#[test]
fn should_only_find_the_changes_the_planner_shows_for_the_planner() {
    let changes = ChangeLog::new();
    changes.mark(&id("shown"), true);
    changes.mark(&id("hidden"), false);
    // Its last change the planner shows stays, while its last change isn't one
    changes.mark(&id("shown"), false);

    assert_eq!(changes.find_since(0, true), [id("shown")]);
    assert_eq!(changes.find_since(1, true), Vec::<Id>::new());
    assert_eq!(changes.find_since(1, false), [id("hidden"), id("shown")]);
}

#[test]
fn should_only_wake_listeners_for_changes_the_planner_shows() {
    let changes = ChangeLog::new();
    let woken = Arc::new(AtomicUsize::new(0));
    for _ in 0..2 {
        let woken = woken.clone();
        changes.listen(move || {
            woken.fetch_add(1, Ordering::SeqCst);
        });
    }

    changes.mark(&id("1"), false);
    assert_eq!(woken.load(Ordering::SeqCst), 0);
    changes.mark(&id("1"), true);
    assert_eq!(woken.load(Ordering::SeqCst), 2);
}

#[test]
fn should_let_a_listener_read_the_version_it_was_woken_for() {
    let changes = Arc::new(ChangeLog::new());
    let seen = Arc::new(AtomicUsize::new(0));
    {
        let (log, seen) = (changes.clone(), seen.clone());
        changes.listen(move || seen.store(log.version() as usize, Ordering::SeqCst));
    }

    changes.mark(&id("1"), true);
    assert_eq!(seen.load(Ordering::SeqCst), 1);
}

#[test]
fn should_keep_every_change_when_marked_from_several_threads() {
    let changes = ChangeLog::new();
    std::thread::scope(|scope| {
        for thread in 0..4 {
            let changes = &changes;
            scope.spawn(move || {
                for it in 0..1000 {
                    changes.mark(&Id::from(format!("{thread}-{it}")), it % 2 == 0);
                }
            });
        }
    });

    assert_eq!(changes.version(), 4000);
    assert_eq!(changes.find_since(0, false).len(), 4000);
    assert_eq!(changes.find_since(0, true).len(), 2000);
}
