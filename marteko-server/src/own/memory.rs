//! How much memory there is for a database.

const MEGABYTE: usize = 1 << 20;

/// A quarter of what this computer or container has, or `most` megabytes. `MARTEKO_MEMORY` goes
/// before both: what comes from outside always does.
pub(super) fn for_data(most: Option<usize>) -> usize {
    let outside = std::env::var("MARTEKO_MEMORY").ok().and_then(|text| text.trim().parse::<usize>().ok());
    let most = outside.or(most).map_or_else(|| all().map_or(256 * MEGABYTE, |all| all / 4), |n| n.saturating_mul(MEGABYTE));
    most.max(16 * MEGABYTE)
}

#[cfg(windows)]
fn all() -> Option<usize> {
    #[repr(C)]
    struct Status {
        length: u32,
        load: u32,
        /// The first one is all memory.
        numbers: [u64; 7],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(status: *mut Status) -> i32;
    }
    let mut status = Status { length: size_of::<Status>() as u32, load: 0, numbers: [0; 7] };
    // SAFETY: it is as long as it says.
    let done = unsafe { GlobalMemoryStatusEx(&raw mut status) } != 0;
    done.then(|| usize::try_from(status.numbers[0]).ok()).flatten()
}

#[cfg(target_os = "linux")]
fn all() -> Option<usize> {
    let read = |path: &str| std::fs::read_to_string(path).ok();
    let computer = read("/proc/meminfo").and_then(|text| {
        let line = text.lines().find_map(|l| l.strip_prefix("MemTotal:"))?;
        Some(line.trim().strip_suffix(" kB")?.trim().parse::<usize>().ok()? << 10)
    });
    // A container can have less: in the new way of Linux, and in the old one.
    let limits = ["/sys/fs/cgroup/memory.max", "/sys/fs/cgroup/memory/memory.limit_in_bytes"];
    let container = limits.into_iter().filter_map(read).filter_map(|text| text.trim().parse().ok());
    container.chain(computer).min()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn all() -> Option<usize> {
    None
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(any(windows, target_os = "linux"))]
    fn it_knows_how_much_there_is() {
        let all = super::all().unwrap();
        assert!((64 << 20..1 << 50).contains(&all), "{all}");
    }
}
