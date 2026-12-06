//! M8-0 spike. See `README.md` for the results.

pub mod binary;
pub mod extract;
pub mod limit;
pub mod params;
pub mod pg;
pub mod types;

/// The peak resident memory of this process (Linux: `VmHWM`), in MiB.
pub fn peak_rss_mib() -> Option<f64> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = s.lines().find(|l| l.starts_with("VmHWM:"))?;
    let kb: f64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1024.0)
}
