//! What everything looks like, and the pieces windows are put together from.

use eframe::egui::{self, Button, Color32, CornerRadius, FontFamily, FontId, RichText, Stroke, TextStyle, vec2};
use std::path::Path;

pub const GREEN: Color32 = Color32::from_rgb(110, 200, 120);
pub const AMBER: Color32 = Color32::from_rgb(235, 180, 80);
pub const RED: Color32 = Color32::from_rgb(240, 110, 110);
pub const WEAK: Color32 = Color32::from_gray(140);
/// A name that's green, but not as loud.
pub const SOFT_GREEN: Color32 = Color32::from_rgb(143, 201, 160);
const TEXT: Color32 = Color32::from_gray(216);
const LINE: Color32 = Color32::from_gray(58);
pub const BAR: Color32 = Color32::from_gray(35);

pub fn dress(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(12.0, 6.0);
        style.spacing.interact_size.y = 28.0;
        let size = |size| FontId::new(size, FontFamily::Proportional);
        style.text_styles.insert(TextStyle::Body, size(14.0));
        style.text_styles.insert(TextStyle::Button, size(13.5));
        style.text_styles.insert(TextStyle::Small, size(12.0));
        style.text_styles.insert(TextStyle::Heading, size(18.0));
        let visuals = &mut style.visuals;
        visuals.panel_fill = Color32::from_gray(27);
        visuals.window_fill = Color32::from_gray(38);
        visuals.window_stroke = Stroke::new(1.0, Color32::from_gray(72));
        visuals.extreme_bg_color = Color32::from_gray(18);
        visuals.selection.bg_fill = Color32::from_rgb(49, 73, 92);
        visuals.selection.stroke = Stroke::new(1.0, Color32::from_rgb(111, 178, 232));
        visuals.hyperlink_color = Color32::from_rgb(111, 178, 232);
        visuals.weak_text_color = Some(WEAK);
        let widgets = &mut visuals.widgets;
        widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        widgets.noninteractive.fg_stroke.color = TEXT;
        for (widget, gray) in [
            (&mut widgets.inactive, 56),
            (&mut widgets.hovered, 72),
            (&mut widgets.active, 84),
            (&mut widgets.open, 56),
        ] {
            widget.weak_bg_fill = Color32::from_gray(gray);
            widget.bg_fill = Color32::from_gray(gray);
            widget.fg_stroke.color = if gray == 56 { TEXT } else { Color32::WHITE };
            widget.corner_radius = CornerRadius::same(4);
            widget.expansion = 0.0;
        }
        widgets.inactive.bg_stroke = Stroke::new(1.0, LINE);
    });
}

/// The button for what most people want to do here.
pub fn green(text: impl Into<String>) -> Button<'static> {
    Button::new(RichText::new(text).color(Color32::WHITE)).fill(Color32::from_rgb(40, 110, 70))
}

/// A button that takes something away.
pub fn red(text: impl Into<String>) -> Button<'static> {
    Button::new(RichText::new(text).color(Color32::from_rgb(240, 154, 154)))
}

/// A choice with its name above it.
pub fn field<R>(ui: &mut egui::Ui, name: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.label(RichText::new(name).small().color(WEAK));
        ui.horizontal_wrapped(add).inner
    })
    .inner
}

/// A line of text somebody can change. True once they're done with it.
pub fn text_field(ui: &mut egui::Ui, name: &str, text: &mut String) -> egui::Response {
    field(ui, name, |ui| {
        let id = ui.make_persistent_id(name);
        let edit = egui::TextEdit::singleline(text).id(id).desired_width(f32::INFINITY).margin(vec2(8.0, 6.0));
        let response = ui.add(edit);
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_label(name));
        response
    })
}

/// What small windows are in.
pub fn popup(ctx: &egui::Context) -> egui::Frame {
    egui::Frame::popup(&ctx.global_style()).fill(Color32::from_gray(38)).inner_margin(20.0)
}

/// A bar that takes all the room there is, how far it is, and a button. True if that's clicked.
pub fn progress(ui: &mut egui::Ui, done: f32, text: &str) -> bool {
    let (width, height) = (ui.available_width(), ui.spacing().interact_size.y);
    let layout = egui::Layout::right_to_left(egui::Align::Center);
    ui.allocate_ui_with_layout(vec2(width, height), layout, |ui| {
        let stop = ui.button("Stop").clicked();
        ui.label(text);
        let bar = egui::ProgressBar::new(done).desired_width(ui.available_width()).desired_height(8.0);
        ui.add(bar.fill(Color32::from_rgb(74, 165, 108)));
        stop
    })
    .inner
}

/// A line of buttons on the right, the last one first.
pub fn on_the_right<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.horizontal(|ui| ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add).inner).inner
}

pub fn small_choice<T: PartialEq>(ui: &mut egui::Ui, current: &mut T, value: T, name: &str) {
    let on = *current == value;
    if ui.add(Button::selectable(on, name)).clicked() {
        *current = value;
    }
}

/// Something in a list.
#[derive(Default)]
pub struct Row<'a> {
    pub name: &'a str,
    /// Smaller, below the name.
    pub below: &'a str,
    /// On the right.
    pub status: &'a str,
    pub picked: bool,
    /// Picked, but something inside it is what's being looked at.
    pub faded: bool,
    pub color: Option<Color32>,
    pub name_color: Option<Color32>,
}

pub const TALL: f32 = 46.0;

impl Row<'_> {
    pub fn show(&self, ui: &mut egui::Ui) -> egui::Response {
        let height = if self.below.is_empty() { 32.0 } else { TALL };
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::click());
        response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, self.picked, self.name));
        if !ui.is_rect_visible(rect) {
            return response;
        }
        let visuals = ui.visuals();
        if self.picked {
            let gray = Color32::from_gray(if response.hovered() { 62 } else { 52 });
            ui.painter().rect_filled(rect, 5.0, if self.faded { gray } else { visuals.selection.bg_fill });
        } else if response.hovered() {
            ui.painter().rect_filled(rect, 5.0, Color32::from_gray(40));
        }
        let strong = self.name_color.unwrap_or(if self.picked { Color32::WHITE } else { TEXT });
        let color = self.color.unwrap_or(WEAK);
        let inner = rect.shrink2(vec2(10.0, 5.0));
        let text = |text: &str, style: TextStyle, color, width: f32| {
            let mut job = egui::text::LayoutJob::simple_singleline(text.into(), style.resolve(ui.style()), color);
            job.wrap = egui::text::TextWrapping::truncate_at_width(width);
            ui.fonts_mut(|f| f.layout_job(job))
        };
        let status = text(self.status, TextStyle::Small, color, inner.width() * 0.6);
        let room = inner.width() - status.size().x - 10.0;
        let name = text(self.name, TextStyle::Body, strong, room);
        let painter = ui.painter();
        let middle = |height: f32| vec2(0.0, (inner.height() - height) / 2.0);
        painter.galley(inner.right_top() + middle(status.size().y) - vec2(status.size().x, 0.0), status, color);
        if self.below.is_empty() {
            painter.galley(inner.left_top() + middle(name.size().y), name, strong);
        } else {
            let below = text(self.below, TextStyle::Small, WEAK, room);
            painter.galley(inner.left_top(), name, strong);
            painter.galley(inner.left_bottom() - vec2(0.0, below.size().y), below, WEAK);
        }
        response
    }
}

/// Show a folder in the system's own file manager.
pub fn open(folder: &Path) {
    // Nobody wants windows to open from tests.
    if cfg!(test) {
        return;
    }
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

pub fn songs(count: usize) -> String {
    if count == 1 { "1 song".into() } else { format!("{count} songs") }
}
