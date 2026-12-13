//! The orders page: the orders customers sent in chats (found among the stored messages),
//! newest first, with their status and total; an order's own page asks WhatsApp for its lines.

use egui::{Align2, FontId, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};

use crate::app::{App, Section};
use crate::business::{Order, OrderStatus, money};
use crate::theme::{self, glyph};
use crate::ui::business::{Bar, bar, column, middle, note, primary};

pub fn page(app: &mut App, ui: &mut Ui) {
    let key = app.business.orders.open.clone();
    let open = key.as_ref().and_then(|(chat, id)| {
        app.business
            .orders
            .orders
            .iter()
            .find(|o| &o.chat == chat && &o.id == id)
            .cloned()
    });
    let title = match &open {
        Some(order) => t!("Order from {name}", name = app.chat_title_for(&order.chat)),
        None => t!("Orders").to_owned(),
    };
    match bar(ui, &title, open.is_some(), app.business.orders.loading) {
        Bar::Close => {
            app.business.page = None;
            app.business.orders.open = None;
            return;
        }
        Bar::Back => {
            app.business.orders.open = None;
            return;
        }
        Bar::Stay => {}
    }
    let mut picked = None;
    let mut chat_to_open = None;
    egui::ScrollArea::vertical()
        .id_salt(("business-orders", open.is_some()))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(18.0);
            column(ui, |ui| match &open {
                Some(order) => {
                    if order_page(app, ui, order) {
                        chat_to_open = Some(order.chat.clone());
                    }
                }
                None => {
                    let orders = app.business.orders.orders.clone();
                    if orders.is_empty() {
                        if app.business.orders.loading {
                            middle(ui, true, t!("Looking for orders in your chats…"));
                        } else {
                            middle(ui, false, t!("No orders yet"));
                            ui.add_space(8.0);
                            ui.vertical_centered(|ui| {
                                note(
                                    ui,
                                    t!("Orders customers send from your catalog show here."),
                                );
                            });
                        }
                        return;
                    }
                    for order in &orders {
                        if order_row(app, ui, order).clicked() {
                            picked = Some(order.clone());
                        }
                    }
                    ui.add_space(14.0);
                    note(
                        ui,
                        t!("Orders sent in chats on this computer, from the messages it keeps. Payments and order updates are handled on your phone."),
                    );
                }
            });
            ui.add_space(24.0);
        });
    if let Some(order) = picked {
        app.business.orders.open = Some((order.chat.clone(), order.id.clone()));
        app.order_details(&order);
    }
    if let Some(chat) = chat_to_open {
        let ctx = ui.ctx().clone();
        crate::ui::rail::go(app, Section::Chats);
        app.open_chat(&ctx, chat);
    }
}

fn status(status: OrderStatus) -> (&'static str, egui::Color32) {
    match status {
        OrderStatus::Inquiry => (t!("Order pending"), theme::YELLOW),
        OrderStatus::Accepted => (t!("Order accepted"), theme::ACCENT),
        OrderStatus::Declined => (t!("Order declined"), theme::RED),
    }
}

/// The items and the total, as one line.
fn summary(order: &Order) -> String {
    let items = tn!("{n} item|{n} items", n = order.items);
    match &order.total {
        Some(total) => format!("{items} · {}", money(total)),
        None => items,
    }
}

fn order_row(app: &mut App, ui: &mut Ui, order: &Order) -> egui::Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, 68.0), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.hovered() {
        ui.painter().rect_filled(rect, 8.0, theme::HOVER);
    }
    let title = app.chat_title_for(&order.chat);
    let photo = Rect::from_center_size(pos2(rect.left() + 32.0, rect.center().y), vec2(44.0, 44.0));
    crate::ui::avatar(app, ui, photo, &order.chat, &title);
    let left = rect.left() + 68.0;
    let (status_text, color) = status(order.status);
    let time = crate::ui::list_time(order.ts);
    let time_width = ui
        .painter()
        .layout_no_wrap(time.clone(), FontId::proportional(12.0), theme::FAINT)
        .size()
        .x;
    crate::ui::paint_text(
        ui,
        pos2(left, rect.center().y - 11.0),
        &title,
        theme::bold(15.0),
        theme::BRIGHT,
        rect.right() - left - time_width - 24.0,
    );
    ui.painter().text(
        pos2(rect.right() - 12.0, rect.center().y - 11.0),
        Align2::RIGHT_CENTER,
        time,
        FontId::proportional(12.0),
        theme::FAINT,
    );
    let status_width = ui
        .painter()
        .layout_no_wrap(status_text.to_owned(), FontId::proportional(13.0), color)
        .size()
        .x;
    ui.painter().text(
        pos2(left, rect.center().y + 11.0),
        Align2::LEFT_CENTER,
        glyph::ORDERS,
        theme::icon(12.0),
        theme::MUTED,
    );
    crate::ui::paint_text(
        ui,
        pos2(left + 20.0, rect.center().y + 11.0),
        &summary(order),
        FontId::proportional(13.5),
        theme::MUTED,
        rect.right() - left - 20.0 - status_width - 28.0,
    );
    ui.painter().text(
        pos2(rect.right() - 12.0, rect.center().y + 11.0),
        Align2::RIGHT_CENTER,
        status_text,
        FontId::proportional(13.0),
        color,
    );
    response
}

/// An order: when and how it stands, its lines and totals as WhatsApp answers them, and the
/// customer's note. Returns whether its chat should open.
fn order_page(app: &mut App, ui: &mut Ui, order: &Order) -> bool {
    let (status_text, color) = status(order.status);
    let when = chrono::DateTime::from_timestamp(order.ts, 0)
        .map(|t| t.with_timezone(&chrono::Local))
        .map(|t| format!("{} · {}", crate::i18n::date(&t), t.format("%H:%M")))
        .unwrap_or_default();
    ui.horizontal(|ui| {
        ui.label(RichText::new(status_text).size(15.0).color(color));
        ui.label(RichText::new(when).size(13.5).color(theme::MUTED));
    });
    if !order.title.is_empty() {
        ui.add_space(4.0);
        ui.label(RichText::new(&order.title).size(15.0).color(theme::BRIGHT));
    }
    ui.add_space(16.0);
    let key = (order.chat.clone(), order.id.clone());
    match app.business.orders.details.get(&key).cloned() {
        None | Some(None) => {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0).color(theme::MUTED));
                ui.label(
                    RichText::new(t!("Loading the order…"))
                        .size(14.0)
                        .color(theme::MUTED),
                );
            });
            ui.add_space(8.0);
            ui.label(RichText::new(summary(order)).size(15.0).color(theme::TEXT));
        }
        Some(Some(Err(error))) => {
            ui.add(
                egui::Label::new(
                    RichText::new(t!("Could not load the order: {error}", error = error))
                        .size(14.0)
                        .color(theme::MUTED),
                )
                .wrap(),
            );
            ui.add_space(8.0);
            ui.label(RichText::new(summary(order)).size(15.0).color(theme::TEXT));
        }
        Some(Some(Ok(details))) => {
            let width = ui.available_width();
            for line in &details.lines {
                let (rect, _) = ui.allocate_exact_size(
                    vec2(width, if line.variant.is_empty() { 34.0 } else { 50.0 }),
                    Sense::hover(),
                );
                let price = line.price.as_ref().map(money).unwrap_or_default();
                let price_width = ui
                    .painter()
                    .layout_no_wrap(price.clone(), FontId::proportional(14.5), theme::TEXT)
                    .size()
                    .x;
                let top = if line.variant.is_empty() {
                    rect.center().y
                } else {
                    rect.top() + 16.0
                };
                crate::ui::paint_text(
                    ui,
                    pos2(rect.left(), top),
                    &format!("{} × {}", line.quantity, line.name),
                    FontId::proportional(15.0),
                    theme::BRIGHT,
                    width - price_width - 20.0,
                );
                ui.painter().text(
                    pos2(rect.right(), top),
                    Align2::RIGHT_CENTER,
                    price,
                    FontId::proportional(14.5),
                    theme::TEXT,
                );
                if !line.variant.is_empty() {
                    crate::ui::paint_text(
                        ui,
                        pos2(rect.left(), rect.top() + 36.0),
                        &line.variant,
                        FontId::proportional(13.0),
                        theme::MUTED,
                        width - price_width - 20.0,
                    );
                }
            }
            ui.add_space(6.0);
            let line = ui.cursor().top();
            ui.painter()
                .hline(ui.max_rect().x_range(), line, Stroke::new(1.0, theme::LINE));
            ui.add_space(10.0);
            let total = |ui: &mut Ui, label: &str, value: String, bold: bool| {
                let (rect, _) = ui.allocate_exact_size(vec2(width, 26.0), Sense::hover());
                let font = if bold {
                    theme::bold(15.5)
                } else {
                    FontId::proportional(14.5)
                };
                ui.painter().text(
                    rect.left_center(),
                    Align2::LEFT_CENTER,
                    label,
                    font.clone(),
                    if bold { theme::BRIGHT } else { theme::MUTED },
                );
                ui.painter().text(
                    rect.right_center(),
                    Align2::RIGHT_CENTER,
                    value,
                    font,
                    theme::BRIGHT,
                );
            };
            if let Some(subtotal) = &details.subtotal {
                total(ui, t!("Subtotal"), money(subtotal), false);
            }
            if let Some(sum) = details.total.as_ref().or(order.total.as_ref()) {
                total(ui, t!("Total"), money(sum), true);
            }
        }
    }
    if !order.note.trim().is_empty() {
        ui.add_space(16.0);
        ui.label(RichText::new(t!("Message")).size(13.5).color(theme::ACCENT));
        ui.add_space(4.0);
        ui.add(
            egui::Label::new(
                RichText::new(order.note.trim())
                    .size(15.0)
                    .color(theme::TEXT),
            )
            .wrap(),
        );
    }
    ui.add_space(22.0);
    let open = primary(ui, t!("Open chat"), true).clicked();
    ui.add_space(14.0);
    note(
        ui,
        t!("Order updates and payment requests are sent from your phone."),
    );
    open
}
