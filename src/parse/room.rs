//! Which months are merged side by side: as many as fit in the memory a run may use (#150).

use std::sync::{Condvar, Mutex};

/// The months still to merge, each with the bytes its merge needs, the biggest first.
pub(super) struct Room {
    state: Mutex<(Vec<(u64, String)>, u64)>, // the months left, and what those being merged need
    freed: Condvar,
    budget: u64,
}

impl Room {
    pub(super) fn new(mut months: Vec<(u64, String)>, budget: u64) -> Self {
        months.sort_by(|a, b| b.cmp(a));
        Room { state: Mutex::new((months, 0)), freed: Condvar::new(), budget }
    }

    /// Merges months until none is left: each time the biggest that fits beside those being merged. A month that is bigger
    /// than the budget is merged alone.
    pub(super) fn work(&self, merge: impl Fn(&str)) {
        loop {
            let mut s = self.state.lock().unwrap();
            let (need, month) = loop {
                if s.0.is_empty() {
                    return;
                }
                let used = s.1;
                if let Some(i) = s.0.iter().position(|m| used == 0 || used + m.0 <= self.budget) {
                    break s.0.remove(i);
                }
                s = self.freed.wait(s).unwrap();
            };
            s.1 += need;
            drop(s);
            let _leaves = Leaves(self, need);
            merge(&month);
        }
    }
}

/// Gives the room back, also when the merge panics: the others would wait for it for ever.
struct Leaves<'a>(&'a Room, u64);

impl Drop for Leaves<'_> {
    fn drop(&mut self) {
        if let Ok(mut s) = self.0.state.lock() {
            s.1 -= self.1;
        }
        self.0.freed.notify_all();
    }
}

/// What the merges of a run may hold together: a quarter of the machine's memory, at most 8 GB. More saves little time, and
/// only when many months are new at once. RELIC_SCAN_MEM changes it: "16G", "500M".
pub(super) fn budget() -> u64 {
    std::env::var("RELIC_SCAN_MEM").ok().and_then(|v| bytes_of(&v)).unwrap_or_else(|| {
        let (pages, size) = unsafe { (libc::sysconf(libc::_SC_PHYS_PAGES), libc::sysconf(libc::_SC_PAGESIZE)) };
        (pages.max(0) as u64 * size.max(0) as u64 / 4).clamp(1 << 30, 8 << 30)
    })
}

fn bytes_of(v: &str) -> Option<u64> {
    let v = v.trim();
    let (n, unit) = match v.as_bytes().last()? {
        b'G' | b'g' => (&v[..v.len() - 1], 1 << 30),
        b'M' | b'm' => (&v[..v.len() - 1], 1 << 20),
        _ => (v, 1),
    };
    n.trim().parse::<u64>().ok()?.checked_mul(unit).filter(|&b| b > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn months(needs: &[u64]) -> Vec<(u64, String)> {
        needs.iter().map(|n| (*n, n.to_string())).collect()
    }

    #[test]
    fn months_share_the_room_and_a_big_one_is_alone() {
        let room = Room::new(months(&[30, 50, 120, 20, 40, 10, 100]), 100);
        let (now, order) = (AtomicU64::new(0), Mutex::new(vec![]));
        std::thread::scope(|sc| {
            for _ in 0..5 {
                sc.spawn(|| room.work(|m| {
                    let n: u64 = m.parse().unwrap();
                    order.lock().unwrap().push(n);
                    let used = now.fetch_add(n, Ordering::SeqCst) + n;
                    assert!(used <= 100 || used == n, "{used} at once");
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    now.fetch_sub(n, Ordering::SeqCst);
                }));
            }
        });
        let mut order = order.into_inner().unwrap();
        assert_eq!(order[..2], [120, 100], "the biggest first");
        order.sort();
        assert_eq!(order, [10, 20, 30, 40, 50, 100, 120], "each once");
    }

    #[test]
    fn a_merge_that_panics_gives_its_room_back() {
        let room = Room::new(months(&[90, 80, 70]), 100);
        let done = Mutex::new(vec![]);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| std::thread::scope(|sc| {
            for _ in 0..2 {
                sc.spawn(|| room.work(|m| {
                    assert_ne!(m, "90", "on purpose");
                    done.lock().unwrap().push(m.to_string());
                }));
            }
        })));
        assert!(r.is_err(), "the run still fails");
        assert_eq!(done.into_inner().unwrap(), ["80", "70"]);
    }

    #[test]
    fn a_budget_is_a_number_with_a_unit() {
        for (v, want) in [("8G", Some(8 << 30)), (" 500m ", Some(500 << 20)), ("1024", Some(1024)), ("0", None), ("", None), ("G", None), ("viel", None), ("ๆ", None)] {
            assert_eq!(bytes_of(v), want, "{v}");
        }
        assert!(budget() > 0);
    }
}
