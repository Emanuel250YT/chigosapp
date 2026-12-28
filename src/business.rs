//! The business tools of a WhatsApp Business account: whether the account is one, the business
//! profile as its page edits it, the catalog, the orders customers sent in chats, quick replies,
//! and Meta's own pages on the web (ads, business broadcasts, help). The wire side is
//! `crate::session::business`, the store `crate::db::business` and the pages
//! `crate::ui::business`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{
    BusinessHourMode, BusinessHoursConfig, BusinessHoursUpdate, BusinessProfileUpdate, DayOfWeek,
};

use crate::app::App;
use crate::i18n::{Composed, Language, literal};
use crate::model::{Body, ChatId};
use crate::paths;
use crate::session::Command;

/// Meta's page about ads that open a WhatsApp chat (made in Meta's Ads Manager).
pub const ADS_URL: &str =
    "https://business.whatsapp.com/products/create-ads-that-click-to-whatsapp";
/// WhatsApp's help article on business broadcasts: they are made and measured in the phone app.
pub const BROADCASTS_URL: &str = "https://faq.whatsapp.com/1711086883148106/?cms_platform=web";
/// WhatsApp's Help Center, with its business section and "Contact us".
pub const HELP_URL: &str = "https://faq.whatsapp.com/";

/// The longest texts the phone's business profile editor takes.
pub const DESCRIPTION_LIMIT: usize = 512;
pub const ADDRESS_LIMIT: usize = 256;
pub const EMAIL_LIMIT: usize = 128;
pub const WEBSITE_LIMIT: usize = 256;
/// A quick reply's shortcut and message, as the phone limits them.
pub const SHORTCUT_LIMIT: usize = 25;
pub const QUICK_MESSAGE_LIMIT: usize = 1024;
/// At most this many quick replies show above the message box.
pub const PICKER_ROWS: usize = 6;

/// A page of the business tools section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Profile,
    Catalog,
    Orders,
    QuickReplies,
    Lists,
}

// ---- Business hours ----------------------------------------------------------------------

/// How a day is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DayMode {
    Closed,
    Open24,
    Appointment,
    /// Open in the day's ranges.
    Hours,
}

/// One day of the week: its mode and, for [`DayMode::Hours`], its ranges in minutes past
/// midnight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Day {
    pub mode: DayMode,
    pub ranges: Vec<(u32, u32)>,
}

impl Day {
    pub fn closed() -> Self {
        Self {
            mode: DayMode::Closed,
            ranges: Vec::new(),
        }
    }
}

/// The week, Monday first.
pub type Week = [Day; 7];

/// The wire names of [`Week`]'s days, Monday first.
const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

fn day_of_week(index: usize) -> DayOfWeek {
    DayOfWeek::from(DAYS[index % 7])
}

/// The week a profile's hours describe; days it does not name are closed. A mode this client
/// does not know reads as closed, but the hours are only written back when they were edited.
pub fn week_of(configs: &[BusinessHoursConfig]) -> Week {
    let mut week: Week = std::array::from_fn(|_| Day::closed());
    for config in configs {
        let Some(index) = DAYS.iter().position(|d| *d == config.day_of_week.as_str()) else {
            continue;
        };
        let day = &mut week[index];
        match config.mode {
            BusinessHourMode::Open24H => day.mode = DayMode::Open24,
            BusinessHourMode::AppointmentOnly => day.mode = DayMode::Appointment,
            BusinessHourMode::SpecificHours => {
                if let (Some(open), Some(close)) = (config.open_time, config.close_time) {
                    day.mode = DayMode::Hours;
                    day.ranges.push((open, close));
                }
            }
            BusinessHourMode::Other(_) => {}
        }
    }
    for day in &mut week {
        day.ranges.sort_unstable();
    }
    week
}

/// Every day open all day, as "Always open" sets it.
pub fn always_open() -> Week {
    std::array::from_fn(|_| Day {
        mode: DayMode::Open24,
        ranges: Vec::new(),
    })
}

pub fn is_always_open(week: &Week) -> bool {
    week.iter().all(|day| day.mode == DayMode::Open24)
}

/// The hours as a profile update carries them: one entry per range, closed days left out.
pub fn hours_update(week: &Week, timezone: Option<String>) -> BusinessHoursUpdate {
    let mut config = Vec::new();
    for (index, day) in week.iter().enumerate() {
        match day.mode {
            DayMode::Closed => {}
            DayMode::Open24 => config.push(BusinessHoursConfig::new(
                day_of_week(index),
                BusinessHourMode::Open24H,
            )),
            DayMode::Appointment => config.push(BusinessHoursConfig::new(
                day_of_week(index),
                BusinessHourMode::AppointmentOnly,
            )),
            DayMode::Hours => {
                for (open, close) in &day.ranges {
                    config.push(BusinessHoursConfig::with_hours(
                        day_of_week(index),
                        BusinessHourMode::SpecificHours,
                        *open,
                        *close,
                    ));
                }
            }
        }
    }
    BusinessHoursUpdate {
        timezone,
        note: None,
        config,
    }
}

/// `9:30`, `09:30` or `930` as minutes past midnight.
pub fn parse_time(text: &str) -> Option<u32> {
    let text = text.trim();
    let (hours, minutes) = match text.split_once(':') {
        Some((h, m)) => (h.trim().parse::<u32>().ok()?, m.trim().parse::<u32>().ok()?),
        None if text.len() >= 3 && text.chars().all(|c| c.is_ascii_digit()) => {
            let (h, m) = text.split_at(text.len() - 2);
            (h.parse().ok()?, m.parse().ok()?)
        }
        None => (text.parse::<u32>().ok()?, 0),
    };
    (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

/// Minutes past midnight as `09:30`.
pub fn time_label(minutes: u32) -> String {
    format!("{:02}:{:02}", minutes / 60 % 24, minutes % 60)
}

/// A day's hours in words: "Closed", "Open 24 hours", "By appointment only" or its ranges.
pub fn day_summary(day: &Day) -> String {
    match day.mode {
        DayMode::Closed => t!("Closed").to_owned(),
        DayMode::Open24 => t!("Open 24 hours").to_owned(),
        DayMode::Appointment => t!("By appointment only").to_owned(),
        DayMode::Hours => day
            .ranges
            .iter()
            .map(|(open, close)| format!("{} – {}", time_label(*open), time_label(*close)))
            .collect::<Vec<_>>()
            .join(", "),
    }
}

/// The day's name in the interface's language, Monday first.
pub fn day_name(index: usize) -> &'static str {
    // 2024-01-01 was a Monday.
    let monday = chrono::NaiveDate::from_ymd_opt(2024, 1, 1).unwrap_or_default();
    crate::i18n::weekday(&(monday + chrono::Days::new(index as u64 % 7)))
}

// ---- Business profile ----------------------------------------------------------------------

/// The business profile as its page shows and edits it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    /// The business's verified name (changed on the phone only).
    pub name: String,
    pub description: String,
    pub address: String,
    pub email: String,
    /// At most two.
    pub websites: Vec<String>,
    /// Category names, as WhatsApp's directory spells them.
    pub categories: Vec<String>,
    /// `None` when the profile shows no hours.
    pub hours: Option<Week>,
    /// The hours' time zone (IANA), kept as read.
    pub timezone: Option<String>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    /// The cover photo's id (needed to remove it) and address, when the profile names one.
    pub cover_id: Option<String>,
    pub cover_url: Option<String>,
    pub cover: Option<Arc<[u8]>>,
}

/// What Save sends: only the fields that changed, `None` when nothing did.
pub fn profile_update(read: &Profile, edited: &Profile) -> Option<BusinessProfileUpdate> {
    let mut update = BusinessProfileUpdate::default();
    let changed = |a: &str, b: &str| a.trim() != b.trim();
    if changed(&read.description, &edited.description) {
        update.description = Some(edited.description.trim().to_owned());
    }
    if changed(&read.address, &edited.address) {
        update.address = Some(edited.address.trim().to_owned());
    }
    if changed(&read.email, &edited.email) {
        update.email = Some(edited.email.trim().to_owned());
    }
    let websites = |list: &[String]| -> Vec<String> {
        list.iter()
            .map(|w| w.trim().to_owned())
            .filter(|w| !w.is_empty())
            .collect()
    };
    if websites(&read.websites) != websites(&edited.websites) {
        update.websites = Some(websites(&edited.websites));
    }
    if read.hours != edited.hours {
        let week = edited
            .hours
            .clone()
            .unwrap_or_else(|| std::array::from_fn(|_| Day::closed()));
        update.business_hours = Some(hours_update(&week, edited.timezone.clone()));
    }
    let empty = update.description.is_none()
        && update.address.is_none()
        && update.email.is_none()
        && update.websites.is_none()
        && update.business_hours.is_none();
    (!empty).then_some(update)
}

/// Why the edited profile cannot be saved, if it cannot.
pub fn profile_problem(edited: &Profile) -> Option<String> {
    let email = edited.email.trim();
    if !email.is_empty() && (!email.contains('@') || email.contains(' ')) {
        return Some(t!("Enter a valid email address").to_owned());
    }
    for site in &edited.websites {
        let site = site.trim();
        if !site.is_empty() && (site.contains(' ') || !site.contains('.')) {
            return Some(t!("Enter a valid website").to_owned());
        }
    }
    if let Some(week) = &edited.hours {
        for day in week {
            if day.mode == DayMode::Hours
                && (day.ranges.is_empty() || day.ranges.iter().any(|(open, close)| open == close))
            {
                return Some(t!("Each open day needs an opening and a closing time").to_owned());
            }
        }
    }
    None
}

/// A map search for the business's place in the browser: its coordinates when known, else its
/// address. Opened only when clicked; nothing is fetched here.
pub fn map_url(profile: &Profile) -> Option<String> {
    if let (Some(lat), Some(long)) = (profile.latitude, profile.longitude) {
        return Some(format!(
            "https://www.google.com/maps/search/?api=1&query={lat},{long}"
        ));
    }
    let address = profile.address.trim();
    (!address.is_empty()).then(|| {
        format!(
            "https://www.google.com/maps/search/?api=1&query={}",
            url_encode(address)
        )
    })
}

/// Percent-encodes everything but unreserved characters.
pub fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// A website as a link the browser opens (`https://` added when it has no scheme).
pub fn website_url(site: &str) -> String {
    let site = site.trim();
    if site.starts_with("http://") || site.starts_with("https://") {
        site.to_owned()
    } else {
        format!("https://{site}")
    }
}

// ---- Money ---------------------------------------------------------------------------------

/// A price, in thousandths of the currency's unit (WhatsApp's `amount1000`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Money {
    pub amount_1000: i64,
    pub currency: Option<String>,
}

impl Money {
    pub fn of(price: &whatsapp_rust::Price) -> Self {
        Self {
            amount_1000: price.amount_1000,
            currency: price.currency.clone(),
        }
    }
}

/// "ARS 12,500.50" in English, "ARS 12.500,50" in Spanish: whole amounts without decimals.
pub fn money(money: &Money) -> String {
    money_in(money, crate::i18n::current())
}

fn money_in(money: &Money, language: Language) -> String {
    let (thousands, decimal) = match language {
        Language::English => (",", "."),
        Language::French | Language::Polish | Language::Russian => ("\u{a0}", ","),
        _ => (".", ","),
    };
    let negative = money.amount_1000 < 0;
    let cents = (money.amount_1000.unsigned_abs() + 5) / 10;
    let (whole, fraction) = (cents / 100, cents % 100);
    let digits = whole.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            grouped.push_str(thousands);
        }
        grouped.push(digit);
    }
    let mut amount = if fraction == 0 {
        grouped
    } else {
        format!("{grouped}{decimal}{fraction:02}")
    };
    if negative {
        amount.insert(0, '-');
    }
    match money.currency.as_deref().filter(|c| !c.is_empty()) {
        Some(currency) => format!("{currency} {amount}"),
        None => amount,
    }
}

// ---- Catalog -------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Availability {
    InStock,
    OutOfStock,
    Unknown,
}

/// A catalog product, as the catalog page shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Product {
    pub id: String,
    pub retailer_id: Option<String>,
    pub name: String,
    pub description: String,
    pub price: Option<Money>,
    pub sale_price: Option<Money>,
    pub availability: Availability,
    pub hidden: bool,
    /// The business's own link for it.
    pub url: Option<String>,
    /// The first picture: small (the grid) and as stored (the product's page).
    pub thumb_url: Option<String>,
    pub image_url: Option<String>,
    pub image_count: u32,
}

impl Product {
    pub fn of(product: &whatsapp_rust::Product) -> Self {
        use whatsapp_rust::ProductAvailability as A;
        let first = product.images.first();
        Self {
            id: product.id.clone(),
            retailer_id: product.retailer_id.clone(),
            name: product.name.clone().unwrap_or_default(),
            description: product.description.clone().unwrap_or_default(),
            price: product.price.as_ref().map(Money::of),
            sale_price: product.sale_price.as_ref().map(|s| Money::of(&s.price)),
            availability: match product.availability {
                Some(A::InStock) => Availability::InStock,
                Some(A::OutOfStock) => Availability::OutOfStock,
                _ => Availability::Unknown,
            },
            hidden: product.is_hidden == Some(true),
            url: product.url.clone().filter(|u| !u.is_empty()),
            thumb_url: first
                .and_then(|i| i.request_image_url.clone().or(i.original_image_url.clone())),
            image_url: first
                .and_then(|i| i.original_image_url.clone().or(i.request_image_url.clone())),
            image_count: product.images.len() as u32,
        }
    }
}

/// A named group of products.
#[derive(Clone, Debug, PartialEq)]
pub struct Collection {
    pub name: String,
    /// Ids of its products (the first page of them).
    pub products: Vec<String>,
}

/// WhatsApp's link to a product: opens it in the catalog of the business with this number.
pub fn product_link(product_id: &str, phone_jid: &str) -> String {
    format!(
        "https://wa.me/p/{product_id}/{}",
        crate::model::jid_user(phone_jid)
    )
}

/// The catalog page: products loaded so far, the next page's cursor, the collections, and the
/// pictures fetched for it.
#[derive(Default)]
pub struct CatalogPage {
    pub products: Vec<Product>,
    pub after: Option<String>,
    pub collections: Vec<Collection>,
    /// The collection picked above the grid (`None`: every product).
    pub collection: Option<usize>,
    pub asked: bool,
    pub loading: bool,
    pub error: Option<String>,
    /// The product shown alone, by id.
    pub open: Option<String>,
}

// ---- Orders --------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrderStatus {
    Inquiry,
    Accepted,
    Declined,
}

/// An order message in a chat.
#[derive(Clone, Debug, PartialEq)]
pub struct Order {
    pub chat: ChatId,
    /// The message's id and time.
    pub id: String,
    pub ts: i64,
    pub from_me: bool,
    pub order_id: String,
    pub token: Option<String>,
    /// The business the order was placed with.
    pub seller: Option<String>,
    pub title: String,
    pub items: u32,
    pub status: OrderStatus,
    pub total: Option<Money>,
    pub note: String,
    pub thumb: Option<Arc<[u8]>>,
}

/// What an order message holds; `None` for every other message.
pub fn order_in(message: &wa::Message) -> Option<&wa::message::OrderMessage> {
    use whatsapp_rust::prelude::MessageExt;
    message.get_base_message().order_message.as_option()
}

/// A stored order message as the orders page lists it.
pub fn order_of(
    chat: &str,
    id: &str,
    ts: i64,
    from_me: bool,
    message: &wa::Message,
) -> Option<Order> {
    use wa::message::order_message::OrderStatus as S;
    let order = order_in(message)?;
    Some(Order {
        chat: chat.to_owned(),
        id: id.to_owned(),
        ts,
        from_me,
        order_id: order.order_id.clone().unwrap_or_default(),
        token: order.token.clone().filter(|t| !t.is_empty()),
        seller: order.seller_jid.clone().filter(|s| !s.is_empty()),
        title: order.order_title.clone().unwrap_or_default(),
        items: order.item_count.unwrap_or(0).max(0) as u32,
        status: match order.status {
            Some(S::ACCEPTED) => OrderStatus::Accepted,
            Some(S::DECLINED) => OrderStatus::Declined,
            _ => OrderStatus::Inquiry,
        },
        total: order.total_amount1000.map(|amount_1000| Money {
            amount_1000,
            currency: order.total_currency_code.clone(),
        }),
        note: order.message.clone().unwrap_or_default(),
        thumb: order
            .thumbnail
            .as_deref()
            .filter(|t| !t.is_empty())
            .map(Arc::from),
    })
}

/// One line of an order, as WhatsApp answers it.
#[derive(Clone, Debug, PartialEq)]
pub struct OrderLine {
    pub name: String,
    pub quantity: i64,
    pub price: Option<Money>,
    /// The variant picked ("Size: L, Color: red").
    pub variant: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OrderDetails {
    pub lines: Vec<OrderLine>,
    pub subtotal: Option<Money>,
    pub total: Option<Money>,
}

impl OrderDetails {
    pub fn of(order: &whatsapp_rust::Order) -> Self {
        let lines = order
            .products
            .iter()
            .map(|p| OrderLine {
                name: p.name.clone().unwrap_or_default(),
                quantity: p.quantity.unwrap_or(1),
                price: p.price.as_ref().map(Money::of),
                variant: p
                    .variant_properties
                    .iter()
                    .filter_map(|v| match (&v.name, &v.value) {
                        (Some(name), Some(value)) => Some(format!("{name}: {value}")),
                        (None, Some(value)) => Some(value.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            })
            .collect();
        let details = order.price_details.as_ref();
        Self {
            lines,
            subtotal: details.and_then(|d| d.subtotal.as_ref()).map(Money::of),
            total: details.and_then(|d| d.total.as_ref()).map(Money::of),
        }
    }
}

/// The orders page: the orders found in chats (newest first) and the details asked for.
#[derive(Default)]
pub struct OrdersPage {
    pub orders: Vec<Order>,
    pub loading: bool,
    pub asked: bool,
    /// The order shown, by its chat and message id.
    pub open: Option<(ChatId, String)>,
    /// Details by chat and message id: `None` while WhatsApp is asked.
    pub details: HashMap<(ChatId, String), Option<Result<OrderDetails, String>>>,
    pub(crate) found: Option<Receiver<Vec<Order>>>,
}

// ---- Product and order messages in chats ----------------------------------------------------

/// A product or an order message as its bubble shows it, kept in no language.
pub fn message_body(message: &wa::Message) -> Option<Body> {
    use whatsapp_rust::prelude::MessageExt;
    let base = message.get_base_message();
    if let Some(order) = base.order_message.as_option() {
        let items = order.item_count.unwrap_or(0).max(0) as u64;
        let mut text =
            Composed::text("🛒 ").and(say_n!("Order: {n} item|Order: {n} items", n = items));
        if let Some(amount_1000) = order.total_amount1000 {
            let total = money(&Money {
                amount_1000,
                currency: order.total_currency_code.clone(),
            });
            text = text.and_text(&format!(" · {total}"));
        }
        if let Some(note) = order.message.as_deref().filter(|m| !m.trim().is_empty()) {
            text = text.and_text("\n").and_text(literal(note));
        }
        return Some(Body::Text(text.encode()));
    }
    let product = base.product_message.as_option()?;
    let snapshot = product.product.as_option();
    let name = snapshot
        .and_then(|p| p.title.as_deref())
        .filter(|t| !t.trim().is_empty())
        .map(|t| Composed::text(literal(t)))
        .unwrap_or_else(|| say!("Product"));
    let mut text = Composed::text("🛍️ ").and(name);
    if let Some(price) = snapshot.and_then(|p| {
        p.price_amount1000.map(|amount_1000| Money {
            amount_1000,
            currency: p.currency_code.clone(),
        })
    }) {
        text = text.and_text(&format!("\n{}", money(&price)));
    }
    if let Some(description) = snapshot
        .and_then(|p| p.description.as_deref())
        .filter(|d| !d.trim().is_empty())
    {
        text = text.and_text("\n").and_text(literal(description));
    }
    if let Some(body) = product.body.as_deref().filter(|b| !b.trim().is_empty()) {
        text = text.and_text("\n").and_text(literal(body));
    }
    Some(Body::Text(text.encode()))
}

// ---- Quick replies -------------------------------------------------------------------------

/// A canned answer: typing "/" and its shortcut in a chat puts its message in the box.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuickReply {
    /// WhatsApp's id for it (an app-state index key).
    pub id: String,
    pub shortcut: String,
    pub message: String,
    pub keywords: Vec<String>,
    /// How often it was used, as the phone counts.
    pub count: i32,
}

/// The id for a new quick reply: the time in seconds, as the phone's look, or past the biggest
/// numeric id in use (an id is an upsert key: reusing one would replace that reply).
pub fn next_quick_reply_id<'a>(ids: impl IntoIterator<Item = &'a str>, now: i64) -> String {
    let biggest = ids
        .into_iter()
        .filter_map(|id| id.parse::<i64>().ok())
        .max()
        .unwrap_or(0);
    now.max(biggest + 1).to_string()
}

/// A shortcut as it is kept: no leading "/", no spaces.
pub fn clean_shortcut(shortcut: &str) -> String {
    shortcut
        .trim()
        .trim_start_matches('/')
        .chars()
        .filter(|c| !c.is_whitespace())
        .take(SHORTCUT_LIMIT)
        .collect()
}

/// The quick replies for a draft that is "/" and a shortcut being typed (no spaces yet):
/// shortcuts starting with it first, then ones holding it or a keyword holding it; the most
/// used first. `None` when the draft is not a shortcut.
pub fn matching<'a>(replies: &'a [QuickReply], draft: &str) -> Option<Vec<&'a QuickReply>> {
    let typed = draft.strip_prefix('/')?;
    if typed.chars().any(char::is_whitespace) {
        return None;
    }
    let typed = crate::search::fold(typed);
    let mut found: Vec<(u8, &QuickReply)> = replies
        .iter()
        .filter_map(|reply| {
            let shortcut = crate::search::fold(&reply.shortcut);
            let rank = if shortcut.starts_with(&typed) {
                0
            } else if shortcut.contains(&typed)
                || reply
                    .keywords
                    .iter()
                    .any(|k| crate::search::fold(k).contains(&typed))
            {
                1
            } else {
                return None;
            };
            Some((rank, reply))
        })
        .collect();
    found.sort_by(|(ra, a), (rb, b)| {
        ra.cmp(rb)
            .then(b.count.cmp(&a.count))
            .then_with(|| a.shortcut.to_lowercase().cmp(&b.shortcut.to_lowercase()))
    });
    Some(found.into_iter().map(|(_, reply)| reply).collect())
}

/// The quick reply being added or edited.
#[derive(Clone, Debug, Default)]
pub struct QuickEditor {
    /// The reply edited; `None` for a new one.
    pub editing: Option<QuickReply>,
    pub shortcut: String,
    pub message: String,
    /// Comma-separated.
    pub keywords: String,
    pub focus: bool,
}

impl QuickEditor {
    pub fn new() -> Self {
        Self {
            focus: true,
            ..Default::default()
        }
    }

    pub fn edit(reply: &QuickReply) -> Self {
        Self {
            editing: Some(reply.clone()),
            shortcut: reply.shortcut.clone(),
            message: reply.message.clone(),
            keywords: reply.keywords.join(", "),
            focus: true,
        }
    }

    pub fn keyword_list(&self) -> Vec<String> {
        self.keywords
            .split(',')
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty())
            .collect()
    }

    /// Why it cannot be saved yet, if it cannot: an empty shortcut or message, or a shortcut
    /// another reply has.
    pub fn problem(&self, replies: &[QuickReply]) -> Option<&'static str> {
        let shortcut = clean_shortcut(&self.shortcut);
        if shortcut.is_empty() {
            return Some(t!("Type a shortcut"));
        }
        if self.message.trim().is_empty() {
            return Some(t!("Type a message"));
        }
        let mine = self.editing.as_ref().map(|r| r.id.as_str());
        if replies
            .iter()
            .any(|r| Some(r.id.as_str()) != mine && r.shortcut.eq_ignore_ascii_case(&shortcut))
        {
            return Some(t!("Another quick reply has this shortcut"));
        }
        None
    }

    /// The reply to save, with its id (a new one gets one).
    pub fn reply(&self, replies: &[QuickReply], now: i64) -> QuickReply {
        let (id, count) = match &self.editing {
            Some(reply) => (reply.id.clone(), reply.count),
            None => (
                next_quick_reply_id(replies.iter().map(|r| r.id.as_str()), now),
                0,
            ),
        };
        QuickReply {
            id,
            shortcut: clean_shortcut(&self.shortcut),
            message: self.message.trim().to_owned(),
            keywords: self.keyword_list(),
            count,
        }
    }
}

/// The quick replies above the message box: which is picked, for which draft, and a draft
/// Esc closed them for.
#[derive(Default)]
pub struct Picker {
    pub selected: usize,
    pub draft: String,
    pub dismissed: Option<String>,
    pub(crate) over: crate::ui::OverBox,
}

// ---- Commands and events -------------------------------------------------------------------

/// What the business tools ask of the session.
#[derive(Debug)]
pub enum BusinessCommand {
    /// The business profile, for its page.
    Profile,
    /// Saves the changed fields of the profile.
    SaveProfile(Box<BusinessProfileUpdate>),
    /// Uploads a picture as the cover photo.
    SetCover(PathBuf),
    /// Removes the cover photo, by its id.
    RemoveCover(String),
    /// A page of the catalog (`None`: the first).
    Catalog(Option<String>),
    /// A picture of the catalog, by its address.
    Picture(String),
    /// Sends a product to a chat as a product message.
    ShareProduct {
        chat: ChatId,
        product: Box<Product>,
    },
    /// An order's lines and totals.
    Order {
        chat: ChatId,
        id: String,
        order_id: String,
        token: String,
        seller: String,
    },
    SetQuickReply(QuickReply),
    DeleteQuickReply(String),
}

impl BusinessCommand {
    /// Reads fail quietly in the log and on their page; changes say so on screen.
    pub fn is_background(&self) -> bool {
        matches!(
            self,
            BusinessCommand::Profile
                | BusinessCommand::Catalog(_)
                | BusinessCommand::Picture(_)
                | BusinessCommand::Order { .. }
        )
    }
}

/// What the session answers.
#[derive(Debug)]
pub enum BusinessEvent {
    /// Whether the account is a business account, as asked at each connection.
    Account(bool),
    Profile(Result<Box<Profile>, String>),
    /// A save, a cover photo or its removal ended.
    Saved(Result<(), String>),
    Catalog {
        first: bool,
        result: Result<CatalogChunk, String>,
    },
    Picture {
        url: String,
        bytes: Option<Vec<u8>>,
    },
    Order {
        chat: ChatId,
        id: String,
        result: Result<OrderDetails, String>,
    },
    /// The quick replies changed (here, on the phone, or a replay).
    QuickReplies,
    /// A product went to a chat, or why not.
    Shared(Result<ChatId, String>),
}

/// One page of the catalog as the session reads it.
#[derive(Debug, Default)]
pub struct CatalogChunk {
    pub products: Vec<Product>,
    pub after: Option<String>,
    /// With the first page only.
    pub collections: Vec<Collection>,
}

// ---- The window's state --------------------------------------------------------------------

/// The page that shares a product: which product, and the chats searched.
pub struct ShareDialog {
    pub product: Product,
    pub search: String,
}

/// The business tools' state in the window.
#[derive(Default)]
pub struct Business {
    /// Whether the account is a business account: `None` until known.
    pub account: Option<bool>,
    pub page: Option<Page>,
    /// The profile as read (`None` while asked), the one being edited, and why it could not
    /// be read.
    pub profile: Option<Profile>,
    pub draft: Profile,
    pub profile_error: Option<String>,
    pub profile_asked: bool,
    pub saving: bool,
    pub catalog: CatalogPage,
    /// Catalog pictures by address: `None` while fetched or when it failed.
    pub pictures: HashMap<String, Option<Arc<[u8]>>>,
    pub orders: OrdersPage,
    pub quick_replies: Vec<QuickReply>,
    pub editor: Option<QuickEditor>,
    pub confirm_delete: Option<QuickReply>,
    pub picker: Picker,
    pub share: Option<ShareDialog>,
    /// Hours being edited on the profile page.
    pub editing_hours: bool,
    /// Text typed in the hours' time fields, by (day, range, end).
    pub time_fields: HashMap<(usize, usize, bool), String>,
    /// Scrolls the profile page to the hours on its next frame.
    pub show_hours: bool,
}

impl Business {
    /// The business tools show for business accounts only.
    pub fn shown(&self) -> bool {
        self.account == Some(true)
    }

    /// Reads what the store keeps: whether the account is a business one, and its quick
    /// replies.
    pub fn load(&mut self, db: &crate::db::Db) {
        match db.business_account() {
            Ok(account) => self.account = account,
            Err(error) => paths::debug_log(&format!("business: {error:#}")),
        }
        self.reload_quick_replies(db);
    }

    pub fn reload_quick_replies(&mut self, db: &crate::db::Db) {
        match db.quick_replies() {
            Ok(replies) => self.quick_replies = replies,
            Err(error) => paths::debug_log(&format!("quick replies: {error:#}")),
        }
    }

    /// Whether the edited profile differs from the one read.
    pub fn profile_changed(&self) -> bool {
        self.profile
            .as_ref()
            .is_some_and(|read| profile_update(read, &self.draft).is_some())
    }
}

impl App {
    pub fn business_command(&mut self, command: BusinessCommand) {
        self.send(Command::Business(command));
    }

    /// Opens a page of the business tools on the right side (closing the open chat), and asks
    /// for what it shows the first time.
    pub fn open_business_page(&mut self, ctx: &egui::Context, page: Page) {
        self.close_chat(ctx);
        self.business.page = Some(page);
        match page {
            Page::Profile => {
                if !self.business.profile_asked {
                    self.business.profile_asked = true;
                    self.business.profile_error = None;
                    if !self.demo {
                        self.business_command(BusinessCommand::Profile);
                    }
                }
            }
            Page::Catalog => {
                if !self.business.catalog.asked {
                    self.business.catalog.asked = true;
                    if !self.demo {
                        self.business.catalog.loading = true;
                        self.business_command(BusinessCommand::Catalog(None));
                    }
                }
            }
            // The demo's orders are made up (`crate::demo::business`), not found in its chats.
            Page::Orders if !self.demo => self.find_orders(ctx),
            Page::Orders => {}
            Page::QuickReplies | Page::Lists => {}
        }
    }

    /// Reads the profile again (after a save, or when asked).
    pub fn reload_business_profile(&mut self) {
        self.business.profile_error = None;
        if !self.demo {
            self.business_command(BusinessCommand::Profile);
        }
    }

    /// Asks for a catalog picture the first time it is drawn.
    pub fn catalog_picture(&mut self, url: &str) -> Option<Arc<[u8]>> {
        match self.business.pictures.get(url) {
            Some(bytes) => bytes.clone(),
            None => {
                self.business.pictures.insert(url.to_owned(), None);
                self.business_command(BusinessCommand::Picture(url.to_owned()));
                None
            }
        }
    }

    /// Looks through the store for order messages on a thread of its own (the store indexes
    /// them once, then only what came since), and lists them when it answers.
    pub fn find_orders(&mut self, ctx: &egui::Context) {
        if self.business.orders.found.is_some() {
            return;
        }
        let db = self.side_db();
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("orders".into())
            .spawn(move || {
                let orders = match db.orders() {
                    Ok(orders) => orders,
                    Err(error) => {
                        paths::debug_log(&format!("orders: {error:#}"));
                        Vec::new()
                    }
                };
                let _ = tx.send(orders);
                ctx.request_repaint();
            });
        match spawned {
            Ok(_) => {
                self.business.orders.loading = true;
                self.business.orders.asked = true;
                self.business.orders.found = Some(rx);
            }
            Err(error) => paths::debug_log(&format!("orders: no thread: {error}")),
        }
    }

    /// Takes the orders the thread found.
    pub fn poll_orders(&mut self) {
        let Some(found) = &self.business.orders.found else {
            return;
        };
        match found.try_recv() {
            Ok(mut orders) => {
                // A chat may have been locked on the phone since they were read.
                orders.retain(|order| !self.locked.contains(&order.chat));
                self.business.orders.orders = orders;
                self.business.orders.loading = false;
                self.business.orders.found = None;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.business.orders.loading = false;
                self.business.orders.found = None;
            }
        }
    }

    /// Asks WhatsApp for an order's lines, once.
    pub fn order_details(&mut self, order: &Order) {
        let key = (order.chat.clone(), order.id.clone());
        if self.business.orders.details.contains_key(&key) {
            return;
        }
        let (Some(token), false) = (order.token.clone(), order.order_id.is_empty()) else {
            self.business.orders.details.insert(
                key,
                Some(Err(t!("This order cannot be looked up").to_owned())),
            );
            return;
        };
        let seller = order
            .seller
            .clone()
            .or_else(|| self.me.clone())
            .unwrap_or_default();
        self.business.orders.details.insert(key, None);
        if !self.demo {
            self.business_command(BusinessCommand::Order {
                chat: order.chat.clone(),
                id: order.id.clone(),
                order_id: order.order_id.clone(),
                token,
                seller,
            });
        }
    }

    /// Saves the edited profile's changes.
    pub fn save_business_profile(&mut self) {
        let Some(read) = &self.business.profile else {
            return;
        };
        if let Some(problem) = profile_problem(&self.business.draft) {
            self.notify(problem);
            return;
        }
        let Some(update) = profile_update(read, &self.business.draft) else {
            return;
        };
        if self.demo {
            self.business.profile = Some(self.business.draft.clone());
            self.notify(t!("Business profile saved"));
            return;
        }
        self.business.saving = true;
        self.business_command(BusinessCommand::SaveProfile(Box::new(update)));
    }

    /// Picks a picture and uploads it as the cover photo.
    pub fn pick_cover_photo(&mut self) {
        let picked: Option<PathBuf> = rfd::FileDialog::new()
            .set_title(t!("Cover photo"))
            .add_filter(t!("Pictures"), &["jpg", "jpeg", "png", "webp", "bmp"])
            .pick_file();
        if let Some(path) = picked {
            if self.demo {
                return;
            }
            self.business.saving = true;
            self.business_command(BusinessCommand::SetCover(path));
        }
    }

    pub fn remove_cover_photo(&mut self) {
        let Some(id) = self
            .business
            .profile
            .as_ref()
            .and_then(|p| p.cover_id.clone())
        else {
            return;
        };
        if self.demo {
            return;
        }
        self.business.saving = true;
        self.business_command(BusinessCommand::RemoveCover(id));
    }

    /// Adds or changes a quick reply, here and on the phone.
    pub fn save_quick_reply(&mut self, reply: QuickReply) {
        if self.demo {
            let _ = self
                .db
                .write(|b| b.upsert_quick_reply(&reply, paths::now_secs()));
            self.business.reload_quick_replies(&self.db);
            return;
        }
        self.business_command(BusinessCommand::SetQuickReply(reply));
    }

    pub fn delete_quick_reply(&mut self, id: &str) {
        if self.demo {
            let _ = self
                .db
                .write(|b| b.delete_quick_reply(id, paths::now_secs()));
            self.business.reload_quick_replies(&self.db);
            return;
        }
        self.business_command(BusinessCommand::DeleteQuickReply(id.to_owned()));
    }

    /// Sends a product to a chat.
    pub fn share_product(&mut self, chat: ChatId, product: Product) {
        if self.demo {
            return;
        }
        self.business_command(BusinessCommand::ShareProduct {
            chat,
            product: Box::new(product),
        });
    }

    pub fn business_event(&mut self, event: BusinessEvent) {
        match event {
            BusinessEvent::Account(business) => {
                self.business.account = Some(business);
                if !business && self.section == crate::app::Section::Business {
                    self.section = crate::app::Section::Chats;
                }
            }
            BusinessEvent::Profile(result) => match result {
                Ok(profile) => {
                    // A picture that did not change keeps its bytes.
                    let mut profile = *profile;
                    if profile.cover.is_none()
                        && let Some(old) = &self.business.profile
                        && old.cover_url == profile.cover_url
                    {
                        profile.cover = old.cover.clone();
                    }
                    self.business.draft = profile.clone();
                    self.business.profile = Some(profile);
                    self.business.profile_error = None;
                    self.business.time_fields.clear();
                }
                Err(error) => self.business.profile_error = Some(error),
            },
            BusinessEvent::Saved(result) => {
                self.business.saving = false;
                match result {
                    Ok(()) => {
                        self.notify(t!("Business profile saved"));
                        self.reload_business_profile();
                    }
                    Err(error) => {
                        self.notify(t!("Business profile not saved: {error}", error = error))
                    }
                }
            }
            BusinessEvent::Catalog { first, result } => {
                let catalog = &mut self.business.catalog;
                catalog.loading = false;
                match result {
                    Ok(chunk) => {
                        if first {
                            catalog.products.clear();
                            catalog.collections = chunk.collections;
                        }
                        let known: HashSet<String> =
                            catalog.products.iter().map(|p| p.id.clone()).collect();
                        catalog.products.extend(
                            chunk
                                .products
                                .into_iter()
                                .filter(|p| !known.contains(&p.id)),
                        );
                        catalog.after = chunk.after;
                        catalog.error = None;
                    }
                    Err(error) => catalog.error = Some(error),
                }
            }
            BusinessEvent::Picture { url, bytes } => {
                self.business
                    .pictures
                    .insert(url, bytes.map(Arc::<[u8]>::from));
            }
            BusinessEvent::Order { chat, id, result } => {
                self.business
                    .orders
                    .details
                    .insert((chat, id), Some(result));
            }
            BusinessEvent::QuickReplies => self.business.reload_quick_replies(&self.db),
            BusinessEvent::Shared(result) => match result {
                Ok(chat) => {
                    let title = self.chat_title_for(&chat);
                    self.notify(t!("Product sent to {chat}", chat = title));
                }
                Err(error) => self.notify(t!("Product not sent: {error}", error = error)),
            },
        }
    }

    /// The catalog's next page, when there is one and none is on its way.
    pub fn more_products(&mut self) {
        let catalog = &mut self.business.catalog;
        if catalog.loading || self.demo {
            return;
        }
        if let Some(after) = catalog.after.clone() {
            catalog.loading = true;
            self.business_command(BusinessCommand::Catalog(Some(after)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(id: &str, shortcut: &str, count: i32, keywords: &[&str]) -> QuickReply {
        QuickReply {
            id: id.to_owned(),
            shortcut: shortcut.to_owned(),
            message: format!("message {shortcut}"),
            keywords: keywords.iter().map(|k| (*k).to_owned()).collect(),
            count,
        }
    }

    #[test]
    fn hours_go_both_ways() {
        let configs = vec![
            BusinessHoursConfig::with_hours(
                DayOfWeek::Monday,
                BusinessHourMode::SpecificHours,
                14 * 60,
                20 * 60,
            ),
            BusinessHoursConfig::with_hours(
                DayOfWeek::Monday,
                BusinessHourMode::SpecificHours,
                9 * 60,
                13 * 60,
            ),
            BusinessHoursConfig::new(DayOfWeek::Saturday, BusinessHourMode::AppointmentOnly),
            BusinessHoursConfig::new(DayOfWeek::Sunday, BusinessHourMode::Open24H),
        ];
        let week = week_of(&configs);
        assert_eq!(week[0].mode, DayMode::Hours);
        assert_eq!(week[0].ranges, vec![(540, 780), (840, 1200)]);
        assert_eq!(week[1].mode, DayMode::Closed);
        assert_eq!(week[5].mode, DayMode::Appointment);
        assert_eq!(week[6].mode, DayMode::Open24);
        let update = hours_update(&week, Some("America/Argentina/Buenos_Aires".to_owned()));
        assert_eq!(update.config.len(), 4, "closed days are left out");
        assert_eq!(update.config[0].day_of_week, DayOfWeek::Monday);
        assert_eq!(update.config[0].open_time, Some(540));
        assert_eq!(update.config[3].mode, BusinessHourMode::Open24H);
        assert_eq!(week_of(&update.config), week);
        assert!(is_always_open(&always_open()));
    }

    #[test]
    fn times_read_and_write() {
        assert_eq!(parse_time("9:30"), Some(570));
        assert_eq!(parse_time("09:05"), Some(545));
        assert_eq!(parse_time("1830"), Some(1110));
        assert_eq!(parse_time("7"), Some(420));
        assert_eq!(parse_time("24:00"), None);
        assert_eq!(parse_time("10:75"), None);
        assert_eq!(parse_time("x"), None);
        assert_eq!(time_label(570), "09:30");
    }

    #[test]
    fn save_sends_only_what_changed() {
        let read = Profile {
            description: "Cakes".to_owned(),
            address: "Main St 1".to_owned(),
            websites: vec!["a.example".to_owned()],
            hours: Some(always_open()),
            ..Default::default()
        };
        assert!(profile_update(&read, &read).is_none());
        let mut edited = read.clone();
        edited.description = "Cakes and pies ".to_owned();
        edited.websites.push("b.example".to_owned());
        let update = profile_update(&read, &edited).unwrap();
        assert_eq!(update.description.as_deref(), Some("Cakes and pies"));
        assert_eq!(update.websites.as_ref().map(Vec::len), Some(2));
        assert!(update.address.is_none());
        assert!(update.business_hours.is_none());
        // Cleared fields are sent empty, so WhatsApp clears them too.
        let mut cleared = read.clone();
        cleared.address.clear();
        cleared.websites = vec![String::new()];
        let update = profile_update(&read, &cleared).unwrap();
        assert_eq!(update.address.as_deref(), Some(""));
        assert_eq!(update.websites, Some(Vec::new()));
        // Hours taken away go as no open day.
        let mut no_hours = read.clone();
        no_hours.hours = None;
        let update = profile_update(&read, &no_hours).unwrap();
        assert!(update.business_hours.unwrap().config.is_empty());
    }

    #[test]
    fn bad_fields_are_caught_before_saving() {
        let mut profile = Profile {
            email: "shop.example".to_owned(),
            ..Default::default()
        };
        assert!(profile_problem(&profile).is_some());
        profile.email = "hello@shop.example".to_owned();
        assert!(profile_problem(&profile).is_none());
        let mut week = always_open();
        week[2] = Day {
            mode: DayMode::Hours,
            ranges: Vec::new(),
        };
        profile.hours = Some(week);
        assert!(profile_problem(&profile).is_some());
    }

    #[test]
    fn money_reads_like_the_language() {
        let price = Money {
            amount_1000: 12_500_500,
            currency: Some("ARS".to_owned()),
        };
        assert_eq!(money_in(&price, Language::English), "ARS 12,500.50");
        assert_eq!(money_in(&price, Language::Spanish), "ARS 12.500,50");
        let whole = Money {
            amount_1000: 3_000,
            currency: None,
        };
        assert_eq!(money_in(&whole, Language::English), "3");
        let big = Money {
            amount_1000: 1_234_567_000,
            currency: Some("USD".to_owned()),
        };
        assert_eq!(money_in(&big, Language::French), "USD 1\u{a0}234\u{a0}567");
    }

    #[test]
    fn a_slash_shows_matching_quick_replies() {
        let replies = vec![
            reply("1", "thanks", 2, &[]),
            reply("2", "hours", 9, &["open"]),
            reply("3", "shipping", 0, &["envíos"]),
            reply("4", "hello", 5, &[]),
        ];
        let shortcuts = |draft: &str| -> Option<Vec<String>> {
            matching(&replies, draft)
                .map(|found| found.iter().map(|r| r.shortcut.clone()).collect())
        };
        assert_eq!(
            shortcuts("/").unwrap(),
            vec!["hours", "hello", "thanks", "shipping"],
            "all of them, most used first"
        );
        assert_eq!(
            shortcuts("/h").unwrap(),
            vec!["hours", "hello", "thanks", "shipping"],
            "the ones starting so first, then the ones with it inside"
        );
        assert_eq!(shortcuts("/ho").unwrap(), vec!["hours"]);
        assert_eq!(shortcuts("/ipp").unwrap(), vec!["shipping"]);
        assert_eq!(
            shortcuts("/ENVIOS").unwrap(),
            vec!["shipping"],
            "keywords, folded"
        );
        assert_eq!(shortcuts("/zzz").unwrap(), Vec::<String>::new());
        assert!(shortcuts("hello").is_none(), "not a shortcut");
        assert!(shortcuts("/hours please").is_none(), "a sentence");
    }

    #[test]
    fn quick_reply_ids_and_shortcuts() {
        assert_eq!(next_quick_reply_id(["3", "x"], 1_700_000_000), "1700000000");
        assert_eq!(
            next_quick_reply_id(["1700000000"], 1_700_000_000),
            "1700000001"
        );
        assert_eq!(clean_shortcut(" /hi there "), "hithere");
        let replies = vec![reply("1", "hi", 0, &[])];
        let mut editor = QuickEditor::new();
        editor.shortcut = "/HI".to_owned();
        editor.message = "Hello!".to_owned();
        assert!(editor.problem(&replies).is_some(), "taken");
        editor.shortcut = "bye".to_owned();
        assert!(editor.problem(&replies).is_none());
        editor.keywords = "a, ,b".to_owned();
        let made = editor.reply(&replies, 1_800_000_000);
        assert_eq!(made.id, "1800000000");
        assert_eq!(made.keywords, vec!["a", "b"]);
        // Editing keeps the id and the count.
        let edited = QuickEditor::edit(&reply("9", "x", 4, &[])).reply(&replies, 1);
        assert_eq!((edited.id.as_str(), edited.count), ("9", 4));
    }

    #[test]
    fn order_and_product_messages_read() {
        let mut message = wa::Message::default();
        message.order_message = whatsapp_rust::prelude::MessageField::some({
            let mut order = wa::message::OrderMessage::default();
            order.order_id = Some("123".to_owned());
            order.token = Some("tok".to_owned());
            order.item_count = Some(3);
            order.total_amount1000 = Some(45_000);
            order.total_currency_code = Some("ARS".to_owned());
            order.status = Some(wa::message::order_message::OrderStatus::ACCEPTED);
            order
        });
        let order = order_of("1@s.whatsapp.net", "M1", 10, false, &message).unwrap();
        assert_eq!(order.items, 3);
        assert_eq!(order.status, OrderStatus::Accepted);
        assert_eq!(order.token.as_deref(), Some("tok"));
        assert!(matches!(message_body(&message), Some(Body::Text(_))));
        assert!(order_of("c", "i", 0, false, &wa::Message::default()).is_none());
        assert!(message_body(&wa::Message::default()).is_none());
    }

    #[test]
    fn links_for_maps_products_and_sites() {
        let profile = Profile {
            address: "Av. Corrientes 1234, CABA".to_owned(),
            ..Default::default()
        };
        assert_eq!(
            map_url(&profile).unwrap(),
            "https://www.google.com/maps/search/?api=1&query=Av.%20Corrientes%201234%2C%20CABA"
        );
        assert!(map_url(&Profile::default()).is_none());
        assert_eq!(
            product_link("987", "5491100000000@s.whatsapp.net"),
            "https://wa.me/p/987/5491100000000"
        );
        assert_eq!(website_url("shop.example"), "https://shop.example");
        assert_eq!(website_url("http://a.example"), "http://a.example");
    }
}
