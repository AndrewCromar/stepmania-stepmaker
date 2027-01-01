//! The small windows on top of the big one.

use crate::app::{App, Picked, View, is_name, is_useful, kinds, name_of};
use crate::look::{RED, WEAK, green, on_the_right, popup, red, songs, text_field};
use crate::maker::{self, CREDITS, Settings, Source};
use crate::share::Share;
use eframe::egui::{self, Align, Button, Color32, Key, Layout, RichText, ScrollArea, Stroke, TextEdit};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use stepmaker::is_link;
use stepmaker::repo::{Item, Listing};

pub enum Dialog {
    Add {
        mix: PathBuf,
        links: String,
        files: Vec<PathBuf>,
    },
    /// With the name so far.
    NewMix(String),
    /// With the link so far, and what's wrong with it.
    AddRepo(String, Option<String>),
    Settings(Tab),
    Share(Share),
    Ask(Question),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    General,
    NewSongs,
    Repos,
    Versions,
    Credits,
}

/// Something to be sure about first.
pub enum Question {
    Delete(Vec<PathBuf>),
    DeleteMix(PathBuf),
    /// Make old songs again.
    Update(Vec<PathBuf>),
    /// Make a song again that somebody changed.
    Replace(PathBuf, Box<(Source, Settings)>),
    ReplaceAll(Vec<PathBuf>),
    /// Get newer versions of songs that somebody changed.
    Newer(Arc<Listing>, Vec<(Item, PathBuf)>),
    /// Not a question at all: something didn't work.
    Problem(String),
}

const KEPT: &str = "They were made or changed by hand. Copies are kept as backups.";

impl Question {
    /// What to ask, more about it, and the button.
    fn text(&self) -> (String, &'static str, Button<'static>) {
        match self {
            Question::Delete(folders) if folders.len() == 1 => {
                (format!("Delete {}?", name_of(&folders[0])), "It goes to the trash.", red("Delete"))
            }
            Question::Delete(folders) => {
                (format!("Delete {}?", songs(folders.len())), "They go to the trash.", red("Delete"))
            }
            Question::DeleteMix(mix) => {
                (format!("Delete {} and all its songs?", name_of(mix)), "They go to the trash.", red("Delete mix"))
            }
            Question::Update(old) => (format!("Make {} again?", songs(old.len())), maker::UPDATE_OLD, green("Update")),
            Question::Replace(..) => (
                "Replace its notes?".into(),
                "They were made or changed by hand. A copy is kept as a backup.",
                green("Regenerate"),
            ),
            Question::ReplaceAll(_) => ("Replace their notes?".into(), KEPT, green("Regenerate")),
            Question::Newer(..) => ("Replace their notes?".into(), KEPT, green("Update")),
            Question::Problem(why) => (why.clone(), "", green("OK")),
        }
    }
}

impl Dialog {
    pub fn add(mix: PathBuf, files: Vec<PathBuf>) -> Dialog {
        Dialog::Add { mix, links: String::new(), files }
    }

    pub fn settings() -> Dialog {
        Dialog::Settings(Tab::General)
    }

    pub fn versions() -> Dialog {
        Dialog::Settings(Tab::Versions)
    }
}

impl App {
    pub fn show_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.dialog.take() else { return };
        let width = match dialog {
            Dialog::Add { .. } => 520.0,
            Dialog::Settings(_) => 600.0,
            Dialog::Share(_) => 420.0,
            _ => 380.0,
        };
        // Each has a size of its own.
        let id = egui::Id::unique(("dialog", std::mem::discriminant(&dialog)));
        let shown = egui::Modal::new(id).frame(popup(ctx)).show(ctx, |ui| {
            ui.set_width(width);
            match &mut dialog {
                Dialog::Add { mix, links, files } => self.add_songs(ui, mix, links, files),
                Dialog::NewMix(name) => self.new_mix(ui, name),
                Dialog::AddRepo(link, problem) => self.add_repo(ui, link, problem),
                Dialog::Settings(tab) => self.settings(ui, tab),
                Dialog::Share(share) => share.show(ui),
                Dialog::Ask(question) => self.ask(ui, question),
            }
        });
        // What's been filled in mustn't be lost by clicking beside it.
        let filled = match &dialog {
            Dialog::Add { links, files, .. } => !links.is_empty() || !files.is_empty(),
            Dialog::Share(share) => share.busy(),
            _ => false,
        };
        let close = shown.inner || (shown.should_close() && !(filled && !ctx.input(|i| i.key_pressed(Key::Escape))));
        // Closing one can open another.
        if !close && self.dialog.is_none() {
            self.dialog = Some(dialog);
        }
    }

    fn add_songs(&mut self, ui: &mut egui::Ui, mix: &Path, links: &mut String, files: &mut Vec<PathBuf>) -> bool {
        ui.heading(format!("Add songs to {}", name_of(mix)));
        ui.label(RichText::new("Links, one per line").small().color(WEAK));
        let edit = TextEdit::multiline(links).desired_rows(3).desired_width(f32::INFINITY).margin(egui::vec2(8.0, 6.0));
        let box_id = ui.make_persistent_id("links");
        let response = ui.add(edit.id(box_id));
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_label("Links, one per line"));
        if ui.memory(|m| m.focused().is_none()) {
            response.request_focus();
        }
        files.dedup();
        let area = egui::Frame::new().inner_margin(14.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(104.0);
            ui.vertical_centered(|ui| {
                if files.is_empty() {
                    ui.add_space(10.0);
                    ui.label(RichText::new("Drop music or song files here").color(WEAK));
                } else {
                    ScrollArea::vertical().max_height(150.0).auto_shrink([false, true]).show(ui, |ui| {
                        let mut gone = None;
                        for (i, file) in files.iter().enumerate() {
                            ui.horizontal(|ui| {
                                if ui.small_button("×").on_hover_text("Leave out").clicked() {
                                    gone = Some(i);
                                }
                                let name = RichText::new(name_of(file));
                                let name = if is_useful(file) { name } else { name.color(WEAK).strikethrough() };
                                ui.add(egui::Label::new(name).truncate());
                            });
                        }
                        gone.map(|i| files.remove(i));
                    });
                }
                ui.add_space(4.0);
                if ui.add_enabled(!self.is_picking(), Button::new("Pick files…")).clicked() {
                    self.pick(ui.ctx(), || {
                        rfd::FileDialog::new().add_filter("Music and songs", &kinds()).pick_files().map(Picked::Files)
                    });
                }
            });
        });
        dashes(ui, area.response.rect);
        let mut close = false;
        on_the_right(ui, |ui| {
            let ready = files.iter().any(|f| is_useful(f)) || links.split_whitespace().any(is_link);
            if ui.add_enabled(ready, green("Add")).clicked() {
                let useful = std::mem::take(files).into_iter().filter(|f| is_useful(f)).collect();
                self.add(mix, links, useful);
                close = true;
            }
            close |= ui.button("Cancel").clicked();
        });
        close
    }

    fn new_mix(&mut self, ui: &mut egui::Ui, name: &mut String) -> bool {
        ui.heading("New mix");
        let field = text_field(ui, "Name, or a link to a playlist", name);
        let entered = focus(ui, &field);
        let text = name.trim();
        let (link, folder) = (is_link(text), self.songs_folder.join(text));
        let good = link || (is_name(text) && !folder.exists());
        let (create, cancel) = buttons(ui, green("Create"), good);
        if good && (create || entered) {
            if link {
                self.queue.make_way();
                self.queue.add_playlist(text, &self.songs_folder);
                self.look_at(View::Mix(self.songs_folder.join(crate::queue::NEW_MIX)));
            } else if let Err(why) = std::fs::create_dir_all(&folder) {
                self.dialog = Some(Dialog::Ask(Question::Problem(format!("Couldn't create it: {why}"))));
            } else {
                self.library.look_at(&folder);
                self.look_at(View::Mix(folder));
            }
            return true;
        }
        cancel
    }

    fn add_repo(&mut self, ui: &mut egui::Ui, link: &mut String, problem: &mut Option<String>) -> bool {
        ui.heading("Add a repo");
        let field = text_field(ui, "Link", link);
        if field.changed() {
            *problem = None;
        }
        let entered = focus(ui, &field);
        if let Some(why) = problem {
            ui.colored_label(RED, why.as_str());
        }
        let (add, cancel) = buttons(ui, green("Add"), !link.trim().is_empty());
        if add || entered {
            match self.repos.add(ui.ctx(), link) {
                Ok(_) => return true,
                Err(why) => *problem = Some(why),
            }
        }
        cancel
    }

    fn ask(&mut self, ui: &mut egui::Ui, question: &mut Question) -> bool {
        let (text, more, button) = question.text();
        ui.add(egui::Label::new(RichText::new(text).heading()).wrap());
        if !more.is_empty() {
            ui.label(more);
        }
        if let Question::Problem(_) = question {
            return on_the_right(ui, |ui| ui.add(button).clicked());
        }
        let (yes, no) = buttons(ui, button, true);
        if yes {
            match std::mem::replace(question, Question::Problem(String::new())) {
                Question::Delete(folders) => self.delete(folders),
                Question::DeleteMix(mix) => self.delete(vec![mix]),
                Question::Update(folders) | Question::ReplaceAll(folders) => self.queue.remake(folders),
                Question::Replace(folder, song) => self.regenerate(folder, song),
                Question::Newer(listing, songs) => self.get_newer(&listing, &songs),
                Question::Problem(_) => {}
            }
        }
        yes || no
    }

    fn settings(&mut self, ui: &mut egui::Ui, tab: &mut Tab) -> bool {
        let mut close = false;
        ui.horizontal(|ui| {
            ui.heading("Settings");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| close = ui.button("Close").clicked());
        });
        ui.horizontal(|ui| {
            for (value, name) in [
                (Tab::General, "General"),
                (Tab::NewSongs, "New songs"),
                (Tab::Repos, "Repos"),
                (Tab::Versions, "Versions"),
                (Tab::Credits, "Credits"),
            ] {
                crate::look::small_choice(ui, tab, value, name);
            }
        });
        ui.separator();
        ui.allocate_ui(egui::vec2(ui.available_width(), 360.0), |ui| {
            ui.set_min_height(360.0);
            match tab {
                Tab::General => {
                    ui.label(RichText::new("Songs folder").small().color(WEAK));
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            self.folder_buttons(ui);
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(egui::Label::new(self.songs_folder.display().to_string()).truncate());
                            });
                        });
                    });
                    if self.not_found {
                        ui.colored_label(RED, maker::NOT_FOUND);
                    }
                    ui.checkbox(&mut self.tell, "Tell me when songs are done");
                }
                Tab::NewSongs => self.defaults.show(ui),
                Tab::Repos => self.repo_list(ui),
                Tab::Versions => {
                    let busy = self.busy();
                    self.news.show(ui, busy, stepmaker::update::installed());
                }
                Tab::Credits => {
                    for (text, link) in CREDITS {
                        if link.is_empty() { drop(ui.weak(*text)) } else { drop(ui.hyperlink_to(*text, *link)) }
                    }
                }
            }
        });
        close
    }

    fn repo_list(&mut self, ui: &mut egui::Ui) {
        let mut gone = None;
        ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
            for source in &self.repos.all {
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(red("Remove")).clicked() {
                            gone = Some(source.repo.clone());
                        }
                        if source.looking {
                            ui.spinner();
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.hyperlink_to(source.repo.id(), format!("https://github.com/{}", source.repo.id()));
                        });
                    });
                });
                if let Some(why) = &source.problem {
                    ui.colored_label(RED, why);
                }
            }
        });
        if let Some(repo) = gone {
            self.repos.remove(&repo);
            if matches!(&self.view, View::Repo(shown, _) if *shown == repo) {
                self.look_at(View::Nothing);
            }
        }
        ui.horizontal(|ui| {
            if ui.button("Add a repo…").clicked() {
                self.dialog = Some(Dialog::AddRepo(String::new(), None));
            }
            if !self.repos.all.is_empty() && ui.button("Refresh").clicked() {
                self.repos.refresh(ui.ctx());
            }
        });
    }
}

/// Start with the cursor in this field. True once somebody presses enter in it.
fn focus(ui: &egui::Ui, field: &egui::Response) -> bool {
    let entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    if !entered && ui.memory(|m| m.focused().is_none()) {
        field.request_focus();
    }
    entered
}

/// The button that does it, and the one that doesn't.
fn buttons(ui: &mut egui::Ui, button: Button, enabled: bool) -> (bool, bool) {
    on_the_right(ui, |ui| (ui.add_enabled(enabled, button).clicked(), ui.button("Cancel").clicked()))
}

fn dashes(ui: &egui::Ui, area: egui::Rect) {
    let area = area.shrink(1.0);
    let corners = [area.left_top(), area.right_top(), area.right_bottom(), area.left_bottom(), area.left_top()];
    let line = egui::Shape::dashed_line(&corners, Stroke::new(1.5, Color32::from_gray(80)), 6.0, 4.0);
    ui.painter().extend(line);
}
