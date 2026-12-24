//! Finding and installing newer versions of the app.

use crate::existing::fingerprint;
use crate::link::{download, hide_console};
use anyhow::{Context, Result, bail, ensure};
use semver::Version;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const RELEASES: &str = "https://api.github.com/repos/AndrewCromar/stepmania-stepmaker/releases?per_page=30";

/// A version newer than this one.
#[derive(Clone, Debug, PartialEq)]
pub struct Newer {
    pub version: Version,
    /// The web page that describes it.
    pub page: String,
    pub url: String,
    pub sha256: String,
}

/// The file that installs the app on this system.
fn package() -> &'static str {
    match std::env::consts::OS {
        "windows" => "stepmania-stepmaker-windows-setup.exe",
        "macos" => "stepmania-stepmaker-mac.dmg",
        _ => "stepmania-stepmaker-linux.tar.gz",
    }
}

/// Look for a newer version.
pub fn check() -> Result<Option<Newer>> {
    let list = serde_json::from_slice(&download(RELEASES)?).context("reading the list of versions")?;
    Ok(newest(&list, &Version::parse(env!("CARGO_PKG_VERSION"))?, package()))
}

/// Test versions are only offered to people who already use one.
fn newest(list: &Value, current: &Version, package: &str) -> Option<Newer> {
    let releases = list.as_array()?.iter().filter(|r| r["draft"] != true);
    let newer = releases.filter_map(|r| {
        let version = Version::parse(r["tag_name"].as_str()?.strip_prefix('v')?).ok()?;
        if version <= *current || (current.pre.is_empty() && !version.pre.is_empty()) {
            return None;
        }
        let file = r["assets"].as_array()?.iter().find(|a| a["name"] == package)?;
        Some(Newer {
            version,
            page: r["html_url"].as_str()?.into(),
            url: file["browser_download_url"].as_str()?.into(),
            sha256: file["digest"].as_str()?.strip_prefix("sha256:")?.into(),
        })
    });
    newer.max_by(|a, b| a.version.cmp(&b.version))
}

/// Where the app is installed, or `None` if it's just running from some folder.
pub fn installed() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    let folder = program.parent()?;
    if cfg!(windows) {
        folder.join("unins000.exe").exists().then(|| folder.to_path_buf())
    } else if cfg!(target_os = "macos") {
        let app = program.ancestors().find(|p| p.extension().is_some_and(|e| e == "app"))?;
        // Opened from the disk image, or from a copy that macOS keeps apart.
        let elsewhere = app.starts_with("/Volumes") || app.components().any(|c| c.as_os_str() == "AppTranslocation");
        (!elsewhere).then(|| app.to_path_buf())
    } else {
        let ours = std::env::home_dir()?.join(".local/lib/stepmania-stepmaker");
        (folder == ours).then_some(ours)
    }
}

impl Newer {
    /// Download this version and install it over the one in `place`. Afterwards
    /// the app should close: the new version opens by itself.
    pub fn install(&self, place: &Path) -> Result<()> {
        let bytes = download(&self.url)?;
        ensure!(fingerprint(&bytes) == self.sha256, "the download was damaged, try again");
        let dir = tempfile::tempdir()?;
        let file = dir.path().join(package());
        std::fs::write(&file, bytes)?;
        if cfg!(windows) {
            // The installer waits for this app to close, then opens the new one.
            let mut setup = Command::new(&file);
            setup.args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART"]);
            let _still_in_use = dir.keep();
            setup.spawn().context("couldn't start the installer")?;
            return Ok(());
        }
        apply(&file, place)?;
        // A moment for this app to save its settings and close.
        let open = if cfg!(target_os = "macos") {
            "sleep 1; exec open -n \"$0\""
        } else {
            "sleep 1; exec \"$0/stepmania-stepmaker\""
        };
        Command::new("sh").args(["-c", open]).arg(place).stdin(Stdio::null()).spawn()?;
        Ok(())
    }
}

/// Install a downloaded package on Linux or Mac.
#[doc(hidden)]
pub fn apply(package: &Path, place: &Path) -> Result<()> {
    let dir = tempfile::tempdir()?;
    if cfg!(target_os = "macos") {
        let disk = dir.path().join("disk");
        std::fs::create_dir(&disk)?;
        run(Command::new("hdiutil")
            .args(["attach", "-quiet", "-nobrowse", "-readonly", "-mountpoint"])
            .args([&disk, package]))?;
        let result = replace_app(&disk.join("Stepmaker.app"), place);
        let _ = run(Command::new("hdiutil").args(["detach", "-quiet", "-force"]).arg(&disk));
        result
    } else if cfg!(target_os = "linux") {
        run(Command::new("tar").arg("-xzf").arg(package).arg("-C").arg(dir.path()))?;
        run(&mut Command::new(dir.path().join("stepmania-stepmaker-linux/install.sh")))
    } else {
        bail!("this system has its own installer")
    }
}

/// The old app is only removed once the new one is in its place.
fn replace_app(new: &Path, place: &Path) -> Result<()> {
    let beside = |end| place.with_extension(end);
    let (fresh, old) = (beside("app.new"), beside("app.old"));
    let _ = std::fs::remove_dir_all(&fresh);
    let _ = std::fs::remove_dir_all(&old);
    run(Command::new("ditto").args([new, &fresh]))?;
    std::fs::rename(place, &old).context("couldn't move the old version aside")?;
    if let Err(error) = std::fs::rename(&fresh, place) {
        std::fs::rename(&old, place)?;
        return Err(error).context("couldn't put the new version in place");
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

fn run(command: &mut Command) -> Result<()> {
    hide_console(command);
    let name = command.get_program().to_string_lossy().into_owned();
    let out = command.stdin(Stdio::null()).output().with_context(|| format!("couldn't start {name}"))?;
    ensure!(out.status.success(), "{name}: {}", String::from_utf8_lossy(&out.stderr).trim());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn offers_the_right_version() {
        let release = |tag: &str, file: &str| {
            json!({"tag_name": tag, "draft": false, "html_url": format!("https://example.com/{tag}"), "assets": [
                {"name": file, "browser_download_url": "https://example.com/file", "digest": "sha256:ab"}]})
        };
        let mut hidden = release("v9.0.0", "app");
        hidden["draft"] = json!(true);
        let list = json!([
            release("v1.0.0", "app"),
            release("v2.0.0-alpha.3.9", "app"),
            release("v2.0.0-alpha.3.10", "app"),
            release("v2.0.0-alpha.4", "for another system"),
            release("nightly", "app"),
            hidden,
        ]);
        let offer =
            |current: &str| newest(&list, &Version::parse(current).unwrap(), "app").map(|n| n.version.to_string());
        assert_eq!(offer("2.0.0-alpha.3.5").as_deref(), Some("2.0.0-alpha.3.10"));
        assert_eq!(offer("2.0.0-alpha.3.10"), None);
        assert_eq!(offer("0.9.0").as_deref(), Some("1.0.0"), "a stable version was offered a test version");
        assert_eq!(offer("1.0.0"), None);
        assert_eq!(newest(&json!({"message": "rate limit"}), &Version::new(1, 0, 0), "app"), None);
    }

    /// Set STEPMAKER_PACKAGE to a finished package to try installing it.
    #[cfg(unix)]
    #[test]
    #[ignore = "needs a finished package"]
    fn installs_a_package() {
        let package = std::env::var("STEPMAKER_PACKAGE").expect("STEPMAKER_PACKAGE isn't set");
        let dir = tempfile::tempdir().unwrap();
        let place = dir.path().join("Stepmaker.app");
        std::fs::create_dir(&place).unwrap();
        std::fs::write(place.join("old"), "").unwrap();
        apply(&std::path::absolute(package).unwrap(), &place).unwrap();
        if cfg!(target_os = "macos") {
            assert!(place.join("Contents/MacOS/stepmania-stepmaker").exists() && !place.join("old").exists());
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "something was left behind");
        }
    }
}
