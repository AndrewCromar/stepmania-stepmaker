//! The easiest window: a box for links and files, and a progress bar.

use crate::app::{AMBER, App, GREEN, Level, Picked, RED};
use crate::queue::{Entry, Place, Queue, State};
use eframe::egui::{self, Align, Button, Layout, ProgressBar, RichText, TextEdit, vec2};
use stepmaker::is_link;

/// How the whole list is doing.
#[derive(Debug, Default, PartialEq)]
pub struct Sum {
    pub all: usize,
    pub made: usize,
    /// Ones the mix already had.
    pub there: usize,
    pub failed: usize,
    /// From 0 to 1.
    pub done: f32,
}

impl Sum {
    pub fn of(entries: &[Entry]) -> Sum {
        let mut sum = Sum { all: entries.len(), ..Sum::default() };
        let mut done = 0.0;
        for entry in entries {
            done += match &entry.state {
                // Getting a song takes much less time than making it.
                State::Working => 0.6,
                _ if entry.busy() || entry.state == State::Ready => {
                    if entry.unfetched() {
                        0.0
                    } else {
                        0.1
                    }
                }
                _ => 1.0,
            };
            match entry.state {
                State::Done => sum.made += 1,
                State::AlreadyThere(_) => sum.there += 1,
                State::Failed(_) => sum.failed += 1,
                _ => {}
            }
        }
        sum.done = done / entries.len().max(1) as f32;
        sum
    }

    fn settled(&self) -> usize {
        self.made + self.there + self.failed
    }

    /// How it went.
    pub fn result(&self) -> String {
        let songs = |n: usize| if n == 1 { "1 song".to_string() } else { format!("{n} songs") };
        let mut parts = Vec::new();
        if self.made > 0 {
            parts.push(format!("{} ready", songs(self.made)));
        }
        if self.there > 0 {
            parts.push(format!("{} you already had", songs(self.there)));
        }
        if self.failed > 0 {
            parts.push(format!("{} didn't work", songs(self.failed)));
        }
        parts.join(", ")
    }
}

/// What's happening right now.
fn now(queue: &Queue) -> String {
    let title = |e: &Entry| if e.tags.title.is_empty() { "a song".into() } else { e.tags.title.clone() };
    let working = queue.entries.iter().find_map(|e| match &e.state {
        State::Working => Some(format!("Making {}", title(e))),
        _ => None,
    });
    let fetching = |e: &&Entry| matches!(e.state, State::Fetching | State::Retrying(_));
    working
        .or_else(|| {
            let entry = queue.entries.iter().find(fetching)?;
            // Until a link has been looked up, it's all there is to show.
            Some(if is_link(&entry.tags.title) {
                "Looking up the link".into()
            } else {
                format!("Getting {}", title(entry))
            })
        })
        .unwrap_or_else(|| "Getting ready".into())
}

impl App {
    /// Where things added in this window go.
    pub fn place(&self) -> Place {
        if self.level == Level::Easy { Place::Sorted(self.songs_folder.clone()) } else { Place::Chosen }
    }

    pub fn has_folder(&self) -> bool {
        !self.songs_folder.as_os_str().is_empty()
    }

    pub fn unfinished(&self) -> bool {
        self.queue.entries.iter().any(|e| e.busy() || e.state == State::Ready)
    }

    /// Make a fresh start if everything before is finished, so the bar is about what's new.
    pub fn make_way(&mut self) {
        if self.level == Level::Easy && !self.unfinished() {
            self.queue.entries.clear();
        }
    }

    /// Songs don't wait to be told in this window.
    pub fn keep_going(&mut self) {
        if self.level != Level::Easy {
            return;
        }
        let ready: Vec<usize> = self.queue.entries.iter().filter(|e| e.state == State::Ready).map(|e| e.id).collect();
        if let Some(pack) = self.pack() {
            ready.into_iter().for_each(|id| self.queue.make(id, &pack, false));
        }
    }

    pub fn easy(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("easy place").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("More options").clicked() {
                        self.level = Level::Simple;
                    }
                    let text = if self.has_folder() { "Change…" } else { "Choose…" };
                    if ui.add_enabled(self.picked.is_none(), Button::new(text)).clicked() {
                        let start = self.songs_folder.clone();
                        self.pick(ui.ctx(), move || {
                            let dialog = rfd::FileDialog::new().set_title("Choose the game's Songs folder");
                            dialog.set_directory(start).pick_folder().map(Picked::SongsFolder)
                        });
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        if self.has_folder() {
                            let text = format!("Songs go in {}", self.songs_folder.display());
                            ui.add(egui::Label::new(text).truncate());
                        } else {
                            ui.colored_label(RED, self.no_output());
                        }
                    });
                });
            });
            ui.add_space(4.0);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            ui.add_space((ui.available_height() * 0.5 - 130.0).max(8.0));
            ui.vertical_centered(|ui| {
                ui.set_max_width(ui.available_width().min(560.0));
                ui.heading("Paste a link, or drop songs here");
                ui.weak("A song, an album or a whole playlist. Everything else happens by itself.");
                ui.add_space(10.0);
                ui.add_enabled_ui(self.has_folder(), |ui| self.easy_link(ui));
                ui.add_space(18.0);
                self.easy_progress(ui);
            });
        });
    }

    fn easy_link(&mut self, ui: &mut egui::Ui) {
        let (mut add, mut wrong) = (false, false);
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 34.0), Layout::right_to_left(Align::Center), |ui| {
            let empty = self.link.trim().is_empty();
            let clicked = ui.add_sized([70.0, 32.0], Button::new(if empty { "Paste" } else { "Add" })).clicked();
            let field = TextEdit::singleline(&mut self.link)
                .hint_text("https://music.youtube.com/playlist…")
                .align(egui::Align2::LEFT_CENTER);
            let field = ui.add_sized([ui.available_width(), 32.0], field);
            if clicked && empty {
                field.request_focus();
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
            // A pasted link needs no more clicks.
            let pasted = field.changed() && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))));
            let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            add = pasted || entered || (clicked && !empty);
            wrong = !self.link.trim().is_empty() && !field.has_focus();
        });
        let links: Vec<String> = self.link.split_whitespace().filter(|l| is_link(l)).map(String::from).collect();
        if add && !links.is_empty() {
            self.make_way();
            for link in links {
                self.queue.add_link(&link, self.place());
            }
            self.link.clear();
        } else if (add || wrong) && links.is_empty() && !self.link.trim().is_empty() {
            ui.colored_label(AMBER, "That isn't a link. It should start with https://");
        }
    }

    fn easy_progress(&mut self, ui: &mut egui::Ui) {
        if self.queue.entries.is_empty() {
            return;
        }
        let sum = Sum::of(&self.queue.entries);
        if sum.settled() < sum.all {
            // It isn't known yet how many songs there are.
            let looking = self.queue.entries.iter().all(|e| is_link(&e.tags.title));
            let count = if looking { String::new() } else { format!("Song {} of {}", sum.settled() + 1, sum.all) };
            let (part, text, below) = (if looking { 0.0 } else { sum.done }, count, now(&self.queue));
            ui.add(ProgressBar::new(part).text(text).desired_height(26.0).animate(true));
            ui.add(egui::Label::new(RichText::new(below).weak()).truncate());
            if sum.failed > 0 {
                ui.weak(format!("{} didn't work so far", sum.failed));
            }
            if ui.button("Stop").clicked() {
                self.queue.stop();
            }
            return;
        }
        ui.add(ProgressBar::new(1.0).text("Finished").desired_height(26.0));
        ui.colored_label(if sum.failed == 0 { GREEN } else { AMBER }, sum.result());
        if sum.made > 0 {
            ui.label("Restart the game to see new songs.");
        }
        if sum.failed > 0 {
            let failed = self.queue.entries.iter().filter_map(|e| match &e.state {
                State::Failed(why) => Some(format!("{}: {why}", e.tags.title)),
                _ => None,
            });
            for line in failed.take(3) {
                ui.add(egui::Label::new(RichText::new(&line).weak()).truncate()).on_hover_text(line);
            }
            if ui.button("Try again").clicked()
                && let Some(pack) = self.pack()
            {
                self.queue.retry(&pack);
            }
        }
    }
}
