//! Telling people about new versions, and installing them.

use eframe::egui::{self, Align, Button, Layout, ViewportCommand};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use stepmaker::update::{self, Newer};

pub enum News {
    /// Nothing new, or it couldn't be checked.
    None,
    Checking(Receiver<Option<Newer>>),
    Offer(Newer),
    Installing(Newer, Receiver<Result<(), String>>),
    Failed(Newer, String),
}

impl News {
    /// Ask GitHub in the background.
    pub fn check(ctx: &egui::Context) -> News {
        // Not while developing or testing.
        if cfg!(any(test, debug_assertions)) {
            return News::None;
        }
        let ctx = ctx.clone();
        News::Checking(background(ctx, || update::check().ok().flatten()))
    }

    /// A line at the top of the window, when there's something to say.
    pub fn show(&mut self, ui: &mut egui::Ui, busy: bool, installed: Option<PathBuf>) {
        match self {
            News::Checking(answer) => match answer.try_recv() {
                Ok(Some(newer)) => *self = News::Offer(newer),
                Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => *self = News::None,
                Err(_) => {}
            },
            News::Installing(newer, done) => match done.try_recv() {
                Ok(Ok(())) => ui.ctx().send_viewport_cmd(ViewportCommand::Close),
                Ok(Err(why)) => *self = News::Failed(newer.clone(), why),
                Err(_) => {}
            },
            _ => {}
        }
        let (newer, message, running) = match self {
            News::None | News::Checking(_) => return,
            News::Offer(newer) => (newer.clone(), format!("Version {} is out", newer.version), false),
            News::Installing(newer, _) => (newer.clone(), format!("Installing version {}…", newer.version), true),
            News::Failed(newer, why) => (newer.clone(), format!("Couldn't update: {why}"), false),
        };
        egui::Panel::top("news").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if running {
                        ui.spinner();
                    } else {
                        if ui.button("Later").clicked() {
                            *self = News::None;
                        }
                        if ui.button("What's new").clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(&newer.page));
                        }
                        // A copy that isn't installed is replaced by hand, from the same page.
                        if let Some(place) = installed {
                            let button = ui.add_enabled(!busy, Button::new("Update"));
                            if button.on_disabled_hover_text("Wait until your songs are done").clicked() {
                                let job = newer.clone();
                                let done = background(ui.ctx().clone(), move || {
                                    job.install(&place).map_err(|e| format!("{e:#}"))
                                });
                                *self = News::Installing(newer, done);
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
}

fn background<T: Send + 'static>(ctx: egui::Context, work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (send, receive) = channel();
    std::thread::spawn(move || {
        let _ = send.send(work());
        ctx.request_repaint();
    });
    receive
}
