//! A made-up business for the demo: "Café Aurora", a coffee shop and bakery with a profile,
//! business hours, a cover photo, six products with drawn pictures in two collections, three
//! orders and five quick replies. The account is marked a business account, so the rail shows
//! the business tools.

use std::sync::Arc;

use whatsapp_rust::prelude::MessageField;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::app::{App, Section};
use crate::business::{
    Availability, Collection, Day, DayMode, Money, Order, OrderDetails, OrderLine, OrderStatus,
    Page, Product, Profile, QuickEditor, QuickReply,
};
use crate::db::{Db, Stored};
use crate::demo::{ANA, CAMI, JUAN, ME, NICO};
use crate::model::Status;
use crate::paths;

pub fn fill(db: &Db) {
    let replies = quick_replies();
    let _ = db.write(|b| {
        b.set_business_account(true)?;
        for reply in &replies {
            b.upsert_quick_reply(reply, 1)?;
        }
        Ok(())
    });
}

fn quick_replies() -> Vec<QuickReply> {
    let reply =
        |id: &str, shortcut: &str, message: &str, keywords: &[&str], count: i32| QuickReply {
            id: id.to_owned(),
            shortcut: shortcut.to_owned(),
            message: message.to_owned(),
            keywords: keywords.iter().map(|k| (*k).to_owned()).collect(),
            count,
        };
    vec![
        reply(
            "1700000001",
            "bienvenida",
            "¡Hola! Gracias por escribir a Café Aurora ☕ ¿En qué te podemos ayudar?",
            &["hola"],
            12,
        ),
        reply(
            "1700000002",
            "horario",
            "Abrimos de lunes a viernes de 8 a 20 y los sábados de 9 a 14 y de 17 a 21. Los domingos descansamos.",
            &["abierto", "hora"],
            30,
        ),
        reply(
            "1700000003",
            "envio",
            "Hacemos envíos en CABA por $1.500. Los pedidos que entran antes de las 18 salen el mismo día.",
            &["delivery", "envíos"],
            21,
        ),
        reply(
            "1700000004",
            "pago",
            "Aceptamos efectivo, tarjetas y transferencia.",
            &["tarjeta", "transferencia"],
            8,
        ),
        reply(
            "1700000005",
            "gracias",
            "¡Gracias por tu compra! Te esperamos pronto.",
            &[],
            17,
        ),
    ]
}

fn profile() -> Profile {
    let hours = |open: u32, close: u32| Day {
        mode: DayMode::Hours,
        ranges: vec![(open * 60, close * 60)],
    };
    let weekday = hours(8, 20);
    Profile {
        name: "Café Aurora".to_owned(),
        description: "Café de especialidad y pastelería artesanal. Tostamos nuestro propio café y horneamos todos los días.".to_owned(),
        address: "Av. Corrientes 1234, C1043 CABA, Buenos Aires".to_owned(),
        email: "hola@cafeaurora.example".to_owned(),
        websites: vec![
            "cafeaurora.example".to_owned(),
            "pedidos.cafeaurora.example".to_owned(),
        ],
        categories: vec!["Cafetería".to_owned(), "Panadería".to_owned()],
        hours: Some([
            weekday.clone(),
            weekday.clone(),
            weekday.clone(),
            weekday.clone(),
            weekday,
            Day {
                mode: DayMode::Hours,
                ranges: vec![(9 * 60, 14 * 60), (17 * 60, 21 * 60)],
            },
            Day::closed(),
        ]),
        timezone: Some("America/Argentina/Buenos_Aires".to_owned()),
        cover_id: Some("demo-cover".to_owned()),
        cover: Some(Arc::from(cover_picture())),
        ..Default::default()
    }
}

fn ars(amount: i64) -> Money {
    Money {
        amount_1000: amount * 1000,
        currency: Some("ARS".to_owned()),
    }
}

/// The products and the colours their pictures are drawn in.
fn products() -> Vec<(Product, [u8; 3], [u8; 3], u8)> {
    let product = |id: &str, name: &str, description: &str, price: i64| Product {
        id: id.to_owned(),
        retailer_id: Some(format!("CA-{id}")),
        name: name.to_owned(),
        description: description.to_owned(),
        price: Some(ars(price)),
        sale_price: None,
        availability: Availability::InStock,
        hidden: false,
        url: None,
        thumb_url: Some(format!("https://demo.invalid/catalog/{id}.png")),
        image_url: Some(format!("https://demo.invalid/catalog/{id}.png")),
        image_count: 1,
    };
    let mut beans = product(
        "7004",
        "Café en grano 500 g",
        "Blend de la casa, tostado medio. Notas a chocolate y avellanas.",
        14_000,
    );
    beans.availability = Availability::OutOfStock;
    beans.url = Some("cafeaurora.example/cafe-en-grano".to_owned());
    let mut cake = product(
        "7003",
        "Torta de chocolate",
        "Bizcochuelo húmedo, ganache de chocolate amargo y dulce de leche. 12 porciones.",
        18_500,
    );
    cake.sale_price = Some(ars(16_000));
    cake.image_count = 3;
    vec![
        (
            product(
                "7001",
                "Flat white",
                "Doble ristretto con leche texturizada.",
                4_500,
            ),
            [0x2e, 0x4a, 0x5c],
            [0x8a, 0x5a, 0x3a],
            0,
        ),
        (
            product(
                "7002",
                "Medialunas x6",
                "De manteca, horneadas cada mañana.",
                6_000,
            ),
            [0x5c, 0x3d, 0x2e],
            [0xe0, 0xa4, 0x52],
            1,
        ),
        (cake, [0x3b, 0x2a, 0x4a], [0x5a, 0x33, 0x24], 2),
        (beans, [0x2f, 0x46, 0x36], [0x6b, 0x44, 0x2b], 3),
        (
            product(
                "7005",
                "Alfajores de maicena x12",
                "Con dulce de leche y coco rallado.",
                9_000,
            ),
            [0x4a, 0x3a, 0x2a],
            [0xf1, 0xe4, 0xc8],
            4,
        ),
        (
            product(
                "7006",
                "Tostado de jamón y queso",
                "En pan de miga, con manteca.",
                7_200,
            ),
            [0x23, 0x3a, 0x4d],
            [0xd9, 0xa0, 0x5b],
            5,
        ),
    ]
}

/// A product picture: a plate on a coloured table, with something on it.
fn product_picture(base: [u8; 3], food: [u8; 3], kind: u8) -> Vec<u8> {
    let side = 300u32;
    let picture = image::RgbImage::from_fn(side, side, |x, y| {
        let (fx, fy) = (x as f32 / side as f32 - 0.5, y as f32 / side as f32 - 0.5);
        let shade = 1.0 - 0.35 * (fy + 0.5);
        let mut colour = base.map(|c| (c as f32 * shade) as u8);
        let plate = (fx * fx + fy * fy).sqrt();
        if plate < 0.40 {
            colour = if plate > 0.36 {
                [0xd8, 0xd2, 0xc8]
            } else {
                [0xf2, 0xee, 0xe6]
            };
        }
        let on = match kind {
            // A cup seen from above: a ring and the coffee inside.
            0 => plate < 0.24 && !(0.19..=0.22).contains(&plate),
            // Three croissants.
            1 => [(-0.14f32, -0.06f32), (0.13, -0.08), (0.0, 0.14)]
                .iter()
                .any(|(cx, cy)| ((fx - cx) / 0.15).powi(2) + ((fy - cy) / 0.08).powi(2) < 1.0),
            // A cake with a slice out.
            2 => plate < 0.30 && !(fx > 0.0 && fy < 0.0 && fy > -fx * 0.9),
            // A bag of beans.
            3 => fx.abs() < 0.17 && fy > -0.25 && fy < 0.26,
            // A stack of alfajores.
            4 => [(-0.12f32, 0.06f32), (0.12, 0.06), (0.0, -0.12)]
                .iter()
                .any(|(cx, cy)| (fx - cx).powi(2) + (fy - cy).powi(2) < 0.11f32.powi(2)),
            // Two toasted halves.
            _ => {
                let half = |cx: f32| (fx - cx).abs() < 0.11 && fy.abs() < 0.2;
                half(-0.13) || half(0.13)
            }
        };
        if on {
            let inner = kind == 0 && plate < 0.19;
            colour = if inner {
                food
            } else {
                food.map(|c| c.saturating_add(18))
            };
            if kind == 4 && ((fx * 37.0).sin() * (fy * 41.0).sin()) > 0.8 {
                colour = [0xfa, 0xf6, 0xee];
            }
        }
        image::Rgb(colour)
    });
    png(picture)
}

/// The cover: a wide warm blur with soft lights.
fn cover_picture() -> Vec<u8> {
    let (w, h) = (1200u32, 400u32);
    let lights = [
        (0.15f32, 0.35f32, 0.18f32),
        (0.42, 0.7, 0.12),
        (0.7, 0.3, 0.2),
        (0.9, 0.75, 0.1),
    ];
    let picture = image::RgbImage::from_fn(w, h, |x, y| {
        let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
        let mut c = [
            0x3a as f32 + 40.0 * fx,
            0x26 as f32 + 18.0 * (1.0 - fy),
            0x1c as f32 + 10.0 * fy,
        ];
        for (lx, ly, r) in lights {
            let d = (((fx - lx) * 3.0).powi(2) + (fy - ly).powi(2)).sqrt();
            let glow = (1.0 - d / r).clamp(0.0, 1.0).powf(1.6);
            c[0] += 150.0 * glow;
            c[1] += 105.0 * glow;
            c[2] += 55.0 * glow;
        }
        image::Rgb(c.map(|v| v.clamp(0.0, 255.0) as u8))
    });
    png(picture)
}

fn png(picture: image::RgbImage) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    let _ = picture.write_to(&mut out, image::ImageFormat::Png);
    out.into_inner()
}

fn orders() -> Vec<Order> {
    let now = paths::now_secs();
    let order =
        |chat: &str, id: &str, minutes: i64, items: u32, total: i64, status, note: &str| Order {
            chat: chat.to_owned(),
            id: id.to_owned(),
            ts: now - minutes * 60,
            from_me: false,
            order_id: format!("9{id}"),
            token: Some("demo".to_owned()),
            seller: Some(ME.to_owned()),
            title: String::new(),
            items,
            status,
            total: Some(ars(total)),
            note: note.to_owned(),
            thumb: None,
        };
    vec![
        order(
            NICO,
            "ORDER1",
            35,
            3,
            33_000,
            OrderStatus::Inquiry,
            "¿Me lo mandan para las 17? Timbre 4B.",
        ),
        order(
            JUAN,
            "ORDER2",
            26 * 60,
            2,
            21_000,
            OrderStatus::Accepted,
            "",
        ),
        order(
            CAMI,
            "ORDER3",
            3 * 24 * 60,
            1,
            14_000,
            OrderStatus::Declined,
            "",
        ),
    ]
}

fn order_details() -> OrderDetails {
    let line = |name: &str, quantity: i64, price: i64, variant: &str| OrderLine {
        name: name.to_owned(),
        quantity,
        price: Some(ars(price)),
        variant: variant.to_owned(),
    };
    OrderDetails {
        lines: vec![
            line("Torta de chocolate", 1, 16_000, "Tamaño: 12 porciones"),
            line("Medialunas x6", 2, 12_000, ""),
            line("Flat white", 1, 4_500, "Leche: avena"),
        ],
        subtotal: Some(ars(32_500)),
        total: Some(ars(33_000)),
    }
}

/// Fills the business tools' pages with the made-up business.
fn load(app: &mut App) {
    app.business.account = Some(true);
    let profile = profile();
    app.business.draft = profile.clone();
    app.business.profile = Some(profile);
    app.business.profile_asked = true;
    let catalog = &mut app.business.catalog;
    catalog.asked = true;
    catalog.products.clear();
    for (product, base, food, kind) in products() {
        if let Some(url) = &product.thumb_url {
            let picture = product_picture(base, food, kind);
            app.business
                .pictures
                .insert(url.clone(), Some(Arc::from(picture)));
        }
        app.business.catalog.products.push(product);
    }
    app.business.catalog.collections = vec![
        Collection {
            name: "Café".to_owned(),
            products: vec!["7001".to_owned(), "7004".to_owned()],
        },
        Collection {
            name: "Pastelería".to_owned(),
            products: vec!["7002".to_owned(), "7003".to_owned(), "7005".to_owned()],
        },
    ];
    app.business.orders.orders = orders();
    app.business.orders.asked = true;
}

/// `business`: the business tools with no page open; `business-profile`, `business-hours` (the
/// hours being edited), `business-catalog`, `business-product`, `business-share` (sending a
/// product), `business-orders`, `business-order`, `business-quick-replies`,
/// `business-quick-reply-editor` and `business-lists` open a page; `business-chat` shows an
/// order and a product message in Nico's chat; `quick-reply-picker` types "/" in Ana's chat.
pub fn enter(app: &mut App, ctx: &egui::Context, scene: &str) {
    load(app);
    match scene {
        "quick-reply-picker" => {
            app.drafts.insert(ANA.to_owned(), "/".to_owned());
            app.focus_composer = true;
            return;
        }
        "business-chat" => {
            chat_messages(app);
            app.reload();
            app.open_chat(ctx, NICO.to_owned());
            return;
        }
        _ => {}
    }
    crate::ui::rail::go(app, Section::Business);
    app.close_chat(ctx);
    let page = match scene {
        "business-profile" | "business-hours" => Some(Page::Profile),
        "business-catalog" | "business-product" | "business-share" => Some(Page::Catalog),
        "business-orders" | "business-order" => Some(Page::Orders),
        "business-quick-replies" | "business-quick-reply-editor" => Some(Page::QuickReplies),
        "business-lists" => Some(Page::Lists),
        _ => None,
    };
    if let Some(page) = page {
        app.open_business_page(ctx, page);
    }
    match scene {
        "business-hours" => {
            app.business.editing_hours = true;
            app.business.show_hours = true;
            // Sunday opens in the morning: a change, so Save and Discard show.
            if let Some(week) = app.business.draft.hours.as_mut() {
                week[6].mode = crate::business::DayMode::Hours;
                week[6].ranges = vec![(9 * 60, 13 * 60)];
            }
        }
        "business-product" => app.business.catalog.open = Some("7003".to_owned()),
        "business-share" => {
            let product = app.business.catalog.products[2].clone();
            app.business.share = Some(crate::business::ShareDialog {
                product,
                search: String::new(),
            });
        }
        "business-order" => {
            let order = app.business.orders.orders[0].clone();
            app.business.orders.open = Some((order.chat.clone(), order.id.clone()));
            app.business
                .orders
                .details
                .insert((order.chat, order.id), Some(Ok(order_details())));
        }
        "business-quick-reply-editor" => {
            let mut editor = QuickEditor::edit(&app.business.quick_replies[1]);
            editor.focus = false;
            app.business.editor = Some(editor);
        }
        _ => {}
    }
}

/// An order Nico sent and a product we sent back, at the end of his chat.
fn chat_messages(app: &mut App) {
    let now = paths::now_secs();
    let mut order = wa::Message::default();
    order.order_message = MessageField::some({
        let mut message = wa::message::OrderMessage::default();
        message.order_id = Some("9ORDER1".to_owned());
        message.item_count = Some(3);
        message.total_amount1000 = Some(33_000_000);
        message.total_currency_code = Some("ARS".to_owned());
        message.message = Some("¿Me lo mandan para las 17? Timbre 4B.".to_owned());
        message.status = Some(wa::message::order_message::OrderStatus::INQUIRY);
        message
    });
    let mut product = wa::Message::default();
    product.product_message = MessageField::some({
        let mut snapshot = wa::message::product_message::ProductSnapshot::default();
        snapshot.product_id = Some("7004".to_owned());
        snapshot.title = Some("Café en grano 500 g".to_owned());
        snapshot.price_amount1000 = Some(14_000_000);
        snapshot.currency_code = Some("ARS".to_owned());
        snapshot.description =
            Some("Blend de la casa, tostado medio. Notas a chocolate y avellanas.".to_owned());
        let mut message = wa::message::ProductMessage::default();
        message.product = MessageField::some(snapshot);
        message.business_owner_jid = Some(ME.to_owned());
        message
    });
    let _ = app.db.write(|b| {
        for (id, sender, minutes, message) in
            [("DEMOBIZ1", NICO, 6, &order), ("DEMOBIZ2", ME, 2, &product)]
        {
            b.insert_message(&Stored {
                chat: NICO,
                id,
                sender,
                push_name: None,
                from_me: sender == ME,
                ts: now - minutes * 60,
                status: if sender == ME {
                    Status::Read
                } else {
                    Status::None
                },
                raw: Some(message),
                notice: None,
            })?;
        }
        Ok(())
    });
}
