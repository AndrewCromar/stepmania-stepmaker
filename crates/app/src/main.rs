#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod dialogs;
mod library;
mod look;
mod maker;
mod news;
mod notify;
mod queue;
mod repos;
mod share;

fn main() -> eframe::Result {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/icon.png")).unwrap_or_default();
    let viewport = eframe::egui::ViewportBuilder::default()
        .with_title("Stepmaker")
        .with_icon(icon)
        .with_app_id("stepmania-stepmaker")
        .with_inner_size([1100.0, 680.0])
        .with_min_inner_size([820.0, 480.0]);
    #[allow(unused_mut)]
    let mut options = eframe::NativeOptions { viewport, ..Default::default() };
    // The window library can't receive dropped files on Wayland yet, so go
    // through XWayland when it's there.
    #[cfg(target_os = "linux")]
    if std::env::var_os("DISPLAY").is_some_and(|d| !d.is_empty()) {
        use winit::platform::x11::EventLoopBuilderExtX11;
        options.event_loop_builder = Some(Box::new(|builder| {
            builder.with_x11();
        }));
    }
    // Songs can also be given on the command line, or with "Open with".
    let songs = std::env::args_os().skip(1).map(Into::into).collect();
    eframe::run_native("stepmania-stepmaker", options, Box::new(|cc| Ok(Box::new(app::App::new(cc, songs)))))
}
