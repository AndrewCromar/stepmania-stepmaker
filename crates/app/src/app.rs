//! The window: mixes, the songs in one, and what can be done with them.

use crate::dialogs::{Dialog, Question};
use crate::library::{Have, Library, only_ours};
use crate::look::{
    AMBER, BAR, GREEN, RED, Row, SOFT_GREEN, TALL, WEAK, dress, green, on_the_right, open, progress, red, songs,
    text_field,
};
use crate::maker::{self, Defaults, Extra, NAME, Settings, Source};
use crate::news::News;
use crate::notify::{self, Notifier, Watch};
use crate::queue::{Entry, NEW_MIX, Queue, State, UNSORTED};
use crate::repos::Repos;
use crate::share::Share;
use eframe::egui::{self, Align, Button, Color32, Key, Layout, RichText, ScrollArea};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use stepmaker::pack::{EXTENSION, Pack};
use stepmaker::repo::{Item, Listing, Repo};
use stepmaker::{Existing, Shelved, edit};
use stepmaker::{TRIES, file_name, is_audio, is_link};

/// What's being looked at.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum View {
    #[default]
    Nothing,
    Mix(PathBuf),
    Repo(Repo, String),
}

/// Something that's picked in the list.
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    /// A finished song, by its folder.
    Song(PathBuf),
    /// One that's being worked on.
    Entry(usize),
    /// One in a repository, by its path there.
    Item(String),
}

/// What came out of a file dialog.
pub enum Picked {
    Files(Vec<PathBuf>),
    SongsFolder(Option<PathBuf>),
    Music(usize, PathBuf),
    Share(Vec<PathBuf>, PathBuf),
}

/// A song's details while somebody changes them.
struct Editor {
    folder: PathBuf,
    /// As it is now, and as they want it.
    was: (Source, Settings),
    now: (Source, Settings),
    problem: Option<String>,
}

pub struct App {
    pub queue: Queue,
    pub library: Library,
    pub repos: Repos,
    pub news: News,
    pub extra: Extra,
    pub songs_folder: PathBuf,
    /// Did looking for it lead nowhere?
    pub not_found: bool,
    pub view: View,
    pub picked: Vec<Pick>,
    /// Where a whole range being picked starts.
    anchor: Option<Pick>,
    editor: Option<Editor>,
    /// The name of a mix while somebody changes it, and which mix that is.
    naming: Option<(PathBuf, String)>,
    pub dialog: Option<Dialog>,
    picking: Option<Receiver<Picked>>,
    /// Tell people when their songs are done?
    pub tell: bool,
    pub defaults: Defaults,
    watch: Watch,
    pub notifier: Arc<Notifier>,
    /// Which songs in repositories are there already, by where they're from.
    haves: HashMap<String, Have>,
    /// What to go on with once everything is known.
    unfinished: Option<String>,
}

/// A line in the list of songs.
struct Line {
    pick: Pick,
    title: String,
    artist: String,
    status: String,
    color: Color32,
    name_color: Option<Color32>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext, files: Vec<PathBuf>) -> App {
        dress(&cc.egui_ctx);
        let load = |key: &str| cc.storage.and_then(|s| s.get_string(key)).filter(|v| !v.is_empty());
        let ctx = cc.egui_ctx.clone();
        let mut news = News::new(load("test versions").map(|v| v == "yes"));
        news.check(&ctx);
        let mut repos = Repos::new(load("repos").as_deref());
        repos.refresh(&ctx);
        let wake = ctx.clone();
        let songs_folder = load("songs folder").map(PathBuf::from).or_else(|| maker::find_folder(false));
        let mut app = App {
            queue: Queue::new(move || wake.request_repaint()),
            library: Library::new(&ctx),
            repos,
            news,
            extra: Extra::new(&ctx),
            songs_folder: songs_folder.unwrap_or_default(),
            not_found: false,
            view: View::Nothing,
            picked: vec![],
            anchor: None,
            editor: None,
            naming: None,
            dialog: None,
            picking: None,
            tell: load("tell").is_none_or(|v| v == "yes"),
            defaults: Defaults::load(load),
            watch: Watch::default(),
            notifier: Arc::new(notify::show),
            haves: HashMap::new(),
            unfinished: load("unfinished"),
        };
        if app.has_folder() {
            app.library.look_at_all(&app.songs_folder);
            if let Some(mix) = load("mix") {
                let mix = app.songs_folder.join(file_name(&mix));
                app.view = if mix.is_dir() { View::Mix(mix) } else { View::Nothing };
            }
        }
        if !files.is_empty() {
            app.dialog = Some(Dialog::add(app.goal(), files));
        }
        app
    }

    pub fn has_folder(&self) -> bool {
        !self.songs_folder.as_os_str().is_empty()
    }

    /// The mix new songs go in, unless somebody says otherwise.
    fn goal(&self) -> PathBuf {
        match &self.view {
            View::Mix(mix) => mix.clone(),
            _ => self.songs_folder.join(UNSORTED),
        }
    }

    pub fn set_songs_folder(&mut self, folder: PathBuf) {
        self.not_found = false;
        if folder != self.songs_folder {
            (self.songs_folder, self.view) = (folder, View::Nothing);
            self.library.look_at_all(&self.songs_folder);
        }
    }

    /// Dialogs run on their own thread so the window keeps responding.
    pub fn pick(&mut self, ctx: &egui::Context, dialog: impl FnOnce() -> Option<Picked> + Send + 'static) {
        let (send, receive) = channel();
        self.picking = Some(receive);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if let Some(picked) = dialog() {
                let _ = send.send(picked);
            }
            drop(send);
            ctx.request_repaint();
        });
    }

    pub fn is_picking(&self) -> bool {
        self.picking.is_some()
    }

    /// Show a mix. Doing that again goes from its songs back to the mix itself.
    pub fn look_at(&mut self, view: View) {
        self.picked.clear();
        if self.view != view {
            self.view = view;
            (self.anchor, self.editor, self.naming) = (None, None, None);
        }
    }

    /// Take in everything that happened in the background.
    fn take_news(&mut self, ctx: &egui::Context) {
        let ready = self.extra.ready();
        self.queue.hold(!ready);
        let defaults = self.defaults.clone();
        self.queue.update(|settings| defaults.apply(settings));
        for (from, to) in std::mem::take(&mut self.queue.renamed) {
            if self.view == View::Mix(from) {
                self.look_at(View::Mix(to));
            }
        }
        let mut changed = std::mem::take(&mut self.queue.changed);
        changed.sort();
        changed.dedup();
        for mix in changed {
            if self.editor.as_ref().is_some_and(|e| e.folder.starts_with(&mix)) {
                self.editor = None;
            }
            self.library.look_at(&mix);
        }
        let looked = self.library.update();
        if looked {
            self.queue.know(self.library.links());
            if self.view == View::Nothing {
                self.view = self.library.mixes.first().map_or(View::Nothing, |m| View::Mix(m.folder.clone()));
            }
        }
        if self.repos.update() | looked {
            self.compare();
        }
        // A song from a repository needs to know what's in there.
        let known = self.repos.all.iter().all(|s| !s.looking);
        if (self.library.loaded && known)
            && let Some(lines) = self.unfinished.take()
        {
            self.queue.resume(&lines, &self.repos.listings());
        }
        self.news.update(ctx);
        match self.picking.as_ref().map(Receiver::try_recv) {
            None | Some(Err(TryRecvError::Empty)) => {}
            Some(result) => {
                self.picking = None;
                if let Ok(picked) = result {
                    self.take_picked(ctx, picked);
                }
            }
        }
        self.tidy();
    }

    fn take_picked(&mut self, ctx: &egui::Context, picked: Picked) {
        match picked {
            Picked::Files(files) => match &mut self.dialog {
                Some(Dialog::Add { files: list, .. }) => list.extend(files),
                _ => self.dialog = Some(Dialog::add(self.goal(), files)),
            },
            Picked::SongsFolder(Some(folder)) => self.set_songs_folder(folder),
            Picked::SongsFolder(None) => self.not_found = true,
            Picked::Music(id, file) => self.queue.give(id, file),
            Picked::Share(folders, to) => self.dialog = Some(Dialog::Share(Share::new(ctx, folders, to))),
        }
    }

    /// See which songs in repositories are there already.
    fn compare(&mut self) {
        self.haves.clear();
        for listing in self.repos.listings() {
            for item in &listing.items {
                self.haves.insert(listing.origin(item), self.library.have(&listing, item));
            }
        }
    }

    fn have(&self, listing: &Listing, item: &Item) -> &Have {
        self.haves.get(&listing.origin(item)).unwrap_or(&Have::No)
    }

    /// Forget about picked things that are gone, and follow songs that got finished.
    fn tidy(&mut self) {
        for pick in &mut self.picked {
            if let Pick::Entry(id) = pick
                && let Some(folder) = self.queue.entry(*id).and_then(Entry::folder)
                && matches!(&self.view, View::Mix(mix) if folder.parent() == Some(mix))
                && self.library.song(folder).is_some()
            {
                *pick = Pick::Song(folder.to_path_buf());
            }
        }
        let (library, queue) = (&self.library, &self.queue);
        self.picked.retain(|pick| match pick {
            Pick::Song(folder) => library.song(folder).is_some(),
            Pick::Entry(id) => queue.entry(*id).is_some(),
            Pick::Item(_) => true,
        });
    }

    /// Every mix there is, with how many songs it has.
    fn mixes(&self) -> Vec<(PathBuf, String, usize)> {
        let mut mixes: Vec<(PathBuf, String, usize)> =
            self.library.mixes.iter().map(|m| (m.folder.clone(), m.name.clone(), m.songs.len())).collect();
        let coming = self.queue.entries.iter().filter(|e| e.unfinished() || e.failed()).map(|e| &e.mix);
        let shown = if let View::Mix(mix) = &self.view { Some(mix) } else { None };
        for mix in coming.chain(shown) {
            if !mixes.iter().any(|m| m.0 == *mix) {
                mixes.push((mix.clone(), name_of(mix), 0));
            }
        }
        mixes.sort_by_key(|m| m.1.to_lowercase());
        mixes
    }

    fn title_bar(&mut self, ui: &mut egui::Ui) {
        let frame = egui::Frame::new().fill(BAR).inner_margin(egui::Margin::symmetric(16, 10));
        egui::Panel::top("title").frame(frame).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(NAME).heading().strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Settings").clicked() {
                        self.dialog = Some(Dialog::settings());
                    }
                });
            });
        });
    }

    /// Only there when there's something in it.
    fn bottom_bar(&mut self, ui: &mut egui::Ui) {
        // Songs that only wait for something else aren't being worked on.
        let (working, held) =
            (self.queue.entries.iter().any(Entry::busy), self.queue.entries.iter().any(|e| e.state == State::Ready));
        let extra = self.extra.has_bar(held);
        if !working && !extra && !self.news.has_update() {
            return;
        }
        let frame = egui::Frame::new().fill(BAR).inner_margin(egui::Margin::symmetric(16, 10));
        egui::Panel::bottom("bottom").frame(frame).show(ui, |ui| {
            on_the_right(ui, |ui| {
                if self.news.has_update() && ui.add(green("Update available")).clicked() {
                    self.dialog = Some(Dialog::versions());
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    if extra {
                        ui.scope(|ui| {
                            if working {
                                ui.set_max_width(ui.available_width() / 2.0);
                            }
                            self.extra.bar(ui, held);
                        });
                    }
                    let sum = self.queue.sum();
                    if working && progress(ui, sum.done, &format!("{} of {}", sum.settled, sum.all)) {
                        self.queue.stop();
                    }
                });
            });
        });
    }

    /// Mixes, and below them the ones in repositories.
    fn left(&mut self, ui: &mut egui::Ui) {
        let heading = |ui: &mut egui::Ui, text: &str, hint: &str| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(text).small().color(WEAK));
                let add = |ui: &mut egui::Ui| {
                    let button = ui.add(Button::new("+").min_size(egui::vec2(28.0, 20.0))).on_hover_text(hint);
                    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, hint));
                    button.clicked()
                };
                ui.with_layout(Layout::right_to_left(Align::Center), add).inner
            })
            .inner
        };
        let faded = !self.picked.is_empty();
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            if heading(ui, "MY MIXES", "New mix") && self.has_folder() {
                self.dialog = Some(Dialog::NewMix(String::new()));
            }
            for (folder, name, count) in self.mixes() {
                let view = View::Mix(folder);
                let (picked, status) = (self.view == view, count.to_string());
                if (Row { name: &name, status: &status, picked, faded, ..Row::default() }).show(ui).clicked() {
                    self.look_at(view);
                }
            }
            ui.add_space(6.0);
            ui.separator();
            if heading(ui, "REPOS", "Add a repo") {
                self.dialog = Some(Dialog::AddRepo(String::new(), None));
            }
            let mut go = None;
            for source in &self.repos.all {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Label::new(RichText::new(source.repo.name()).small().color(Color32::from_gray(196)))
                            .truncate(),
                    )
                    .on_hover_text(source.repo.id());
                    if source.looking && source.listing.is_none() {
                        ui.add(egui::Spinner::new().size(12.0));
                    }
                });
                if let (Some(why), None) = (&source.problem, &source.listing) {
                    ui.label(RichText::new(why).small().color(RED));
                }
                let Some(listing) = &source.listing else { continue };
                for mix in listing.mixes() {
                    let items = || listing.items.iter().filter(|i| i.mix == mix);
                    let all = items().count();
                    let there = items().filter(|i| *self.have(listing, i) != Have::No).count();
                    let (status, color, name_color) = if there == all {
                        ("added".into(), Some(GREEN), Some(SOFT_GREEN))
                    } else if there > 0 {
                        (format!("{there} of {all}"), None, None)
                    } else {
                        (all.to_string(), None, None)
                    };
                    let view = View::Repo(source.repo.clone(), mix.to_string());
                    let picked = self.view == view;
                    let row = Row { name: mix, status: &status, picked, faded, color, name_color, ..Row::default() };
                    if ui.push_id(source.repo.id(), |ui| row.show(ui)).inner.clicked() {
                        go = Some(view);
                    }
                }
            }
            if let Some(view) = go {
                self.look_at(view);
            }
        });
    }

    /// The songs in a mix, with the ones that aren't finished first.
    fn lines_of_mix(&self, mix: &Path) -> Vec<Line> {
        let songs = self.library.mix(mix).map(|m| m.songs.as_slice()).unwrap_or_default();
        let about: HashMap<&Path, &Entry> = self.queue.entries.iter().filter_map(|e| Some((e.folder()?, e))).collect();
        let finished =
            |e: &Entry| e.folder().is_some_and(|f| f.parent() == Some(mix) && self.library.song(f).is_some());
        let mut lines = vec![];
        for entry in self.queue.entries.iter().filter(|e| e.mix == mix && !finished(e)) {
            let (status, color) = status(entry);
            let tags = &entry.source.tags;
            let title = if tags.title.is_empty() { "…".into() } else { tags.title.clone() };
            let artist = tags.artist.clone();
            lines.push(Line { pick: Pick::Entry(entry.id), title, artist, status, color, name_color: None });
        }
        let unfinished = lines.len();
        for song in songs {
            let entry = about.get(song.folder.as_path()).filter(|e| e.unfinished() || e.failed());
            let (status, color) = entry.map_or((String::new(), WEAK), |e| status(e));
            let title = if song.title.is_empty() { name_of(&song.folder) } else { song.title.clone() };
            let (pick, artist) = (Pick::Song(song.folder.clone()), song.artist.clone());
            lines.push(Line { pick, title, artist, status, color, name_color: None });
        }
        lines[unfinished..].sort_by_cached_key(by_title);
        lines
    }

    fn lines_of_repo(&self, listing: &Listing, mix: &str) -> Vec<Line> {
        let line = |item: &Item| {
            let origin = listing.origin(item);
            let (artist, title) = split(item);
            let have = self.have(listing, item);
            let entry = self.queue.entries.iter().find(|e| e.is_from(&origin) && (e.unfinished() || e.failed()));
            let (status, color) = match (entry, have) {
                (Some(entry), _) => status(entry),
                (_, Have::No) => (String::new(), WEAK),
                (_, Have::Older(_)) => ("update".into(), AMBER),
                (_, Have::Yes(folder)) => {
                    let place = folder.parent().map(name_of).unwrap_or_default();
                    (if place == item.mix { "added".into() } else { format!("in {place}") }, GREEN)
                }
            };
            let name_color = (*have != Have::No).then_some(SOFT_GREEN);
            let (title, artist) = (title.into(), artist.into());
            Line { pick: Pick::Item(item.path.clone()), title, artist, status, color, name_color }
        };
        let mut lines: Vec<Line> = listing.items.iter().filter(|i| i.mix == mix).map(line).collect();
        lines.sort_by_cached_key(by_title);
        lines
    }

    fn middle(&mut self, ui: &mut egui::Ui) {
        if !self.has_folder() {
            self.ask_for_folder(ui);
            return;
        }
        let (name, lines) = match &self.view {
            View::Nothing => {
                if self.library.loaded {
                    ui.add_space(ui.available_height() * 0.4);
                    ui.vertical_centered(|ui| {
                        if ui.add(green("New mix")).clicked() {
                            self.dialog = Some(Dialog::NewMix(String::new()));
                        }
                    });
                }
                return;
            }
            View::Mix(mix) => (name_of(mix), self.lines_of_mix(mix)),
            View::Repo(repo, mix) => {
                let listing = self.repos.find(repo).and_then(|s| s.listing.clone());
                let lines = listing.map(|l| self.lines_of_repo(&l, mix)).unwrap_or_default();
                (mix.clone(), lines)
            }
        };
        ui.horizontal(|ui| {
            ui.set_min_height(30.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let View::Mix(mix) = &self.view
                    && ui.add(green("Add songs")).clicked()
                {
                    self.dialog = Some(Dialog::add(mix.clone(), vec![]));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(&name).heading()).truncate());
                });
            });
        });
        if let (View::Mix(_), Some(hint)) = (&self.view, maker::hint(&self.songs_folder)) {
            ui.colored_label(AMBER, hint);
        }
        let mut clicked = None;
        ScrollArea::vertical().id_salt(&name).auto_shrink(false).show_rows(ui, TALL, lines.len(), |ui, shown| {
            for line in &lines[shown] {
                let row = Row {
                    name: &line.title,
                    // So that every line is as tall.
                    below: if line.artist.is_empty() { " " } else { &line.artist },
                    status: &line.status,
                    picked: self.picked.contains(&line.pick),
                    faded: false,
                    color: Some(line.color),
                    name_color: line.name_color,
                };
                if row.show(ui).clicked() {
                    clicked = Some(line.pick.clone());
                }
            }
        });
        let keys = ui.input(|i| i.modifiers);
        if let Some(pick) = clicked {
            self.take_click(pick, keys, &lines);
        } else if self.dialog.is_none() && ui.ctx().memory(|m| m.focused().is_none()) {
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::A)) {
                self.picked = lines.iter().map(|l| l.pick.clone()).collect();
            }
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                self.picked.clear();
            }
            if ui.input(|i| i.key_pressed(Key::Delete)) {
                self.ask_to_delete();
            }
        }
    }

    fn take_click(&mut self, pick: Pick, keys: egui::Modifiers, lines: &[Line]) {
        let place = |p: &Pick| lines.iter().position(|l| l.pick == *p);
        if keys.shift
            && let Some(from) = self.anchor.as_ref().and_then(place)
            && let Some(to) = place(&pick)
        {
            self.picked = lines[from.min(to)..=from.max(to)].iter().map(|l| l.pick.clone()).collect();
            return;
        }
        if !keys.command {
            // Clicking it again goes back to the mix.
            let again = self.picked == [pick.clone()];
            self.picked.clear();
            if !again {
                self.picked.push(pick.clone());
            }
        } else if self.picked.contains(&pick) {
            self.picked.retain(|p| *p != pick);
        } else {
            self.picked.push(pick.clone());
        }
        self.anchor = Some(pick);
    }

    fn ask_for_folder(&mut self, ui: &mut egui::Ui) {
        ui.add_space(ui.available_height() * 0.35);
        ui.vertical_centered(|ui| {
            ui.heading(if self.not_found { maker::NOT_FOUND } else { maker::SONGS_FOLDER });
            ui.add_space(6.0);
            self.folder_buttons(ui);
        });
    }

    pub fn folder_buttons(&mut self, ui: &mut egui::Ui) {
        let free = self.picking.is_none() && !self.queue.working();
        if ui.add_enabled(free, Button::new("Find it")).clicked() {
            self.pick(ui.ctx(), || Some(Picked::SongsFolder(maker::find_folder(true))));
        }
        if ui.add_enabled(free, Button::new("Choose…")).clicked() {
            self.pick(ui.ctx(), || rfd::FileDialog::new().pick_folder().map(|f| Picked::SongsFolder(Some(f))));
        }
    }

    fn right(&mut self, ui: &mut egui::Ui) {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| match (self.view.clone(), &self.picked[..]) {
            (View::Nothing, _) => {}
            (View::Mix(mix), []) => self.mix_options(ui, &mix),
            (View::Mix(_), [Pick::Song(folder)]) => self.song_options(ui, &folder.clone()),
            (View::Mix(_), [Pick::Entry(id)]) => self.entry_options(ui, *id),
            (View::Mix(_), _) => self.many_options(ui),
            (View::Repo(repo, mix), _) => self.repo_options(ui, &repo, &mix),
        });
    }

    fn mix_options(&mut self, ui: &mut egui::Ui, mix: &Path) {
        let name = name_of(mix);
        ui.heading(&name);
        let busy = self.queue.busy_in(mix);
        let ours = self.library.mix(mix).is_none_or(|m| m.ours);
        if ours && mix.is_dir() && name != NEW_MIX {
            if self.naming.as_ref().is_none_or(|n| n.0 != mix) {
                self.naming = Some((mix.to_path_buf(), name.clone()));
            }
            let (_, text) = self.naming.as_mut().unwrap();
            let done = ui.add_enabled_ui(!busy, |ui| text_field(ui, "Name", text)).inner.lost_focus();
            if done {
                let wanted = text.trim().to_string();
                self.rename(mix, &wanted);
            }
        }
        let found = self.library.mix(mix).map(|m| m.songs.clone()).unwrap_or_default();
        let old: Vec<PathBuf> =
            found.iter().filter(|s| s.existing == Existing::Older).map(|s| s.folder.clone()).collect();
        let text = format!("Update {} old {}", old.len(), if old.len() == 1 { "song" } else { "songs" });
        if !old.is_empty() && ui.add_enabled(!busy, green(&text)).clicked() {
            self.dialog = Some(Dialog::Ask(Question::Update(old)));
        }
        let failed: Vec<usize> =
            self.queue.entries.iter().filter(|e| e.failed() && e.mix == mix).map(|e| e.id).collect();
        ui.horizontal_wrapped(|ui| {
            if !failed.is_empty() && ui.button("Try failed again").clicked() {
                failed.into_iter().for_each(|id| self.queue.retry(id));
            }
            let ours = || found.iter().filter(|s| s.existing != Existing::NotOurs);
            if ours().next().is_some() && ui.button("Share…").clicked() {
                self.share(ui.ctx(), ours().map(|s| s.folder.clone()).collect(), true);
            }
            if mix.is_dir() && ui.button("Open folder").clicked() {
                open(mix);
            }
            self.extra.mix(ui, mix);
        });
        if ours && mix.is_dir() {
            ui.separator();
            if ui.add_enabled(!busy, red("Delete mix")).clicked() {
                self.dialog = Some(Dialog::Ask(Question::DeleteMix(mix.to_path_buf())));
            }
        }
    }

    fn rename(&mut self, mix: &Path, name: &str) {
        self.naming = None;
        let to = self.songs_folder.join(name);
        let old = name_of(mix);
        let taken = to.exists() && old.to_lowercase() != name.to_lowercase();
        if name == old || !is_name(name) || taken || self.queue.busy_in(mix) || !only_ours(mix) {
            return;
        }
        if std::fs::rename(mix, &to).is_ok() {
            self.queue.rename(mix, &to);
            maker::tell_game(&to);
            self.library.look_at(mix);
            self.library.look_at(&to);
            self.look_at(View::Mix(to));
        }
    }

    fn song_options(&mut self, ui: &mut egui::Ui, folder: &Path) {
        let Some(song) = self.library.song(folder).cloned() else { return };
        let entry = self.queue.entries.iter().find(|e| e.folder() == Some(folder) && (e.unfinished() || e.failed()));
        if let Some(id) = entry.filter(|e| e.unfinished()).map(|e| e.id) {
            self.entry_options(ui, id);
            return;
        }
        heading(ui, &if song.title.is_empty() { name_of(folder) } else { song.title.clone() }, &song.artist);
        if let Some(State::Failed(why)) = entry.map(|e| &e.state) {
            ui.colored_label(RED, why);
        }
        let made = self.queue.entries.iter().filter(|e| e.folder() == Some(folder)).find_map(|e| e.made.as_ref());
        for missing in made.iter().flat_map(|m| &m.missing) {
            ui.colored_label(AMBER, missing);
        }
        if song.existing == Existing::NotOurs {
            if ui.button("Open folder").clicked() {
                open(folder);
            }
            return;
        }
        if self.editor.as_ref().is_none_or(|e| e.folder != folder) {
            self.editor = match maker::reopen(folder) {
                Ok(was) => Some(Editor { folder: folder.into(), now: was.clone(), was, problem: None }),
                Err(why) => {
                    ui.colored_label(RED, format!("{why:#}"));
                    None
                }
            };
        }
        let Some(editor) = &mut self.editor else { return };
        let (was, now) = (&editor.was, &editor.now);
        let named = |s: &Source| [s.tags.title.clone(), s.tags.artist.clone(), s.tags.genre.clone()];
        let same = named(&was.0) == named(&now.0) && was.1 == now.1;
        let (mut save, mut again) = (false, false);
        ui.horizontal_wrapped(|ui| {
            // Names don't need the whole song made again.
            if !same && maker::same_notes(&was.1, &now.1) {
                save = ui.add_enabled(!now.0.tags.title.trim().is_empty(), green("Save")).clicked();
                again = ui.button("Regenerate").clicked();
            } else {
                again = ui.add(green("Regenerate")).clicked();
            }
            if ui.button("Open folder").clicked() {
                open(folder);
            }
        });
        if let Some(why) = &editor.problem {
            ui.colored_label(RED, why);
        }
        text_field(ui, "Title", &mut editor.now.0.tags.title);
        text_field(ui, "Artist", &mut editor.now.0.tags.artist);
        text_field(ui, "Genre", &mut editor.now.0.tags.genre);
        maker::options(ui, &mut editor.now.1);
        if save {
            let (source, settings) = &editor.now;
            match edit(folder, &source.tags, maker::nudged(settings)) {
                Ok(()) => {
                    editor.was = editor.now.clone();
                    editor.problem = None;
                    self.library.look_at(folder.parent().unwrap_or(folder));
                }
                Err(why) => editor.problem = Some(format!("{why:#}")),
            }
        }
        if again {
            let wanted = (Box::new(editor.now.clone()), folder.to_path_buf());
            if song.existing.is_replaceable() {
                self.regenerate(wanted.1, wanted.0);
            } else {
                self.dialog = Some(Dialog::Ask(Question::Replace(wanted.1, wanted.0)));
            }
        }
        self.extra.song(ui, &song);
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Share…").clicked() {
                self.share(ui.ctx(), vec![folder.into()], false);
            }
            if ui.add(red("Delete")).clicked() {
                self.ask_to_delete();
            }
        });
    }

    pub fn regenerate(&mut self, folder: PathBuf, song: Box<(Source, Settings)>) {
        self.queue.make_way();
        self.queue.make_again(folder, Ok(song));
    }

    /// A song that isn't finished.
    fn entry_options(&mut self, ui: &mut egui::Ui, id: usize) {
        let Some(entry) = self.queue.entry(id) else { return };
        heading(ui, &entry.source.tags.title, &entry.source.tags.artist);
        self.about_entry(ui, id);
    }

    /// How it's going, and what can be done about that.
    fn about_entry(&mut self, ui: &mut egui::Ui, id: usize) {
        let Some(entry) = self.queue.entry(id) else { return };
        if let State::Failed(why) = &entry.state {
            ui.colored_label(if entry.needs_music() { AMBER } else { RED }, why);
        }
        let (busy, failed, needs) = (entry.unfinished(), entry.failed(), entry.needs_music());
        let folder = entry.folder().map(Path::to_path_buf);
        ui.horizontal_wrapped(|ui| {
            if busy && ui.button("Stop").clicked() {
                self.queue.stop_one(id);
            }
            if needs && ui.add(green("Pick file…")).clicked() {
                self.pick(ui.ctx(), move || {
                    let dialog = rfd::FileDialog::new().add_filter("Music", &stepmaker::EXTENSIONS);
                    dialog.pick_file().map(|f| Picked::Music(id, f))
                });
            }
            if failed && ui.button("Try again").clicked() {
                self.queue.retry(id);
            }
            if let Some(folder) = folder.filter(|f| f.is_dir())
                && ui.button("Open folder").clicked()
            {
                open(&folder);
            }
            if !busy && ui.button("Remove").clicked() {
                self.queue.forget(id);
            }
        });
    }

    /// Several songs at once.
    fn many_options(&mut self, ui: &mut egui::Ui) {
        ui.heading(songs(self.picked.len()));
        let folders = self.picked_folders();
        let entries: Vec<usize> =
            self.picked.iter().filter_map(|p| if let Pick::Entry(id) = p { Some(*id) } else { None }).collect();
        let about = |f: &PathBuf| self.queue.entries.iter().find(|e| e.folder() == Some(f));
        let failed: Vec<usize> = entries
            .iter()
            .filter_map(|id| self.queue.entry(*id))
            .chain(folders.iter().filter_map(about))
            .filter(|e| e.failed())
            .map(|e| e.id)
            .collect();
        let ours: Vec<PathBuf> =
            self.songs_at(&folders).filter(|s| s.existing != Existing::NotOurs).map(|s| s.folder.clone()).collect();
        ui.horizontal_wrapped(|ui| {
            if !ours.is_empty() && ui.add(green("Regenerate")).clicked() {
                if self.songs_at(&ours).all(|s| s.existing.is_replaceable()) {
                    self.queue.remake(ours.clone());
                } else {
                    self.dialog = Some(Dialog::Ask(Question::ReplaceAll(ours.clone())));
                }
            }
            if !failed.is_empty() && ui.button("Try failed again").clicked() {
                failed.iter().for_each(|id| self.queue.retry(*id));
            }
            if !ours.is_empty() && ui.button("Share…").clicked() {
                self.share(ui.ctx(), ours.clone(), true);
            }
        });
        if !ours.is_empty() || !entries.is_empty() {
            ui.separator();
            if ui.add(red("Delete")).clicked() {
                self.ask_to_delete();
            }
        }
    }

    fn songs_at<'a>(&'a self, folders: &'a [PathBuf]) -> impl Iterator<Item = &'a Shelved> {
        folders.iter().filter_map(|f| self.library.song(f))
    }

    fn picked_folders(&self) -> Vec<PathBuf> {
        self.picked.iter().filter_map(|p| if let Pick::Song(f) = p { Some(f.clone()) } else { None }).collect()
    }

    fn ask_to_delete(&mut self) {
        // Nothing is lost with ones that aren't there yet.
        let busy = |f: &PathBuf| self.queue.entries.iter().any(|e| e.unfinished() && e.folder() == Some(f));
        let folders: Vec<PathBuf> = self.picked_folders().into_iter().filter(|f| !busy(f) && only_ours(f)).collect();
        for pick in std::mem::take(&mut self.picked) {
            match pick {
                Pick::Entry(id) => self.queue.forget(id),
                pick => self.picked.push(pick),
            }
        }
        if !folders.is_empty() {
            self.dialog = Some(Dialog::Ask(Question::Delete(folders)));
        }
    }

    /// Move songs, or a whole mix, to the trash.
    pub fn delete(&mut self, folders: Vec<PathBuf>) {
        for folder in folders {
            let about: Vec<usize> = self
                .queue
                .entries
                .iter()
                .filter(|e| e.folder() == Some(&folder) || e.mix == folder)
                .map(|e| e.id)
                .collect();
            about.into_iter().for_each(|id| self.queue.forget(id));
            if let Err(why) = throw_away(&folder) {
                self.dialog = Some(Dialog::Ask(Question::Problem(why)));
                break;
            }
            maker::tell_game(&folder);
            if self.view == View::Mix(folder.clone()) {
                self.look_at(View::Nothing);
            }
            self.library.look_at(&folder);
            if let Some(mix) = folder.parent().filter(|m| *m != self.songs_folder) {
                self.library.look_at(mix);
            }
        }
        (self.picked, self.editor) = (vec![], None);
    }

    /// Ask where to save songs to send to people.
    fn share(&mut self, ctx: &egui::Context, folders: Vec<PathBuf>, several: bool) {
        let name = folders.first().map(|f| name_of(f)).unwrap_or_default();
        self.pick(ctx, move || {
            let dialog = rfd::FileDialog::new();
            let to = if several {
                dialog.pick_folder()
            } else {
                dialog
                    .add_filter(format!("{NAME} song"), &[EXTENSION])
                    .set_file_name(format!("{name}.{EXTENSION}"))
                    .save_file()
            };
            to.map(|to| Picked::Share(folders, to))
        });
    }

    fn repo_options(&mut self, ui: &mut egui::Ui, repo: &Repo, mix: &str) {
        let Some(listing) = self.repos.find(repo).and_then(|s| s.listing.clone()) else { return };
        let picked = |i: &&Item| self.picked.is_empty() || self.picked.contains(&Pick::Item(i.path.clone()));
        let items: Vec<Item> = listing.items.iter().filter(|i| i.mix == mix).filter(picked).cloned().collect();
        let whole = self.picked.is_empty();
        let one = if let ([item], false) = (&items[..], whole) { Some(item.clone()) } else { None };
        match &one {
            Some(item) => {
                let (artist, title) = split(item);
                heading(ui, title, artist);
            }
            None if whole => drop(ui.heading(mix)),
            None => drop(ui.heading(songs(items.len()))),
        }
        let entry = |i: &Item| {
            let origin = listing.origin(i);
            self.queue.entries.iter().find(|e| e.is_from(&origin) && (e.unfinished() || e.failed()))
        };
        if let Some(id) = one.as_ref().and_then(entry).map(|e| e.id) {
            self.about_entry(ui, id);
            return;
        }
        let failed: Vec<usize> = items.iter().filter_map(entry).filter(|e| e.failed()).map(|e| e.id).collect();
        let free = |i: &&Item| entry(i).is_none();
        let new: Vec<Item> =
            items.iter().filter(free).filter(|i| *self.have(&listing, i) == Have::No).cloned().collect();
        let older: Vec<(Item, PathBuf)> = items
            .iter()
            .filter(free)
            .filter_map(
                |i| if let Have::Older(f) = self.have(&listing, i) { Some((i.clone(), f.clone())) } else { None },
            )
            .collect();
        ui.horizontal_wrapped(|ui| {
            let text = match (new.len(), items.len()) {
                _ if one.is_some() => "Add song".to_string(),
                (new, all) if new == all && whole => "Add mix".into(),
                (new, all) if new == all => format!("Add {}", songs(new)),
                (new, _) => format!("Add the other {new}"),
            };
            if !new.is_empty() && ui.add_enabled(self.has_folder(), green(text)).clicked() {
                self.queue.make_way();
                let mix = self.songs_folder.join(mix);
                new.iter().for_each(|i| self.queue.add_shared(&listing, i, &mix, None));
            }
            let text = if one.is_some() { "Update song".into() } else { format!("Update {}", songs(older.len())) };
            if !older.is_empty() && ui.add(green(text)).clicked() {
                let theirs =
                    older.iter().filter_map(|o| self.library.song(&o.1)).any(|s| s.existing != Existing::Shared);
                if theirs {
                    self.dialog = Some(Dialog::Ask(Question::Newer(listing.clone(), older.clone())));
                } else {
                    self.get_newer(&listing, &older);
                }
            }
            if !failed.is_empty() && ui.button("Try failed again").clicked() {
                failed.iter().for_each(|id| self.queue.retry(*id));
            }
        });
    }

    /// Replace songs with newer versions of them.
    pub fn get_newer(&mut self, listing: &Arc<Listing>, songs: &[(Item, PathBuf)]) {
        self.queue.make_way();
        for (item, folder) in songs {
            if let Some(mix) = folder.parent() {
                self.queue.add_shared(listing, item, mix, Some(folder.clone()));
            }
        }
    }

    /// Add links and files to a mix.
    pub fn add(&mut self, mix: &Path, links: &str, files: Vec<PathBuf>) {
        self.queue.make_way();
        for link in links.split_whitespace().filter(|l| is_link(l)) {
            self.queue.add_link(link, mix);
        }
        if !files.is_empty() {
            self.queue.add(files, mix);
        }
        self.look_at(View::Mix(mix.to_path_buf()));
    }

    /// Files dropped on the window, and links pasted into it.
    fn take_dropped(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !self.has_folder() {
            return;
        }
        if !dropped.is_empty() {
            let waiting = match (&self.picked[..], &self.view) {
                ([Pick::Entry(id)], _) => Some(*id),
                ([Pick::Item(path)], View::Repo(repo, _)) => {
                    let origin = format!("{}/{path}", repo.id());
                    self.queue.entries.iter().find(|e| e.is_from(&origin)).map(|e| e.id)
                }
                _ => None,
            };
            let waiting = waiting.filter(|id| self.queue.entry(*id).is_some_and(Entry::needs_music));
            match &mut self.dialog {
                Some(Dialog::Add { files, .. }) => files.extend(dropped),
                Some(_) => {}
                None if let ([file], Some(id)) = (&dropped[..], waiting)
                    && is_audio(file) =>
                {
                    self.queue.give(id, file.clone());
                }
                None => self.add(&self.goal(), "", dropped),
            }
        }
        if self.dialog.is_none() && ctx.memory(|m| m.focused().is_none()) {
            let pasted = ctx.input(|i| {
                i.events.iter().find_map(|e| if let egui::Event::Paste(text) = e { Some(text.clone()) } else { None })
            });
            if let Some(text) = pasted.filter(|t| t.split_whitespace().any(is_link)) {
                self.dialog = Some(Dialog::Add { mix: self.goal(), links: text.trim().into(), files: vec![] });
            }
        }
    }

    pub fn busy(&self) -> bool {
        self.queue.working() || self.extra.busy()
    }
}

/// What can be given to a file dialog for adding songs.
pub fn kinds() -> Vec<&'static str> {
    stepmaker::EXTENSIONS.iter().copied().chain([EXTENSION]).collect()
}

/// Is this something [`App::add`] can use?
pub fn is_useful(file: &Path) -> bool {
    file.is_dir() || is_audio(file) || Pack::is_pack(file)
}

/// Could a mix be called this?
pub fn is_name(name: &str) -> bool {
    !name.is_empty() && file_name(name) == name && !name.starts_with('.')
}

fn heading(ui: &mut egui::Ui, title: &str, artist: &str) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add(egui::Label::new(RichText::new(title).heading()).wrap());
        if !artist.is_empty() {
            ui.weak(artist);
        }
    });
}

/// The artist and title of a song in a repository.
fn split(item: &Item) -> (&str, &str) {
    item.name.split_once(" - ").unwrap_or(("", &item.name))
}

pub fn name_of(folder: &Path) -> String {
    folder.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn status(entry: &Entry) -> (String, Color32) {
    match &entry.state {
        State::Ready | State::Waiting => ("waiting".into(), WEAK),
        State::Fetching => ("getting".into(), AMBER),
        State::Retrying(attempt) => (format!("getting, try {attempt} of {TRIES}"), AMBER),
        State::Working(what, done) if *done > 0.0 => (format!("{what} {:.0}%", done * 100.0), AMBER),
        State::Working(what, _) => (what.clone(), AMBER),
        State::Done | State::AlreadyThere => match entry.folder().and_then(Path::parent) {
            Some(place) if place != entry.mix => (format!("in {}", name_of(place)), GREEN),
            _ => (String::new(), WEAK),
        },
        State::Stopped => ("stopped".into(), WEAK),
        State::Failed(_) if entry.needs_music() => ("needs music".into(), AMBER),
        State::Failed(_) => ("failed".into(), RED),
    }
}

/// What songs are sorted by.
fn by_title(line: &Line) -> (String, String) {
    (line.title.to_lowercase(), line.artist.to_lowercase())
}

/// Put a folder in the system's trash.
fn throw_away(folder: &Path) -> Result<(), String> {
    if !folder.exists() {
        return Ok(());
    }
    if !only_ours(folder) {
        return Err(format!("{} has songs that weren't made here, so it was left alone.", folder.display()));
    }
    if cfg!(test) {
        return std::fs::remove_dir_all(folder).map_err(|e| e.to_string());
    }
    trash::delete(folder).map_err(|e| format!("Couldn't move {} to the trash: {e}", folder.display()))
}

impl eframe::App for App {
    /// Also runs while the window is hidden, so the next songs don't wait for it.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.take_news(ctx);
        if let Some(text) = self.watch.look(&mut self.queue)
            && self.tell
            && ctx.input(|i| i.viewport().focused) != Some(true)
        {
            (self.notifier)(&text);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.take_dropped(&ctx);
        // Somebody may have changed things in the meantime.
        if self.has_folder() && ctx.input(|i| i.events.contains(&egui::Event::WindowFocused(true))) {
            self.library.look_at_all(&self.songs_folder);
        }
        self.title_bar(ui);
        self.bottom_bar(ui);
        let side = || egui::Frame::new().fill(Color32::from_gray(27)).inner_margin(egui::Margin::symmetric(12, 12));
        egui::Panel::left("mixes")
            .frame(side())
            .default_size(220.0)
            .size_range(160.0..=340.0)
            .show(ui, |ui| self.left(ui));
        egui::Panel::right("options")
            .frame(side())
            .default_size(290.0)
            .size_range(240.0..=420.0)
            .show(ui, |ui| self.right(ui));
        egui::CentralPanel::default().frame(side()).show(ui, |ui| self.middle(ui));
        if self.extra.show(&ctx)
            && let View::Mix(mix) = &self.view
        {
            self.library.look_at(mix);
        }
        self.show_dialog(&ctx);
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) && self.has_folder() {
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop")));
            let area = ctx.content_rect();
            painter.rect_filled(area, 0.0, Color32::from_black_alpha(190));
            let font = egui::TextStyle::Heading.resolve(ui.style());
            painter.text(area.center(), egui::Align2::CENTER_CENTER, "Drop to add", font, Color32::WHITE);
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        let yes = |on: bool| if on { "yes" } else { "no" }.to_string();
        storage.set_string("songs folder", self.songs_folder.display().to_string());
        storage.set_string("mix", if let View::Mix(mix) = &self.view { name_of(mix) } else { String::new() });
        storage.set_string("repos", self.repos.save());
        storage.set_string("tell", yes(self.tell));
        if let Some(tests) = self.news.tests {
            storage.set_string("test versions", yes(tests));
        }
        self.defaults.save(storage);
        // Until it's picked up again, it's still unfinished.
        let unfinished = self.unfinished.clone().unwrap_or_default() + &self.queue.unfinished();
        storage.set_string("unfinished", unfinished);
    }
}

#[cfg(test)]
mod tests;
