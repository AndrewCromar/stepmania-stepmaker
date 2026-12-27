//! Telling people about new versions, and installing them.

use eframe::egui::{self, Align, Button, Layout, RichText, ScrollArea, ViewportCommand};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use stepmaker::update::{self, Release};

/// The line at the top of the window.
pub enum Bar {
    /// Nothing to say.
    None,
    Offer(Release),
    Installing(Release, Receiver<Result<(), String>>),
    Failed(Release, String),
}

type Answer = Result<Vec<Release>, String>;

pub struct News {
    pub bar: Bar,
    /// Everything there is, newest first.
    pub all: Vec<Release>,
    looking: Option<Receiver<Answer>>,
    /// Why the last look didn't work.
    problem: Option<String>,
    /// Offer test versions? Without a choice, only to people who already use one.
    pub tests: Option<bool>,
    /// Is the list of versions open?
    pub open: bool,
}

impl News {
    pub fn new(tests: Option<bool>) -> News {
        News { bar: Bar::None, all: vec![], looking: None, problem: None, tests, open: false }
    }

    /// Ask GitHub in the background.
    pub fn check(&mut self, ctx: &egui::Context) {
        // Not while developing or testing.
        if self.looking.is_none() && !cfg!(any(test, debug_assertions)) {
            self.looking = Some(background(ctx.clone(), || update::releases().map_err(|e| format!("{e:#}"))));
        }
    }

    pub fn wants_tests(&self) -> bool {
        self.tests.unwrap_or(!update::current().pre.is_empty())
    }

    /// Offer the newest version, if there's a newer one.
    fn offer(&mut self) {
        if !matches!(self.bar, Bar::Installing(..)) {
            let newest = update::newest(&self.all, &update::current(), self.wants_tests());
            self.bar = newest.map_or(Bar::None, |r| Bar::Offer(r.clone()));
        }
    }

    pub fn take(&mut self, answer: Answer) {
        match answer {
            Ok(all) => {
                (self.all, self.problem) = (all, None);
                self.offer();
            }
            Err(why) => self.problem = Some(why),
        }
    }

    fn install(&mut self, ctx: &egui::Context, release: &Release, place: PathBuf) {
        let job = release.clone();
        let done = background(ctx.clone(), move || job.install(&place).map_err(|e| format!("{e:#}")));
        self.bar = Bar::Installing(release.clone(), done);
    }

    fn update(&mut self, ctx: &egui::Context) {
        match self.looking.as_ref().map(Receiver::try_recv) {
            None | Some(Err(TryRecvError::Empty)) => {}
            Some(answer) => {
                self.looking = None;
                self.take(answer.unwrap_or_else(|_| Err("something went wrong".into())));
            }
        }
        if let Bar::Installing(release, done) = &self.bar {
            match done.try_recv() {
                Ok(Ok(())) => ctx.send_viewport_cmd(ViewportCommand::Close),
                Ok(Err(why)) => self.bar = Bar::Failed(release.clone(), why),
                Err(_) => {}
            }
        }
    }

    /// A line at the top of the window, when there's something to say.
    pub fn show(&mut self, ui: &mut egui::Ui, busy: bool, installed: Option<PathBuf>) {
        self.update(ui.ctx());
        self.versions(ui.ctx(), busy, installed.as_ref());
        let (release, message, running) = match &self.bar {
            Bar::None => return,
            Bar::Offer(release) => (release.clone(), format!("Version {} is out", release.version), false),
            Bar::Installing(release, _) => (release.clone(), format!("Installing version {}…", release.version), true),
            Bar::Failed(release, why) => (release.clone(), format!("Couldn't update: {why}"), false),
        };
        egui::Panel::top("news").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if running {
                        ui.spinner();
                    } else {
                        if ui.button("Later").clicked() {
                            self.bar = Bar::None;
                        }
                        if ui.button("What's new").clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(&release.page));
                        }
                        // A copy that isn't installed is replaced by hand, from the same page.
                        if let Some(place) = installed {
                            let button = ui.add_enabled(!busy, Button::new("Update"));
                            if button.on_disabled_hover_text(WAIT).clicked() {
                                self.install(ui.ctx(), &release, place);
                            }
                        }
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(message).truncate());
                    });
                });
            });
            ui.add_space(2.0);
        });
    }

    /// The window with every version.
    fn versions(&mut self, ctx: &egui::Context, busy: bool, installed: Option<&PathBuf>) {
        if !self.open {
            return;
        }
        let current = update::current();
        let mut open = true;
        let window = egui::Window::new("Versions").open(&mut open).collapsible(false).resizable(false);
        window.anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.set_width(430.0);
            ui.horizontal(|ui| {
                ui.label(format!("You have version {current}."));
                if self.looking.is_some() {
                    ui.spinner();
                } else if ui.button("Check for updates").clicked() {
                    self.check(ctx);
                }
            });
            let mut tests = self.wants_tests();
            let hint = "They have the newest things, but may not work as well";
            if ui.checkbox(&mut tests, "Tell me about test versions too").on_hover_text(hint).changed() {
                self.tests = Some(tests);
                self.offer();
            }
            if let Some(why) = &self.problem {
                ui.colored_label(ui.visuals().warn_fg_color, format!("Couldn't check: {why}"));
            }
            ui.separator();
            let installing = matches!(self.bar, Bar::Installing(..));
            let mut chosen = None;
            ScrollArea::vertical().max_height(230.0).auto_shrink([false, true]).show(ui, |ui| {
                for release in &self.all {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(release.version.to_string()).strong());
                        if release.is_test() {
                            ui.weak("test version");
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("What's new").clicked() {
                                ctx.open_url(egui::OpenUrl::new_tab(&release.page));
                            }
                            if release.version == current {
                                ui.weak("You have this");
                            } else if installed.is_some() {
                                let text = if release.version > current { "Install" } else { "Go back to this" };
                                let button = ui.add_enabled(!busy && !installing, Button::new(text));
                                if button.on_disabled_hover_text(WAIT).clicked() {
                                    chosen = Some(release.clone());
                                }
                            }
                        });
                    });
                }
            });
            if installed.is_none() {
                ui.weak("This copy isn't installed, so new versions have to be downloaded from their page.");
            }
            if let (Some(release), Some(place)) = (chosen, installed) {
                self.install(ctx, &release, place.clone());
            }
        });
        self.open &= open;
    }
}

const WAIT: &str = "Wait until your songs are done";

fn background<T: Send + 'static>(ctx: egui::Context, work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (send, receive) = channel();
    std::thread::spawn(move || {
        let _ = send.send(work());
        ctx.request_repaint();
    });
    receive
}
