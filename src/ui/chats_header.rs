//! The chat list's header: "Chats" with the connection's state under it while it is not plain,
//! the new chat button and the ⋮ menu (new group, starred messages, select chats, lists,
//! business tools, app lock, log out). The archived chats have their own header and note.

use egui::{FontId, Rect, Sense, Stroke, Ui, pos2, vec2};

use crate::app::{App, Connection, Section};
use crate::lists::Editor;
use crate::theme::{self, glyph};
use crate::ui::new_chat::{Page, open};
use crate::ui::new_group::Members;
use crate::ui::{icon_button, paint_text};

/// The Chats header.
pub fn chats(app: &mut App, ui: &mut Ui) {
    let full = ui.max_rect();
    let (header, _) = ui.allocate_exact_size(vec2(full.width(), 60.0), Sense::hover());
    ui.painter().rect_filled(header, 0.0, theme::BAR);
    let status = match (&app.connection, app.syncing) {
        (Connection::Online, Some(progress)) => Some((
            t!("Syncing history… {progress}%", progress = progress),
            theme::ACCENT,
        )),
        (Connection::Online, None) => None,
        (Connection::Connecting, _) => Some((t!("Connecting…").to_owned(), theme::YELLOW)),
        (Connection::Reconnecting(_), _) => Some((t!("Reconnecting…").to_owned(), theme::YELLOW)),
    };
    let text_width = full.width() - 20.0 - 96.0;
    let title_y = if status.is_some() {
        header.center().y - 9.0
    } else {
        header.center().y
    };
    paint_text(
        ui,
        pos2(header.left() + 20.0, title_y),
        t!("Chats"),
        theme::bold(19.0),
        theme::BRIGHT,
        text_width,
    );
    if let Some((status, color)) = status {
        paint_text(
            ui,
            pos2(header.left() + 20.0, header.center().y + 11.0),
            &status,
            FontId::proportional(12.0),
            color,
            text_width,
        );
    }
    let new_chat = Rect::from_center_size(
        pos2(header.right() - 64.0, header.center().y),
        vec2(34.0, 34.0),
    );
    let mut new_ui = ui.new_child(egui::UiBuilder::new().max_rect(new_chat));
    if icon_button(&mut new_ui, glyph::NEW_CHAT, t!("New chat"), 34.0).clicked() {
        crate::ui::new_chat::open_new_chat(app);
    }
    let menu = Rect::from_center_size(
        pos2(header.right() - 28.0, header.center().y),
        vec2(34.0, 34.0),
    );
    let response = more_button(ui, menu, t!("Menu"));
    let mut popup = egui::Popup::menu(&response);
    if app.tools.demo_menu == Some("chats") {
        popup = popup.open_memory(egui::SetOpenCommand::Bool(true));
    }
    popup.show(|ui| menu_entries(app, ui));
}

/// A round button with three dots one over the other (⋮), as the official app's menus have.
pub fn more_button(ui: &mut Ui, rect: Rect, tooltip: &str) -> egui::Response {
    let response = ui
        .interact(rect, egui::Id::unique(("more", tooltip)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip);
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
    if response.hovered() || open {
        ui.painter()
            .circle_filled(rect.center(), rect.width() / 2.0, theme::HOVER);
    }
    let color = if response.hovered() || open {
        theme::BRIGHT
    } else {
        theme::MUTED
    };
    for dy in [-6.0, 0.0, 6.0] {
        ui.painter()
            .circle_filled(rect.center() + vec2(0.0, dy), 1.9, color);
    }
    response
}

fn menu_entries(app: &mut App, ui: &mut Ui) {
    ui.set_min_width(200.0);
    ui.spacing_mut().button_padding = vec2(12.0, 7.0);
    if ui.button(t!("New group")).clicked() {
        open(app, Page::Members(Members::default()));
        ui.close();
    }
    if ui.button(t!("Starred messages")).clicked() {
        app.open_starred();
        ui.close();
    }
    if ui.button(t!("Select chats")).clicked() {
        crate::ui::select::start(app);
        ui.close();
    }
    ui.menu_button(t!("Lists"), |ui| lists_menu(app, ui));
    if ui.button(t!("Business tools")).clicked() {
        crate::ui::rail::go(app, Section::Business);
        ui.close();
    }
    if ui.button(t!("App lock")).clicked() {
        app.lock_now();
        ui.close();
    }
    ui.separator();
    if ui
        .button(egui::RichText::new(t!("Log out")).color(theme::RED))
        .clicked()
    {
        app.confirm_logout = true;
        ui.close();
    }
}

/// The menu's "Lists": the favorites and each list open in the list editor, or a new list.
pub fn lists_menu(app: &mut App, ui: &mut Ui) {
    ui.set_min_width(180.0);
    if ui.button(t!("Edit favorites")).clicked() {
        let members: Vec<String> = app.lists.favorites().cloned().collect();
        app.lists.editor = Some(Editor::for_favorites(members));
        ui.close();
    }
    for list in app.lists.shown.clone() {
        if ui.button(&list.name).clicked() {
            let members: Vec<String> = app.lists.members(&list.id).cloned().collect();
            app.lists.editor = Some(Editor::for_list(&list, members));
            ui.close();
        }
    }
    ui.separator();
    if ui.button(t!("New list…")).clicked() {
        app.lists.editor = Some(Editor::new_list(Vec::new()));
        ui.close();
    }
}

/// The archived chats' header: a back arrow to the chats and "Archived".
pub fn archived(app: &mut App, ui: &mut Ui) {
    if crate::ui::new_chat::header(ui, t!("Archived")) {
        crate::ui::rail::go(app, Section::Chats);
    }
}

/// The note over the archived chats.
pub fn archived_note(ui: &mut Ui) {
    let width = ui.available_width();
    let mut job = egui::text::LayoutJob::simple(
        t!("These chats stay archived when new messages are received. To change this experience, go to Settings > Chats on your phone.")
            .to_owned(),
        FontId::proportional(13.0),
        theme::MUTED,
        width - 48.0,
    );
    job.halign = egui::Align::Center;
    let galley = ui.painter().layout_job(job);
    let height = galley.size().y;
    let (rect, _) = ui.allocate_exact_size(vec2(width, height + 28.0), Sense::hover());
    ui.painter().galley(
        pos2(rect.center().x, rect.top() + 14.0),
        galley,
        theme::MUTED,
    );
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme::LINE.gamma_multiply(0.6)),
    );
}
