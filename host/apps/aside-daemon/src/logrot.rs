//! Rolling log writer for `Aside.exe`:
//! - Daily files (`aside-YYYY-MM-DD.log`) with size rollover (`aside-YYYY-MM-DD.1.log`, ...)
//! - Automatic retention pruning by age (default 7 days) and total directory size (default 30 MiB)
//! - Cleans up legacy unbounded `daemon.log` when it ages out or exceeds the total size cap

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub const DEFAULT_MAX_FILE_BYTES: u64 = 5 * 1024 * 1024; // 5 MiB per file
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 30 * 1024 * 1024; // 30 MiB total across logs/
pub const DEFAULT_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60); // 7 days

#[derive(Clone, Debug)]
pub struct LogConfig {
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
    pub max_age: Duration,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            max_age: DEFAULT_MAX_AGE,
        }
    }
}

/// Current local calendar date as `(year, month, day)`.
fn local_date() -> (u16, u16, u16) {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    (st.wYear, st.wMonth, st.wDay)
}

fn format_date(d: (u16, u16, u16)) -> String {
    format!("{:04}-{:02}-{:02}", d.0, d.1, d.2)
}

fn log_filename(date: &str, index: u32) -> String {
    if index == 0 {
        format!("aside-{date}.log")
    } else {
        format!("aside-{date}.{index}.log")
    }
}

fn is_managed_log(name: &str) -> bool {
    name == "daemon.log" || (name.starts_with("aside-") && name.ends_with(".log"))
}

/// Parses `aside-YYYY-MM-DD.log` -> `Some(0)` and `aside-YYYY-MM-DD.N.log` -> `Some(N)`.
fn parse_day_index(name: &str, date: &str) -> Option<u32> {
    let prefix = format!("aside-{date}");
    let rest = name.strip_prefix(&prefix)?;
    if rest == ".log" {
        return Some(0);
    }
    let middle = rest.strip_prefix('.')?.strip_suffix(".log")?;
    middle.parse::<u32>().ok().filter(|&n| n > 0)
}

pub struct RollingLog {
    dir: PathBuf,
    cfg: LogConfig,
    cur_date: String,
    cur_index: u32,
    cur_path: PathBuf,
    cur_size: u64,
    file: File,
    date_fn: fn() -> (u16, u16, u16),
    now_fn: fn() -> SystemTime,
}

impl RollingLog {
    pub fn open(dir: PathBuf, cfg: LogConfig) -> io::Result<Self> {
        Self::open_with_clock(dir, cfg, local_date, SystemTime::now)
    }

    fn open_with_clock(
        dir: PathBuf,
        cfg: LogConfig,
        date_fn: fn() -> (u16, u16, u16),
        now_fn: fn() -> SystemTime,
    ) -> io::Result<Self> {
        fs::create_dir_all(&dir)?;
        let cur_date = format_date(date_fn());
        let (cur_index, cur_path, cur_size, file) = open_for_day(&dir, &cur_date, cfg.max_file_bytes)?;
        let this = Self {
            dir,
            cfg,
            cur_date,
            cur_index,
            cur_path,
            cur_size,
            file,
            date_fn,
            now_fn,
        };
        this.prune();
        Ok(this)
    }

    fn rotate_if_needed(&mut self, incoming: usize) -> io::Result<()> {
        let today = format_date((self.date_fn)());
        if today != self.cur_date {
            let _ = self.file.flush();
            let (idx, path, size, file) = open_for_day(&self.dir, &today, self.cfg.max_file_bytes)?;
            self.cur_date = today;
            self.cur_index = idx;
            self.cur_path = path;
            self.cur_size = size;
            self.file = file;
            self.prune();
            return Ok(());
        }
        if self.cur_size > 0 && self.cur_size.saturating_add(incoming as u64) > self.cfg.max_file_bytes {
            let _ = self.file.flush();
            let next_index = self.cur_index.saturating_add(1);
            let path = self.dir.join(log_filename(&self.cur_date, next_index));
            let file = OpenOptions::new().create(true).append(true).open(&path)?;
            let size = file.metadata().map(|m| m.len()).unwrap_or(0);
            self.cur_index = next_index;
            self.cur_path = path;
            self.cur_size = size;
            self.file = file;
            self.prune();
        }
        Ok(())
    }

    fn prune(&self) {
        let now = (self.now_fn)();
        let Ok(entries) = fs::read_dir(&self.dir) else { return };
        let mut files: Vec<(PathBuf, u64, SystemTime, String)> = Vec::new();
        let mut active_size = self.cur_size;

        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_string) else {
                continue;
            };
            if !is_managed_log(&name) {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            if path == self.cur_path {
                active_size = meta.len();
                continue;
            }
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if let Ok(age) = now.duration_since(mtime) {
                if age > self.cfg.max_age {
                    let _ = fs::remove_file(&path);
                    continue;
                }
            }
            files.push((path, meta.len(), mtime, name));
        }

        // Oldest first: legacy daemon.log or oldest modified slices get pruned first.
        files.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.3.cmp(&b.3)));

        let mut total: u64 = active_size.saturating_add(files.iter().map(|f| f.1).sum::<u64>());
        for (path, size, _, _) in files {
            if total <= self.cfg.max_total_bytes {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(size);
            }
        }
    }
}

fn open_for_day(dir: &Path, date: &str, max_file_bytes: u64) -> io::Result<(u32, PathBuf, u64, File)> {
    let mut highest: Option<(u32, PathBuf, u64)> = None;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
            let Some(idx) = parse_day_index(name, date) else { continue };
            let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
            if highest.as_ref().map(|h| idx > h.0).unwrap_or(true) {
                highest = Some((idx, path, len));
            }
        }
    }

    let (idx, path) = match highest {
        Some((i, p, len)) if len < max_file_bytes => (i, p),
        Some((i, _, _)) => {
            let next = i.saturating_add(1);
            (next, dir.join(log_filename(date, next)))
        }
        None => (0, dir.join(log_filename(date, 0))),
    };
    let file = OpenOptions::new().create(true).append(true).open(&path)?;
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    Ok((idx, path, size, file))
}

impl Write for RollingLog {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = self.rotate_if_needed(buf.len());
        let n = self.file.write(buf)?;
        self.cur_size = self.cur_size.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU16, Ordering};

    static TEST_DAY: AtomicU16 = AtomicU16::new(21);
    fn fake_date() -> (u16, u16, u16) {
        (2026, 12, TEST_DAY.load(Ordering::Relaxed))
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("aside-logrot-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn rotates_by_size_and_enforces_total_cap() {
        TEST_DAY.store(21, Ordering::Relaxed);
        let dir = temp_dir("size");
        // Seed a legacy oversized daemon.log to verify it gets pruned under the total cap.
        fs::write(dir.join("daemon.log"), vec![b'x'; 200]).unwrap();

        let cfg = LogConfig {
            max_file_bytes: 50,
            max_total_bytes: 120,
            max_age: Duration::from_secs(3600),
        };
        let mut log = RollingLog::open_with_clock(dir.clone(), cfg, fake_date, SystemTime::now).unwrap();
        // Legacy daemon.log (200 bytes > 120 total cap) must already be pruned at startup.
        assert!(!dir.join("daemon.log").exists());

        for i in 0..8 {
            writeln!(log, "line-{i:02}-01234567890123456789").unwrap();
        }
        log.flush().unwrap();

        let total: u64 = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter_map(|e| e.metadata().ok().map(|m| m.len()))
            .sum();
        assert!(total <= 120, "total log bytes {total} exceeded cap 120");
        assert!(log.cur_index >= 3, "expected multiple rolled slices, got index {}", log.cur_index);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotates_on_new_day_and_prunes_by_age() {
        TEST_DAY.store(21, Ordering::Relaxed);
        let dir = temp_dir("age");
        fs::write(dir.join("aside-2026-12-01.log"), b"old log").unwrap();

        fn future_now() -> SystemTime {
            SystemTime::now() + Duration::from_secs(10 * 24 * 60 * 60)
        }
        let cfg = LogConfig {
            max_file_bytes: 1024,
            max_total_bytes: 10 * 1024,
            max_age: Duration::from_secs(7 * 24 * 60 * 60),
        };
        let mut log = RollingLog::open_with_clock(dir.clone(), cfg, fake_date, future_now).unwrap();
        assert!(!dir.join("aside-2026-12-01.log").exists(), "expired log should be deleted");
        writeln!(log, "day 21").unwrap();

        TEST_DAY.store(22, Ordering::Relaxed);
        writeln!(log, "day 22").unwrap();
        assert!(dir.join("aside-2026-12-22.log").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
