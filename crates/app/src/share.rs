//! Sharing songs as one file, and adding the ones others shared.

use crate::app::{AMBER, GREEN, RED};
use eframe::egui::{self, Align, Button, Checkbox, Color32, Layout, ProgressBar, ScrollArea};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use stepmaker::music::Music;
use stepmaker::pack::{EXTENSION, Found, Pack, Song};
use stepmaker::songs_in;
use stepmaker::{Downloader, TRIES, may_pass, pause_after};

/// The window, for one or the other.
pub enum ShareWindow {
    Save(Save),
    Add(Add),
}

impl ShareWindow {
    /// Draw it. True once it's closed.
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        let shown = egui::Modal::new(egui::Id::unique("share")).show(ctx, |ui| {
            ui.set_width(480.0);
            match self {
                ShareWindow::Save(save) => save.show(ui),
                ShareWindow::Add(add) => add.show(ui),
            }
        });
        // A click next to it shouldn't throw work away.
        shown.inner || (shown.should_close() && !self.busy())
    }

    pub fn busy(&self) -> bool {
        match self {
            ShareWindow::Save(save) => save.state == Saving::Busy,
            ShareWindow::Add(add) => add.busy,
        }
    }
}

fn songs(n: usize) -> String {
    if n == 1 { "1 song".into() } else { format!("{n} songs") }
}

/// Tells the work in the background to end when its window is gone.
#[derive(Default)]
struct Alive(Arc<AtomicBool>);

impl Drop for Alive {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[derive(Debug, PartialEq)]
enum Saving {
    Choosing,
    Busy,
    Saved(PathBuf, usize),
    Failed(String),
}

enum SaveNews {
    Chosen(PathBuf),
    Cancelled,
    Song,
    Problem(String),
    Done(Result<usize, String>),
}

/// Choosing songs of a mix to save in one file.
pub struct Save {
    mix: String,
    songs: Vec<(PathBuf, bool)>,
    done: usize,
    problems: Vec<String>,
    state: Saving,
    file: PathBuf,
    asking: bool,
    news: Receiver<SaveNews>,
    report: Sender<SaveNews>,
    gone: Alive,
}

impl Save {
    pub fn new(mix: &Path) -> Save {
        let (report, news) = channel();
        let ours = songs_in(mix).into_iter().filter(|s| s.1 != stepmaker::Existing::NotOurs);
        Save {
            mix: mix.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            songs: ours.map(|s| (s.0, true)).collect(),
            done: 0,
            problems: Vec::new(),
            state: Saving::Choosing,
            file: PathBuf::new(),
            asking: false,
            news,
            report,
            gone: Alive::default(),
        }
    }

    fn chosen(&self) -> usize {
        self.songs.iter().filter(|s| s.1).count()
    }

    /// Ask where to, then save.
    fn ask(&mut self, ctx: &egui::Context) {
        self.asking = true;
        let chosen: Vec<&PathBuf> = self.songs.iter().filter(|s| s.1).map(|s| &s.0).collect();
        let name = match chosen[..] {
            [only] => only.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            _ => self.mix.clone(),
        };
        let (report, ctx) = (self.report.clone(), ctx.clone());
        std::thread::spawn(move || {
            let dialog = rfd::FileDialog::new().set_title("Save the file to share");
            let file = dialog.add_filter("Pack", &[EXTENSION]).set_file_name(format!("{name}.{EXTENSION}")).save_file();
            let _ = report.send(file.map_or(SaveNews::Cancelled, SaveNews::Chosen));
            ctx.request_repaint();
        });
    }

    pub fn save(&mut self, ctx: &egui::Context, file: PathBuf) {
        // A name that already has dots in it keeps them.
        let named = Pack::is_pack(&file);
        let file = if named { file } else { PathBuf::from(format!("{}.{EXTENSION}", file.display())) };
        (self.state, self.done, self.file) = (Saving::Busy, 0, file.clone());
        self.problems.clear();
        let folders: Vec<PathBuf> = self.songs.iter().filter(|s| s.1).map(|s| s.0.clone()).collect();
        let (report, ctx, gone, mix) = (self.report.clone(), ctx.clone(), self.gone.0.clone(), self.mix.clone());
        std::thread::spawn(move || {
            let tell = |news| {
                let _ = report.send(news);
                ctx.request_repaint();
            };
            let mut pack = Pack { mix, songs: Vec::new() };
            for folder in folders {
                if gone.load(Ordering::Relaxed) {
                    return;
                }
                let name = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
                match Song::of(&folder) {
                    Ok(song) => {
                        pack.songs.push(song);
                    }
                    Err(why) => tell(SaveNews::Problem(format!("{name} was left out: {why:#}"))),
                }
                tell(SaveNews::Song);
            }
            tell(SaveNews::Done(if pack.songs.is_empty() {
                Err("none of these songs can be shared".into())
            } else {
                pack.save(&file).map(|()| pack.songs.len()).map_err(|e| format!("{e:#}"))
            }));
        });
    }

    fn show(&mut self, ui: &mut egui::Ui) -> bool {
        while let Ok(news) = self.news.try_recv() {
            match news {
                SaveNews::Chosen(file) => {
                    self.asking = false;
                    self.save(ui.ctx(), file);
                }
                SaveNews::Cancelled => self.asking = false,
                SaveNews::Song => self.done += 1,
                SaveNews::Problem(why) => self.problems.push(why),
                SaveNews::Done(Ok(n)) => self.state = Saving::Saved(self.file.clone(), n),
                SaveNews::Done(Err(why)) => self.state = Saving::Failed(why),
            }
        }
        ui.heading(format!("Share {}", self.mix));
        if self.songs.is_empty() {
            ui.label("This mix has no songs made with Stepmaker in it.");
            return ui.button("Close").clicked();
        }
        ui.label("Saves one small file to send to people. It has the steps, but not the music or pictures.");
        let choosing = !self.asking && self.state != Saving::Busy;
        let mut ticks_changed = false;
        ScrollArea::vertical().max_height(190.0).auto_shrink([false, true]).show(ui, |ui| {
            for (folder, on) in &mut self.songs {
                let name = folder.file_name().unwrap_or_default().to_string_lossy();
                ticks_changed |= ui.add_enabled(choosing, Checkbox::new(on, name)).changed();
            }
        });
        if ticks_changed {
            self.state = Saving::Choosing;
        }
        match &self.state {
            Saving::Choosing => {}
            Saving::Busy => {
                let all = self.chosen();
                let text = format!("{} of {all}", self.done);
                ui.add(ProgressBar::new(self.done as f32 / all.max(1) as f32).text(text));
            }
            Saving::Saved(file, n) => {
                ui.colored_label(GREEN, format!("Saved {} in {}", songs(*n), file.display()));
            }
            Saving::Failed(why) => drop(ui.colored_label(RED, format!("That didn't work: {why}"))),
        }
        problems(ui, &self.problems);
        let mut close = false;
        ui.horizontal(|ui| {
            let n = self.chosen();
            if ui.add_enabled(choosing && n > 0, green(&format!("Save {}…", songs(n)))).clicked() {
                self.ask(ui.ctx());
            }
            let all = n == self.songs.len();
            if ui.add_enabled(choosing, Button::new(if all { "Choose none" } else { "Choose all" })).clicked() {
                self.songs.iter_mut().for_each(|s| s.1 = !all);
                self.state = Saving::Choosing;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close = ui.button(if self.state == Saving::Busy { "Cancel" } else { "Close" }).clicked();
            });
        });
        close
    }
}

fn green(text: &str) -> Button<'_> {
    Button::new(text).fill(Color32::from_rgb(40, 110, 70))
}

fn problems(ui: &mut egui::Ui, problems: &[String]) {
    if problems.is_empty() {
        return;
    }
    ScrollArea::vertical().id_salt("problems").max_height(90.0).auto_shrink([false, true]).show(ui, |ui| {
        for problem in problems {
            ui.add(egui::Label::new(egui::RichText::new(problem).small().color(AMBER)).wrap());
        }
    });
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    /// Its music hasn't been found yet.
    Needed,
    Added,
    There,
    Different,
    Failed(String),
}

enum AddNews {
    Music(Vec<PathBuf>),
    Cancelled,
    Working(usize),
    Song(usize, State),
    /// Nothing can be done about it, like without a downloader.
    Problem(String),
    Done,
}

/// Adding the songs of a pack, with somebody's own music.
pub struct Add {
    pack: Arc<Pack>,
    mix: PathBuf,
    states: Vec<State>,
    /// The one being looked for, and how many there are to do.
    now: Option<usize>,
    done: usize,
    todo: usize,
    problem: Option<String>,
    tried: bool,
    asking: bool,
    busy: bool,
    downloader: Downloader,
    news: Receiver<AddNews>,
    report: Sender<AddNews>,
    gone: Alive,
}

impl Add {
    /// Get ready to add a pack to a folder inside the folder with all songs.
    pub fn new(pack: Pack, songs: &Path) -> Add {
        let (report, news) = channel();
        let mix = pack.folder(songs);
        let there = |s: &Song| stepmaker::existing_song(&mix.join(s.folder_name())).is_some();
        let states = pack.songs.iter().map(|s| if there(s) { State::There } else { State::Needed }).collect();
        Add {
            pack: Arc::new(pack),
            states,
            mix,
            now: None,
            done: 0,
            todo: 0,
            problem: None,
            tried: false,
            asking: false,
            busy: false,
            downloader: Downloader::new(),
            news,
            report,
            gone: Alive::default(),
        }
    }

    fn count(&self, state: State) -> usize {
        self.states.iter().filter(|s| **s == state).count()
    }

    /// Songs that still need music.
    fn missing(&self) -> Vec<usize> {
        let missing = |s: &State| !matches!(s, State::Added | State::There);
        self.states.iter().enumerate().filter(|s| missing(s.1)).map(|s| s.0).collect()
    }

    fn with_links(&self) -> Vec<usize> {
        self.missing().into_iter().filter(|i| self.pack.songs[*i].link.is_some()).collect()
    }

    fn ask(&mut self, ctx: &egui::Context, folder: bool) {
        self.asking = true;
        let (report, ctx) = (self.report.clone(), ctx.clone());
        std::thread::spawn(move || {
            let dialog = rfd::FileDialog::new();
            let picked = if folder {
                dialog.set_title("Choose the folder with your music").pick_folder().map(|f| vec![f])
            } else {
                dialog.set_title("Choose the music").add_filter("Music", &stepmaker::EXTENSIONS).pick_files()
            };
            let _ = report.send(picked.map_or(AddNews::Cancelled, AddNews::Music));
            ctx.request_repaint();
        });
    }

    /// Do something for these songs in the background.
    fn start(
        &mut self,
        ctx: &egui::Context,
        ids: Vec<usize>,
        prepare: impl FnOnce() -> Result<Box<dyn Fn(&Song, &Path) -> State>, String> + Send + 'static,
    ) {
        (self.busy, self.tried, self.done, self.todo, self.problem) = (true, true, 0, ids.len(), None);
        let (pack, mix, gone) = (self.pack.clone(), self.mix.clone(), self.gone.0.clone());
        let (report, ctx) = (self.report.clone(), ctx.clone());
        std::thread::spawn(move || {
            let tell = |news| {
                let _ = report.send(news);
                ctx.request_repaint();
            };
            match prepare() {
                Ok(work) => {
                    for id in ids {
                        if gone.load(Ordering::Relaxed) {
                            return;
                        }
                        tell(AddNews::Working(id));
                        // One broken file must not take the rest down with it.
                        let work = std::panic::AssertUnwindSafe(|| work(&pack.songs[id], &mix));
                        let state = std::panic::catch_unwind(work)
                            .unwrap_or_else(|_| State::Failed("something went wrong inside Stepmaker".into()));
                        tell(AddNews::Song(id, state));
                    }
                }
                Err(why) => tell(AddNews::Problem(why)),
            }
            tell(AddNews::Done);
        });
    }

    /// Look for the songs in somebody's own music.
    pub fn look_in(&mut self, ctx: &egui::Context, music: Vec<PathBuf>) {
        let ids = self.missing();
        self.start(ctx, ids, move || {
            let music = Music::new(&music);
            if music.is_empty() {
                return Err("there's no music in there".into());
            }
            Ok(Box::new(move |song, mix| match song.add_from(&music, mix) {
                Ok(Found::Added) => State::Added,
                Ok(Found::There) => State::There,
                Ok(Found::Nothing) => State::Needed,
                Ok(Found::Different) => State::Different,
                Err(why) => State::Failed(format!("{why:#}")),
            }))
        });
    }

    fn download(&mut self, ctx: &egui::Context) {
        let (ids, downloader, gone) = (self.with_links(), self.downloader.clone(), self.gone.0.clone());
        self.start(ctx, ids, move || {
            let downloader = if downloader.is_installed() {
                downloader
            } else {
                Downloader::install().map_err(|e| format!("couldn't get yt-dlp, which links need: {e:#}"))?
            };
            let folder = tempfile::tempdir().map_err(|e| format!("couldn't make a download folder: {e}"))?;
            Ok(Box::new(move |song, mix| {
                let Some(link) = &song.link else { return State::Needed };
                let home = mix.join(song.folder_name());
                let mut attempt = 1;
                let got = loop {
                    match downloader.fetch(link, folder.path()) {
                        Err(why) if may_pass(&why) && attempt < TRIES && !gone.load(Ordering::Relaxed) => {
                            std::thread::sleep(pause_after(attempt));
                            attempt += 1;
                        }
                        got => break got,
                    }
                };
                let result = got.and_then(|(file, tags)| {
                    let result = song.put_together(&file, &tags, &home);
                    let _ = std::fs::remove_file(file);
                    result
                });
                result.map_or_else(|why| State::Failed(format!("{why:#}")), |()| State::Added)
            }))
        });
    }

    fn show(&mut self, ui: &mut egui::Ui) -> bool {
        while let Ok(news) = self.news.try_recv() {
            match news {
                AddNews::Music(music) => {
                    self.asking = false;
                    self.look_in(ui.ctx(), music);
                }
                AddNews::Cancelled => self.asking = false,
                AddNews::Working(id) => self.now = Some(id),
                AddNews::Song(id, state) => {
                    self.done += 1;
                    self.states[id] = state;
                }
                AddNews::Problem(why) => self.problem = Some(why),
                AddNews::Done => (self.busy, self.now) = (false, None),
            }
        }
        let missing = self.missing().len();
        ui.heading(self.mix.file_name().unwrap_or_default().to_string_lossy());
        ui.label(format!(
            "{}. This has the steps, but you need your own copy of the music.",
            songs(self.pack.songs.len())
        ));
        let (added, there) = (self.count(State::Added), self.count(State::There));
        if self.busy {
            let text = format!("{} of {}", self.done, self.todo);
            ui.add(ProgressBar::new(self.done as f32 / self.todo.max(1) as f32).text(text).animate(true));
            let now = self.now.map_or("Getting ready".into(), |id| self.pack.songs[id].folder_name());
            ui.add(egui::Label::new(egui::RichText::new(now).weak()).truncate());
        }
        if added > 0 {
            ui.colored_label(GREEN, format!("{} added. Restart the game to see new songs.", songs(added)));
        }
        if there > 0 {
            ui.weak(format!("{} you already have", songs(there)));
        }
        if let Some(why) = &self.problem {
            ui.colored_label(RED, format!("That didn't work: {why}"));
        }
        if self.tried && !self.busy && missing > 0 {
            let lines: Vec<String> = self
                .pack
                .songs
                .iter()
                .zip(&self.states)
                .filter_map(|(song, state)| {
                    let why = match state {
                        State::Needed => "music not found",
                        State::Different => "your music is a different version, so the steps wouldn't fit",
                        State::Failed(why) => why,
                        State::Added | State::There => return None,
                    };
                    Some(format!("{}: {why}", song.folder_name()))
                })
                .collect();
            problems(ui, &lines);
        }
        ui.add_space(4.0);
        let free = !self.busy && !self.asking;
        if missing > 0 && !self.busy {
            ui.horizontal(|ui| {
                if ui.add_enabled(free, green("Find it in my music folder…")).clicked() {
                    self.ask(ui.ctx(), true);
                }
                if ui.add_enabled(free, Button::new("Pick music files…")).clicked() {
                    self.ask(ui.ctx(), false);
                }
            });
        }
        let links = self.with_links().len();
        let mut close = false;
        ui.horizontal(|ui| {
            if links > 0 && !self.busy {
                let hint = "Only for music you have permission to download";
                let text = format!("Get {} from the links", songs(links));
                if ui.add_enabled(free, Button::new(text)).on_hover_text(hint).clicked() {
                    self.download(ui.ctx());
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close = ui.button(if self.busy { "Stop" } else { "Close" }).clicked();
            });
        });
        close
    }
}
