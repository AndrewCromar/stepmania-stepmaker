//! Songs that are already made: whose they are, backing them up, making them again.

use crate::link::own_folder;
use crate::{Settings, Speed, Tags};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The first version that makes the same steps as this one. Raise it when songs come out different,
/// because anything from before counts as old.
const SAME_SINCE: &str = "2.0.0";
/// Notes we leave in each song folder.
const MARKER: &str = "stepmaker.json";

/// What sort of song a folder holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Existing {
    /// This version would make the same, and it wasn't changed since.
    Current,
    /// Made by a version with other steps, and not changed since as far as we can tell.
    Older,
    /// We made it, but its steps were edited afterwards.
    Edited,
    /// It came in a pack, with somebody's own steps.
    Shared,
    /// Somebody else made its steps.
    NotOurs,
}

impl Existing {
    /// Can it be replaced without losing anybody's work?
    pub fn is_replaceable(self) -> bool {
        matches!(self, Existing::Current | Existing::Older)
    }
}

/// Would this version make the same as that one?
fn is_same(version: &str) -> bool {
    let read = |v| semver::Version::parse(v).ok();
    version == VERSION || read(version).is_some_and(|v| Some(v) >= read(SAME_SINCE))
}

/// Look at a song folder. `None` if there's no finished song in it.
pub fn existing_song(folder: &Path) -> Option<Existing> {
    let charts = charts(folder, &["sm", "ssc"]);
    if charts.is_empty() {
        return (!self::charts(folder, &["dwi"]).is_empty()).then_some(Existing::NotOurs);
    }
    let Ok(sm) = std::fs::read(folder.join("song.sm")) else { return Some(Existing::NotOurs) };
    let marker = marker(folder);
    let made_by = marker.as_ref().and_then(|m| m["version"].as_str());
    let credit = field(&String::from_utf8_lossy(&sm), "CREDIT").unwrap_or_default();
    // Before it had this name, the tool signed as "autostep".
    if made_by.is_none() && !["stepmania-stepmaker", "autostep"].contains(&credit.as_str()) {
        return Some(Existing::NotOurs);
    }
    // The game's editor saves its changes to another chart file.
    let changed = charts.len() > 1 || marker.as_ref().is_some_and(|m| m["chart"] != json!(fingerprint(&sm)));
    Some(match made_by {
        _ if changed => Existing::Edited,
        _ if marker.as_ref().is_some_and(|m| m["shared"] == true) => Existing::Shared,
        Some(version) if is_same(version) => Existing::Current,
        _ => Existing::Older,
    })
}

/// The files with steps in a song folder, of these kinds.
fn charts(folder: &Path, kinds: &[&str]) -> Vec<PathBuf> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path());
    let is = |p: &PathBuf| p.extension().is_some_and(|e| kinds.iter().any(|k| e.eq_ignore_ascii_case(k)));
    let mut charts: Vec<PathBuf> = files.filter(is).collect();
    charts.sort();
    charts
}

/// The file that says what a song is called, whoever made it.
pub(crate) fn about(folder: &Path) -> Option<PathBuf> {
    let ours = folder.join("song.sm");
    if ours.is_file() {
        return Some(ours);
    }
    ["ssc", "sm", "dwi"].iter().find_map(|kind| charts(folder, &[kind]).into_iter().next())
}

/// The finished songs in a pack.
pub fn songs_in(pack: &Path) -> Vec<(PathBuf, Existing)> {
    let mut folders: Vec<PathBuf> =
        std::fs::read_dir(pack).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    folders.sort();
    folders.into_iter().filter_map(|f| existing_song(&f).map(|kind| (f, kind))).collect()
}

/// What it takes to make a finished song again from its own folder.
pub fn reopen(folder: &Path) -> Result<(PathBuf, Tags, Settings)> {
    let sm = std::fs::read(folder.join("song.sm")).with_context(|| format!("reading {}", folder.display()))?;
    let sm = String::from_utf8_lossy(&sm);
    let get = |key| field(&sm, key).unwrap_or_default();
    let artist = get("ARTIST");
    let mut tags = Tags {
        title: get("TITLE"),
        artist: if artist == "Unknown artist" { String::new() } else { artist },
        genre: get("GENRE"),
        ..Default::default()
    };
    let music = folder.join(get("MUSIC"));
    anyhow::ensure!(music.is_file(), "its music is missing");
    let mut settings = Settings::default();
    if let Some(m) = marker(folder) {
        tags.link = m["link"].as_str().map(String::from);
        settings.bpm = m["bpm"].as_f64();
        settings.first_beat = m["first_beat"].as_f64();
        settings.shift_beats = m["shift_beats"].as_i64().unwrap_or(0) as i32;
        settings.nudge_ms = m["nudge_ms"].as_f64().unwrap_or(0.0);
        settings.full_length = m["full_length"].as_bool().unwrap_or(false);
        settings.speed = match m["speed"].as_str() {
            Some("half") => Speed::Half,
            Some("double") => Speed::Double,
            _ => Speed::AsDetected,
        };
    } else {
        // Its speed may have been corrected by hand, so don't lose that.
        let mut tempos: Vec<f64> =
            get("BPMS").split(',').filter_map(|c| c.split_once('=')?.1.trim().parse().ok()).collect();
        tempos.sort_by(f64::total_cmp);
        settings.like_bpm = tempos.get(tempos.len() / 2).copied();
    }
    Ok((music, tags, settings))
}

/// Where backups go.
pub fn backup_folder() -> Option<PathBuf> {
    own_folder().map(|f| f.join("backups"))
}

/// Copy a song folder into `home`, under the name of its mix.
pub fn back_up(folder: &Path, home: &Path) -> Result<PathBuf> {
    let name = |p: Option<&Path>| p.and_then(Path::file_name).unwrap_or_default().to_os_string();
    let mix = home.join(name(folder.parent()));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (year, month, day) = date(now / 86_400);
    let (h, m, s) = (now / 3600 % 24, now / 60 % 60, now % 60);
    let stamp = format!("{year}-{month:02}-{day:02} {h:02}.{m:02}.{s:02}");
    let song = name(Some(folder)).to_string_lossy().into_owned();
    let target = (0..)
        .map(|n| mix.join(if n == 0 { format!("{song} ({stamp})") } else { format!("{song} ({stamp}, {n})") }))
        .find(|t| !t.exists())
        .unwrap();
    copy_folder(folder, &target).with_context(|| format!("backing up {}", folder.display()))?;
    Ok(target)
}

fn copy_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let path = entry?.path();
        let target = to.join(path.file_name().unwrap_or_default());
        if path.is_dir() {
            copy_folder(&path, &target)?;
        } else if !(path.extension().is_some_and(|e| e == "ogg") && std::fs::hard_link(&path, &target).is_ok()) {
            // Music is linked where possible, so backups take hardly any space.
            // That's safe because we always write new files instead of changing old ones.
            std::fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

/// Year, month and day from days since 1970.
fn date(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (month <= 2) as u64, month, doy - (153 * mp + 2) / 5 + 1)
}

/// Note down how a song was made, to recognise it and its settings later.
pub(crate) fn mark(folder: &Path, sm: &str, settings: &Settings, sped: Speed, link: Option<&str>) -> Result<()> {
    let speed = match sped {
        Speed::Half => "half",
        Speed::AsDetected => "normal",
        Speed::Double => "double",
    };
    let notes = json!({
        "version": VERSION,
        "link": link,
        "chart": fingerprint(sm.as_bytes()),
        "bpm": settings.bpm,
        "first_beat": settings.first_beat,
        "speed": speed,
        "shift_beats": settings.shift_beats,
        "nudge_ms": settings.nudge_ms,
        "full_length": settings.full_length,
    });
    write(&folder.join(MARKER), format!("{notes:#}\n").as_bytes())
}

/// Note down that a song came in a pack.
pub(crate) fn mark_shared(folder: &Path, chart: &str, link: Option<&str>) -> Result<()> {
    let notes = json!({ "version": VERSION, "link": link, "chart": fingerprint(chart.as_bytes()), "shared": true });
    write(&folder.join(MARKER), format!("{notes:#}\n").as_bytes())
}

/// Change what a finished song is called, and when its arrows come. Its steps stay as they are.
pub fn edit(folder: &Path, tags: &Tags, nudge_ms: f64) -> Result<()> {
    let sm = folder.join("song.sm");
    let before = std::fs::read(&sm).with_context(|| format!("reading {}", sm.display()))?;
    let mut marker = marker(folder).unwrap_or_else(|| json!({}));
    let later = (nudge_ms - marker["nudge_ms"].as_f64().unwrap_or(0.0)) / 1000.0;
    let artist = if tags.artist.is_empty() { "Unknown artist" } else { &tags.artist };
    let change = |chart: &[u8]| {
        let mut chart = String::from_utf8_lossy(chart).into_owned();
        for (key, value) in [("TITLE", tags.title.as_str()), ("ARTIST", artist), ("GENRE", &tags.genre)] {
            chart = with_field(&chart, key, &crate::sm::escape(value));
        }
        if later != 0.0 {
            // A song saved by the game's editor can have one for each level, too.
            let move_it = |line: &str| {
                let old: f64 = line.strip_prefix("#OFFSET:")?.trim_end().strip_suffix(';')?.trim().parse().ok()?;
                Some(format!("#OFFSET:{:.6};\n", old - later))
            };
            chart = chart.split_inclusive('\n').map(|l| move_it(l).unwrap_or_else(|| l.into())).collect();
        }
        chart
    };
    let after = change(&before);
    let ssc = folder.join("song.ssc");
    if let Ok(edited) = std::fs::read(&ssc) {
        write(&ssc, change(&edited).as_bytes())?;
    }
    // Steps that somebody changed must still look changed afterwards.
    if marker["chart"] == json!(fingerprint(&before)) {
        marker["chart"] = fingerprint(after.as_bytes()).into();
    }
    marker["nudge_ms"] = nudge_ms.into();
    write(&sm, after.as_bytes())?;
    if folder.join(MARKER).exists() {
        write(&folder.join(MARKER), format!("{marker:#}\n").as_bytes())?;
    }
    crate::game::forget(folder);
    Ok(())
}

/// A chart with another value for `#KEY:value;`.
fn with_field(chart: &str, key: &str, value: &str) -> String {
    let start = format!("#{key}:");
    let line = format!("{start}{value};\n");
    let at = chart.split_inclusive('\n').position(|l| l.trim_start_matches('\u{feff}').starts_with(&start));
    match at {
        Some(at) => {
            let lines = chart.split_inclusive('\n').enumerate();
            lines.map(|(i, l)| if i == at { line.as_str() } else { l }).collect()
        }
        None => line + chart.trim_start_matches('\u{feff}'),
    }
}

/// Note down where in a repository a song is from, and which version of it this is.
pub fn note_origin(folder: &Path, origin: &str, version: &str) -> Result<()> {
    let mut marker = marker(folder).context("there are no notes about this song")?;
    (marker["origin"], marker["origin_version"]) = (origin.into(), version.into());
    write(&folder.join(MARKER), format!("{marker:#}\n").as_bytes())
}

/// Put a new file in place, rather than changing one that a backup may share.
pub(crate) fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let new = path.with_extension("new");
    std::fs::write(&new, bytes).with_context(|| format!("writing {}", path.display()))?;
    std::fs::rename(&new, path).with_context(|| format!("writing {}", path.display()))
}

pub(crate) fn marker(folder: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(folder.join(MARKER)).ok()?).ok()
}

pub(crate) fn fingerprint(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// The value of `#KEY:value;`, with escapes undone.
pub(crate) fn field(sm: &str, key: &str) -> Option<String> {
    let start = format!("#{key}:");
    let line = sm.lines().find_map(|l| l.trim_start_matches('\u{feff}').strip_prefix(&start))?;
    let (mut out, mut chars) = (String::new(), line.chars());
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            ';' => break,
            _ => out.push(c),
        }
    }
    Some(out.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_old_when_it_would_come_out_different() {
        assert!([VERSION, "2.0.0"].into_iter().all(is_same));
        assert!(!["1.9.0", "?"].into_iter().any(is_same));
    }

    #[test]
    fn tells_songs_apart() {
        let dir = tempfile::tempdir().unwrap();
        let song = dir.path().join("Mix/Band - Song");
        assert_eq!(existing_song(&song), None);
        std::fs::create_dir_all(&song).unwrap();
        assert_eq!(existing_song(&song), None);
        let put = |name: &str, text: &str| std::fs::write(song.join(name), text).unwrap();

        put("other.sm", "#TITLE:x;");
        assert_eq!(existing_song(&song), Some(Existing::NotOurs));
        std::fs::remove_file(song.join("other.sm")).unwrap();
        put("song.sm", "#TITLE:x;\n#CREDIT:Somebody;\n");
        assert_eq!(existing_song(&song), Some(Existing::NotOurs));
        let ours = "#TITLE:A\\: B\\;;\n#CREDIT:autostep;\n#MUSIC:song.ogg;\n#ARTIST:Unknown artist;\n#BPMS:0.000=96,1.000=193.2,2.000=194;\n";
        put("song.sm", ours);
        assert_eq!(existing_song(&song), Some(Existing::Older));
        put("song.ogg", "music");
        let (music, tags, settings) = reopen(&song).unwrap();
        assert_eq!((music, tags.title.as_str(), tags.artist.as_str()), (song.join("song.ogg"), "A: B;", ""));
        assert_eq!(settings.like_bpm, Some(193.2));

        let made = Settings { nudge_ms: -15.0, shift_beats: 2, ..Default::default() };
        mark(&song, ours, &made, Speed::Double, None).unwrap();
        assert_eq!(existing_song(&song), Some(Existing::Current));
        let (_, _, settings) = reopen(&song).unwrap();
        assert_eq!((settings.nudge_ms, settings.shift_beats, settings.speed), (-15.0, 2, Speed::Double));
        assert_eq!(settings.like_bpm, None);

        // Backups survive the song being replaced.
        let copy = back_up(&song, &dir.path().join("backups")).unwrap();
        let again = back_up(&song, &dir.path().join("backups")).unwrap();
        assert!(copy != again && copy.parent().unwrap().ends_with("backups/Mix"));
        write(&song.join("song.ogg"), b"new music").unwrap();
        assert_eq!(std::fs::read_to_string(copy.join("song.ogg")).unwrap(), "music");
        assert_eq!(existing_song(&copy), Some(Existing::Current));

        put("song.sm", &ours.replace("193", "194"));
        assert_eq!(existing_song(&song), Some(Existing::Edited));
        put("song.sm", ours);
        put("song.ssc", "saved by the game's editor");
        assert_eq!(existing_song(&song), Some(Existing::Edited));
        assert_eq!(songs_in(&dir.path().join("Mix")).len(), 1);
    }

    #[test]
    fn details_can_change_without_the_steps() {
        let dir = tempfile::tempdir().unwrap();
        let song = dir.path();
        let chart = "#TITLE:Old;\n#ARTIST:Band;\n#GENRE:;\n#CREDIT:stepmania-stepmaker;\n#OFFSET:-0.100000;\n#NOTES:\n1000\n;\n";
        std::fs::write(song.join("song.sm"), chart).unwrap();
        std::fs::write(song.join("song.ogg"), "").unwrap();
        mark(song, chart, &Settings { nudge_ms: 10.0, ..Default::default() }, Speed::AsDetected, None).unwrap();
        let tags = Tags { title: "New: one".into(), artist: String::new(), genre: "Punk".into(), ..Default::default() };
        edit(song, &tags, 30.0).unwrap();
        let after = std::fs::read_to_string(song.join("song.sm")).unwrap();
        let expected = "#TITLE:New\\: one;\n#ARTIST:Unknown artist;\n#GENRE:Punk;\n#CREDIT:stepmania-stepmaker;\n#OFFSET:-0.120000;\n#NOTES:\n1000\n;\n";
        assert_eq!(after, expected);
        assert_eq!(existing_song(song), Some(Existing::Current), "it mustn't count as edited by hand");
        note_origin(song, "a/b/c.steppack", "1").unwrap();
        assert_eq!(marker(song).unwrap()["nudge_ms"], 30.0);
        // Steps somebody changed stay recognised as theirs.
        std::fs::write(song.join("song.sm"), after.replace("1000", "0001")).unwrap();
        edit(song, &tags, 0.0).unwrap();
        assert_eq!(existing_song(song), Some(Existing::Edited));
    }

    #[test]
    fn knows_the_date() {
        assert_eq!((date(0), date(19_782), date(20_811)), ((1970, 1, 1), (2024, 2, 29), (2026, 12, 24)));
    }
}
