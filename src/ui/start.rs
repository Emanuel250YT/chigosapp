//! The right side while no chat is open: "Send document" (a chat, then a file), "Add contact"
//! (the new contact page) and "Invite a friend" (an invitation copied to the clipboard), and the
//! encryption note at the foot. A document picked here waits in the chat's composer to be sent.

use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Key, Margin, Pos2, Rect, RichText, Sense, Ui,
    Vec2, pos2, vec2,
};

use crate::app::{App, Section};
use crate::model::ChatId;
use crate::theme::{self, glyph};
use crate::ui::new_chat::{ContactForm, Page};

/// The link in the invitation: WhatsApp's own download page.
pub const DOWNLOAD_LINK: &str = "https://www.whatsapp.com/download";

/// The invitation a friend gets, in the interface's language.
pub fn invitation() -> String {
    t!(
        "Let's chat on WhatsApp! It's a fast, simple, and secure app we can use to message and call each other for free. Get it at {link}",
        link = DOWNLOAD_LINK
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    SendDocument,
    AddContact,
    Invite,
}

pub fn empty(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, theme::CHAT);
    let c = rect.center();
    let actions = [
        (Action::SendDocument, glyph::DOCUMENT, t!("Send document")),
        (Action::AddContact, glyph::ADD_PERSON, t!("Add contact")),
        (Action::Invite, glyph::SHARE, t!("Invite a friend")),
    ];
    // As wide as the room allows, up to a comfortable spacing.
    let step = ((rect.width() - 60.0) / 3.0).clamp(96.0, 148.0);
    let mut clicked = None;
    for (index, (action, icon, label)) in actions.into_iter().enumerate() {
        let x = c.x + (index as f32 - 1.0) * step;
        let center = pos2(x, c.y - 30.0);
        let circle = Rect::from_center_size(center, vec2(76.0, 76.0));
        let response = ui
            .interact(
                circle.union(Rect::from_center_size(
                    pos2(x, center.y + 62.0),
                    vec2(step - 8.0, 36.0),
                )),
                egui::Id::unique(("start-action", index)),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let fill = if response.hovered() {
            theme::SELECTED
        } else {
            theme::INPUT
        };
        ui.painter().circle_filled(center, 38.0, fill);
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            icon,
            theme::icon(26.0),
            if response.hovered() {
                theme::ACCENT
            } else {
                theme::BRIGHT
            },
        );
        let galley = ui.painter().layout(
            label.to_owned(),
            FontId::proportional(14.0),
            theme::TEXT,
            step - 12.0,
        );
        let size = galley.size();
        ui.painter()
            .galley(pos2(x - size.x / 2.0, center.y + 50.0), galley, theme::TEXT);
        if response.clicked() {
            clicked = Some(action);
        }
    }
    let wrap = (rect.width() - 40.0).max(120.0);
    #[cfg(windows)]
    let welcome = t!("Your WhatsApp, native on Windows. Pick a chat to start.").to_owned();
    #[cfg(not(windows))]
    let welcome = t!(
        "Your WhatsApp, native on {system}. Pick a chat to start.",
        system = if cfg!(target_os = "macos") {
            "macOS"
        } else {
            "Linux"
        }
    );
    let mut job =
        egui::text::LayoutJob::simple(welcome, FontId::proportional(14.0), theme::FAINT, wrap);
    job.halign = egui::Align::Center;
    let galley = ui.painter().layout_job(job);
    ui.painter()
        .galley(pos2(c.x, c.y + 86.0), galley, theme::FAINT);
    let mut note = egui::text::LayoutJob::simple(
        t!("🔒 Your personal messages are end-to-end encrypted").to_owned(),
        FontId::proportional(12.5),
        theme::FAINT,
        wrap,
    );
    note.halign = egui::Align::Center;
    let galley = ui.painter().layout_job(note);
    let height = galley.size().y;
    ui.painter().galley(
        pos2(c.x, rect.bottom() - 36.0 - height / 2.0),
        galley,
        theme::FAINT,
    );
    match clicked {
        Some(Action::SendDocument) => app.tools.send_document = Some(ChatPicker::default()),
        Some(Action::AddContact) => add_contact(app),
        Some(Action::Invite) => {
            ui.ctx().copy_text(invitation());
            app.notify(t!(
                "Invitation copied: paste it in a message, an email or a post"
            ));
        }
        None => {}
    }
}

/// Opens the new contact page on the chat list.
fn add_contact(app: &mut App) {
    if !matches!(app.section, Section::Chats | Section::Archived) {
        crate::ui::rail::go(app, Section::Chats);
    }
    crate::ui::new_chat::open(app, Page::Contact(ContactForm::with_number("")));
}

/// "Send document": the chats to pick the one it goes to.
#[derive(Default)]
pub struct ChatPicker {
    pub search: String,
}

/// The chat picker, over everything while open. A chat picked opens with the file dialog.
pub fn dialog(app: &mut App, ctx: &egui::Context) {
    let Some(mut picker) = app.tools.send_document.take() else {
        return;
    };
    egui::Area::new(egui::Id::unique("send-document-dim"))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, |ui| {
            let screen = ctx.content_rect();
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(150));
            ui.allocate_rect(screen, Sense::click());
        });
    let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
    let mut picked: Option<ChatId> = None;
    egui::Area::new(egui::Id::unique("send-document"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            Frame::new()
                .fill(theme::BAR)
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(22))
                .show(ui, |ui| {
                    ui.set_width(400.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(t!("Send document to…"))
                                .font(theme::bold(18.0))
                                .color(theme::BRIGHT),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if crate::ui::icon_button(ui, glyph::CLOSE, t!("Close"), 30.0).clicked()
                            {
                                close = true;
                            }
                        });
                    });
                    ui.add_space(10.0);
                    let search = crate::ui::search_field(
                        ui,
                        &mut picker.search,
                        egui::Id::unique("send-document-search"),
                        t!("Search chats"),
                        400.0,
                    );
                    if !search.has_focus() && picker.search.is_empty() {
                        search.request_focus();
                    }
                    ui.add_space(6.0);
                    let query = crate::search::fold(picker.search.trim());
                    let chats: Vec<(ChatId, String)> = app
                        .chats
                        .iter()
                        .filter(|c| !c.left)
                        .map(|c| (c.id.clone(), app.chat_title(c)))
                        .filter(|(_, title)| {
                            query.is_empty() || crate::search::fold(title).contains(&query)
                        })
                        .collect();
                    egui::ScrollArea::vertical()
                        .id_salt("send-document-chats")
                        .max_height(340.0)
                        .auto_shrink([false, false])
                        .show_rows(ui, 56.0, chats.len(), |ui, range| {
                            for (jid, title) in &chats[range] {
                                let (rect, _) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), 56.0),
                                    Sense::hover(),
                                );
                                if crate::ui::new_chat::chat_row(
                                    app, ui, rect, jid, title, "", None,
                                )
                                .clicked()
                                {
                                    picked = Some(jid.clone());
                                }
                            }
                        });
                    if chats.is_empty() {
                        ui.label(RichText::new(t!("No chats found")).color(theme::MUTED));
                    }
                });
        });
    if let Some(chat) = picked {
        app.open_chat(ctx, chat);
        if app.demo {
            return;
        }
        if let Some(files) = rfd::FileDialog::new()
            .set_title(t!("Send documents"))
            .pick_files()
        {
            // Sent untouched, as the paperclip's "Document" sends them.
            app.attach_menu.documents.extend(files.iter().cloned());
            for file in &files {
                app.attach_menu.view_once.remove(file);
            }
            app.attach(files);
        }
        return;
    }
    if !close {
        app.tools.send_document = Some(picker);
    }
}

/// Demo scenes: `home` (nothing open) and `send-document` (its chat picker).
pub fn demo(app: &mut App, ctx: &egui::Context, scene: &str) {
    app.close_chat(ctx);
    if scene == "send-document" {
        app.tools.send_document = Some(ChatPicker::default());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_invitation_links_whatsapps_download_page() {
        assert!(super::invitation().ends_with("https://www.whatsapp.com/download"));
    }
}
