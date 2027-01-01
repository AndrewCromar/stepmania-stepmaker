//! The window.

use crate::news::News;
use crate::notify::{self, Notifier, Watch};
use crate::queue::{Entry, Install, Place, Queue, State, UNSORTED, backups};
use crate::share::{Add, Save, ShareWindow};
use eframe::egui::{self, Align, Button, Color32, Layout, RichText, TextEdit, TextureHandle, vec2};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use stepmaker::pack::{self, Pack};
use stepmaker::{EXTENSIONS, Existing, Settings, Speed, TRIES, Tempo, is_link, songs_in};

pub const GREEN: Color32 = Color32::from_rgb(110, 200, 120);
pub const AMBER: Color32 = Color32::from_rgb(235, 180, 80);
pub const RED: Color32 = Color32::from_rgb(240, 110, 110);

/// What can be picked.
const MUSIC_AND_PACKS: [&str; EXTENSIONS.len() + 1] = {
    let mut all = [pack::EXTENSION; EXTENSIONS.len() + 1];
    let mut i = 0;
    while i < EXTENSIONS.len() {
        all[i] = EXTENSIONS[i];
        i += 1;
    }
    all
};

/// How much there is to see and decide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// Just a link box and a progress bar.
    Easy,
    /// Songs are made in the chosen mix as soon as they're added.
    Simple,
    /// Every setting.
    Advanced,
}

const LEVELS: [(Level, &str); 3] = [(Level::Easy, "easy"), (Level::Simple, "simple"), (Level::Advanced, "advanced")];

/// What a file dialog came back with.
pub enum Picked {
    Songs(Vec<PathBuf>),
    SongsFolder(PathBuf),
    Output(PathBuf),
    /// The game's Songs folder, if it was found.
    Detected(Option<PathBuf>),
}

/// What making a whole mix again would do.
struct Update {
    pack: PathBuf,
    old: Vec<PathBuf>,
    current: usize,
    edited: usize,
    others: usize,
}

impl Update {
    fn new(pack: &Path) -> Update {
        let songs = songs_in(pack);
        let count = |kind| songs.iter().filter(|(_, k)| *k == kind).count();
        let (current, edited, others) =
            (count(Existing::Current), count(Existing::Edited) + count(Existing::Shared), count(Existing::NotOurs));
        let old = songs.into_iter().filter(|(_, k)| *k == Existing::Older).map(|(folder, _)| folder).collect();
        Update { pack: pack.to_path_buf(), old, current, edited, others }
    }
}

enum Action {
    Make(usize),
    Replace(usize),
    Remove(usize),
}

pub struct App {
    pub queue: Queue,
    /// What's typed in the link box.
    pub link: String,
    /// The game's Songs folder. Empty until it's known.
    pub songs_folder: PathBuf,
    /// Did looking for the game come up empty?
    not_found: bool,
    /// Pack folder inside it, which is the group name in the game.
    mix: String,
    /// Mixes already in the Songs folder.
    mixes: Vec<String>,
    pub level: Level,
    selected: Option<usize>,
    pub picked: Option<Receiver<Picked>>,
    cover: Option<(usize, Option<TextureHandle>)>,
    /// Leave new songs as long as they are.
    full_length: bool,
    /// The question about updating a mix, while it's open.
    update: Option<Update>,
    news: News,
    /// The window about sharing songs, while it's open.
    share: Option<ShareWindow>,
    /// A file that isn't a pack after all, and why.
    bad_pack: Option<String>,
    watch: Watch,
    notifier: Arc<Notifier>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext, songs: Vec<PathBuf>) -> App {
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        cc.egui_ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = vec2(8.0, 8.0);
            style.spacing.button_padding = vec2(10.0, 5.0);
            for font in style.text_styles.values_mut() {
                font.size *= 1.1;
            }
        });
        let load = |key| cc.storage.and_then(|s| s.get_string(key)).filter(|v| !v.is_empty());
        let songs_folder: PathBuf =
            load("songs folder").map_or_else(|| usual_songs_folder().unwrap_or_default(), PathBuf::from);
        let mix = load("mix").unwrap_or_else(|| "My Songs".into());
        let ctx = cc.egui_ctx.clone();
        let mut news = News::new(load("test versions").map(|v| v == "yes"));
        news.check(&cc.egui_ctx);
        let mut queue = Queue::new(move || ctx.request_repaint());
        if let Some(lines) = load("unfinished") {
            queue.resume(&lines);
        }
        // Before there was an easy window, only "advanced" was saved.
        let level = match (load("level"), load("advanced").as_deref()) {
            (Some(name), _) => LEVELS.iter().find(|l| l.1 == name).map_or(Level::Easy, |l| l.0),
            (None, Some("yes")) => Level::Advanced,
            (None, _) => Level::Easy,
        };
        let (packs, files): (Vec<PathBuf>, Vec<PathBuf>) = songs.into_iter().partition(|f| Pack::is_pack(f));
        let place = if level == Level::Easy { Place::Sorted(songs_folder.clone()) } else { Place::Chosen };
        if level != Level::Easy || !songs_folder.as_os_str().is_empty() {
            queue.add(files, place);
        }
        let mut app = App {
            queue,
            link: String::new(),
            mixes: list_mixes(&songs_folder),
            songs_folder,
            not_found: false,
            mix,
            level,
            selected: None,
            picked: None,
            cover: None,
            full_length: load("full length").is_some_and(|v| v == "yes"),
            update: None,
            news,
            share: None,
            bad_pack: None,
            watch: Watch::default(),
            notifier: Arc::new(notify::show),
        };
        if !packs.is_empty() {
            app.take_files(packs);
        }
        if app.level == Level::Easy && !app.has_folder() && !cfg!(test) {
            app.detect(&cc.egui_ctx);
        }
        app
    }

    /// Where songs go, if the mix has a usable name.
    pub fn pack(&self) -> Option<PathBuf> {
        if self.level == Level::Easy {
            return (!self.songs_folder.as_os_str().is_empty()).then(|| self.songs_folder.join(UNSORTED));
        }
        let name = self.mix.trim();
        let usable = !name.is_empty()
            && !name.starts_with('.')
            && !name.ends_with('.')
            && !name.contains(|c: char| c.is_control() || r#"\/:*?"<>|"#.contains(c));
        (usable && !self.songs_folder.as_os_str().is_empty()).then(|| self.songs_folder.join(name))
    }

    /// Dialogs run on their own thread so the window keeps responding.
    pub fn pick(&mut self, ctx: &egui::Context, dialog: impl FnOnce() -> Option<Picked> + Send + 'static) {
        let (send, receive) = channel();
        self.picked = Some(receive);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if let Some(picked) = dialog() {
                let _ = send.send(picked);
            }
            drop(send);
            ctx.request_repaint();
        });
    }

    fn pick_files(&mut self, ctx: &egui::Context) {
        self.pick(ctx, || rfd::FileDialog::new().add_filter("Music", &MUSIC_AND_PACKS).pick_files().map(Picked::Songs));
    }

    fn pick_folder(&mut self, ctx: &egui::Context) {
        self.pick(ctx, || rfd::FileDialog::new().pick_folder().map(|f| Picked::Songs(vec![f])));
    }

    fn take_news(&mut self) {
        let pack = self.pack();
        let mut new = self.queue.update(pack.as_deref());
        if self.cover.as_ref().is_some_and(|(shown, _)| new.contains(shown)) {
            self.cover = None;
        }
        for entry in self.queue.entries.iter_mut().filter(|e| new.contains(&e.id)) {
            entry.settings.full_length = self.full_length;
        }
        new.retain(|id| !self.queue.finish_replacing(*id));
        if self.level != Level::Advanced
            && let Some(pack) = pack
        {
            for id in new {
                self.queue.make(id, &pack, false);
            }
        }
        if !self.queue.entries.iter().any(|e| Some(e.id) == self.selected) {
            self.selected = self.queue.entries.first().map(|e| e.id);
        }
        if let Some(receive) = &self.picked {
            match receive.try_recv() {
                Ok(Picked::Songs(paths)) => self.take_files(paths),
                Ok(Picked::SongsFolder(folder)) => {
                    self.mixes = list_mixes(&folder);
                    self.songs_folder = folder;
                }
                Ok(Picked::Output(folder)) => self.set_output(folder),
                Ok(Picked::Detected(Some(folder))) => {
                    // A mix chosen for somewhere else makes an odd group name in the game.
                    if folder != self.songs_folder {
                        self.mix = "My Songs".into();
                    }
                    self.mixes = list_mixes(&folder);
                    self.songs_folder = folder;
                }
                Ok(Picked::Detected(None)) => {
                    self.not_found = true;
                    self.picked = None;
                    return;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(_) => {}
            }
            self.picked = None;
            self.not_found = false;
        }
    }

    /// Add songs, or show what's in a pack.
    pub fn take_files(&mut self, mut files: Vec<PathBuf>) {
        let packs: Vec<PathBuf> = files.extract_if(.., |f| Pack::is_pack(f)).collect();
        if !packs.is_empty() && !self.has_folder() {
            self.bad_pack = Some("Choose where songs go first".into());
        } else if let Some(file) = packs.first()
            && !self.share.as_ref().is_some_and(ShareWindow::busy)
        {
            match Pack::open(file) {
                Ok(pack) => self.share = Some(ShareWindow::Add(Add::new(pack, &self.songs_folder))),
                Err(why) => self.bad_pack = Some(format!("{why:#}")),
            }
        }
        if !files.is_empty() {
            self.make_way();
            self.queue.add(files, self.place());
        }
    }

    fn share_button(&mut self, ui: &mut egui::Ui) {
        let mix = self.pack().filter(|p| p.is_dir());
        let button = ui.add_enabled(mix.is_some(), Button::new("Share…"));
        if button.on_hover_text("Save this mix as one file to send to people").clicked()
            && let Some(mix) = mix
        {
            self.share = Some(ShareWindow::Save(Save::new(&mix)));
        }
    }

    /// The windows about packs.
    fn share_windows(&mut self, ctx: &egui::Context) {
        if self.share.as_mut().is_some_and(|s| s.show(ctx)) {
            self.share = None;
            self.mixes = list_mixes(&self.songs_folder);
        }
        if let Some(why) = &self.bad_pack {
            let shown = egui::Modal::new(egui::Id::unique("bad pack")).show(ctx, |ui| {
                ui.set_width(360.0);
                ui.heading("Can't open that");
                ui.label(why);
                ui.button("Close").clicked()
            });
            if shown.inner || shown.should_close() {
                self.bad_pack = None;
            }
        }
    }

    fn take_dropped(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !dropped.is_empty() && (self.level != Level::Easy || self.has_folder()) {
            self.take_files(dropped);
        }
    }

    fn detect_button(&mut self, ui: &mut egui::Ui) {
        let button = ui.add_enabled(self.picked.is_none(), Button::new("Autodetect"));
        if button.on_hover_text("Look for the game's Songs folder").clicked() {
            self.detect(ui.ctx());
        }
    }

    fn detect(&mut self, ctx: &egui::Context) {
        self.pick(ctx, || Some(Picked::Detected(usual_songs_folder().or_else(search_for_game))));
    }

    /// What to say when there's nowhere to put songs yet.
    pub fn no_output(&self) -> &'static str {
        if self.not_found {
            "Couldn't find the game. Choose its Songs folder yourself"
        } else if self.songs_folder.as_os_str().is_empty() {
            "Where's the game's Songs folder?"
        } else {
            "Choose a folder"
        }
    }

    /// The box for adding songs from the web. Expects a right-to-left layout.
    fn link_box(&mut self, ui: &mut egui::Ui) {
        if !self.queue.takes_links() {
            let (button, text) = match &self.queue.install {
                Install::Idle => ("Download yt-dlp", "To use links, this needs yt-dlp, a free downloader".into()),
                Install::Running => ("Download yt-dlp", "Getting yt-dlp…".into()),
                Install::Failed(why) => ("Try again", format!("Couldn't get yt-dlp: {why}")),
            };
            let running = self.queue.install == Install::Running;
            let clicked = ui.add_enabled(!running, Button::new(button)).clicked();
            if running {
                ui.spinner();
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(text).truncate()));
            if clicked {
                self.queue.install_downloader();
            }
            return;
        }
        if self.queue.downloading() && ui.button("Stop downloads").clicked() {
            self.queue.stop_downloads();
        }
        let links: Vec<String> = self.link.split_whitespace().filter(|l| is_link(l)).map(String::from).collect();
        let empty = self.link.trim().is_empty();
        let button = ui.add_enabled(empty || !links.is_empty(), Button::new(if empty { "Paste" } else { "Get" }));
        let get = button.clicked();
        let hint = "Paste a song or playlist link";
        let field = ui.add(TextEdit::singleline(&mut self.link).hint_text(hint).desired_width(f32::INFINITY));
        if get && empty {
            field.request_focus();
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }
        let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if (get || entered) && !links.is_empty() {
            for link in links {
                self.queue.add_link(&link, self.place());
            }
            self.link.clear();
        }
    }

    /// Use `folder` as the mix. The game wants songs one level below its Songs
    /// folder, so picking Songs itself keeps the current mix name.
    fn set_output(&mut self, folder: PathBuf) {
        let is_songs = folder == self.songs_folder || folder.file_name().is_some_and(|n| n == "Songs");
        match (folder.parent(), folder.file_name()) {
            (Some(parent), Some(name)) if !is_songs => {
                self.mix = name.to_string_lossy().into_owned();
                self.songs_folder = parent.to_path_buf();
            }
            _ => self.songs_folder = folder,
        }
        self.mixes = list_mixes(&self.songs_folder);
    }

    /// The everyday window: choose where songs go, drop them in, done.
    fn simple(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("output").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Output");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Advanced").clicked() {
                        self.level = Level::Advanced;
                    }
                    if ui.button("Easy").clicked() {
                        self.level = Level::Easy;
                    }
                    if ui.add_enabled(self.picked.is_none(), Button::new("Change…")).clicked() {
                        let start = self.pack().filter(|p| p.is_dir()).unwrap_or(self.songs_folder.clone());
                        self.pick(ui.ctx(), move || {
                            let dialog = rfd::FileDialog::new().set_title("Choose where finished songs go");
                            dialog.set_directory(start).pick_folder().map(Picked::Output)
                        });
                    }
                    self.detect_button(ui);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| match self.pack() {
                        _ if self.not_found => {
                            drop(ui.add(egui::Label::new(RichText::new(self.no_output()).color(RED)).truncate()))
                        }
                        Some(pack) => drop(ui.add(egui::Label::new(pack.display().to_string()).truncate())),
                        None => drop(ui.colored_label(RED, self.no_output())),
                    });
                });
            });
            ui.add_space(4.0);
        });
        egui::Panel::bottom("input").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| self.link_box(ui));
            });
            ui.horizontal(|ui| {
                ui.add_enabled_ui(self.picked.is_none(), |ui| {
                    if ui.button("Input folder…").clicked() {
                        self.pick_folder(ui.ctx());
                    }
                    if ui.button("Pick songs…").clicked() {
                        self.pick_files(ui.ctx());
                    }
                });
                self.share_button(ui);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let entries = &self.queue.entries;
                    let busy = entries.iter().filter(|e| e.busy()).count();
                    let ready = entries.iter().filter(|e| e.state == State::Ready).count();
                    if busy > 0 {
                        ui.label(format!("{} of {} done", entries.len() - busy, entries.len()));
                        ui.spinner();
                    } else if ready > 0 {
                        // Added in the advanced view, or before there was an output folder.
                        let pack = self.pack();
                        if ui.add_enabled(pack.is_some(), Button::new(format!("Make {ready} waiting"))).clicked()
                            && let Some(pack) = pack
                        {
                            self.queue.make_all(&pack);
                        }
                    } else if !entries.is_empty() {
                        ui.label("All done");
                    }
                    // Offered while other songs are still coming in, too.
                    let old = self.queue.replaceable();
                    let text = match old.len() {
                        1 => "Replace 1 existing song".into(),
                        n => format!("Replace {n} existing songs"),
                    };
                    if !old.is_empty()
                        && let Some(pack) = self.pack()
                        && ui.button(text).on_hover_text("The old versions are kept as backups").clicked()
                    {
                        for id in old {
                            self.queue.make(id, &pack, true);
                        }
                    }
                });
            });
            ui.add_space(4.0);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            if self.queue.entries.is_empty() {
                drop_hint(ui, "Steps get made as soon as you let go");
                return;
            }
            egui::ScrollArea::vertical().auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
                for entry in &self.queue.entries {
                    let (color, status) = match &entry.state {
                        State::Ready | State::Waiting => (ui.visuals().weak_text_color(), "waiting".to_string()),
                        State::Fetching => (AMBER, "getting…".into()),
                        State::Retrying(attempt) => (AMBER, format!("trying again ({attempt} of {TRIES})")),
                        State::Working => (AMBER, "making…".into()),
                        State::Done => (GREEN, "done".into()),
                        State::AlreadyThere(Existing::Edited) => (AMBER, "already there, with edited steps".into()),
                        State::AlreadyThere(_) => (AMBER, "already there, skipped".into()),
                        State::Failed(_) => (RED, "failed".into()),
                    };
                    let below = match &entry.state {
                        State::Failed(why) => why,
                        _ => &entry.tags.artist,
                    };
                    if song_row(ui, false, &entry.tags.title, below, &status, color).double_clicked()
                        && let Some(made) = &entry.made
                    {
                        open(&made.folder);
                    }
                }
            });
        });
    }

    fn mix_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let label = ui.label("Mix");
            ui.add(TextEdit::singleline(&mut self.mix).desired_width(220.0)).labelled_by(label.id);
            ui.menu_button("Choose…", |ui| {
                if self.mixes.is_empty() {
                    ui.weak("No mixes yet. Type a name for a new one.");
                }
                egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    for name in &self.mixes {
                        if ui.button(name).clicked() {
                            self.mix.clone_from(name);
                            ui.close();
                        }
                    }
                });
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Simple").clicked() {
                    self.level = Level::Simple;
                }
                if ui.add_enabled(self.picked.is_none(), Button::new("Songs folder…")).clicked() {
                    let start = self.songs_folder.clone();
                    self.pick(ui.ctx(), move || {
                        let dialog = rfd::FileDialog::new().set_title("Choose the game's Songs folder");
                        dialog.set_directory(start).pick_folder().map(Picked::SongsFolder)
                    });
                }
                self.detect_button(ui);
                ui.add(egui::Label::new(RichText::new(self.songs_folder.display().to_string()).weak()).truncate());
            });
        });
        if self.not_found || self.songs_folder.as_os_str().is_empty() {
            ui.colored_label(RED, self.no_output());
        } else if self.pack().is_none() {
            ui.colored_label(RED, "Give the mix a name without any of these: \\ / : * ? \" < > |");
        }
    }

    fn bottom_bar(&mut self, ui: &mut egui::Ui) {
        let pack = self.pack();
        let to_make = pack.as_ref().map_or(0, |p| self.queue.entries.iter().filter(|e| e.wants_making(p)).count());
        let busy = self.queue.entries.iter().filter(|e| e.busy()).count();
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| self.link_box(ui));
        });
        ui.horizontal(|ui| {
            ui.add_enabled_ui(self.picked.is_none(), |ui| {
                if ui.button("Add songs…").clicked() {
                    self.pick_files(ui.ctx());
                }
                if ui.button("Add folder…").clicked() {
                    self.pick_folder(ui.ctx());
                }
            });
            if ui.add_enabled(self.queue.entries.iter().any(|e| !e.busy()), Button::new("Clear list")).clicked() {
                self.queue.entries.retain(Entry::busy);
            }
            if ui.checkbox(&mut self.full_length, "Full length").on_hover_text("Don't shorten long songs").changed() {
                for entry in self.queue.entries.iter_mut().filter(|e| !e.busy()) {
                    entry.settings.full_length = self.full_length;
                }
            }
            let update = Button::new("Update mix…");
            if ui.add_enabled(pack.is_some(), update).on_hover_text("Make this mix's songs again").clicked() {
                self.update = pack.as_deref().map(Update::new);
            }
            self.share_button(ui);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let text = match to_make {
                    0 => "Make songs".to_string(),
                    1 => "Make 1 song".to_string(),
                    n => format!("Make {n} songs"),
                };
                let mut button = Button::new(RichText::new(text).strong());
                if to_make > 0 {
                    button = button.fill(Color32::from_rgb(40, 110, 70));
                }
                if ui.add_enabled(to_make > 0, button).clicked()
                    && let Some(pack) = &pack
                {
                    self.queue.make_all(pack);
                }
                if busy > 0 {
                    ui.label(format!("{busy} to go"));
                    ui.spinner();
                }
            });
        });
    }

    /// Ask before making a whole mix again.
    fn update_dialog(&mut self, ctx: &egui::Context) {
        let Some(update) = &self.update else { return };
        let mut answer = None;
        let shown = egui::Modal::new(egui::Id::unique("update mix")).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.heading(format!("Update {}?", update.pack.file_name().unwrap_or_default().to_string_lossy()));
            let songs = |n: usize| if n == 1 { "1 song".to_string() } else { format!("{n} songs") };
            if update.old.is_empty() {
                ui.label("There's nothing to update.");
            } else {
                ui.label(format!("{} made by an earlier version will get new steps.", songs(update.old.len())));
                ui.label("Songs over 2:30 also get shorter, to about 2 minutes. The old versions are kept as backups.");
                ui.checkbox(&mut self.full_length, "Keep full length");
            }
            for (count, why) in [
                (update.current, "already up to date"),
                (update.edited, "left alone, because somebody worked on the steps"),
                (update.others, "left alone, because this app didn't make the steps"),
            ] {
                if count > 0 {
                    ui.weak(format!("{} {why}", songs(count)));
                }
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if !update.old.is_empty() && ui.button(format!("Update {}", songs(update.old.len()))).clicked() {
                    answer = Some(true);
                }
                if ui.button(if update.old.is_empty() { "Close" } else { "Cancel" }).clicked() {
                    answer = Some(false);
                }
                if let Some(folder) = backups().filter(|b| b.is_dir())
                    && ui.button("Open backups").clicked()
                {
                    open(&folder);
                }
            });
        });
        if answer.is_none() && !shown.should_close() {
            return;
        }
        if let Some(update) = self.update.take()
            && answer == Some(true)
        {
            self.queue.remake(&update.old, &update.pack, self.full_length);
        }
    }

    /// The window with every setting.
    fn everything(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("mix").show(ui, |ui| {
            ui.add_space(6.0);
            self.mix_bar(ui);
            ui.add_space(4.0);
        });
        egui::Panel::bottom("actions").show(ui, |ui| {
            ui.add_space(6.0);
            self.bottom_bar(ui);
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Version {}", stepmaker::update::current())).small().weak());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Versions…").on_hover_text("Updates, and what to be told about").clicked() {
                        self.news.open = true;
                    }
                });
            });
            ui.add_space(4.0);
        });
        if self.queue.entries.is_empty() {
            egui::CentralPanel::default().show(ui, |ui| {
                drop_hint(ui, "MP3, OGG, FLAC, WAV and M4A all work");
            });
        } else {
            egui::Panel::left("songs").default_size(300.0).min_size(200.0).show(ui, |ui| self.list(ui));
            egui::CentralPanel::default().show(ui, |ui| self.details(ui));
        }
    }

    fn list(&mut self, ui: &mut egui::Ui) {
        let pack = self.pack();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for entry in &self.queue.entries {
                let edited = pack.as_ref().is_some_and(|p| entry.edited(p));
                let (color, status) = match &entry.state {
                    State::Ready => (ui.visuals().weak_text_color(), "ready".to_string()),
                    State::Waiting => (ui.visuals().weak_text_color(), "waiting".into()),
                    State::Fetching => (AMBER, "getting…".into()),
                    State::Retrying(attempt) => (AMBER, format!("trying again ({attempt} of {TRIES})")),
                    State::Working => (AMBER, "making…".into()),
                    State::Done | State::AlreadyThere(_) if edited => (AMBER, "changed, make again".into()),
                    State::Done => (GREEN, entry.made.as_ref().map_or("done".into(), |m| format!("{:.1} BPM", m.bpm))),
                    State::AlreadyThere(_) => (AMBER, "already in this mix".into()),
                    State::Failed(_) => (RED, "failed".into()),
                };
                let name = if entry.tags.title.is_empty() { "(no title)" } else { &entry.tags.title };
                let by = if entry.tags.artist.is_empty() { "Unknown artist" } else { &entry.tags.artist };
                if song_row(ui, self.selected == Some(entry.id), name, by, &status, color).clicked() {
                    self.selected = Some(entry.id);
                }
            }
        });
    }

    fn details(&mut self, ui: &mut egui::Ui) {
        let pack = self.pack();
        let Some(entry) = self.queue.entries.iter_mut().find(|e| Some(e.id) == self.selected) else {
            return;
        };
        let id = entry.id;
        if self.cover.as_ref().is_none_or(|(shown, _)| *shown != id) {
            self.cover = Some((id, load_cover(ui.ctx(), entry)));
        }
        // Below the scrolling part, so they can always be reached.
        let action = egui::Panel::bottom("song actions")
            .show_separator_line(false)
            .show(ui, |ui| song_buttons(ui, entry, pack.is_some()))
            .inner;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                if let Some((_, Some(cover))) = &self.cover {
                    ui.add(egui::Image::new(cover).fit_to_exact_size(vec2(110.0, 110.0)).corner_radius(6));
                }
                // The download brings its own details, so wait for those.
                if entry.unfetched() {
                    ui.disable();
                }
                egui::Grid::new("tags").num_columns(2).show(ui, |ui| {
                    let tags = &mut entry.tags;
                    for (name, value) in
                        [("Title", &mut tags.title), ("Artist", &mut tags.artist), ("Genre", &mut tags.genre)]
                    {
                        let label = ui.label(name);
                        ui.add(TextEdit::singleline(value).desired_width(f32::INFINITY)).labelled_by(label.id);
                        ui.end_row();
                    }
                });
            });
            ui.add_space(6.0);
            ui.separator();
            timing(ui, &mut entry.settings);
            ui.separator();
            result(ui, entry);
        });
        match (action, pack) {
            (Some(Action::Make(id)), Some(pack)) => self.queue.make(id, &pack, false),
            (Some(Action::Replace(id)), Some(pack)) => self.queue.make(id, &pack, true),
            (Some(Action::Remove(id)), _) => {
                self.queue.entries.retain(|e| e.id != id);
                self.selected = None;
            }
            _ => {}
        }
    }
}

/// A line in the song list: title, then artist, with the status on the right.
fn song_row(
    ui: &mut egui::Ui,
    selected: bool,
    title: &str,
    artist: &str,
    status: &str,
    color: Color32,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, title));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let visuals = ui.visuals();
    if selected {
        ui.painter().rect_filled(rect, 5.0, visuals.selection.bg_fill.gamma_multiply(0.55));
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 5.0, visuals.widgets.hovered.weak_bg_fill);
    }
    let (strong, weak) = (visuals.strong_text_color(), visuals.text_color());
    let inner = rect.shrink2(vec2(8.0, 5.0));
    let text = |text: &str, style: egui::TextStyle, color, width: f32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.into(), style.resolve(ui.style()), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(width);
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let status = text(status, egui::TextStyle::Small, color, inner.width());
    let title = text(title, egui::TextStyle::Body, strong, inner.width());
    let artist = text(artist, egui::TextStyle::Small, weak, inner.width() - status.size().x - 8.0);
    let painter = ui.painter();
    painter.galley(inner.left_top(), title, strong);
    painter.galley(inner.left_bottom() - vec2(0.0, artist.size().y), artist, weak);
    painter.galley(inner.right_bottom() - status.size(), status, color);
    response
}

/// The corrections for when the automatic timing is off.
fn timing(ui: &mut egui::Ui, settings: &mut Settings) {
    ui.horizontal(|ui| {
        ui.strong("Fix the timing");
        let changed = settings.speed != Speed::AsDetected
            || settings.shift_beats != 0
            || settings.nudge_ms != 0.0
            || settings.bpm.is_some();
        if changed && ui.small_button("Reset").clicked() {
            *settings = Settings { full_length: settings.full_length, ..Default::default() };
        }
    });
    egui::Grid::new("timing").num_columns(2).spacing(vec2(16.0, 10.0)).show(ui, |ui| {
        ui.label("Speed");
        ui.horizontal(|ui| {
            for (value, name) in [(Speed::Half, "Half"), (Speed::AsDetected, "Normal"), (Speed::Double, "Double")] {
                ui.selectable_value(&mut settings.speed, value, name);
            }
            ui.weak("Arrows crawl? Double. Way too fast? Half.");
        });
        ui.end_row();

        ui.label("Arrows");
        ui.horizontal(|ui| {
            if ui.button("Earlier").clicked() {
                settings.nudge_ms -= 5.0;
            }
            ui.add(egui::DragValue::new(&mut settings.nudge_ms).range(-500.0..=500.0).suffix(" ms"));
            if ui.button("Later").clicked() {
                settings.nudge_ms += 5.0;
            }
        });
        ui.end_row();

        ui.label("Measures start");
        ui.horizontal(|ui| {
            for (value, name) in [(0, "As found"), (1, "+1 beat"), (2, "+2 beats"), (3, "+3 beats")] {
                ui.selectable_value(&mut settings.shift_beats, value, name);
            }
        });
        ui.end_row();

        ui.label("Tempo");
        ui.horizontal(|ui| {
            let mut fixed = settings.bpm.is_some();
            if ui.checkbox(&mut fixed, "Set it myself").changed() {
                settings.bpm = fixed.then_some(120.0);
            }
            if let Some(bpm) = &mut settings.bpm {
                ui.add(egui::DragValue::new(bpm).range(20.0..=999.0).speed(0.1).max_decimals(3).suffix(" BPM"));
            }
        });
        ui.end_row();
    });
}

/// How it went, and what can be done next.
fn result(ui: &mut egui::Ui, entry: &Entry) {
    if let State::AlreadyThere(existing) = entry.state {
        ui.label("This mix already has a song with this name, so it was left alone.");
        match existing {
            Existing::Edited => drop(ui.colored_label(AMBER, "Its steps were edited by hand.")),
            Existing::Shared => drop(ui.colored_label(AMBER, "It came in a pack, with somebody's own steps.")),
            Existing::NotOurs => drop(ui.colored_label(AMBER, "Its steps weren't made by this app.")),
            Existing::Current | Existing::Older => {}
        }
        ui.label("If you replace it, the old version is kept as a backup.");
    }
    if let Some(made) = &entry.made {
        ui.horizontal(|ui| {
            ui.strong(format!("{:.2} BPM", made.bpm));
            let clock = |s: f64| format!("{}:{:02}", s as u32 / 60, s as u32 % 60);
            ui.label(match made.cut_from {
                Some(before) => format!("{}, shortened from {}", clock(made.seconds), clock(before)),
                None => clock(made.seconds),
            });
            match made.tempo {
                Tempo::Steady => {}
                Tempo::Drifts => drop(ui.colored_label(AMBER, "The tempo drifts, so check the sync")),
                Tempo::Changes => drop(ui.colored_label(AMBER, "The tempo changes, so check the sync")),
            }
        });
        egui::Grid::new("charts").num_columns(3).striped(true).spacing(vec2(24.0, 6.0)).show(ui, |ui| {
            for heading in ["Difficulty", "Level", "Steps"] {
                ui.weak(heading);
            }
            ui.end_row();
            for (difficulty, level, steps) in &made.charts {
                ui.label(difficulty.name());
                ui.label(level.to_string());
                ui.label(steps.to_string());
                ui.end_row();
            }
        });
    }
}

fn song_buttons(ui: &mut egui::Ui, entry: &Entry, has_pack: bool) -> Option<Action> {
    let mut action = None;
    if let State::Failed(why) = &entry.state {
        ui.colored_label(RED, format!("Couldn't {} this song: {why}", if entry.unfetched() { "get" } else { "make" }));
    }
    ui.horizontal(|ui| {
        let can = has_pack && !entry.busy();
        if matches!(entry.state, State::AlreadyThere(_)) {
            if ui.add_enabled(can, Button::new("Replace it")).clicked() {
                action = Some(Action::Replace(entry.id));
            }
        } else {
            let name = match entry.made {
                _ if entry.unfetched() => "Try again",
                Some(_) => "Make again",
                None => "Make this song",
            };
            if ui.add_enabled(can, Button::new(name)).clicked() {
                action = Some(Action::Make(entry.id));
            }
        }
        if let Some(made) = &entry.made
            && ui.button("Open folder").clicked()
        {
            open(&made.folder);
        }
        if ui.add_enabled(!entry.busy(), Button::new("Remove from list")).clicked() {
            action = Some(Action::Remove(entry.id));
        }
    });
    action
}

impl eframe::App for App {
    /// Also runs while the window is hidden, so the next songs don't wait for it.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.take_news();
        self.keep_going();
        if let Some(text) = self.watch.look(&mut self.queue)
            && ctx.input(|i| i.viewport().focused) != Some(true)
        {
            (self.notifier)(&text);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.take_dropped(&ui.ctx().clone());
        let busy = self.queue.downloading() || self.queue.entries.iter().any(Entry::busy);
        self.news.show(ui, busy, stepmaker::update::installed());
        match self.level {
            Level::Easy => self.easy(ui),
            Level::Simple => self.simple(ui),
            Level::Advanced => {
                self.everything(ui);
                self.update_dialog(&ui.ctx().clone());
            }
        }
        self.share_windows(&ui.ctx().clone());
        if ui.input(|i| !i.raw.hovered_files.is_empty()) {
            let area = ui.ctx().content_rect();
            let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop")));
            painter.rect_filled(area, 0.0, Color32::from_black_alpha(190));
            let font = egui::TextStyle::Heading.resolve(ui.style());
            painter.text(area.center(), egui::Align2::CENTER_CENTER, "Drop to add", font, Color32::WHITE);
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string("songs folder", self.songs_folder.display().to_string());
        storage.set_string("mix", self.mix.clone());
        storage.set_string("full length", if self.full_length { "yes" } else { "no" }.into());
        let level = LEVELS.iter().find(|l| l.0 == self.level).map_or("", |l| l.1);
        storage.set_string("level", level.into());
        if let Some(tests) = self.news.tests {
            storage.set_string("test versions", if tests { "yes" } else { "no" }.into());
        }
        storage.set_string("unfinished", self.queue.unfinished());
    }
}

fn drop_hint(ui: &mut egui::Ui, below: &str) {
    ui.add_space(ui.available_height() * 0.4);
    ui.vertical_centered(|ui| {
        ui.heading("Drop songs or folders here, or paste a link");
        ui.weak(below);
    });
}

fn load_cover(ctx: &egui::Context, entry: &Entry) -> Option<TextureHandle> {
    let (bytes, _) = entry.tags.cover.as_ref()?;
    let small = image::load_from_memory(bytes).ok()?.thumbnail(256, 256).into_rgba8();
    let size = [small.width() as usize, small.height() as usize];
    let pixels = egui::ColorImage::from_rgba_unmultiplied(size, &small);
    Some(ctx.load_texture("cover", pixels, Default::default()))
}

fn list_mixes(songs: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(songs)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.'))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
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

fn open(folder: &Path) {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if let Ok(mut child) = std::process::Command::new(program).arg(folder).spawn() {
        std::thread::spawn(move || child.wait());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::news::Bar;
    use egui_kittest::{Harness, kittest::Queryable};
    use std::time::{Duration, Instant};
    use stepmaker::Audio;

    fn wait(harness: &mut Harness<App>, done: impl Fn(&App) -> bool) {
        let start = Instant::now();
        while !done(harness.state()) {
            assert!(start.elapsed() < Duration::from_secs(30), "timed out");
            std::thread::sleep(Duration::from_millis(20));
            harness.step();
        }
        harness.run_steps(3);
    }

    fn simple(cc: &eframe::CreationContext) -> App {
        App { level: Level::Simple, ..App::new(cc, vec![]) }
    }

    fn window(output: &Path) -> Harness<'static, App> {
        let mut harness = Harness::builder().with_size(vec2(720.0, 480.0)).build_eframe(|cc| simple(cc));
        harness.state_mut().set_output(output.to_path_buf());
        harness.run_steps(3);
        harness
    }

    fn idle(app: &App) -> bool {
        app.queue.entries.iter().all(|e| !e.busy())
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("stepmaker-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Save what the window looks like when STEPMAKER_SHOTS names a folder.
    fn shot(harness: &mut Harness<App>, name: &str) {
        if let Some(dir) = std::env::var_os("STEPMAKER_SHOTS") {
            harness.render().unwrap().save(PathBuf::from(dir).join(name).with_extension("png")).unwrap();
        }
    }

    /// Twenty seconds of clicks at 120 BPM.
    fn write_song(path: &Path) {
        let mut left = vec![0f32; 44_100 * 20];
        for beat in 0..38 {
            for i in 0..2000 {
                left[22_050 * beat + 4410 + i] = (i as f32 * 0.09).sin() * (-(i as f32) / 400.0).exp();
            }
        }
        Audio { rate: 44_100, right: left.clone(), left }.write_ogg(path).unwrap();
    }

    #[test]
    fn make_a_song_by_clicking() {
        let dir = std::env::temp_dir().join(format!("stepmaker-window-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Songs/Old Mix")).unwrap();
        let file = dir.join("Some Band - A Song.ogg");
        write_song(&file);
        std::fs::write(dir.join("Some Band - Not Music.mp3"), "nope").unwrap();

        let mut harness = Harness::builder().with_size(vec2(960.0, 640.0)).build_eframe(|cc| simple(cc));
        let songs = dir.join("Songs");
        harness.state_mut().songs_folder = songs.clone();
        harness.state_mut().mixes = list_mixes(&songs);
        harness.state_mut().mix = "Test Mix".into();
        harness.state_mut().level = Level::Advanced;
        harness.run_steps(3);
        shot(&mut harness, "empty");

        harness.state_mut().queue.add(vec![file, dir.join("Some Band - Not Music.mp3")], Place::Chosen);
        wait(&mut harness, |app| app.queue.entries.len() == 2);
        shot(&mut harness, "added");
        harness.get_by_label("Double").click();
        harness.run_steps(3);
        harness.get_by_label("Make 2 songs").click();
        harness.run_steps(2);
        wait(&mut harness, |app| app.queue.entries.iter().all(|e| !e.busy()));
        shot(&mut harness, "made");
        assert_eq!(harness.state().queue.entries[0].made.as_ref().unwrap().bpm, 240.0);
        assert!(songs.join("Test Mix/Some Band - A Song/song.sm").exists());
        harness.get_by_label("240.00 BPM");

        // Changing something offers to make it again.
        harness.get_by_label("Normal").click();
        harness.run_steps(3);
        shot(&mut harness, "changed");
        harness.get_by_label("Make again").click();
        harness.run_steps(2);
        wait(&mut harness, |app| app.queue.entries.iter().all(|e| !e.busy()));
        assert_eq!(harness.state().queue.entries[0].made.as_ref().unwrap().bpm, 120.0);

        // A name that would escape the Songs folder is refused.
        harness.state_mut().mix = "../elsewhere".into();
        assert!(harness.state().pack().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn finds_the_game() {
        let dir = std::env::temp_dir().join(format!("stepmaker-game-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a/Songs")).unwrap();
        assert_eq!(find_game(&dir, 2), None, "any old Songs folder isn't a game");
        for part in ["Songs", "Announcers", "Appearance"] {
            std::fs::create_dir_all(dir.join("b/OutFox").join(part)).unwrap();
        }
        assert_eq!(find_game(&dir, 2), Some(dir.join("b/OutFox/Songs")));
        assert_eq!(find_game(&dir, 1), None);

        let mut harness = Harness::builder().with_size(vec2(720.0, 480.0)).build_eframe(|cc| simple(cc));
        let send = |harness: &mut Harness<App>, found| {
            let (send, receive) = channel();
            send.send(Picked::Detected(found)).unwrap();
            harness.state_mut().picked = Some(receive);
            harness.run_steps(3);
        };
        // With no game there must be nowhere to put songs, rather than a wrong guess.
        harness.state_mut().songs_folder = PathBuf::new();
        harness.state_mut().queue = Queue::with_downloader(stepmaker::Downloader::with_program("/none".into()), || {});
        harness.run_steps(3);
        assert!(harness.state().pack().is_none());
        harness.get_by_label("Download yt-dlp");
        shot(&mut harness, "first-run");
        send(&mut harness, None);
        assert!(harness.state().not_found);
        shot(&mut harness, "not-found");
        harness.state_mut().mix = "Downloads".into();
        send(&mut harness, Some(dir.join("b/OutFox/Songs")));
        assert_eq!(harness.state().pack(), Some(dir.join("b/OutFox/Songs/My Songs")));
        assert!(!harness.state().not_found);
        harness.get_by_label("Autodetect");
        shot(&mut harness, "found");
        harness.state_mut().level = Level::Advanced;
        harness.run_steps(3);
        shot(&mut harness, "found-advanced");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn easy_window_does_everything() {
        use crate::queue::tests::fake_downloader;
        use std::sync::Mutex;
        let dir = scratch("easy");
        let songs = dir.join("Songs");
        std::fs::create_dir_all(dir.join("Road Trip/more")).unwrap();
        write_song(&dir.join("Road Trip/more/Band - Drive.ogg"));
        write_song(&dir.join("Band - Alone.ogg"));
        let mut harness = window(&songs.join("Chosen"));
        let (ctx, said) = (harness.ctx.clone(), Arc::new(Mutex::new(Vec::new())));
        let (downloader, sayings) = (fake_downloader(&dir), said.clone());
        let app = harness.state_mut();
        app.level = Level::Easy;
        app.queue = Queue::with_downloader(downloader, move || ctx.request_repaint());
        app.notifier = Arc::new(move |text| sayings.lock().unwrap().push(text.to_string()));
        harness.run_steps(3);
        shot(&mut harness, "easy-empty");
        let finished = |app: &App| !app.queue.entries.is_empty() && idle(app);

        // A playlist gets its own mix. One of its songs can't be had.
        let link = "https://example.com/playlist";
        harness.get_by_role(egui::accesskit::Role::TextInput).focus();
        harness.event(egui::Event::Paste(link.into()));
        harness.run_steps(2);
        assert_eq!(harness.state().link, "", "a pasted link should start by itself");
        shot(&mut harness, "easy-working");
        wait(&mut harness, |app| app.queue.entries.len() == 3 && idle(app));
        shot(&mut harness, "easy-failed");
        assert!(songs.join("Pop_Punk/Band - Song 1").is_dir());
        harness.get_by_label("2 songs ready, 1 song didn't work");
        assert_eq!(*said.lock().unwrap(), ["2 songs ready, 1 song didn't work"]);
        std::fs::write(dir.join("fixed"), "").unwrap();
        harness.get_by_label("Try again").click();
        harness.run_steps(2);
        wait(&mut harness, |app| app.queue.entries.iter().all(|e| e.state == State::Done));
        assert!(songs.join("Pop_Punk/Band - Song 2").is_dir());

        // Once more, there's nothing new in it.
        harness.state_mut().make_way();
        harness.state_mut().queue.add_link(link, Place::Sorted(songs.clone()));
        wait(&mut harness, |app| app.queue.entries.len() == 3 && idle(app));
        harness.get_by_label("3 songs you already had");
        assert_eq!(said.lock().unwrap().len(), 2, "nothing new was made");

        // Folders are mixes too, and the rest is unsorted.
        harness.state_mut().make_way();
        let place = harness.state().place();
        harness.state().queue.add(vec![dir.join("Road Trip"), dir.join("Band - Alone.ogg")], place);
        wait(&mut harness, |app| app.queue.entries.len() == 2 && finished(app));
        assert!(songs.join("Road Trip/Band - Drive").is_dir() && songs.join("Unsorted/Band - Alone").is_dir());
        shot(&mut harness, "easy-done");
        assert!(!songs.join("Chosen").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn easy_window_can_be_stopped() {
        let dir = scratch("easy-stop");
        for n in 0..12 {
            write_song(&dir.join(format!("Band - {n}.ogg")));
        }
        let mut harness = Harness::builder().build_eframe(|cc| App::new(cc, vec![]));
        assert!(harness.state().level == Level::Easy, "the easy window must be what opens first");
        let said = Arc::new(std::sync::Mutex::new(0));
        let count = said.clone();
        harness.state_mut().notifier = Arc::new(move |_| *count.lock().unwrap() += 1);
        harness.state_mut().set_output(dir.join("Songs/Chosen"));

        // Songs that were left waiting elsewhere start here.
        harness.state_mut().level = Level::Advanced;
        harness.state().queue.add(vec![dir.clone()], Place::Chosen);
        wait(&mut harness, |app| app.queue.entries.len() == 12);
        assert!(harness.state().unfinished() && idle(harness.state()));
        harness.state_mut().level = Level::Easy;
        wait(&mut harness, |app| app.queue.entries.iter().any(|e| e.state == State::Done));
        harness.get_by_label("Stop").click();
        harness.run_steps(3);
        assert!(!harness.state().unfinished());
        // Only what was already being made gets finished.
        std::thread::sleep(Duration::from_secs(2));
        harness.run_steps(3);
        assert!(std::fs::read_dir(dir.join("Songs/Unsorted")).unwrap().count() < 12);
        assert_eq!(*said.lock().unwrap(), 0, "whoever stopped it knows");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn goes_on_where_it_stopped() {
        use crate::queue::tests::fake_downloader;
        let dir = scratch("resume");
        let songs = dir.join("Songs");
        write_song(&dir.join("Band - Alone.ogg"));
        std::fs::write(dir.join("fixed"), "").unwrap();
        // Without a window, nothing gets made.
        let mut first = Queue::with_downloader(fake_downloader(&dir), || {});
        first.add_link("https://example.com/playlist", Place::Sorted(songs.clone()));
        first.add_link("https://example.com/other", Place::Sorted(songs.clone()));
        let one = first.unfinished();
        assert_eq!(one.lines().count(), 2, "{one}");
        first.add(vec![dir.join("Band - Alone.ogg")], Place::Sorted(songs.clone()));
        let start = Instant::now();
        while first.entries.len() < 4 || first.downloading() {
            assert!(start.elapsed() < Duration::from_secs(20));
            first.update(None);
            std::thread::sleep(Duration::from_millis(10));
        }
        let lines = first.unfinished();
        assert_eq!(lines.lines().count(), 4, "{lines}");
        drop(first);
        let mut harness = window(&songs.join("Chosen"));
        harness.state_mut().level = Level::Easy;
        let ctx = harness.ctx.clone();
        harness.state_mut().queue = Queue::with_downloader(fake_downloader(&dir), move || ctx.request_repaint());
        harness.state_mut().queue.resume(&lines);
        wait(&mut harness, |app| app.queue.entries.len() == 4 && idle(app));
        assert!(songs.join("Pop_Punk/Band - Song 3").is_dir() && songs.join("Unsorted/Band - Alone").is_dir());
        assert_eq!(harness.state().queue.unfinished(), "");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn offers_updates() {
        let mut harness = Harness::builder().with_size(vec2(720.0, 480.0)).build_eframe(|cc| simple(cc));
        let release = |version: &str| stepmaker::update::Release {
            version: version.parse().unwrap(),
            page: "https://example.com".into(),
            url: String::new(),
            sha256: String::new(),
        };
        let all = ["99.1.0-alpha.2", "99.0.0", "0.9.0", "0.1.0-alpha.1"].map(release).to_vec();
        harness.state_mut().songs_folder = "/tmp/Songs".into();
        for (level, name) in LEVELS {
            let app = harness.state_mut();
            app.level = level;
            app.news.tests = Some(false);
            app.news.take(Ok(all.clone()));
            harness.run_steps(3);
            harness.get_by_label("Version 99.0.0 is out");
            shot(&mut harness, &format!("update-{name}"));
        }
        // This test isn't an installed copy, so it can only point to the page.
        assert!(harness.query_by_label("Update").is_none());

        harness.get_by_label("Versions…").click();
        harness.run_steps(3);
        shot(&mut harness, "versions");
        harness.get_by_label("Tell me about test versions too").click();
        harness.run_steps(3);
        harness.get_by_label("Version 99.1.0-alpha.2 is out");
        assert_eq!(harness.state().news.tests, Some(true));
        harness.state_mut().news.take(Err("no internet".into()));
        harness.run_steps(3);
        harness.get_by_label("Couldn't check: no internet");
        harness.state_mut().news.open = false;

        harness.state_mut().news.bar = Bar::Failed(release("99.0.0"), "no internet".into());
        harness.run_steps(3);
        harness.get_by_label("Couldn't update: no internet");
        harness.get_by_label("Later").click();
        harness.run_steps(3);
        assert!(harness.query_by_label("Later").is_none());
    }

    #[test]
    fn share_a_mix_and_add_it_again() {
        let dir = scratch("share");
        // Songs that sound different, so they can't be mixed up.
        for (name, first) in [("One", 300.0f32), ("Two", 470.0)] {
            let tone = |i: usize| {
                let (beat, t) = (i / 11_025, (i % 11_025) as f32 / 44_100.0);
                let pitch = first * 2f32.powf(((beat * beat * 7 + beat * first as usize) % 24) as f32 / 12.0);
                0.5 * (t * pitch * std::f32::consts::TAU).sin() * (-t * 8.0).exp()
            };
            let left: Vec<f32> = (0..44_100 * 30).map(tone).collect();
            let audio = stepmaker::Audio { rate: 44_100, right: left.clone(), left };
            audio.write_ogg(&dir.join(format!("Some Band - {name}.ogg"))).unwrap();
        }
        let mut harness = window(&dir.join("Songs/Party"));
        let music = [dir.join("Some Band - One.ogg"), dir.join("Some Band - Two.ogg")];
        harness.state_mut().queue.add(music.to_vec(), Place::Chosen);
        wait(&mut harness, |app| app.queue.entries.len() == 2 && idle(app));
        harness.run_steps(3);

        harness.get_by_label("Share…").click();
        harness.run_steps(3);
        shot(&mut harness, "share-choose");
        harness.get_by_label("Save 2 songs…");
        harness.get_by_label("Some Band - Two").click();
        harness.run_steps(3);
        harness.get_by_label("Save 1 song…");
        harness.get_by_label("Some Band - Two").click();
        harness.run_steps(2);
        let file = dir.join("Party");
        let ctx = harness.ctx.clone();
        let Some(ShareWindow::Save(save)) = &mut harness.state_mut().share else { panic!("no window") };
        save.save(&ctx, file);
        wait(&mut harness, |app| !app.share.as_ref().unwrap().busy());
        // The window hears about it when it's drawn.
        harness.run_steps(3);
        shot(&mut harness, "share-saved");
        harness.get_by_label("Close").click();
        harness.run_steps(3);
        assert!(harness.state().share.is_none());

        // Somebody else gets it, with only one of the songs.
        let file = dir.join("Party.steppack");
        harness.state_mut().set_output(dir.join("Theirs/Mine"));
        harness.state_mut().take_files(vec![file.clone()]);
        harness.run_steps(3);
        shot(&mut harness, "add-empty");
        harness.get_by_label("Find it in my music folder…");
        let Some(ShareWindow::Add(add)) = &mut harness.state_mut().share else { panic!("no window") };
        add.look_in(&ctx, vec![music[0].clone()]);
        wait(&mut harness, |app| !app.share.as_ref().unwrap().busy());
        harness.run_steps(3);
        shot(&mut harness, "add-half");
        harness.get_by_label("1 song added. Restart the game to see new songs.");
        harness.get_by_label("Some Band - Two: music not found");
        let Some(ShareWindow::Add(add)) = &mut harness.state_mut().share else { panic!("no window") };
        add.look_in(&ctx, vec![dir.clone()]);
        wait(&mut harness, |app| !app.share.as_ref().unwrap().busy());
        harness.run_steps(3);
        shot(&mut harness, "add-done");
        for name in ["One", "Two"] {
            let steps = |mix: &str| std::fs::read(dir.join(format!("{mix}/Party/Some Band - {name}/song.sm"))).unwrap();
            assert_eq!(steps("Theirs"), steps("Songs"));
        }
        harness.get_by_label("Close").click();
        harness.run_steps(3);

        // Again, there's nothing left to do. And what isn't a pack is turned down.
        harness.state_mut().take_files(vec![file.clone()]);
        harness.run_steps(3);
        harness.get_by_label("2 songs you already have");
        assert!(harness.query_by_label("Find it in my music folder…").is_none());
        harness.get_by_label("Close").click();
        harness.run_steps(3);
        std::fs::write(&file, "something else").unwrap();
        harness.state_mut().take_files(vec![file]);
        harness.run_steps(3);
        shot(&mut harness, "add-broken");
        harness.get_by_label("Can't open that");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn paste_a_link() {
        let dir = std::env::temp_dir().join(format!("stepmaker-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut harness = Harness::builder().with_size(vec2(720.0, 480.0)).build_eframe(|cc| simple(cc));
        let ctx = harness.ctx.clone();
        let downloader = crate::queue::tests::fake_downloader(&dir);
        harness.state_mut().queue = Queue::with_downloader(downloader, move || ctx.request_repaint());
        harness.state_mut().set_output(dir.join("Songs/Web"));
        harness.state_mut().link = "https://example.com/playlist".into();
        harness.run_steps(3);
        shot(&mut harness, "link-pasted");
        harness.get_by_label("Get").click();
        harness.run_steps(2);
        assert!(harness.state().link.is_empty());
        wait(&mut harness, |app| app.queue.entries.len() == 3 && app.queue.entries.iter().all(|e| !e.busy()));
        shot(&mut harness, "link-done");
        assert!(dir.join("Songs/Web/Band - Song 1/song.sm").exists());
        assert!(dir.join("Songs/Web/Band - Song 3/song.sm").exists());

        // What failed can be tried again from the advanced view.
        std::fs::write(dir.join("fixed"), "").unwrap();
        let failed = harness.state().queue.entries[1].id;
        harness.state_mut().level = Level::Advanced;
        harness.state_mut().selected = Some(failed);
        harness.run_steps(3);
        shot(&mut harness, "link-failed");
        harness.get_by_label("Try again").click();
        harness.run_steps(2);
        wait(&mut harness, |app| app.queue.entries.iter().all(|e| !e.busy()));
        assert_eq!(harness.state().queue.entries[1].state, State::Ready);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn replaces_songs_when_asked() {
        let dir = std::env::temp_dir().join(format!("stepmaker-replace-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["One", "Two", "Three"] {
            write_song(&dir.join(format!("Some Band - {name}.ogg")));
        }
        let pack = dir.join("Songs/Replaced");
        let start = || {
            let mut harness = Harness::builder().with_size(vec2(860.0, 600.0)).build_eframe(|cc| simple(cc));
            harness.state_mut().set_output(pack.clone());
            harness
        };
        let idle = |app: &App| app.queue.entries.len() == 3 && app.queue.entries.iter().all(|e| !e.busy());
        let mut harness = start();
        harness.state_mut().queue.add(vec![dir.clone()], Place::Chosen);
        wait(&mut harness, idle);

        // Pretend one is from an earlier version, and another was edited.
        let sm = |name: &str| pack.join(format!("Some Band - {name}/song.sm"));
        let marker = sm("One").with_file_name("stepmaker.json");
        let text = std::fs::read_to_string(&marker).unwrap();
        std::fs::write(&marker, text.replace(env!("CARGO_PKG_VERSION"), "1.0.0")).unwrap();
        std::fs::write(sm("Two"), "#TITLE:Mine;").unwrap();

        let mut harness = start();
        harness.state_mut().queue.add(vec![dir.clone()], Place::Chosen);
        wait(&mut harness, idle);
        shot(&mut harness, "replace");
        harness.get_by_label("Replace 2 existing songs").click();
        harness.run_steps(2);
        wait(&mut harness, idle);
        let done = harness.state().queue.entries.iter().filter(|e| e.state == State::Done).count();
        assert_eq!((done, std::fs::read_to_string(sm("Two")).unwrap().as_str()), (2, "#TITLE:Mine;"));

        std::fs::write(&marker, text.replace(env!("CARGO_PKG_VERSION"), "1.0.0")).unwrap();
        let mut harness = start();
        harness.state_mut().level = Level::Advanced;
        harness.run_steps(3);
        harness.get_by_label("Update mix…").click();
        harness.run_steps(5);
        shot(&mut harness, "update");
        harness.get_by_label("Update 1 song").click();
        harness.run_steps(3);
        assert_eq!(harness.state().queue.entries.len(), 1);
        wait(&mut harness, |app| app.queue.entries[0].state == State::Done);
        assert!(std::fs::read_to_string(&marker).unwrap().contains(env!("CARGO_PKG_VERSION")));
        let _ = std::fs::remove_dir_all(backups().unwrap().join("Replaced"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn simple_view_makes_songs_at_once() {
        let dir = std::env::temp_dir().join(format!("stepmaker-simple-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["One", "Two"] {
            write_song(&dir.join(format!("Some Band - {name}.ogg")));
        }
        std::fs::write(dir.join("Some Band - Not Music.mp3"), "nope").unwrap();
        let mut harness = Harness::builder().with_size(vec2(720.0, 480.0)).build_eframe(|cc| simple(cc));
        harness.state_mut().set_output(dir.join("Songs/Party"));
        harness.run_steps(3);
        shot(&mut harness, "simple-empty");
        harness.state_mut().queue.add(vec![dir.clone()], Place::Chosen);
        wait(&mut harness, |app| app.queue.entries.len() == 3 && app.queue.entries.iter().all(|e| !e.busy()));
        shot(&mut harness, "simple-done");
        harness.get_by_label("All done");
        for name in ["One", "Two"] {
            assert!(dir.join(format!("Songs/Party/Some Band - {name}/song.sm")).exists());
        }

        // Picking the game's Songs folder itself must not scatter songs in it.
        harness.state_mut().set_output(dir.join("Songs"));
        assert_eq!(harness.state().pack(), Some(dir.join("Songs/Party")));

        // Songs added in the advanced view wait to be told.
        harness.get_by_label("Advanced").click();
        harness.run_steps(3);
        write_song(&dir.join("Three.ogg"));
        harness.state_mut().queue.add(vec![dir.join("Three.ogg")], Place::Chosen);
        wait(&mut harness, |app| app.queue.entries.len() == 4);
        assert_eq!(harness.state().queue.entries[3].state, State::Ready);
        harness.get_by_label("Simple").click();
        harness.run_steps(3);
        harness.get_by_label("Make 1 waiting").click();
        harness.run_steps(2);
        wait(&mut harness, |app| app.queue.entries.iter().all(|e| !e.busy()));
        assert!(dir.join("Songs/Party/Three/song.sm").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
