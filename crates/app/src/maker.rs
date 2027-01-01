//! What's particular to this app: making dance steps, and the games they're for.

use crate::look::{field, small_choice};
use anyhow::{Result, ensure};
use eframe::egui::{self, DragValue};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use stepmaker::{Shelved, Speed, Tags, is_audio, make_song_in};

pub use stepmaker::Settings;

pub const NAME: &str = "Stepmaker";
/// What's going on when a song has just started being made.
pub const FIRST: &str = "making";
/// A song that's being made gets finished.
pub const CAN_STOP: bool = false;
/// What "songs folder" means to the games.
pub const SONGS_FOLDER: &str = "Where's the game's Songs folder?";
pub const NOT_FOUND: &str = "Couldn't find the game. Choose its Songs folder yourself";
/// What the app is made of, and where that's from.
pub const CREDITS: &[(&str, &str)] = &[
    ("Downloads by yt-dlp", "https://github.com/yt-dlp/yt-dlp"),
    ("Stepmaker on GitHub", "https://github.com/AndrewCromar/stepmania-stepmaker"),
];

/// A song to make steps for.
#[derive(Clone, Debug)]
pub struct Source {
    /// Just one file, once it's there.
    pub audio: Vec<PathBuf>,
    pub tags: Tags,
}

#[derive(Clone, Debug)]
pub struct Made {
    pub folder: PathBuf,
    /// Parts it had to do without.
    pub missing: Vec<String>,
}

/// Ends the work on a song.
#[derive(Clone, Debug, Default)]
pub struct Stop(Arc<AtomicBool>);

impl Stop {
    pub fn stop(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_stopped(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Does the actual work.
pub type Maker = dyn Fn(&Source, &Path, &Settings, &Stop, &mut dyn FnMut(String, f32)) -> Result<Made> + Send + Sync;

pub fn workers() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 3)
}

pub fn make(
    source: &Source,
    folder: &Path,
    settings: &Settings,
    _stop: &Stop,
    _tell: &mut dyn FnMut(String, f32),
) -> Result<Made> {
    ensure!(!source.audio.is_empty(), "there's no music");
    let made = make_song_in(&source.audio[0], folder, &source.tags, settings)?;
    Ok(Made { folder: made.folder, missing: vec![] })
}

/// What it takes to make a finished song again.
pub fn reopen(folder: &Path) -> Result<(Source, Settings)> {
    let (audio, tags, settings) = stepmaker::reopen(folder)?;
    Ok((Source { audio: vec![audio], tags }, settings))
}

/// What to add to get this song again.
pub fn came_from(source: &Source) -> Option<&Path> {
    source.audio.first().map(PathBuf::as_path)
}

pub fn find_songs(paths: Vec<PathBuf>) -> Vec<(Source, Settings)> {
    let mut found = vec![];
    for path in paths {
        if path.is_dir() {
            let mut inside: Vec<PathBuf> =
                std::fs::read_dir(&path).into_iter().flatten().flatten().map(|e| e.path()).collect();
            // A folder with a chart in it is a finished song, not music to chart.
            if inside.iter().any(|f| f.extension().is_some_and(|e| e == "sm" || e == "ssc")) {
                continue;
            }
            inside.sort();
            found.extend(find_songs(inside));
        } else if is_audio(&path) {
            let tags = Tags::read(&path);
            found.push((Source { audio: vec![path], tags }, Settings::default()));
        }
    }
    found
}

/// How new songs are made.
#[derive(Clone, Debug, PartialEq)]
pub struct Defaults {
    full_length: bool,
}

impl Defaults {
    pub fn load(get: impl Fn(&str) -> Option<String>) -> Defaults {
        Defaults { full_length: get("full length").is_some_and(|v| v == "yes") }
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        storage.set_string("full length", if self.full_length { "yes" } else { "no" }.into());
    }

    pub fn apply(&self, settings: &mut Settings) {
        settings.full_length |= self.full_length;
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.full_length, "Full length").on_hover_text("Otherwise long songs become about 2 minutes");
    }
}

/// What to ask before making old songs again.
pub const UPDATE_OLD: &str =
    "Long songs also get shorter, unless Full length is on in the settings. The old versions are kept as backups.";

/// Does this only need saving, rather than making again?
pub fn same_notes(a: &Settings, b: &Settings) -> bool {
    a.bpm == b.bpm && a.speed == b.speed && a.shift_beats == b.shift_beats && a.full_length == b.full_length
}

/// The choices about how a song is made.
pub fn options(ui: &mut egui::Ui, settings: &mut Settings) {
    field(ui, "Arrows earlier or later", |ui| nudge(ui, &mut settings.nudge_ms));
    field(ui, "Speed", |ui| {
        for (value, name) in [(Speed::Half, "Half"), (Speed::AsDetected, "Normal"), (Speed::Double, "Double")] {
            small_choice(ui, &mut settings.speed, value, name);
        }
    });
    field(ui, "BPM", |ui| {
        let mut fixed = settings.bpm.is_some();
        if ui.checkbox(&mut fixed, "Set it myself").changed() {
            settings.bpm = fixed.then_some(120.0);
        }
        if let Some(bpm) = &mut settings.bpm {
            ui.add(DragValue::new(bpm).range(20.0..=999.0).speed(0.1).max_decimals(3));
        }
    });
    field(ui, "Beat starts", |ui| {
        for (value, name) in [(0, "As found"), (1, "+1"), (2, "+2"), (3, "+3")] {
            small_choice(ui, &mut settings.shift_beats, value, name);
        }
    });
    ui.checkbox(&mut settings.full_length, "Full length");
}

/// How much later the arrows come.
pub fn nudged(settings: &Settings) -> f64 {
    settings.nudge_ms
}

fn nudge(ui: &mut egui::Ui, ms: &mut f64) {
    if ui.button("−").on_hover_text("Earlier").clicked() {
        *ms -= 5.0;
    }
    ui.add(DragValue::new(ms).range(-500.0..=500.0).max_decimals(0).suffix(" ms"));
    if ui.button("+").on_hover_text("Later").clicked() {
        *ms += 5.0;
    }
}

/// The games read songs again by themselves.
pub fn tell_game(_folder: &Path) {}

/// What somebody has to do so that the game finds their songs.
pub fn hint(_songs: &Path) -> Option<String> {
    None
}

/// What's worth knowing about a song that's shared.
pub fn remark(_song: &stepmaker::pack::Song) -> Option<&'static str> {
    None
}

/// Anything else this app does. Nothing, so far.
pub struct Extra;

impl Extra {
    pub fn new(_ctx: &egui::Context) -> Extra {
        Extra
    }

    /// Can songs be made? Takes in news, too.
    pub fn ready(&mut self) -> bool {
        true
    }

    pub fn busy(&self) -> bool {
        false
    }

    pub fn has_bar(&self, _held: bool) -> bool {
        false
    }

    pub fn bar(&mut self, _ui: &mut egui::Ui, _held: bool) {}

    pub fn song(&mut self, _ui: &mut egui::Ui, _song: &Shelved) {}

    pub fn mix(&mut self, _ui: &mut egui::Ui, _mix: &Path) {}

    /// Its windows. True if songs changed.
    pub fn show(&mut self, _ctx: &egui::Context) -> bool {
        false
    }
}

/// The Songs folder, if the game is installed in the usual way. Looks further when `hard`.
pub fn find_folder(hard: bool) -> Option<PathBuf> {
    usual_songs_folder().or_else(|| if hard { search_for_game() } else { None })
}

/// The Songs folder of whichever game is installed in the usual way.
fn usual_songs_folder() -> Option<PathBuf> {
    let home = std::env::home_dir().unwrap_or_default();
    let games = ["Project OutFox", "StepMania 5.1", "StepMania 5", "ITGmania"];
    let mut places = vec![];
    if let Some(data) = std::env::var_os("APPDATA").map(PathBuf::from) {
        places.extend(games.map(|n| data.join(n)));
    }
    if cfg!(target_os = "macos") {
        places.extend(games.map(|n| home.join("Library/Application Support").join(n)));
    }
    places.extend([".project-outfox", ".stepmania-5.1", ".stepmania-5.0", ".itgmania"].map(|n| home.join(n)));
    places.into_iter().map(|p| p.join("Songs")).find(|p| p.is_absolute() && p.is_dir())
}

/// Look for a game that was just unpacked somewhere, and keeps its songs next to it.
fn search_for_game() -> Option<PathBuf> {
    let home = std::env::home_dir().unwrap_or_default();
    let mut places: Vec<PathBuf> =
        ["Games", "Downloads", "Desktop", "Documents", "Applications"].iter().map(|n| home.join(n)).collect();
    places.push(home);
    if cfg!(windows) {
        places.extend(
            [r"C:\Games", r"C:\Program Files", r"C:\Program Files (x86)", r"C:\", r"D:\Games", r"D:\"]
                .map(PathBuf::from),
        );
    } else {
        places.extend(["/Applications", "/opt", "/usr/local/games"].map(PathBuf::from));
    }
    places.iter().find_map(|p| find_game(p, 2))
}

/// The Songs folder of a game at most `depth` folders below `folder`.
fn find_game(folder: &Path, depth: usize) -> Option<PathBuf> {
    let has = |name: &str| folder.join(name).is_dir();
    if has("Songs") && has("Announcers") && (has("Themes") || has("Appearance")) {
        return Some(folder.join("Songs"));
    }
    let inside = std::fs::read_dir(folder).ok().filter(|_| depth > 0)?;
    // Links are skipped, as they can lead anywhere.
    let mut folders: Vec<PathBuf> =
        inside.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect();
    folders.sort();
    folders.iter().find_map(|f| find_game(f, depth - 1))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::app::App;
    use egui_kittest::{Harness, kittest::Queryable};

    /// The real thing is quick enough.
    pub use super::make as fake;

    pub fn get_ready() -> Extra {
        Extra
    }

    /// Change something that means making a song again.
    pub fn remade(harness: &mut Harness<App>, _song: &Path) {
        harness.get_by_label("Double").click();
        harness.run_steps(3);
        assert!(harness.query_by_label("Save").is_none(), "another speed can't just be saved");
    }

    pub fn change_notes(song: &Path) {
        let file = song.join("song.sm");
        let chart = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, chart.replacen("1000", "0001", 1)).unwrap();
    }

    #[test]
    fn finds_the_game() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        std::fs::create_dir_all(dir.join("a/Songs")).unwrap();
        assert_eq!(find_game(dir, 2), None, "any old Songs folder isn't a game");
        for part in ["Songs", "Announcers", "Appearance"] {
            std::fs::create_dir_all(dir.join("b/OutFox").join(part)).unwrap();
        }
        assert_eq!(find_game(dir, 2), Some(dir.join("b/OutFox/Songs")));
        assert_eq!(find_game(dir, 1), None);
    }
}
