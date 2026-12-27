//! Finding and installing newer versions of the app.

use crate::existing::fingerprint;
use crate::link::{download, hide_console};
use anyhow::{Context, Result, bail, ensure};
use semver::Version;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const RELEASES: &str = "https://api.github.com/repos/AndrewCromar/stepmania-stepmaker/releases?per_page=30";

/// A version that can be installed on this system.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: Version,
    /// The web page that describes it.
    pub page: String,
    pub url: String,
    pub sha256: String,
}

impl Release {
    pub fn is_test(&self) -> bool {
        !self.version.pre.is_empty()
    }
}

/// The file that installs the app on this system.
fn package() -> &'static str {
    match std::env::consts::OS {
        "windows" => "stepmania-stepmaker-windows-setup.exe",
        "macos" => "stepmania-stepmaker-mac.dmg",
        _ => "stepmania-stepmaker-linux.tar.gz",
    }
}

/// The version that's running.
pub fn current() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("cargo only takes proper versions")
}

/// Look up all versions, newest first.
pub fn releases() -> Result<Vec<Release>> {
    let list = serde_json::from_slice(&download(RELEASES)?).context("reading the list of versions")?;
    read(&list, package()).context("GitHub didn't send the list of versions")
}

fn read(list: &Value, package: &str) -> Option<Vec<Release>> {
    let releases = list.as_array()?.iter().filter(|r| r["draft"] != true);
    let release = |r: &Value| {
        let file = r["assets"].as_array()?.iter().find(|a| a["name"] == package)?;
        Some(Release {
            version: Version::parse(r["tag_name"].as_str()?.strip_prefix('v')?).ok()?,
            page: r["html_url"].as_str()?.into(),
            url: file["browser_download_url"].as_str()?.into(),
            sha256: file["digest"].as_str()?.strip_prefix("sha256:")?.into(),
        })
    };
    let mut all: Vec<Release> = releases.filter_map(release).collect();
    all.sort_by(|a, b| b.version.cmp(&a.version));
    Some(all)
}

/// The version to offer to someone who has `current`, out of `all`, newest first.
pub fn newest<'a>(all: &'a [Release], current: &Version, tests: bool) -> Option<&'a Release> {
    all.iter().find(|r| tests || !r.is_test()).filter(|r| r.version > *current)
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

impl Release {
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
    let name = command.get_program().to_string_lossy().into_owned();
    hide_console(command);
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
        let all = read(&list, "app").unwrap();
        let offer = |current: &str, tests| {
            newest(&all, &Version::parse(current).unwrap(), tests).map(|n| n.version.to_string())
        };
        assert_eq!(offer("2.0.0-alpha.3.5", true).as_deref(), Some("2.0.0-alpha.3.10"));
        assert_eq!(offer("2.0.0-alpha.3.10", true), None);
        assert_eq!(offer("2.0.0-alpha.3.5", false), None, "went back to an older version");
        assert_eq!(offer("0.9.0", false).as_deref(), Some("1.0.0"), "offered a test version to someone who didn't ask");
        assert_eq!(offer("1.0.0", false), None);
        assert_eq!(offer("1.0.0", true).as_deref(), Some("2.0.0-alpha.3.10"));
        assert_eq!(read(&json!({"message": "rate limit"}), "app"), None);
    }

    /// Set STEPMAKER_PLACE to an installed app to put the newest released version over it, as the
    /// Update button does.
    #[test]
    #[ignore = "changes an installed app"]
    fn installs_a_release() {
        let place = PathBuf::from(std::env::var("STEPMAKER_PLACE").expect("STEPMAKER_PLACE isn't set"));
        let newest = releases().unwrap().remove(0);
        newest.install(&place).unwrap();
        std::fs::write(std::env::temp_dir().join("stepmaker-updated-to"), newest.version.to_string()).unwrap();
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
