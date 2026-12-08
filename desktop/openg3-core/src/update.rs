// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! Updates from the GitHub releases, when the user says so.
//!
//! Both apps look for a newer release in the background at most once a day
//! ([`check_daily`]), or when asked ([`latest`]). Nothing is installed without
//! the user: only "Update now" calls [`install`], which downloads this app's
//! own executable from the release, checks it, puts it in place of the running
//! one and starts it; the caller then closes the app.
//!
//! A release: a GitHub release tagged `vX.Y.Z`, its notes as its description,
//! with the two Windows executables attached — the Bridge's with "bridge" in
//! its name (`openg3.exe`, `openg3-bridge.exe`).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The OpenG3 GitHub repository. Its releases must be public: the apps ask
/// GitHub without an account, and a private repository answers as one without
/// releases (the apps then find nothing newer).
pub const OWNER: &str = "LeZed97";
pub const REPO: &str = "OpenG3";

/// Which app updates: each takes its own executable from the release.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum App {
    Main,
    Bridge,
}

/// A release newer than the one running.
#[derive(Clone, Debug)]
pub struct Update {
    /// its tag (`v0.2.0`)
    pub version: String,
    /// its notes
    pub notes: String,
    /// its page on GitHub
    pub page: String,
    /// this app's executable in it, when the app can install it by itself
    /// (Windows); otherwise the page is offered
    pub asset: Option<Asset>,
}

/// A release file to download.
#[derive(Clone, Debug, PartialEq)]
pub struct Asset {
    pub url: String,
    pub size: u64,
    /// its SHA-256 as GitHub gives it (`sha256:<hex>`), when it does
    pub digest: Option<String>,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<ReleaseFile>,
}

#[derive(Deserialize)]
struct ReleaseFile {
    name: String,
    browser_download_url: String,
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn state_file(name: &str) -> PathBuf {
    crate::data_dir().join(name)
}

fn write_state(name: &str, value: &str) {
    let _ = std::fs::create_dir_all(crate::data_dir());
    let _ = std::fs::write(state_file(name), value);
}

fn last_check() -> u64 {
    std::fs::read_to_string(state_file("update_check")).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
}

/// The user skips `version`: the daily check does not offer it again (a newer
/// one, yes).
pub fn skip(version: &str) {
    write_state("update_skip", version);
}

fn skipped() -> Option<String> {
    std::fs::read_to_string(state_file("update_skip")).ok().map(|s| s.trim().to_owned())
}

/// Release notes (Markdown) as plain text: headings without their `#`, bullets
/// as `•`, no `**`.
pub fn plain(notes: &str) -> String {
    notes
        .lines()
        .map(|l| {
            let l = l.trim_end().replace("**", "");
            let t = l.trim_start();
            if t.starts_with('#') {
                t.trim_start_matches('#').trim_start().to_owned()
            } else if let Some(item) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
                format!("{}• {item}", &l[..l.len() - t.len()])
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout_read(Duration::from_secs(30)).build()
}

/// The newest release when it is newer than `current` (the running version),
/// with what `app` would download. A repository without releases (or still
/// private) answers 404: nothing newer.
pub fn latest(current: &str, app: App) -> Result<Option<Update>, String> {
    let url = format!("https://api.github.com/repos/{OWNER}/{REPO}/releases/latest");
    let answer = agent().get(&url).set("User-Agent", "OpenG3").set("Accept", "application/vnd.github+json").call();
    let release: Release = match answer {
        Ok(r) => r.into_json().map_err(|e| format!("GitHub's answer: {e}"))?,
        Err(ureq::Error::Status(404, _)) => {
            write_state("update_check", &now().to_string());
            return Ok(None);
        }
        Err(e) => return Err(e.to_string()),
    };
    write_state("update_check", &now().to_string());
    Ok(newer(release, current, app))
}

fn newer(release: Release, current: &str, app: App) -> Option<Update> {
    crate::newer_version(&release.tag_name, current).then(|| Update {
        asset: if cfg!(windows) { pick(&release.assets, app) } else { None },
        version: release.tag_name,
        notes: release.body.unwrap_or_default().trim().to_owned(),
        page: release.html_url,
    })
}

/// The background check: at most once a day (a failed one, offline for
/// instance, is tried again later), never offering a version the user skipped.
pub fn check_daily(current: &str, app: App) -> Option<Update> {
    if now().saturating_sub(last_check()) < 24 * 3600 {
        return None;
    }
    latest(current, app).ok().flatten().filter(|u| skipped().as_deref() != Some(u.version.as_str()))
}

/// This app's executable among a release's files: an `.exe` with "bridge" in
/// its name for the Bridge, without for the main app — and only a file of this
/// project's releases.
fn pick(files: &[ReleaseFile], app: App) -> Option<Asset> {
    files
        .iter()
        .find(|f| {
            let name = f.name.to_ascii_lowercase();
            name.ends_with(".exe") && name.contains("bridge") == (app == App::Bridge) && is_release_file(&f.browser_download_url)
        })
        .map(|f| Asset { url: f.browser_download_url.clone(), size: f.size, digest: f.digest.clone() })
}

/// A file of one of this project's releases (`…/releases/download/<tag>/<name>`
/// on github.com, over https) and nothing else: the file downloaded is run.
fn is_release_file(url: &str) -> bool {
    let prefix = format!("https://github.com/{OWNER}/{REPO}/releases/download/");
    url.strip_prefix(&prefix).is_some_and(|rest| {
        let mut parts = rest.split('/');
        let (tag, name) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        parts.next().is_none()
            && !tag.is_empty()
            && !name.is_empty()
            && !rest.contains("..")
            && !rest.contains(['?', '#', '\\', '%'])
    })
}

/// Download `asset` next to the running executable, check it, put it in the
/// running one's place and start it; the caller then closes the app.
/// `progress` follows the download, from 0 to 1.
pub fn install(asset: &Asset, progress: &dyn Fn(f32)) -> Result<(), String> {
    if !is_release_file(&asset.url) {
        return Err("not a file of OpenG3's releases".into());
    }
    let exe = std::env::current_exe().map_err(|e| format!("this app's file: {e}"))?;
    let new = beside(&exe, "new");
    let saved = agent()
        .get(&asset.url)
        .set("User-Agent", "OpenG3")
        .call()
        .map_err(|e| format!("download: {e}"))
        .and_then(|r| save(r.into_reader(), asset, &new, progress));
    if let Err(e) = saved {
        let _ = std::fs::remove_file(&new);
        return Err(e);
    }
    swap(&exe, &new)?;
    if let Err(e) = std::process::Command::new(&exe).spawn() {
        // the new version does not start: the running one goes back in place
        let _ = std::fs::rename(&exe, &new).and_then(|()| std::fs::rename(beside(&exe, "old"), &exe));
        let _ = std::fs::remove_file(&new);
        return Err(format!("starting the new version: {e}"));
    }
    Ok(())
}

/// Write the download to `to`, checking it is whole: its size, and its SHA-256
/// when GitHub gives one.
fn save(mut from: impl Read, asset: &Asset, to: &Path, progress: &dyn Fn(f32)) -> Result<(), String> {
    let folder = to.parent().unwrap_or(to).display().to_string();
    let mut file = std::fs::File::create(to).map_err(|e| format!("cannot write in the app's folder ({folder}): {e}"))?;
    let (mut hash, mut got, mut pct) = (Sha256::new(), 0u64, u64::MAX);
    let mut buf = vec![0; 64 * 1024];
    loop {
        let n = from.read(&mut buf).map_err(|e| format!("download: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| format!("writing the download: {e}"))?;
        hash.update(&buf[..n]);
        got += n as u64;
        let now = (got * 100 / asset.size.max(1)).min(100);
        if now != pct {
            pct = now;
            progress(pct as f32 / 100.0);
        }
    }
    file.sync_all().map_err(|e| format!("writing the download: {e}"))?;
    if got != asset.size {
        return Err(format!("download incomplete ({got} of {} bytes)", asset.size));
    }
    let sum: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    match asset.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")) {
        Some(want) if !want.eq_ignore_ascii_case(&sum) => {
            Err("the download is damaged: its SHA-256 differs from the release's".into())
        }
        _ => Ok(()),
    }
}

/// Put `new` in place of the running executable `exe`. Windows does not let a
/// running program's file be replaced, but lets it be renamed: it moves aside
/// (the new version removes it, [`cleanup`]) and `new` takes its name.
fn swap(exe: &Path, new: &Path) -> Result<(), String> {
    let old = beside(exe, "old");
    let _ = std::fs::remove_file(&old);
    retry(|| std::fs::rename(exe, &old)).map_err(|e| format!("moving the running version aside: {e}"))?;
    if let Err(e) = retry(|| std::fs::rename(new, exe)) {
        let _ = std::fs::rename(&old, exe);
        return Err(format!("putting the new version in place: {e}"));
    }
    Ok(())
}

/// A file operation tried a few times: an antivirus may hold a new file a moment.
fn retry(op: impl Fn() -> std::io::Result<()>) -> std::io::Result<()> {
    for _ in 0..9 {
        if op().is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    op()
}

/// `openg3.exe` → `openg3.exe.<ext>`, in the same folder (so a rename swaps them).
fn beside(exe: &Path, ext: &str) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    name.push(ext);
    exe.with_file_name(name)
}

/// Remove the version an update moved aside, once its program has closed (its
/// file cannot be removed before): tried for up to half a minute. Both apps run
/// it at start, off the interface.
pub fn cleanup() {
    if let Ok(exe) = std::env::current_exe() {
        remove_when_closed(&beside(&exe, "old"));
    }
}

fn remove_when_closed(old: &Path) {
    for _ in 0..60 {
        match std::fs::remove_file(old) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(500)),
            _ => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_notes_read_as_plain_text() {
        let notes = "## What's new\n- **Studio**: faster\n  * nested\nPlain line\n";
        assert_eq!(plain(notes), "What's new\n• Studio: faster\n  • nested\nPlain line");
    }

    /// GitHub's answer for a release (trimmed): each app takes its own executable.
    #[test]
    fn each_app_takes_its_own_executable() {
        let base = format!("https://github.com/{OWNER}/{REPO}/releases/download/v0.2.0");
        let json = format!(
            r#"{{"tag_name": "v0.2.0", "html_url": "https://github.com/{OWNER}/{REPO}/releases/tag/v0.2.0",
                "body": null, "assets": [
                {{"name": "openg3-bridge.exe", "browser_download_url": "{base}/openg3-bridge.exe", "size": 7, "digest": "sha256:ab"}},
                {{"name": "notes.txt", "browser_download_url": "{base}/notes.txt", "size": 3, "digest": null}},
                {{"name": "OpenG3.exe", "browser_download_url": "{base}/OpenG3.exe", "size": 9}}]}}"#
        );
        let release = || ureq::serde_json::from_str::<Release>(&json).unwrap();
        let main = pick(&release().assets, App::Main).unwrap();
        assert_eq!(main, Asset { url: format!("{base}/OpenG3.exe"), size: 9, digest: None });
        let bridge = pick(&release().assets, App::Bridge).unwrap();
        assert_eq!((bridge.size, bridge.digest.as_deref()), (7, Some("sha256:ab")));
        let u = newer(release(), "0.1.0", App::Main).unwrap();
        assert_eq!((u.version.as_str(), u.notes.as_str()), ("v0.2.0", ""));
        assert!(newer(release(), "0.2.0", App::Main).is_none());
    }

    #[test]
    fn only_this_projects_release_files_are_downloaded() {
        let base = format!("https://github.com/{OWNER}/{REPO}/releases/download");
        assert!(is_release_file(&format!("{base}/v0.2.0/openg3.exe")));
        for bad in [
            format!("http://github.com/{OWNER}/{REPO}/releases/download/v0.2.0/openg3.exe"),
            format!("https://github.com/someone/{REPO}/releases/download/v0.2.0/openg3.exe"),
            format!("https://example.com/{OWNER}/{REPO}/releases/download/v0.2.0/openg3.exe"),
            format!("{base}/v0.2.0/../openg3.exe"),
            format!("{base}/v0.2.0/sub/openg3.exe"),
            format!("{base}/v0.2.0/openg3.exe?x=1"),
            format!("{base}/v0.2.0/"),
        ] {
            assert!(!is_release_file(&bad), "{bad}");
        }
    }

    #[test]
    fn a_download_is_kept_only_whole() {
        let dir = std::env::temp_dir().join(format!("openg3-update-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let to = dir.join("app.exe.new");
        let data = b"the new version".to_vec();
        let sum: String = Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
        let asset = |size, digest: Option<String>| Asset { url: String::new(), size, digest };
        let seen = std::cell::RefCell::new(Vec::new());
        let progress = |p: f32| seen.borrow_mut().push(p);
        save(&data[..], &asset(data.len() as u64, Some(format!("sha256:{sum}"))), &to, &progress).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), data);
        assert_eq!(seen.borrow().last(), Some(&1.0));
        assert!(save(&data[..], &asset(data.len() as u64, None), &to, &|_| {}).is_ok());
        assert!(save(&data[..], &asset(data.len() as u64 + 1, None), &to, &|_| {}).is_err());
        assert!(save(&data[..], &asset(data.len() as u64, Some("sha256:00".into())), &to, &|_| {}).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What updating a running app rests on: its file cannot be overwritten but
    /// can be moved aside, and goes once the program has closed.
    #[cfg(windows)]
    #[test]
    fn a_running_program_is_swapped_and_its_old_file_removed_once_closed() {
        let dir = std::env::temp_dir().join(format!("openg3-update-swap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("app.exe");
        let ping = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32").join("PING.EXE");
        std::fs::copy(ping, &exe).unwrap();
        let mut running = std::process::Command::new(&exe)
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        assert!(std::fs::write(&exe, b"x").is_err());
        let new = beside(&exe, "new");
        std::fs::write(&new, b"the new version").unwrap();
        swap(&exe, &new).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"the new version");
        let old = beside(&exe, "old");
        assert!(std::fs::remove_file(&old).is_err(), "removable while its program runs");
        running.kill().unwrap();
        running.wait().unwrap();
        remove_when_closed(&old);
        assert!(!old.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
