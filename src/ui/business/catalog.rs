//! The catalog page: the products in a grid (picture, name, price, stock), filtered by
//! collection; a product's own page; and sending a product to a chat. Products are added and
//! edited on the phone: WhatsApp's catalog editing is not in the library.

use egui::{Align2, FontId, Rect, RichText, Sense, Stroke, TextEdit, Ui, pos2, vec2};

use crate::app::App;
use crate::business::{Availability, Product, ShareDialog, money, product_link};
use crate::theme::{self, glyph};
use crate::ui::business::{
    Bar, bar, column, dialog, input, link, middle, note, picture, primary, secondary,
};

/// The grid's tiles at their narrowest, and the room between them.
const TILE: f32 = 150.0;
const GAP: f32 = 18.0;

enum Action {
    Open(String),
    Back,
    Share(Box<Product>),
    CopyLink(String),
    Web(String),
    More,
    Retry,
}

pub fn page(app: &mut App, ui: &mut Ui) {
    let open = app
        .business
        .catalog
        .open
        .as_ref()
        .and_then(|id| app.business.catalog.products.iter().find(|p| &p.id == id))
        .cloned();
    let title = open.as_ref().map_or(t!("Catalog"), |p| p.name.as_str());
    let title = if title.is_empty() {
        t!("Product")
    } else {
        title
    };
    let busy = app.business.catalog.loading && !app.business.catalog.products.is_empty();
    match bar(ui, title, open.is_some(), busy) {
        Bar::Close => {
            app.business.page = None;
            app.business.catalog.open = None;
            return;
        }
        Bar::Back => {
            app.business.catalog.open = None;
            return;
        }
        Bar::Stay => {}
    }
    let mut actions = Vec::new();
    egui::ScrollArea::vertical()
        .id_salt(("business-catalog", open.is_some()))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(22.0);
            column(ui, |ui| match &open {
                Some(product) => product_page(app, ui, product, &mut actions),
                None => grid(app, ui, &mut actions),
            });
            ui.add_space(30.0);
        });
    let mine = app.me.clone().unwrap_or_default();
    for action in actions {
        match action {
            Action::Open(id) => app.business.catalog.open = Some(id),
            Action::Back => app.business.catalog.open = None,
            Action::Share(product) => {
                app.business.share = Some(ShareDialog {
                    product: *product,
                    search: String::new(),
                })
            }
            Action::CopyLink(id) => {
                ui.ctx().copy_text(product_link(&id, &mine));
                app.notify(t!("Link copied"));
            }
            Action::Web(url) => ui.ctx().open_url(egui::OpenUrl::new_tab(url)),
            Action::More => app.more_products(),
            Action::Retry => {
                app.business.catalog.asked = false;
                app.business.catalog.error = None;
                let ctx = ui.ctx().clone();
                app.open_business_page(&ctx, crate::business::Page::Catalog);
            }
        }
    }
}

fn grid(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let catalog = &app.business.catalog;
    if catalog.products.is_empty() {
        if catalog.loading {
            middle(ui, true, t!("Loading…"));
        } else if let Some(error) = catalog.error.clone() {
            middle(
                ui,
                false,
                &t!("Could not load your catalog: {error}", error = error),
            );
            ui.add_space(14.0);
            ui.vertical_centered(|ui| {
                if secondary(ui, t!("Try again")).clicked() {
                    actions.push(Action::Retry);
                }
            });
        } else {
            middle(ui, false, t!("Your catalog is empty"));
            ui.add_space(8.0);
            ui.vertical_centered(|ui| {
                note(
                    ui,
                    t!("Add products and services on your phone: they show here."),
                );
            });
        }
        return;
    }
    // The collections, as chips; the first shows every product.
    let collections: Vec<String> = catalog.collections.iter().map(|c| c.name.clone()).collect();
    let mut chosen = catalog.collection;
    if !collections.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            if chip(ui, t!("All"), chosen.is_none()).clicked() {
                chosen = None;
            }
            for (index, name) in collections.iter().enumerate() {
                if chip(ui, name, chosen == Some(index)).clicked() {
                    chosen = Some(index);
                }
            }
        });
        ui.add_space(14.0);
    }
    app.business.catalog.collection = chosen;
    let catalog = &app.business.catalog;
    let products: Vec<Product> = match chosen.and_then(|i| catalog.collections.get(i)) {
        Some(collection) => catalog
            .products
            .iter()
            .filter(|p| collection.products.contains(&p.id))
            .cloned()
            .collect(),
        None => catalog.products.clone(),
    };
    let more = catalog.after.is_some() && chosen.is_none();
    let loading = catalog.loading;
    ui.label(
        RichText::new(tn!("{n} item|{n} items", n = products.len()))
            .size(13.0)
            .color(theme::MUTED),
    );
    ui.add_space(12.0);
    let width = ui.available_width();
    let columns = (((width + GAP) / (TILE + GAP)).floor() as usize).max(1);
    let tile = (width - GAP * (columns - 1) as f32) / columns as f32;
    for chunk in products.chunks(columns) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for product in chunk {
                if product_tile(app, ui, product, tile).clicked() {
                    actions.push(Action::Open(product.id.clone()));
                }
            }
        });
        ui.add_space(18.0);
    }
    if more {
        ui.vertical_centered(|ui| {
            if loading {
                ui.add(egui::Spinner::new().size(18.0).color(theme::MUTED));
            } else if secondary(ui, t!("Show more")).clicked() {
                actions.push(Action::More);
            }
        });
        ui.add_space(12.0);
    }
    ui.add_space(8.0);
    note(ui, t!("Add and edit products on your phone."));
}

fn chip(ui: &mut Ui, text: &str, selected: bool) -> egui::Response {
    let button = egui::Button::new(RichText::new(text).size(13.5).color(if selected {
        theme::CHAT
    } else {
        theme::TEXT
    }))
    .fill(if selected {
        theme::ACCENT
    } else {
        theme::INPUT
    })
    .corner_radius(14.0)
    .min_size(vec2(0.0, 28.0));
    ui.add(button)
}

/// A product in the grid: its picture, name, price and, when so, that it is out of stock or
/// hidden. No frame: the picture's corners mark it.
fn product_tile(app: &mut App, ui: &mut Ui, product: &Product, width: f32) -> egui::Response {
    ui.vertical(|ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 2.0;
        let (rect, _) = ui.allocate_exact_size(vec2(width, width), Sense::hover());
        product_picture(app, ui, product, rect, false);
        ui.add_space(6.0);
        ui.add(
            egui::Label::new(
                RichText::new(product_name(product))
                    .size(14.5)
                    .color(theme::BRIGHT),
            )
            .truncate(),
        );
        price_line(ui, product, 13.5);
        if product.availability == Availability::OutOfStock {
            ui.label(
                RichText::new(t!("Out of stock"))
                    .size(12.5)
                    .color(theme::RED),
            );
        }
        if product.hidden {
            ui.label(RichText::new(t!("Hidden")).size(12.5).color(theme::FAINT));
        }
    })
    .response
    .interact(Sense::click())
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn product_name(product: &Product) -> &str {
    if product.name.is_empty() {
        t!("Product")
    } else {
        &product.name
    }
}

/// The product's picture, or its tag while there is none.
fn product_picture(app: &mut App, ui: &mut Ui, product: &Product, rect: Rect, large: bool) {
    let url = if large {
        product.image_url.clone().or(product.thumb_url.clone())
    } else {
        product.thumb_url.clone().or(product.image_url.clone())
    };
    let bytes = url.as_deref().and_then(|url| app.catalog_picture(url));
    let drawn = match bytes {
        Some(bytes) => {
            let uri = crate::ui::bytes_uri("catalog", &bytes);
            picture(app, ui, rect, uri, bytes, 10.0)
        }
        None => false,
    };
    if !drawn {
        ui.painter().rect_filled(rect, 10.0, theme::INPUT);
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            glyph::TAG,
            theme::icon(rect.width() * 0.22),
            theme::FAINT,
        );
    }
}

/// The price: a sale price first, with the old one struck through.
fn price_line(ui: &mut Ui, product: &Product, size: f32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        match (&product.sale_price, &product.price) {
            (Some(sale), Some(price)) => {
                ui.label(RichText::new(money(sale)).size(size).color(theme::ACCENT));
                ui.label(
                    RichText::new(money(price))
                        .size(size - 1.0)
                        .color(theme::FAINT)
                        .strikethrough(),
                );
            }
            (Some(price), None) | (None, Some(price)) => {
                ui.label(RichText::new(money(price)).size(size).color(theme::TEXT));
            }
            (None, None) => {
                ui.label(RichText::new(t!("No price")).size(size).color(theme::FAINT));
            }
        }
    });
}

fn product_page(app: &mut App, ui: &mut Ui, product: &Product, actions: &mut Vec<Action>) {
    let width = ui.available_width();
    let side = width.min(340.0);
    let (slot, _) = ui.allocate_exact_size(vec2(width, side), Sense::hover());
    let rect = Rect::from_min_size(slot.min, vec2(side, side));
    product_picture(app, ui, product, rect, true);
    if product.image_count > 1 {
        ui.painter().text(
            rect.right_bottom() - vec2(10.0, 10.0),
            Align2::RIGHT_BOTTOM,
            tn!("{n} picture|{n} pictures", n = product.image_count),
            FontId::proportional(12.0),
            theme::BRIGHT,
        );
    }
    ui.add_space(18.0);
    ui.add(
        egui::Label::new(
            RichText::new(product_name(product))
                .font(theme::bold(22.0))
                .color(theme::BRIGHT),
        )
        .wrap(),
    );
    ui.add_space(6.0);
    price_line(ui, product, 17.0);
    ui.add_space(4.0);
    let (stock, color) = match product.availability {
        Availability::InStock => (t!("In stock"), theme::ACCENT),
        Availability::OutOfStock => (t!("Out of stock"), theme::RED),
        Availability::Unknown => ("", theme::MUTED),
    };
    if !stock.is_empty() {
        ui.label(RichText::new(stock).size(13.5).color(color));
    }
    if product.hidden {
        ui.label(
            RichText::new(t!("Hidden from customers"))
                .size(13.5)
                .color(theme::FAINT),
        );
    }
    if !product.description.is_empty() {
        ui.add_space(14.0);
        ui.add(
            egui::Label::new(
                RichText::new(&product.description)
                    .size(15.0)
                    .color(theme::TEXT),
            )
            .wrap(),
        );
    }
    if let Some(code) = product.retailer_id.as_deref().filter(|c| !c.is_empty()) {
        ui.add_space(10.0);
        ui.label(
            RichText::new(t!("Item code: {code}", code = code))
                .size(13.0)
                .color(theme::MUTED),
        );
    }
    if let Some(url) = &product.url {
        ui.add_space(8.0);
        if crate::ui::link_opened(&link(ui, glyph::OPEN_OUTSIDE, url)) {
            actions.push(Action::Web(crate::business::website_url(url)));
        }
    }
    ui.add_space(22.0);
    ui.horizontal(|ui| {
        if primary(ui, t!("Send to a chat"), true).clicked() {
            actions.push(Action::Share(Box::new(product.clone())));
        }
        ui.add_space(6.0);
        if secondary(ui, t!("Copy link")).clicked() {
            actions.push(Action::CopyLink(product.id.clone()));
        }
    });
    ui.add_space(18.0);
    note(ui, t!("Edit this product on your phone."));
    if ui.input(|i| i.pointer.button_released(egui::PointerButton::Extra1)) {
        actions.push(Action::Back);
    }
}

/// Sends a product to a chat: the chats, searchable; a click sends it.
pub fn share_dialog(app: &mut App, ctx: &egui::Context) {
    let Some(mut share) = app.business.share.take() else {
        return;
    };
    let mut close = false;
    let mut send = None;
    let query = crate::search::fold(share.search.trim());
    let mut rows: Vec<(String, String)> = app
        .chats
        .iter()
        .filter(|c| !c.left)
        .map(|c| (c.id.clone(), app.chat_title(c)))
        .filter(|(_, title)| query.is_empty() || crate::search::fold(title).contains(&query))
        .collect();
    rows.truncate(200);
    dialog(ctx, "share-product", 420.0, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(t!("Send product"))
                    .font(theme::bold(18.0))
                    .color(theme::BRIGHT),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if crate::ui::icon_button(ui, glyph::CLOSE, t!("Close"), 30.0).clicked() {
                    close = true;
                }
            });
        });
        ui.add_space(4.0);
        ui.add(
            egui::Label::new(
                RichText::new(product_name(&share.product))
                    .size(13.5)
                    .color(theme::MUTED),
            )
            .truncate(),
        );
        ui.add_space(12.0);
        input(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(glyph::SEARCH)
                        .font(theme::icon(12.0))
                        .color(theme::MUTED),
                );
                let search = ui.add(
                    TextEdit::singleline(&mut share.search)
                        .id(egui::Id::unique("share-product-search"))
                        .hint_text(t!("Search chats"))
                        .frame(egui::Frame::NONE)
                        .desired_width(ui.available_width()),
                );
                if !search.has_focus() && !search.lost_focus() && share.search.is_empty() {
                    search.request_focus();
                }
            })
        });
        ui.add_space(6.0);
        egui::ScrollArea::vertical()
            .id_salt("share-product-chats")
            .max_height(320.0)
            .auto_shrink([false, false])
            .show_rows(ui, 50.0, rows.len(), |ui, range| {
                for (chat, title) in &rows[range] {
                    let (rect, response) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 50.0), Sense::click());
                    if response.hovered() {
                        ui.painter().rect_filled(rect, 8.0, theme::HOVER);
                    }
                    let photo = Rect::from_center_size(
                        pos2(rect.left() + 24.0, rect.center().y),
                        vec2(36.0, 36.0),
                    );
                    crate::ui::avatar(app, ui, photo, chat, title);
                    crate::ui::paint_text(
                        ui,
                        pos2(rect.left() + 52.0, rect.center().y),
                        title,
                        FontId::proportional(14.5),
                        theme::BRIGHT,
                        rect.width() - 60.0,
                    );
                    if response.clicked() {
                        send = Some(chat.clone());
                    }
                }
            });
        if rows.is_empty() {
            ui.label(RichText::new(t!("No chats found")).color(theme::MUTED));
        }
        ui.add_space(8.0);
        let line = ui.cursor().top();
        ui.painter()
            .hline(ui.max_rect().x_range(), line, Stroke::new(1.0, theme::LINE));
        ui.add_space(8.0);
        note(
            ui,
            t!("The product goes as a product message with its picture, name and price."),
        );
    });
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        close = true;
    }
    if let Some(chat) = send {
        app.share_product(chat, share.product);
        return;
    }
    if !close {
        app.business.share = Some(share);
    }
}
