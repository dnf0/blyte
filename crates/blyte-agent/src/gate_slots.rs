//! Machine-wide gate slots so parallel dispatches do not all build and test at once.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Environment variable set on gate commands so nested runs skip slot acquisition.
pub const IN_GATE_ENV: &str = "__BLYTE_IN_GATE";

static ENABLED: AtomicBool = AtomicBool::new(false);

/// Enable machine-wide gate slots for this process.
pub fn enable() {
    ENABLED.store(true, Ordering::SeqCst);
}

/// Returns whether machine-wide gate slots are enabled for this process.
pub fn enabled() -> bool {
    ENABLED.load(Ordering::SeqCst)
}

/// Returns whether this process is running inside an enclosing gate command.
pub fn nested() -> bool {
    std::env::var_os(IN_GATE_ENV).is_some()
}

/// Returns the default number of machine-wide gate slots for a given CPU count.
///
/// Uses `max(1, cpus / 8)` so hosts with up to 15 cores run one gate at a time,
/// hosts with 16–23 cores run two, and so on.
pub fn default_slots_for_cpus(cpus: usize) -> usize {
    (cpus / 8).max(1)
}

/// Resolves the maximum number of simultaneous gate slots allowed machine-wide from an optional
/// environment override and CPU parallelism result.
///
/// Uses `env_override` when it parses as an integer ≥ 1. Otherwise computes
/// `default_slots_for_cpus` from `parallelism`, returning an error if parallelism is unavailable.
pub fn resolve_slots_with(
    env_override: Option<&str>,
    parallelism: std::io::Result<std::num::NonZeroUsize>,
) -> Result<usize, String> {
    if let Some(val) = env_override {
        if let Ok(n) = val.parse::<usize>() {
            if n >= 1 {
                return Ok(n);
            }
        }
    }
    let cpus = parallelism.map(|n| n.get()).map_err(|e| {
        format!("failed to determine available CPU parallelism for gate slots: {e}")
    })?;
    Ok(default_slots_for_cpus(cpus))
}

/// Returns the maximum number of simultaneous gate slots allowed machine-wide, or an error if
/// `BLYTE_GATE_SLOTS` is not set to an integer ≥ 1 and available CPU parallelism cannot be queried.
pub fn try_slots() -> Result<usize, String> {
    let env_override = std::env::var("BLYTE_GATE_SLOTS").ok();
    resolve_slots_with(
        env_override.as_deref(),
        std::thread::available_parallelism(),
    )
}

/// Returns the maximum number of simultaneous gate slots allowed machine-wide.
///
/// Configured via `BLYTE_GATE_SLOTS` when set to an integer ≥ 1. Defaults to `max(1, cpus / 8)`.
///
/// # Panics
///
/// Panics if `BLYTE_GATE_SLOTS` is not set to an integer ≥ 1 and
/// `std::thread::available_parallelism()` fails.
pub fn slots() -> usize {
    try_slots().unwrap_or_else(|err| panic!("{err}"))
}

/// Returns the directory used for machine-wide gate slot lock files.
///
/// Configured via `BLYTE_GATE_SLOT_DIR` when non-empty. Defaults to `temp_dir()/blyte-gate-slots`.
pub fn slot_dir() -> PathBuf {
    match std::env::var("BLYTE_GATE_SLOT_DIR") {
        Ok(dir) if !dir.trim().is_empty() => PathBuf::from(dir),
        _ => std::env::temp_dir().join("blyte-gate-slots"),
    }
}

/// A guard holding an open gate slot lock file. Dropping releases the slot.
#[derive(Debug)]
pub struct SlotGuard {
    index: usize,
    #[cfg(unix)]
    _file: std::fs::File,
}

impl SlotGuard {
    pub fn index(&self) -> usize {
        self.index
    }
}

/// Acquire one of `max` gate slots in `dir`, sleeping `poll` between attempts.
///
/// Returns the acquired slot guard and the total duration spent waiting.
#[cfg(unix)]
pub fn acquire(max: usize, dir: &Path, poll: Duration) -> std::io::Result<(SlotGuard, Duration)> {
    match acquire_cancellable(max, dir, poll, None)? {
        Some(res) => Ok(res),
        None => unreachable!(),
    }
}

/// Acquire one of `max` gate slots in `dir`, returning `Ok(None)` if `cancel` becomes true.
#[cfg(unix)]
pub fn acquire_cancellable(
    max: usize,
    dir: &Path,
    poll: Duration,
    cancel: Option<&AtomicBool>,
) -> std::io::Result<Option<(SlotGuard, Duration)>> {
    use std::os::unix::io::AsRawFd;

    std::fs::create_dir_all(dir)?;
    let max = max.max(1);
    let start = Instant::now();
    let mut had_to_wait = false;

    loop {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Ok(None);
        }
        for index in 0..max {
            let path = dir.join(format!("slot-{index}.lock"));
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&path)?;
            let ret = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if ret == 0 {
                let waited = if had_to_wait {
                    start.elapsed()
                } else {
                    Duration::ZERO
                };
                return Ok(Some((SlotGuard { index, _file: file }, waited)));
            }
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EWOULDBLOCK)
                || err.raw_os_error() == Some(libc::EAGAIN)
            {
                continue;
            }
            return Err(err);
        }
        had_to_wait = true;
        if cancel.is_some() {
            let step = Duration::from_millis(25);
            let mut slept = Duration::ZERO;
            while slept < poll {
                if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                    return Ok(None);
                }
                let d = step.min(poll - slept);
                std::thread::sleep(d);
                slept += d;
            }
        } else {
            std::thread::sleep(poll);
        }
    }
}

/// On non-unix targets, returns a guard at once with zero wait.
#[cfg(not(unix))]
pub fn acquire(
    _max: usize,
    _dir: &Path,
    _poll: Duration,
) -> std::io::Result<(SlotGuard, Duration)> {
    Ok((SlotGuard { index: 0 }, Duration::ZERO))
}

/// On non-unix targets, returns `Ok(None)` when cancelled or a guard at once with zero wait.
#[cfg(not(unix))]
pub fn acquire_cancellable(
    _max: usize,
    _dir: &Path,
    _poll: Duration,
    cancel: Option<&AtomicBool>,
) -> std::io::Result<Option<(SlotGuard, Duration)>> {
    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
        return Ok(None);
    }
    Ok(Some((SlotGuard { index: 0 }, Duration::ZERO)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn default_slots_scales_as_cpus_div_8_with_floor_1() {
        assert_eq!(default_slots_for_cpus(0), 1);
        assert_eq!(default_slots_for_cpus(1), 1);
        assert_eq!(default_slots_for_cpus(8), 1);
        assert_eq!(default_slots_for_cpus(12), 1);
        assert_eq!(default_slots_for_cpus(15), 1);
        assert_eq!(default_slots_for_cpus(16), 2);
        assert_eq!(default_slots_for_cpus(23), 2);
        assert_eq!(default_slots_for_cpus(24), 3);
    }

    #[test]
    fn slots_respects_env_override() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("BLYTE_GATE_SLOTS");
        std::env::remove_var("BLYTE_GATE_SLOTS");
        let cpus = std::thread::available_parallelism()
            .expect("available_parallelism")
            .get();
        let expected_default = default_slots_for_cpus(cpus);
        assert_eq!(slots(), expected_default);

        std::env::set_var("BLYTE_GATE_SLOTS", "3");
        assert_eq!(slots(), 3);
        std::env::set_var("BLYTE_GATE_SLOTS", "0");
        assert_eq!(slots(), expected_default);
        match prev {
            Some(v) => std::env::set_var("BLYTE_GATE_SLOTS", v),
            None => std::env::remove_var("BLYTE_GATE_SLOTS"),
        }
    }

    #[test]
    fn resolve_slots_errors_when_parallelism_is_unavailable() {
        let err = resolve_slots_with(
            None,
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "unsupported platform",
            )),
        )
        .expect_err("missing available CPU parallelism must error");
        assert!(
            err.contains("available CPU parallelism"),
            "unexpected error: {err}"
        );
        assert!(
            err.contains("unsupported platform"),
            "unexpected error: {err}"
        );

        let ok_override = resolve_slots_with(
            Some("4"),
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "unsupported platform",
            )),
        )
        .expect("explicit BLYTE_GATE_SLOTS should bypass parallelism lookup");
        assert_eq!(ok_override, 4);

        let sixteen = std::num::NonZeroUsize::new(16).unwrap();
        assert_eq!(resolve_slots_with(Some("0"), Ok(sixteen)).unwrap(), 2);
    }
}
