//! `at most: 5 per minute`: how often one visitor may use an answer.
//!
//! The time is cut in pieces, and every visitor has a few counters: one for each
//! piece that still counts. A piece only stops counting when all of it is long
//! enough ago. So it is never more than the limit, at whatever moment you start to
//! count, and a visitor waits at most a tenth longer than needed.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use crate::Problem;

/// The pieces of one minute, for `per minute`.
const PIECES: u64 = 10;
/// And the piece that is busy now.
const ALL: usize = PIECES as usize + 1;
/// With fewer visitors than this, nobody is forgotten.
const FEW: usize = 1024;

/// The word after `per`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Per {
    Second,
    Minute,
    Hour,
    Day,
}

impl Per {
    fn ms(self) -> u64 {
        1000 * match self {
            Per::Second => 1,
            Per::Minute => 60,
            Per::Hour => 60 * 60,
            Per::Day => 24 * 60 * 60,
        }
    }
}

pub struct Limit {
    most: u64,
    per: Per,
    start: Instant,
    visitors: Mutex<Visitors>,
}

#[derive(Default)]
struct Visitors {
    seen: HashMap<IpAddr, Counts>,
    /// With this many, it is time to forget who was here long ago.
    full: usize,
}

struct Counts {
    /// The number of the last piece, counted from the start.
    last: u64,
    counts: [u64; ALL],
}

impl Limit {
    pub fn new(most: u64, per: Per) -> Limit {
        Limit {
            most,
            per,
            start: Instant::now(),
            visitors: Mutex::default(),
        }
    }

    /// For the documentation: "5 per minute".
    pub(crate) fn show(&self) -> String {
        format!("{} per {}", self.most, format!("{:?}", self.per).to_lowercase())
    }

    /// Counts this request, or says how long to wait. A request that has to wait does
    /// not count.
    pub(crate) fn pass(&self, from: IpAddr) -> Result<(), Problem> {
        self.pass_at(from, self.start.elapsed().as_millis() as u64).map_err(|ms| {
            let seconds = ms.div_ceil(1000);
            let s = if seconds == 1 { "" } else { "s" };
            Problem {
                wait: Some(seconds),
                ..Problem::new(429, format!("this is too often; wait {seconds} second{s}"))
            }
        })
    }

    fn pass_at(&self, from: IpAddr, ms: u64) -> Result<(), u64> {
        let length = self.per.ms() / PIECES;
        let now = ms / length;
        let mut visitors = self.visitors.lock().unwrap_or_else(PoisonError::into_inner);
        let Visitors { seen, full } = &mut *visitors;
        if seen.len() >= (*full).max(FEW) {
            seen.retain(|_, v| now.saturating_sub(v.last) <= PIECES);
            *full = seen.len() * 2;
        }
        let v = seen.entry(one_visitor(from)).or_insert(Counts { last: now, counts: [0; ALL] });
        // Two requests can get the lock in another order than they came.
        let now = now.max(v.last);
        let at = |piece: u64| (piece % ALL as u64) as usize;
        for piece in (v.last + 1..=now).take(ALL) {
            v.counts[at(piece)] = 0;
        }
        if now - v.last >= ALL as u64 {
            v.counts = [0; ALL];
        }
        v.last = now;
        let mut count: u64 = v.counts.iter().sum();
        if count < self.most {
            v.counts[at(now)] += 1;
            return Ok(());
        }
        // From the oldest piece on: when is there room again?
        for piece in now + 1..=now + ALL as u64 {
            count -= v.counts[at(piece)];
            if count < self.most {
                return Err((piece * length).saturating_sub(ms).max(1));
            }
        }
        Err(self.per.ms())
    }
}

/// Someone with IPv6 has a whole range of addresses, so that counts as one.
fn one_visitor(from: IpAddr) -> IpAddr {
    match from.to_canonical() {
        IpAddr::V6(ip) => IpAddr::V6(Ipv6Addr::from_bits(ip.to_bits() >> 64 << 64)),
        v4 => v4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn waits_until_there_is_room() {
        let limit = Limit::new(3, Per::Minute);
        let (a, b) = (ip("1.2.3.4"), ip("1.2.3.5"));
        for ms in [1000, 20_000, 59_999] {
            assert_eq!(limit.pass_at(a, ms), Ok(()));
        }
        assert_eq!(limit.pass_at(a, 59_999), Err(6001));
        assert_eq!(limit.pass_at(b, 59_999), Ok(()));
        // Waiting does not count, so this is the second one again.
        assert_eq!(limit.pass_at(a, 65_999), Err(1));
        assert_eq!(limit.pass_at(a, 66_000), Ok(()));
        assert_eq!(limit.pass_at(a, 66_000), Err(18_000));
        assert_eq!(limit.pass_at(a, 10_000_000), Ok(()));
        assert_eq!(limit.show(), "3 per minute");
    }

    #[test]
    fn never_more_than_the_limit() {
        let limit = Limit::new(5, Per::Second);
        let mut passed: Vec<u64> = Vec::new();
        let mut ms = 0;
        for i in 0..20_000u64 {
            ms += i * i % 13 * (i % 7 / 5);
            match limit.pass_at(ip("::1"), ms) {
                Ok(()) => passed.push(ms),
                // It does not take much longer than it has to.
                Err(wait) => assert!(ms + wait <= passed[passed.len() - 5] + 1100),
            }
        }
        assert!(passed.len() > 100);
        assert!(passed.windows(6).all(|w| w[5] - w[0] >= 1000));
    }

    #[test]
    fn who_is_one_visitor() {
        assert_eq!(one_visitor(ip("2001:db8:1:2:3::4")), one_visitor(ip("2001:db8:1:2:ffff::")));
        assert_ne!(one_visitor(ip("2001:db8:1:2::")), one_visitor(ip("2001:db8:1:3::")));
        assert_eq!(one_visitor(ip("::ffff:1.2.3.4")), ip("1.2.3.4"));
        // Who was here long ago is forgotten.
        let limit = Limit::new(1, Per::Second);
        for i in 0..100_000u32 {
            assert_eq!(limit.pass_at(IpAddr::V4(i.into()), u64::from(i)), Ok(()));
        }
        assert!(limit.visitors.lock().unwrap().seen.len() < 5000);
    }
}
