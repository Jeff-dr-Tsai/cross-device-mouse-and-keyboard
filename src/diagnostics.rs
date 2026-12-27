//! Logging only accepts fixed diagnostic labels. Never pass an arbitrary
//! exception string, address, profile name, pairing code, or input payload.
use anyhow::{Context, Result, ensure};
use std::{
    env,
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
};
use time::OffsetDateTime;

static PATH: OnceLock<PathBuf> = OnceLock::new();
const LIMIT: u64 = 512 * 1024;

fn path() -> Result<PathBuf> {
    #[cfg(windows)]
    let base = env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(unix)]
    let base = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/state")));
    Ok(base
        .filter(|p| p.is_absolute())
        .context("找不到本機紀錄目錄")?
        .join(env!("CARGO_PKG_NAME"))
        .join("logs")
        .join("session.log"))
}

pub fn init() {
    let Ok(p) = path() else {
        eprintln!("無法取得紀錄目錄");
        return;
    };
    if PATH.set(p.clone()).is_ok() {
        if append(&p, concat!("session.start v", env!("CARGO_PKG_VERSION"))).is_err() {
            eprintln!("無法寫入診斷紀錄，程式將繼續執行");
        } else {
            println!("診斷紀錄  {}", p.display());
        }
    }
}

pub fn event(label: &'static str) {
    if let Some(p) = PATH.get() {
        let _ = append(p, label);
    }
}
fn append(p: &Path, label: &'static str) -> Result<()> {
    let dir = p.parent().context("no log directory")?;
    let mut mkdir = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        mkdir.mode(0o700);
    }
    mkdir.recursive(true).create(dir)?;
    let d = fs::symlink_metadata(dir)?;
    ensure!(d.is_dir(), "invalid log directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            d.mode() & 0o077 == 0 && d.uid() == rustix::process::geteuid().as_raw(),
            "invalid permissions"
        );
    }
    if let Ok(m) = fs::symlink_metadata(p) {
        ensure!(m.is_file(), "invalid log file");
        if m.len() >= LIMIT {
            let backup = p.with_extension("log.1");
            #[cfg(windows)]
            if backup.try_exists()? {
                fs::remove_file(&backup)?;
            }
            fs::rename(p, backup)?;
        }
    }
    let mut opt = OpenOptions::new();
    opt.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opt.mode(0o600).custom_flags(
            (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
        );
    }
    let mut file = opt.open(p)?;
    let t = OffsetDateTime::now_utc();
    let line = format!(
        "{}T{:02}:{:02}:{:02}.{:03}Z {}\n",
        t.date(),
        t.hour(),
        t.minute(),
        t.second(),
        t.millisecond(),
        label
    );
    file.write_all(line.as_bytes())?;
    Ok(())
}

pub fn show() -> Result<()> {
    let p = path()?;
    println!("診斷紀錄（UTC）  {}", p.display());
    if !p.try_exists()? {
        println!("尚未產生紀錄。");
        return Ok(());
    }
    ensure!(fs::symlink_metadata(&p)?.is_file(), "紀錄路徑無效");
    let mut buf = String::new();
    fs::File::open(p)?
        .take(LIMIT + 4096)
        .read_to_string(&mut buf)?;
    for l in buf
        .lines()
        .rev()
        .take(40)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        if !l.chars().any(char::is_control) {
            println!("{l}");
        }
    }
    Ok(())
}
#[test]
fn private_rotating_log() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("logs/session.log");
    append(&p, "session.start").unwrap();
    let text = fs::read_to_string(&p).unwrap();
    assert!(text.ends_with("Z session.start\n") && text.starts_with("20"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    OpenOptions::new()
        .write(true)
        .open(&p)
        .unwrap()
        .set_len(LIMIT)
        .unwrap();
    append(&p, "network.timeout").unwrap();
    assert!(p.with_extension("log.1").exists());
    assert!(!fs::read_to_string(p).unwrap().contains("session.start"));
}
