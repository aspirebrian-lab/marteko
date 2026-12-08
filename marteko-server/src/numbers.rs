//! New numbers, for a database that does not give them itself. Everyone who wants some while
//! one question is on its way goes together in the next question.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use crate::bell::Bell;
use crate::wire::lock;

/// For every list: who waits. A list is here while someone asks.
#[derive(Default)]
pub(crate) struct Numbers(Mutex<HashMap<&'static str, VecDeque<Arc<Waiter>>>>);

struct Waiter {
    size: i64,
    bell: Bell,
    got: Mutex<Option<Got>>,
}

enum Got {
    /// The first one.
    Numbers(i64),
    /// It has to ask, also for these.
    Lead(Lead),
    /// Whoever asked could not do it.
    Nothing,
}

/// Someone who asks for others. However it ends, the others go on.
struct Lead {
    numbers: Arc<Numbers>,
    list: &'static str,
    others: Vec<Arc<Waiter>>,
}

impl Drop for Lead {
    fn drop(&mut self) {
        for other in self.others.drain(..) {
            give(&other, Got::Nothing);
        }
        let mut all = lock(&self.numbers.0);
        let waiting = all.get_mut(self.list).expect("we ask for it");
        let Some(next) = waiting.pop_front() else {
            all.remove(self.list);
            return;
        };
        let lead = Lead { numbers: self.numbers.clone(), list: self.list, others: waiting.drain(..).collect() };
        drop(all);
        give(&next, Got::Lead(lead));
    }
}

fn give(to: &Waiter, got: Got) {
    *lock(&to.got) = Some(got);
    to.bell.ring();
}

impl Numbers {
    /// Gives the first of `size` new numbers. `ask` takes that many more and gives the last.
    pub fn take<E>(self: &Arc<Numbers>, list: &'static str, size: i64, ask: impl FnOnce(i64) -> Result<i64, E>) -> Result<i64, E> {
        let waiter = {
            let mut all = lock(&self.0);
            all.get_mut(list).map(|waiting| {
                let waiter = Arc::new(Waiter { size, bell: Bell::new(), got: Mutex::new(None) });
                waiting.push_back(waiter.clone());
                waiter
            }).ok_or_else(|| {
                all.insert(list, VecDeque::new());
            })
        };
        let mut lead = match waiter {
            Err(()) => Lead { numbers: self.clone(), list, others: Vec::new() },
            Ok(waiter) => {
                /// Waiting can end in a panic, when someone else in `at the same time` failed.
                struct Mine<'a>(&'a Waiter);
                impl Drop for Mine<'_> {
                    fn drop(&mut self) {
                        // Not while it is locked: a `Lead` goes to the next one then.
                        let got = lock(&self.0.got).take();
                        drop(got);
                    }
                }
                let mine = Mine(&waiter);
                waiter.bell.wait();
                let got = lock(&waiter.got).take();
                drop(mine);
                match got.expect("the bell rings after that") {
                    Got::Numbers(first) => return Ok(first),
                    Got::Lead(lead) => lead,
                    Got::Nothing => return ask(size).map(|last| last - size + 1),
                }
            }
        };
        let all = size + lead.others.iter().map(|o| o.size).sum::<i64>();
        let first = ask(all)? - all + 1;
        let mut next = first + size;
        for other in lead.others.drain(..) {
            give(&other, Got::Numbers(next));
            next += other.size;
        }
        Ok(first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn everyone_gets_other_numbers() {
        let numbers: Arc<Numbers> = Arc::default();
        let (last, asked, seen) = (Mutex::new(0), Mutex::new(0), Mutex::new(Vec::new()));

        std::thread::scope(|s| {
            for i in 0..8 {
                let (numbers, last, asked, seen) = (&numbers, &last, &asked, &seen);
                s.spawn(move || {
                    for n in 0..50 {
                        let size = 1 + (i + n) % 3;
                        // Sometimes the server does not answer.
                        let mut fails = n % 10 == 3;
                        let first = loop {
                            let done = numbers.take("pens", size, |size| {
                                std::thread::sleep(Duration::from_micros(200));
                                *lock(asked) += 1;
                                if std::mem::take(&mut fails) {
                                    return Err(());
                                }
                                let mut last = lock(last);
                                *last += size;
                                Ok(*last)
                            });
                            if let Ok(first) = done {
                                break first;
                            }
                        };
                        lock(seen).extend(first..first + size);
                    }
                });
            }
        });

        let mut seen = seen.into_inner().unwrap();
        seen.sort();
        assert_eq!(seen, (1..=last.into_inner().unwrap()).collect::<Vec<_>>());
        assert!(asked.into_inner().unwrap() < 300);
        assert!(lock(&numbers.0).is_empty());
    }
}
