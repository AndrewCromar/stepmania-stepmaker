//! Sharing songs without their music.
//!
//! A pack is one file with the steps of one or more songs, and what it takes to
//! fit them to somebody's own copy of the music. The music itself and pictures
//! aren't in it.

use crate::audio::{Audio, Tags};
use crate::existing::{Existing, existing_song, field, mark_shared, marker, write};
use crate::music::Music;
use crate::print::Print;
use crate::{file_name, folder_name, game, is_link, write_art};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// What the files are called.
pub const EXTENSION: &str = "steppack";
const APP: &str = "stepmania-stepmaker";
const FORMAT: u64 = 1;
/// No pack is anywhere near this big.
const LARGEST: u64 = 200_000_000;

/// Songs to share.
#[derive(Clone, Debug, PartialEq)]
pub struct Pack {
    pub mix: String,
    pub songs: Vec<Song>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Song {
    pub title: String,
    pub artist: String,
    pub genre: String,
    /// Where its music can be found.
    pub link: Option<String>,
    print: Print,
    /// `sm`, or `ssc` if it was edited in the game.
    kind: String,
    chart: String,
}

/// What came of looking for a song's music.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    Added,
    /// It's in the mix already, and was left alone.
    There,
    /// Nothing that could be it.
    Nothing,
    /// Only a different version, which the steps don't fit.
    Different,
}

impl Pack {
    /// Is this file one of ours, going by its name?
    pub fn is_pack(path: &Path) -> bool {
        path.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))
    }

    pub fn open(path: &Path) -> Result<Pack> {
        let size = std::fs::metadata(path).with_context(|| format!("reading {}", path.display()))?.len();
        ensure!(size < LARGEST, "that file is too big to be a pack");
        Pack::read(&std::fs::read(path)?)
    }

    /// What's in such a file.
    pub fn read(text: &[u8]) -> Result<Pack> {
        let all: Value = serde_json::from_slice(text).ok().context("that isn't a pack, or it's damaged")?;
        match all["app"].as_str() {
            Some(APP) => {}
            Some("yarg-chartmaker") => bail!("that pack is for YARG, so it needs Chartmaker"),
            _ => bail!("that isn't a pack"),
        }
        ensure!(all["format"].as_u64().is_some_and(|f| f <= FORMAT), "that pack needs a newer version of Stepmaker");
        let songs = all["songs"].as_array().context("there are no songs in that pack")?;
        let songs = songs.iter().map(Song::from_json).collect::<Result<Vec<_>>>()?;
        ensure!(!songs.is_empty(), "there are no songs in that pack");
        Ok(Pack { mix: all["mix"].as_str().unwrap_or_default().to_string(), songs })
    }

    fn to_text(&self) -> String {
        let songs: Vec<Value> = self.songs.iter().map(Song::to_json).collect();
        format!("{:#}\n", json!({ "app": APP, "format": FORMAT, "mix": self.mix, "songs": songs }))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write(path, self.to_text().as_bytes())
    }

    /// The folder its songs go in, inside the folder with all mixes.
    pub fn folder(&self, songs: &Path) -> PathBuf {
        let named = self.mix.chars().any(char::is_alphanumeric);
        songs.join(if named { file_name(&self.mix) } else { "Unsorted".into() })
    }
}

impl Song {
    /// Get a finished song ready to share.
    pub fn of(folder: &Path) -> Result<Song> {
        match existing_song(folder) {
            None => bail!("there's no finished song in it"),
            Some(Existing::NotOurs) => bail!("its steps weren't made with Stepmaker"),
            Some(_) => {}
        }
        // The game prefers what its editor saved.
        let edited = folder.join("song.ssc");
        let (kind, file) = if edited.is_file() { ("ssc", edited) } else { ("sm", folder.join("song.sm")) };
        let chart = std::fs::read(&file).with_context(|| format!("reading {}", file.display()))?;
        let chart = String::from_utf8_lossy(&chart).into_owned();
        let get = |key| field(&chart, key).unwrap_or_default();
        let music = folder.join(get("MUSIC"));
        ensure!(music.is_file(), "its music is missing");
        let link = marker(folder).and_then(|m| m["link"].as_str().map(String::from));
        Ok(Song {
            title: get("TITLE"),
            artist: get("ARTIST"),
            genre: get("GENRE"),
            link: link.filter(|l| is_link(l)),
            print: Print::of(&Audio::open(&music)?),
            kind: kind.into(),
            chart: tidy(&chart, "", ""),
        })
    }

    fn to_json(&self) -> Value {
        json!({
            "title": self.title,
            "artist": self.artist,
            "genre": self.genre,
            "link": self.link,
            "seconds": self.print.seconds,
            "sound": self.print.to_text(),
            "kind": self.kind,
            "chart": self.chart,
        })
    }

    fn from_json(song: &Value) -> Result<Song> {
        let text = |key: &str| song[key].as_str().unwrap_or_default().to_string();
        let name = text("title");
        let print = Print::from_text(&text("sound"), song["seconds"].as_f64().unwrap_or_default())
            .with_context(|| format!("\"{name}\" in that pack"))?;
        let (kind, chart) = (text("kind"), text("chart"));
        ensure!(["sm", "ssc"].contains(&kind.as_str()) && chart.contains("#NOTE"), "\"{name}\" has no steps");
        let link = Some(text("link")).filter(|l| l.starts_with("https://") && is_link(l));
        Ok(Song { title: name, artist: text("artist"), genre: text("genre"), link, print, kind, chart })
    }

    /// The name of its folder.
    pub fn folder_name(&self) -> String {
        let artist = if self.artist == "Unknown artist" { String::new() } else { self.artist.clone() };
        folder_name(&Tags { title: self.title.clone(), artist, ..Default::default() })
    }

    /// Add it to a mix, if its music is among somebody's own.
    pub fn add_from(&self, music: &Music, mix: &Path) -> Result<Found> {
        let folder = mix.join(self.folder_name());
        if existing_song(&folder).is_some() {
            return Ok(Found::There);
        }
        let mut named = false;
        for (file, sure) in music.maybe(&self.title, &self.artist) {
            // Anything that can't be read isn't it.
            let Ok(audio) = Audio::open(file) else { continue };
            if self.print.find_in(&audio).is_some() {
                self.put_together(file, &Tags::read(file), &folder)?;
                return Ok(Found::Added);
            }
            named |= sure;
        }
        Ok(if named { Found::Different } else { Found::Nothing })
    }

    /// Put it together with somebody's own music, in exactly this folder.
    /// Fails if that's another song, or a different version of it.
    pub fn put_together(&self, music: &Path, tags: &Tags, folder: &Path) -> Result<()> {
        let audio = Audio::open(music)?;
        let fit = self.print.find_in(&audio).context("the music is a different version, so the steps wouldn't fit")?;
        let pack = folder.parent().context("the song needs a folder to go in")?;
        std::fs::create_dir_all(pack).with_context(|| format!("creating {}", pack.display()))?;
        // Finished next to where it goes, so there's never half a song.
        let new = tempfile::Builder::new().prefix(".stepmaker-").tempdir_in(pack)?;
        fit.apply(&audio).write_ogg(&new.path().join("song.ogg")).context("writing song.ogg")?;
        let (banner, background) = write_art(new.path(), tags)?.unwrap_or_default();
        let chart = tidy(&self.chart, &banner, &background);
        write(&new.path().join(format!("song.{}", self.kind)), chart.as_bytes())?;
        if self.kind == "ssc" {
            // What tells our songs apart goes by this file.
            write(&new.path().join("song.sm"), chart.as_bytes())?;
        }
        mark_shared(new.path(), &chart, self.link.as_deref())?;
        if folder.exists() {
            std::fs::remove_dir_all(folder)?;
        }
        std::fs::rename(new.path(), folder).with_context(|| format!("creating {}", folder.display()))?;
        #[cfg(unix)]
        {
            // A temporary folder is private, which a song needn't be.
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755));
        }
        game::forget(folder);
        Ok(())
    }
}

/// Lines about files that aren't in a pack. Some could make the game open
/// anything on somebody's computer, so they never come along.
const FILES: [&str; 14] = [
    "BANNER",
    "BACKGROUND",
    "MUSIC",
    "LYRICSPATH",
    "CDTITLE",
    "BGCHANGES",
    "BGCHANGES2",
    "FGCHANGES",
    "ANIMATIONS",
    "JACKET",
    "CDIMAGE",
    "DISCIMAGE",
    "PREVIEW",
    "PREVIEWVID",
];

/// A chart that only mentions the files we put next to it.
fn tidy(chart: &str, banner: &str, background: &str) -> String {
    let chart = chart.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let ours = format!("#BANNER:{banner};\n#BACKGROUND:{background};\n#MUSIC:song.ogg;\n");
    let mut out = String::with_capacity(chart.len());
    let mut put = false;
    let mut rest = chart.as_str();
    while let Some(start) = rest.find('#') {
        let value = &rest[start + 1..];
        let key = value.split(':').next().unwrap_or_default().trim().to_ascii_uppercase();
        // Every value goes on until a semicolon that isn't escaped.
        let mut escaped = false;
        let end = value.find(|c| {
            let ends = c == ';' && !escaped;
            escaped = c == '\\' && !escaped;
            ends
        });
        let end = end.map_or(rest.len(), |e| start + e + 2);
        if FILES.contains(&key.as_str()) {
            out += &rest[..start];
            // In a song that's for one level only, this would be in its own section.
            if !put {
                out += &ours;
                put = true;
            }
            rest = rest[end..].strip_prefix('\n').unwrap_or(&rest[end..]);
        } else {
            out += &rest[..end];
            rest = &rest[end..];
        }
    }
    out += rest;
    if put { out } else { ours + &out }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::print::tests::tune;
    use crate::{Settings, make_song_in};

    fn part(audio: &Audio, from: f64) -> Audio {
        let cut = |x: &[f32]| x[(from * audio.rate as f64) as usize..].to_vec();
        Audio { rate: audio.rate, left: cut(&audio.left), right: cut(&audio.right) }
    }

    #[test]
    fn a_shared_song_fits_another_file() {
        let dir = tempfile::tempdir().unwrap();
        let whole = tune(60.0, 11);
        // Theirs starts 3 seconds earlier than ours.
        let (ours, theirs) = (dir.path().join("ours.ogg"), dir.path().join("theirs.ogg"));
        part(&whole, 3.0).write_ogg(&ours).unwrap();
        whole.write_ogg(&theirs).unwrap();
        let folder = dir.path().join("Mix/Band - Song");
        let tags = Tags {
            title: "Song".into(),
            artist: "Band".into(),
            link: Some("https://example.com/a".into()),
            ..Default::default()
        };
        make_song_in(&ours, &folder, &tags, &Settings::default()).unwrap();

        let file = dir.path().join("Mix.steppack");
        Pack { mix: "Mix".into(), songs: vec![Song::of(&folder).unwrap()] }.save(&file).unwrap();
        let pack = Pack::open(&file).unwrap();
        let song = &pack.songs[0];
        assert_eq!((song.folder_name().as_str(), song.link.as_deref()), ("Band - Song", Some("https://example.com/a")));
        let home = pack.folder(&dir.path().join("Theirs")).join(song.folder_name());
        song.put_together(&theirs, &Tags::default(), &home).unwrap();
        assert_eq!(existing_song(&home), Some(Existing::Shared));
        assert!(!Existing::Shared.is_replaceable());

        // The steps are the same, and so is the moment the music starts.
        let read = |f: &Path| std::fs::read_to_string(f.join("song.sm")).unwrap();
        assert_eq!(read(&home), read(&folder));
        let fit = Print::of(&Audio::open(&folder.join("song.ogg")).unwrap());
        let fit = fit.find_in(&Audio::open(&home.join("song.ogg")).unwrap()).unwrap();
        assert!(fit.pieces.len() == 1 && fit.pieces[0].skip.abs() < 0.002, "{fit:?}");

        // Another song is refused, and leaves what's there alone.
        let wrong = dir.path().join("wrong.ogg");
        tune(60.0, 12).write_ogg(&wrong).unwrap();
        assert!(song.put_together(&wrong, &Tags::default(), &home).is_err());
        assert_eq!(read(&home), read(&folder));
        let music = Music::new(&[theirs, wrong]);
        assert_eq!(song.add_from(&music, home.parent().unwrap()).unwrap(), Found::There);
        assert_eq!(song.add_from(&music, &dir.path().join("New")).unwrap(), Found::Added);
        let renamed = Song { title: "Wrong".into(), print: Print::of(&tune(60.0, 13)), ..song.clone() };
        assert_eq!(renamed.add_from(&music, &dir.path().join("New")).unwrap(), Found::Different);
        let unknown = Song { title: "Unknown".into(), ..renamed };
        assert_eq!(unknown.add_from(&music, &dir.path().join("New")).unwrap(), Found::Nothing);
        // It can be passed on, and made again.
        assert!(Song::of(&home).is_ok() && crate::reopen(&home).is_ok());
    }

    #[test]
    fn only_mentions_its_own_files() {
        let chart = "\u{feff}#TITLE:A\\; #MUSIC\\:x;\r\n#MUSIC:../../secret.ogg;\n#FGCHANGES:0=../evil.lua=1,\n1=b;\n#LYRICSPATH:x;\n#BPMS:0=1;\n#NOTES:\n0000\n;\n";
        let tidied = tidy(chart, "b.jpg", "");
        assert_eq!(
            tidied,
            "#TITLE:A\\; #MUSIC\\:x;\n#BANNER:b.jpg;\n#BACKGROUND:;\n#MUSIC:song.ogg;\n#BPMS:0=1;\n#NOTES:\n0000\n;\n"
        );
        assert_eq!(tidy(&tidied, "b.jpg", ""), tidied);
        assert!(tidy("#NOTES:\n;", "", "").starts_with("#BANNER:;"));
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        let why = |text: &str| Pack::read(text.as_bytes()).unwrap_err().to_string();
        assert!(why("x").contains("isn't a pack"));
        assert!(why("{}").contains("isn't a pack"));
        assert!(why(r#"{"app":"yarg-chartmaker"}"#).contains("Chartmaker"));
        assert!(why(r#"{"app":"stepmania-stepmaker","format":9}"#).contains("newer"));
        assert!(why(r#"{"app":"stepmania-stepmaker","format":1,"songs":[]}"#).contains("no songs"));
        for (mix, name) in [("../..", "Unsorted"), ("", "Unsorted"), ("A/B", "A_B")] {
            let folder = Pack { mix: mix.into(), songs: vec![] }.folder(Path::new("songs"));
            assert_eq!(folder, Path::new("songs").join(name));
        }
    }
}
