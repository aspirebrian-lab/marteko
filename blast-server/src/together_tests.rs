use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use super::*;

/// Waits like an answer that asks another server something.
fn wait(milliseconds: u64) {
    let time = Duration::from_millis(milliseconds);
    #[cfg(windows)]
    crate::fibers::sleep(time);
    #[cfg(not(windows))]
    {
        let end = Instant::now() + time;
        while Instant::now() < end {
            go_on();
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Runs the test on a thread of its own, and on Windows also on a thread with fibers.
fn everywhere(test: fn()) {
    std::thread::spawn(test).join().unwrap();
    #[cfg(windows)]
    {
        let (say, hear) = channel();
        std::thread::spawn(move || {
            let first = Cell::new(true);
            crate::fibers::start(move || {
                if first.replace(false) {
                    say.send(catch_unwind(test).is_ok()).unwrap();
                }
                loop {
                    crate::fibers::go_on(true);
                    std::thread::sleep(Duration::from_millis(1));
                }
            });
        });
        assert!(hear.recv().unwrap(), "with fibers");
    }
}

#[test]
fn they_wait_at_the_same_time() {
    everywhere(|| {
        let (mut a, mut b, mut c) = (0, 0, 0);
        let begin = Instant::now();

        let failed = together(&mut [
            &mut || { wait(200); a = 1; true },
            &mut || { wait(200); b = 2; true },
            &mut || { c = 3; true },
        ]);

        assert_eq!((failed, a, b, c), (None, 1, 2, 3));
        assert!(begin.elapsed() < Duration::from_millis(350), "{:?}", begin.elapsed());
    });
}

#[test]
fn when_one_fails_the_others_stop() {
    everywhere(|| {
        let (mut after, mut inside) = (false, false);
        let begin = Instant::now();

        let failed = together(&mut [
            &mut || { wait(3000); after = true; true },
            &mut || {
                // Also one that is in a block of its own.
                together(&mut [&mut || { wait(3000); true }, &mut || true]);
                inside = true;
                true
            },
            &mut || { wait(50); false },
        ]);

        assert_eq!((failed, after, inside), (Some(2), false, false));
        assert!(begin.elapsed() < Duration::from_millis(1500), "{:?}", begin.elapsed());
        // It is over: from here on, nothing is stopped.
        wait(1);
        go_on();
    });
}

#[test]
fn a_bug_in_one_of_them() {
    everywhere(|| {
        let bug = catch_unwind(|| together(&mut [&mut || { wait(3000); true }, &mut || panic!("on purpose")]));

        assert_eq!(bug.unwrap_err().downcast_ref(), Some(&"on purpose"));
    });
}

#[test]
fn one_after_the_other() {
    let order = Mutex::new(Vec::new());
    let add = |i| order.lock().unwrap().push(i);

    let failed = one_by_one(&mut [&mut || { add(1); true }, &mut || { add(2); false }, &mut || { add(3); true }]);

    assert_eq!((failed, order.into_inner().unwrap()), (Some(1), vec![1, 2]));
}
