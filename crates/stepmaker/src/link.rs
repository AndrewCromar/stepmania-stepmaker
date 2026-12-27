//! Getting songs from links, with yt-dlp doing the downloading.

use crate::existing::fingerprint;
use crate::{Tags, art, folder_name};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::Value;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

/// One song a link leads to.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub url: String,
    pub title: String,
    pub artist: String,
    /// The name of the playlist or album it's in, if the link was to one.
    pub playlist: Option<String>,
}

/// Why yt-dlp couldn't get something.
#[derive(Debug)]
struct Refusal(String);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refusal {}

/// How often a download is tried in all.
pub const TRIES: u32 = 10;

/// How long to wait after a try (counted from 1) that failed.
pub fn pause_after(attempt: u32) -> Duration {
    Duration::from_secs([2, 3, 5, 8, 12, 18, 25].get(attempt as usize - 1).copied().unwrap_or(30))
}

/// Could the same download work a little later? True when the site was busy or
/// said no for the moment, false when the song is private, gone or blocked.
pub fn may_pass(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Refusal>().is_some_and(|r| is_temporary(&r.0))
}

fn is_temporary(why: &str) -> bool {
    let why = why.to_lowercase();
    if let Some((_, code)) = why.split_once("http error ") {
        let code: String = code.chars().take_while(char::is_ascii_digit).collect();
        return matches!(code.as_str(), "403" | "408" | "425" | "429") || (code.len() == 3 && code.starts_with('5'));
    }
    let signs = [
        "timed out",
        "timeout",
        "connection",
        "name resolution",
        "network is unreachable",
        "incompleteread",
        "bytes read",
        "file is empty",
        "ssl",
        "eof occurred",
    ];
    signs.iter().any(|s| why.contains(s))
}

const RELEASES: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download";

/// Finds and downloads songs. It needs yt-dlp to be installed.
#[derive(Clone, Debug)]
pub struct Downloader {
    program: PathBuf,
}

impl Default for Downloader {
    fn default() -> Self {
        Self::new()
    }
}

impl Downloader {
    pub fn new() -> Downloader {
        // Programs opened from a menu often don't get the user's full PATH.
        let mut places: Vec<PathBuf> =
            std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        places.extend(std::env::current_exe().ok().and_then(|p| Some(p.parent()?.to_path_buf())));
        places.extend(std::env::home_dir().map(|h| h.join(".local/bin")));
        places.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
        places.extend(own_folder());
        let found = places.into_iter().filter(|p| p.is_absolute()).map(|p| p.join(PROGRAM)).find(|p| p.is_file());
        Downloader { program: found.unwrap_or_else(|| PROGRAM.into()) }
    }

    pub fn is_installed(&self) -> bool {
        self.program.is_file()
    }

    /// Download the official yt-dlp into a folder of our own.
    pub fn install() -> Result<Downloader> {
        let file = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("windows", "aarch64") => "yt-dlp_arm64.exe",
            ("windows", _) => "yt-dlp.exe",
            ("macos", _) => "yt-dlp_macos",
            ("linux", "x86_64") => "yt-dlp_linux",
            ("linux", "aarch64") => "yt-dlp_linux_aarch64",
            _ => bail!("there's no ready-made yt-dlp for this system"),
        };
        let folder = own_folder().context("there's no home folder to put it in")?;
        std::fs::create_dir_all(&folder).with_context(|| format!("creating {}", folder.display()))?;
        let sums = download(&format!("{RELEASES}/SHA2-256SUMS"))?;
        let bytes = download(&format!("{RELEASES}/{file}"))?;
        ensure!(matches_sum(&bytes, &String::from_utf8_lossy(&sums), file), "the download was damaged, try again");

        // Moved into place whole, so a half-written program is never run.
        let mut new = tempfile::NamedTempFile::new_in(&folder)?;
        std::io::Write::write_all(&mut new, &bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            new.as_file().set_permissions(std::fs::Permissions::from_mode(0o755))?;
        }
        let program = folder.join(PROGRAM);
        new.persist(&program).context("saving yt-dlp")?;
        Ok(Downloader { program })
    }

    /// Get the newest yt-dlp, if we're the ones who installed it.
    pub fn refresh(&self) {
        self.replace_if_older(24 * 60 * 60);
    }

    /// Sites change often, so a copy we installed is replaced every two weeks.
    fn keep_fresh(&self) {
        self.replace_if_older(14 * 24 * 60 * 60);
    }

    fn replace_if_older(&self, seconds: u64) {
        let ours = own_folder().is_some_and(|f| self.program.parent() == Some(&f));
        let age = std::fs::metadata(&self.program).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if ours && age.is_some_and(|a| a.as_secs() > seconds) {
            // The old copy may well still work.
            let _ = Downloader::install();
        }
    }

    /// Use this copy of yt-dlp.
    pub fn with_program(program: PathBuf) -> Downloader {
        Downloader { program }
    }

    /// The songs behind a link: everything in a playlist, or the one song.
    /// A link to a song inside a playlist means only that song.
    pub fn list(&self, link: &str) -> Result<Vec<Track>> {
        self.keep_fresh();
        let out = self.run(link, |c| {
            c.args([
                "--flat-playlist",
                "--print",
                "%(.{webpage_url,url,title,track,artist,channel,uploader,playlist_title})j",
            ]);
        })?;
        let tracks: Vec<Track> = json_lines(&out)
            .filter_map(|info| {
                let url = [text(&info, "webpage_url"), text(&info, "url")].into_iter().find(|u| is_link(u))?;
                let tags = tags_from(&info);
                let playlist = Some(playlist_name(&text(&info, "playlist_title"))).filter(|n| !n.is_empty());
                Some(Track { url, title: tags.title, artist: tags.artist, playlist })
            })
            .collect();
        if tracks.is_empty() {
            bail!(Refusal(problem(&out).unwrap_or_else(|| "there are no songs at this link".into())));
        }
        Ok(tracks)
    }

    /// Download one song into its own new folder inside `dir`.
    pub fn fetch(&self, url: &str, dir: &Path) -> Result<(PathBuf, Tags)> {
        let own = tempfile::Builder::new().prefix("song-").tempdir_in(dir).context("making a download folder")?;
        let folder = own.path().to_str().context("the download folder has an unusual name")?.replace('%', "%%");
        let out = self.run(url, |c| {
            c.args(["--no-simulate", "--playlist-items", "1", "--no-part", "--no-mtime"]);
            // M4A and MP3 can be read without ffmpeg.
            c.args(["--format", "ba[ext=m4a]/ba[ext=mp3]/ba/b"]);
            c.args(["--match-filters", "!is_live & duration<=?3600"]);
            c.args(["--print", "%(.{title,track,artist,channel,uploader,genre})j"]);
            c.args(["--output", &format!("{folder}/audio.%(ext)s")]);
            c.arg("--write-thumbnail");
        })?;
        let files: Vec<PathBuf> = std::fs::read_dir(own.path())?.flatten().map(|e| e.path()).collect();
        let is_picture = |p: &Path| {
            p.extension()
                .is_some_and(|e| ["jpg", "jpeg", "png", "webp", "image"].iter().any(|i| e.eq_ignore_ascii_case(i)))
        };
        let audio = files.iter().find(|p| !is_picture(p));
        let (Some(audio), true) = (audio, out.status.success()) else {
            let skipped = "nothing to download (live streams and anything over an hour are skipped)";
            bail!(Refusal(problem(&out).unwrap_or_else(|| skipped.into())));
        };
        let mut tags = json_lines(&out).next().map(|info| tags_from(&info)).unwrap_or_default();
        if tags.title.is_empty() {
            tags.title = "Untitled".into();
        }
        let thumbnail = files.iter().find(|p| is_picture(p)).and_then(|p| std::fs::read(p).ok());
        tags.cover = thumbnail.and_then(|bytes| art::cover(&bytes).ok()).map(|bytes| (bytes, "jpg"));
        tags.wide_art = true;
        tags.link = Some(url.into());

        let extension = audio.extension().unwrap_or_default().to_string_lossy();
        let named = own.path().join(format!("{}.{extension}", folder_name(&tags)));
        std::fs::rename(audio, &named)?;
        let _ = own.keep();
        Ok((named, tags))
    }

    fn run(&self, link: &str, options: impl FnOnce(&mut Command)) -> Result<Output> {
        if !is_link(link) {
            bail!("that isn't a web link");
        }
        let mut command = Command::new(&self.program);
        command.args(["--no-playlist", "--no-progress", "--color", "never", "--encoding", "utf-8"]);
        options(&mut command);
        command.arg("--").arg(link).stdin(Stdio::null());
        hide_console(&mut command);
        command.output().map_err(|e| match e.kind() {
            ErrorKind::NotFound => {
                anyhow!("links need yt-dlp, which isn't installed (get it from https://github.com/yt-dlp/yt-dlp)")
            }
            _ => anyhow!("couldn't start yt-dlp: {e}"),
        })
    }
}

const PROGRAM: &str = if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" };

/// Where a yt-dlp we installed ourselves lives.
pub(crate) fn own_folder() -> Option<PathBuf> {
    let from = |name| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let home = std::env::home_dir().filter(|h| h.is_absolute());
    let data = if cfg!(windows) {
        from("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        home.map(|h| h.join("Library/Application Support"))
    } else {
        from("XDG_DATA_HOME").or_else(|| home.map(|h| h.join(".local/share")))
    };
    data.map(|d| d.join("stepmania-stepmaker"))
}

/// Get a file with curl, which comes with Windows, Mac and nearly every Linux.
pub(crate) fn download(url: &str) -> Result<Vec<u8>> {
    let mut command = Command::new("curl");
    command.args(["--fail", "--silent", "--show-error", "--location", "--proto", "=https", "--connect-timeout", "20"]);
    command.arg(url).stdin(Stdio::null());
    hide_console(&mut command);
    let out = command.output().context("couldn't start curl")?;
    ensure!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr).trim());
    Ok(out.stdout)
}

/// Check a file against a list of `<sha256>  <name>` lines.
fn matches_sum(bytes: &[u8], sums: &str, file: &str) -> bool {
    let sum = fingerprint(bytes);
    sums.lines().any(|line| line.split_whitespace().eq([sum.as_str(), file]))
}

/// YouTube Music calls albums "Album - Name".
fn playlist_name(title: &str) -> String {
    title.strip_prefix("Album - ").unwrap_or(title).trim().to_string()
}

/// Is this a web link, rather than a file?
pub fn is_link(text: &str) -> bool {
    let rest = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://"));
    rest.is_some_and(|r| !r.is_empty() && !r.contains(char::is_whitespace))
}

/// Keep a black console window from flashing up behind the app.
pub(crate) fn hide_console(_command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        _command.creation_flags(CREATE_NO_WINDOW);
    }
}

fn json_lines(out: &Output) -> impl Iterator<Item = Value> {
    out.stdout.split(|b| *b == b'\n').filter_map(|line| serde_json::from_slice::<Value>(line).ok())
}

/// What yt-dlp says went wrong.
fn problem(out: &Output) -> Option<String> {
    let errors = String::from_utf8_lossy(&out.stderr);
    let last = errors.lines().rev().find_map(|l| l.strip_prefix("ERROR:"));
    match last {
        Some(why) => Some(why.trim().to_string()),
        None if !out.status.success() => Some("yt-dlp stopped without saying why".into()),
        None => None,
    }
}

fn text(info: &Value, key: &str) -> String {
    info[key].as_str().unwrap_or_default().trim().to_string()
}

fn tags_from(info: &Value) -> Tags {
    let mut tags = Tags { title: text(info, "track"), genre: text(info, "genre"), ..Default::default() };
    let artist = text(info, "artist");
    // A long list is everyone who worked on the song, with the performer first.
    let artist = if artist.matches(", ").count() > 2 {
        artist.split(", ").next().unwrap_or_default().to_string()
    } else {
        artist
    };
    let from_video = tags.title.is_empty();
    if from_video {
        tags.title = without_labels(&text(info, "title"));
    }
    if !artist.is_empty() {
        // A video's title usually repeats the artist.
        if from_video && let Some((_, title)) = tags.title.split_once(" - ").filter(|(by, _)| same_name(by, &artist)) {
            tags.title = title.trim().to_string();
        }
        tags.artist = artist;
    } else if let Some((by, title)) = tags.title.clone().split_once(" - ").filter(|_| from_video) {
        (tags.artist, tags.title) = (by.trim().to_string(), title.trim().to_string());
    } else {
        let channel = [text(info, "channel"), text(info, "uploader")].into_iter().find(|c| !c.is_empty());
        tags.artist = channel.map(|c| c.trim_end_matches(" - Topic").to_string()).unwrap_or_default();
        // YouTube's stand-in for when it has no page for the artist.
        if tags.artist == "Release" {
            tags.artist.clear();
        }
    }
    tags
}

fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Drop things like "(Official Video)" and "[HD]" from a title.
fn without_labels(title: &str) -> String {
    let is_label = |inside: &str| {
        let inside = inside.to_lowercase();
        ["official", "lyric", "music video", "visuali"].iter().any(|w| inside.contains(w))
            || ["hd", "hq", "4k", "audio", "video"].contains(&inside.trim())
    };
    let (mut kept, mut rest) = (String::new(), title);
    while let Some(start) = rest.find(['(', '[']) {
        let close = if rest[start..].starts_with('(') { ')' } else { ']' };
        let Some(length) = rest[start..].find(close) else { break };
        kept += &rest[..start];
        if !is_label(&rest[start + 1..start + length]) {
            kept += &rest[start..=start + length];
        }
        rest = &rest[start + length + 1..];
    }
    kept += rest;
    let clean = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() { title.trim().to_string() } else { clean }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tells_links_from_files() {
        assert!(is_link("https://example.com/watch?v=1") && is_link("http://example.com"));
        for no in ["song.mp3", "/music/https", "https://", "--exec=x", "file:///etc/passwd", "https://a b"] {
            assert!(!is_link(no), "{no}");
        }
    }

    #[test]
    fn names_playlists() {
        assert_eq!(playlist_name("Pop Punk"), "Pop Punk");
        assert_eq!(playlist_name("Album - Enema"), "Enema");
        assert_eq!(playlist_name(" "), "");
    }

    #[test]
    fn works_out_title_and_artist() {
        for (info, artist, title) in [
            (json!({"track": "Song", "artist": "Band", "title": "junk"}), "Band", "Song"),
            (json!({"title": "Band - Song (Official Video) [HD]", "channel": "Label"}), "Band", "Song"),
            (json!({"title": "BAND - Song", "artist": "Band"}), "Band", "Song"),
            (json!({"title": "Song (feat. Someone)", "channel": "Band - Topic"}), "Band", "Song (feat. Someone)"),
            (json!({"title": "Song (Live", "uploader": "Band"}), "Band", "Song (Live"),
            (json!({"track": "Song", "artist": "Band, A Writer, B Writer, C Writer"}), "Band", "Song"),
            (json!({"track": "Song", "artist": "Band, Other Band"}), "Band, Other Band", "Song"),
            (json!({"title": "Song", "channel": "Release - Topic"}), "", "Song"),
            (json!({"title": "[Official Video]", "track": null}), "", "[Official Video]"),
        ] {
            let tags = tags_from(&info);
            assert_eq!((tags.artist.as_str(), tags.title.as_str()), (artist, title), "{info}");
        }
    }

    #[test]
    fn checks_what_it_downloads() {
        let sums = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  yt-dlp\n";
        assert!(matches_sum(b"abc", sums, "yt-dlp"));
        assert!(!matches_sum(b"abd", sums, "yt-dlp") && !matches_sum(b"abc", sums, "yt-dlp.exe"));
    }

    #[test]
    fn knows_which_errors_may_pass() {
        for why in [
            "unable to download video data: HTTP Error 403: Forbidden",
            "[youtube] abc: Unable to download webpage: HTTP Error 503: Service Unavailable",
            "[youtube] abc: Unable to download API page: The read operation timed out",
            "Unable to download webpage: <urlopen error [Errno -3] Temporary failure in name resolution>",
        ] {
            assert!(is_temporary(why), "{why}");
        }
        for why in [
            "[youtube] abc: Private video. Sign in if you've been granted access to this video",
            "[youtube] abc: Video unavailable. This video has been removed by the uploader",
            "unable to download video data: HTTP Error 404: Not Found",
            "Unsupported URL: https://example.com",
        ] {
            assert!(!is_temporary(why), "{why}");
        }
        let waits: Duration = (1..TRIES).map(pause_after).sum();
        assert!(waits < Duration::from_secs(180), "one song would be retried for {waits:?}");
    }

    #[test]
    fn says_when_yt_dlp_is_missing() {
        let error = Downloader::with_program("/nowhere/yt-dlp".into()).list("https://example.com").unwrap_err();
        assert!(error.to_string().contains("isn't installed"), "{error}");
    }
}
