//! File system helpers: atomic replacement and fingerprints.

use crate::error::{CoreError, Result};
use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Writes a file through a temporary file in the same directory, and then replaces
/// the target file. If the write fails, the target file does not change.
pub fn atomic_write(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> Result<()>,
) -> Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path.file_name().ok_or_else(|| {
        CoreError::InvalidArgument(format!("not a file path: {}", path.display()))
    })?;
    let tmp = dir.join(format!(
        ".{}.tabellica-{}-{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        uuid::Uuid::now_v7().simple()
    ));
    let result = (|| -> Result<()> {
        let file = File::create(&tmp).map_err(|e| CoreError::from_io(e, &tmp))?;
        let mut w = BufWriter::with_capacity(1 << 20, file);
        write(&mut w)?;
        let file = w.into_inner().map_err(|e| CoreError::Io(e.into_error()))?;
        file.sync_all()?;
        drop(file);
        replace_file(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(windows)]
fn replace_file(tmp: &Path, target: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{ReplaceFileW, REPLACEFILE_IGNORE_MERGE_ERRORS};
    if !target.exists() {
        return fs::rename(tmp, target).map_err(|e| CoreError::from_io(e, target));
    }
    let wide = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain(Some(0)).collect() };
    let t = wide(target);
    let s = wide(tmp);
    // ReplaceFileW keeps the attributes and the ACL of the original file.
    let ok = unsafe {
        ReplaceFileW(
            t.as_ptr(),
            s.as_ptr(),
            std::ptr::null(),
            REPLACEFILE_IGNORE_MERGE_ERRORS,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        return Err(CoreError::from_io(err, target));
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace_file(tmp: &Path, target: &Path) -> Result<()> {
    if let Ok(meta) = fs::metadata(target) {
        let _ = fs::set_permissions(tmp, meta.permissions());
    }
    fs::rename(tmp, target).map_err(|e| CoreError::from_io(e, target))
}

/// A fingerprint of a file: size, time of the last change, and a hash of the
/// first and last 64 KB (06. Editing, section 5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint {
    pub size: u64,
    pub modified_ns: i128,
    pub hash: u64,
}

const EDGE: u64 = 64 * 1024;

impl Fingerprint {
    pub fn of(path: &Path) -> Result<Fingerprint> {
        let mut file = File::open(path).map_err(|e| CoreError::from_io(e, path))?;
        let meta = file.metadata()?;
        let size = meta.len();
        let modified_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as i128)
            .unwrap_or(0);
        let mut hasher = xxhash_rust::xxh3::Xxh3::new();
        let mut buf = vec![0u8; EDGE as usize];
        let n = read_up_to(&mut file, &mut buf)?;
        hasher.update(&buf[..n]);
        if size > EDGE {
            let start = size.saturating_sub(EDGE).max(EDGE);
            file.seek(SeekFrom::Start(start))?;
            let n = read_up_to(&mut file, &mut buf)?;
            hasher.update(&buf[..n]);
        }
        Ok(Fingerprint {
            size,
            modified_ns,
            hash: hasher.digest(),
        })
    }

    /// A fast check with the metadata only.
    pub fn metadata_differs(&self, path: &Path) -> bool {
        match fs::metadata(path) {
            Ok(meta) => {
                let m = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos() as i128)
                    .unwrap_or(0);
                meta.len() != self.size || m != self.modified_ns
            }
            Err(_) => true,
        }
    }
}

fn read_up_to(file: &mut File, buf: &mut [u8]) -> Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        let n = file.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

/// Makes an absolute path without resolving links. Keeps the letter case.
pub fn absolute(path: &Path) -> Result<PathBuf> {
    let p = std::path::absolute(path)?;
    Ok(strip_verbatim(p))
}

/// Removes the `\\?\` prefix for display and storage.
fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p
    }
}

/// Compares two paths as the file system does (not case-sensitive on Windows).
pub fn same_path(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.to_lowercase() == b.to_lowercase()
    } else {
        a == b
    }
}

/// The prefix of the environment variables of Tabellica.
const ENV_PREFIX: &str = "TABELLICA_";
/// The prefix that Armarium (the old name of Tabellica) used. Read until 1.0 (ADR-0019).
const OLD_ENV_PREFIX: &str = "ARMARIUM_";

/// The name of the environment variable `TABELLICA_<suffix>` to read. If only the old name
/// `ARMARIUM_<suffix>` is set, returns the old name, and records a notice ([`take_notices`]).
pub fn env_name(suffix: &str) -> String {
    let new = format!("{ENV_PREFIX}{suffix}");
    let old = format!("{OLD_ENV_PREFIX}{suffix}");
    if std::env::var_os(&new).is_none() && std::env::var_os(&old).is_some() {
        notice(format!(
            "the environment variable {old} is deprecated; use {new}"
        ));
        return old;
    }
    new
}

/// The value of the environment variable `TABELLICA_<suffix>`, or of the old name (see [`env_name`]).
pub fn env_var(suffix: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(env_name(suffix))
}

static NOTICES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn notice(message: String) {
    let mut n = NOTICES.lock().unwrap_or_else(|e| e.into_inner());
    if !n.contains(&message) {
        n.push(message);
    }
}

/// Returns and clears the notices about old names and moved directories. The directory functions
/// run before the log starts, so the caller logs these notices after it starts the log.
pub fn take_notices() -> Vec<String> {
    std::mem::take(&mut *NOTICES.lock().unwrap_or_else(|e| e.into_inner()))
}

#[derive(Clone, Copy, PartialEq)]
enum DirKind {
    Config,
    Data,
}

/// The default directory of `kind`. On Windows it is `%USERPROFILE%\.tabellica\config` or `...\data`.
/// It is not in AppData, because Windows redirects AppData of a packaged (Microsoft Store)
/// application to a private directory, and deletes it on uninstall (ADR-0020).
fn default_dir(kind: DirKind) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(h) = std::env::var_os("USERPROFILE") {
            let sub = match kind {
                DirKind::Config => "config",
                DirKind::Data => "data",
            };
            return PathBuf::from(h).join(".tabellica").join(sub);
        }
    }
    xdg_dir(kind, "tabellica")
}

/// The directory of `kind` by the XDG rules.
fn xdg_dir(kind: DirKind, lower: &str) -> PathBuf {
    let (xdg, home) = match kind {
        DirKind::Config => ("XDG_CONFIG_HOME", &[".config"][..]),
        DirKind::Data => ("XDG_DATA_HOME", &[".local", "share"][..]),
    };
    if let Some(d) = std::env::var_os(xdg) {
        return PathBuf::from(d).join(lower);
    }
    if let Some(h) = std::env::var_os("HOME") {
        let mut p = PathBuf::from(h);
        p.extend(home);
        return p.join(lower);
    }
    std::env::temp_dir().join(lower)
}

/// The directories that earlier versions used for `kind`, the newest first.
fn old_dirs(kind: DirKind) -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let var = match kind {
            DirKind::Config => "APPDATA",
            DirKind::Data => "LOCALAPPDATA",
        };
        if let Some(d) = std::env::var_os(var) {
            let d = PathBuf::from(d);
            // 0.4.0, and then Armarium (0.3 and earlier).
            return vec![d.join("Tabellica"), d.join("Armarium")];
        }
    }
    vec![xdg_dir(kind, "armarium")]
}

/// The directories after the move from the old directories (ADR-0019 and ADR-0020).
struct DefaultDirs {
    config: PathBuf,
    data: PathBuf,
}

static DEFAULT_DIRS: std::sync::OnceLock<DefaultDirs> = std::sync::OnceLock::new();

fn default_dirs() -> &'static DefaultDirs {
    DEFAULT_DIRS.get_or_init(|| {
        let old_data = old_dirs(DirKind::Data);
        let new_config = default_dir(DirKind::Config);
        let new_data = default_dir(DirKind::Data);
        // An environment variable that sets a directory turns off the move of that directory.
        let config_set = env_var("CONFIG_DIR").is_some();
        let data_set = env_var("DATA_DIR").is_some();
        let config = if config_set {
            new_config
        } else {
            move_first(&old_dirs(DirKind::Config), new_config)
        };
        let data = if data_set {
            new_data.clone()
        } else {
            move_first(&old_data, new_data.clone())
        };
        // Paths into an old data directory are stale when it is gone: it moved in this run, or
        // in an earlier run that stopped before it changed the paths. Never change paths while the
        // old directory exists, because they are still valid then.
        if !data_set && data == new_data {
            let ws = env_var("CONFIG_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| config.clone());
            for old in old_data.iter().filter(|d| !d.exists()) {
                for file in ["workspace.json", "ui-state.json"] {
                    if let Err(e) = rewrite_paths(&ws.join(file), old, &new_data) {
                        notice(format!(
                            "cannot change the paths in {}: {e}",
                            ws.join(file).display()
                        ));
                    }
                }
            }
        }
        DefaultDirs { config, data }
    })
}

/// Moves the first directory in `olds` that exists to `new`, if `new` does not exist.
/// Returns the directory to use.
fn move_first(olds: &[PathBuf], new: PathBuf) -> PathBuf {
    match olds.iter().find(|d| d.is_dir()) {
        Some(old) => move_dir(old, new),
        None => new,
    }
}

/// Renames `old` to `new` if only `old` exists. Returns the directory to use: `old` if the rename failed.
fn move_dir(old: &Path, new: PathBuf) -> PathBuf {
    if new.exists() || !old.is_dir() {
        return new;
    }
    // `.tabellica` does not exist before the first move into it.
    let parent = new.parent().map_or(Ok(()), fs::create_dir_all);
    match parent.and_then(|()| fs::rename(old, &new)) {
        Ok(()) => {
            notice(format!("moved {} to {}", old.display(), new.display()));
            new
        }
        // Another process (the application or the MCP server) moved it at the same time.
        Err(_) if new.is_dir() => new,
        Err(e) => {
            notice(format!(
                "cannot move {} to {}: {e}; using the old directory until the next start",
                old.display(),
                new.display()
            ));
            old.to_path_buf()
        }
    }
}

/// In the JSON file `file`, changes each string that is a path in `old` to the same path in `new`.
/// Does nothing if the file does not exist or has no such path.
fn rewrite_paths(file: &Path, old: &Path, new: &Path) -> Result<()> {
    let text = match fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(CoreError::from_io(e, file)),
    };
    let mut json: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| CoreError::InvalidArgument(format!("{}: {e}", file.display())))?;
    let old = old.to_string_lossy();
    let new = new.to_string_lossy();
    if !replace_path_prefix(&mut json, &old, &new) {
        return Ok(());
    }
    let out = serde_json::to_string_pretty(&json)
        .map_err(|e| CoreError::InvalidArgument(e.to_string()))?;
    atomic_write(file, |w| {
        use std::io::Write;
        Ok(w.write_all(out.as_bytes())?)
    })
}

/// Changes the strings in `value` that start with the directory `old` to start with `new`.
/// Returns true if it changed a string.
fn replace_path_prefix(value: &mut serde_json::Value, old: &str, new: &str) -> bool {
    use serde_json::Value;
    match value {
        Value::String(s) => {
            let Some(head) = s.get(..old.len()) else {
                return false;
            };
            let rest = &s[old.len()..];
            let boundary = rest.is_empty() || rest.starts_with(['/', '\\']);
            if boundary && same_path(head, old) {
                *s = format!("{new}{rest}");
                true
            } else {
                false
            }
        }
        Value::Array(a) => a
            .iter_mut()
            .fold(false, |c, v| replace_path_prefix(v, old, new) | c),
        Value::Object(o) => o
            .values_mut()
            .fold(false, |c, v| replace_path_prefix(v, old, new) | c),
        _ => false,
    }
}

/// The default directory for application data (`%USERPROFILE%\.tabellica\config` on Windows).
/// At the first call, it moves the directory of an earlier version if it exists.
pub fn config_dir() -> PathBuf {
    if let Some(d) = env_var("CONFIG_DIR") {
        return PathBuf::from(d);
    }
    default_dirs().config.clone()
}

/// The default directory for local data (`%USERPROFILE%\.tabellica\data` on Windows).
/// At the first call, it moves the directory of an earlier version if it exists.
pub fn local_data_dir() -> PathBuf {
    if let Some(d) = env_var("DATA_DIR") {
        return PathBuf::from(d);
    }
    default_dirs().data.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn moves_an_old_directory() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("Armarium");
        let new = dir.path().join("Tabellica");
        fs::create_dir(&old).unwrap();
        fs::write(old.join("workspace.json"), "{}").unwrap();
        assert_eq!(move_dir(&old, new.clone()), new);
        assert!(!old.exists());
        assert!(new.join("workspace.json").is_file());
    }

    #[test]
    fn keeps_the_new_directory_when_both_exist() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("Armarium");
        let new = dir.path().join("Tabellica");
        fs::create_dir(&old).unwrap();
        fs::create_dir(&new).unwrap();
        assert_eq!(move_dir(&old, new.clone()), new);
        assert!(old.is_dir());
    }

    #[test]
    fn uses_the_new_directory_when_there_is_no_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let new = dir.path().join("Tabellica");
        assert_eq!(move_dir(&dir.path().join("Armarium"), new.clone()), new);
        assert!(!new.exists());
    }

    #[test]
    fn moves_the_newest_old_directory_into_a_new_parent() {
        let dir = tempfile::tempdir().unwrap();
        let olds = [dir.path().join("Tabellica"), dir.path().join("Armarium")];
        let new = dir.path().join(".tabellica").join("config");
        for old in &olds {
            fs::create_dir(old).unwrap();
        }
        fs::write(olds[0].join("workspace.json"), "{}").unwrap();
        assert_eq!(move_first(&olds, new.clone()), new);
        assert!(new.join("workspace.json").is_file());
        assert!(!olds[0].exists());
        assert!(olds[1].is_dir());
    }

    #[test]
    fn changes_paths_in_the_old_data_directory() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("Armarium");
        let new = dir.path().join("Tabellica");
        let file = dir.path().join("workspace.json");
        let o = old.to_string_lossy().replace('\\', "\\\\");
        fs::write(
            &file,
            format!(
                r#"{{"extracts":[{{"path":"{o}/extracts/a.db"}}],"other":"{o}-copy/x","same":"{o}","n":1}}"#
            ),
        )
        .unwrap();
        rewrite_paths(&file, &old, &new).unwrap();
        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        let n = new.to_string_lossy();
        assert_eq!(json["extracts"][0]["path"], format!("{n}/extracts/a.db"));
        assert_eq!(json["same"], n.as_ref());
        // Only whole directory names match.
        assert_eq!(json["other"], format!("{}-copy/x", old.to_string_lossy()));
        assert_eq!(json["n"], 1);
    }

    #[test]
    fn does_not_write_a_file_without_old_paths() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("workspace.json");
        fs::write(&file, r#"{"a":  "b"}"#).unwrap();
        rewrite_paths(
            &file,
            &dir.path().join("Armarium"),
            &dir.path().join("Tabellica"),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), r#"{"a":  "b"}"#);
        rewrite_paths(
            &dir.path().join("missing.json"),
            Path::new("/a"),
            Path::new("/b"),
        )
        .unwrap();
    }

    #[test]
    fn writes_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.txt");
        fs::write(&p, "old").unwrap();
        atomic_write(&p, |w| Ok(w.write_all(b"new")?)).unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "new");
        let r = atomic_write(&p, |w| {
            w.write_all(b"partial")?;
            Err(CoreError::Internal("fail".into()))
        });
        assert!(r.is_err());
        assert_eq!(fs::read_to_string(&p).unwrap(), "new");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn fingerprint_changes() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.txt");
        fs::write(&p, "abc").unwrap();
        let a = Fingerprint::of(&p).unwrap();
        assert_eq!(a, Fingerprint::of(&p).unwrap());
        fs::write(&p, "abd").unwrap();
        let b = Fingerprint::of(&p).unwrap();
        assert_ne!(a.hash, b.hash);
    }
}
