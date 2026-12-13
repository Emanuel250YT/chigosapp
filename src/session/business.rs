//! The business tools on the wire (see `crate::business`): whether the account is a business
//! account (its own business profile, or a verified name), the business profile's read (the
//! library's `w:biz` query, sent raw so the fields it does not model are read too) and writes,
//! the cover photo's upload, the catalog and its pictures, product messages, orders, and quick
//! replies, which live in the account's `regular` app-state collection: their changes arrive as
//! events, the collection is replayed once to fetch the ones made before this version, and
//! changes made here go out as app-state mutations, so the phone follows.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::wacore::iq::business::BusinessProfileSpec;
use whatsapp_rust::wacore::iq::spec::IqSpec;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{AppStateResyncMode, CatalogOptions, CollectionOptions, WAPatchName};

use crate::business::{
    BusinessCommand, BusinessEvent, CatalogChunk, Collection, OrderDetails, Product, Profile,
    QuickReply, week_of,
};
use crate::i18n::on_screen;
use crate::paths;
use crate::session::{Event, Ingest};
use whatsapp_rust::media::{self, ImageOptions};

use whatsapp_rust::prelude::Event as Wire;

/// Catalog pictures asked at this size (the grid shows them at about 150 px).
const PICTURE_SIDE: u32 = 300;
/// Products per catalog page.
const CATALOG_PAGE: u32 = 30;
/// The cover photo is sent at most this wide.
const COVER_WIDTH: u32 = 1280;
/// Pictures fetched for the catalog and the cover are at most this big.
const PICTURE_MAX_BYTES: usize = 16 * 1024 * 1024;

fn marker() -> PathBuf {
    paths::data_dir().join("quick-replies-synced")
}

pub(super) fn synced() -> bool {
    marker().exists()
}

pub(super) fn mark_synced() {
    let _ = std::fs::create_dir_all(paths::data_dir());
    let _ = std::fs::write(marker(), b"");
}

/// Our own number's JID, which the business calls are about.
fn own_jid(client: &Client) -> Result<Jid> {
    client
        .pn()
        .map(|jid| jid.to_non_ad())
        .ok_or_else(|| anyhow!(said!("not linked")))
}

impl Ingest {
    /// At each connection: whether the account is a business account (a business profile or a
    /// verified name), kept and told to the window; for one, the quick replies' collection is
    /// replayed once.
    pub(super) async fn check_business(&self, client: &Client) {
        let Ok(me) = own_jid(client) else {
            return;
        };
        let profile = client.get_business_profile(&me).await;
        let verified = client
            .contacts()
            .get_user_info(std::slice::from_ref(&me))
            .await
            .map(|users| users.into_values().any(|u| u.verified_name.is_some()));
        let business = match (&profile, &verified) {
            (Ok(Some(_)), _) | (_, Ok(true)) => true,
            (Ok(None), Ok(false)) => false,
            (profile, verified) => {
                paths::debug_log(&format!(
                    "business: account kind unknown: profile {:?}, user info {:?}",
                    profile.as_ref().err().map(ToString::to_string),
                    verified.as_ref().err().map(ToString::to_string),
                ));
                return;
            }
        };
        paths::debug_log(&format!(
            "business: {} account",
            if business { "a business" } else { "a personal" }
        ));
        if let Err(error) = self.db.write(|b| b.set_business_account(business)) {
            paths::debug_log(&format!("business: not stored: {error:#}"));
        }
        self.out
            .send(Event::Business(BusinessEvent::Account(business)));
        if business && !synced() {
            match client
                .resync_app_state([WAPatchName::Regular], AppStateResyncMode::Snapshot)
                .await
            {
                Ok(report) if report.all_synced() => {
                    paths::debug_log("quick replies: replayed from the server snapshot");
                    mark_synced();
                }
                Ok(report) => paths::debug_log(&format!(
                    "quick replies: replay incomplete: {:?}",
                    report.unsynced().collect::<Vec<_>>()
                )),
                Err(error) => paths::debug_log(&format!("quick replies: replay failed: {error}")),
            }
        }
    }

    /// A quick reply changed on another device (or a replay of it arrived).
    pub(super) async fn business_event(&self, event: &Wire) {
        let Wire::QuickReplyUpdate(update) = event else {
            return;
        };
        let ts = update
            .action_timestamp
            .unwrap_or(update.timestamp)
            .as_secs();
        let action = &update.action;
        let result = if action.deleted == Some(true) {
            self.db.write(|b| b.delete_quick_reply(&update.id, ts))
        } else {
            let reply = QuickReply {
                id: update.id.clone(),
                shortcut: action.shortcut.clone().unwrap_or_default(),
                message: action.message.clone().unwrap_or_default(),
                keywords: action.keywords.clone(),
                count: action.count.unwrap_or(0),
            };
            if reply.shortcut.is_empty() || reply.message.is_empty() {
                return;
            }
            self.db.write(|b| b.upsert_quick_reply(&reply, ts))
        };
        match result {
            Ok(()) => self.out.send(Event::Business(BusinessEvent::QuickReplies)),
            Err(error) => paths::debug_log(&format!("quick replies: not stored: {error:#}")),
        }
    }

    pub(super) async fn business_command(
        &self,
        client: &Client,
        command: BusinessCommand,
    ) -> Result<()> {
        let answer = |event: BusinessEvent| self.out.send(Event::Business(event));
        let shown = |what: &str, error: anyhow::Error| {
            paths::debug_log(&format!("business: {what} failed: {error:#}"));
            on_screen(&error)
        };
        match command {
            BusinessCommand::Profile => {
                let result = self
                    .business_profile(client)
                    .await
                    .map(Box::new)
                    .map_err(|e| shown("profile", e));
                answer(BusinessEvent::Profile(result));
            }
            BusinessCommand::SaveProfile(update) => {
                let result = client
                    .business()
                    .update_profile(&update)
                    .await
                    .map_err(|e| shown("profile save", anyhow!(e)));
                if result.is_ok() {
                    paths::debug_log("business: profile saved");
                }
                answer(BusinessEvent::Saved(result));
            }
            BusinessCommand::SetCover(path) => {
                let result = self
                    .set_cover(client, &path)
                    .await
                    .map_err(|e| shown("cover photo", e));
                answer(BusinessEvent::Saved(result));
            }
            BusinessCommand::RemoveCover(id) => {
                let result = client
                    .business()
                    .remove_cover_photo(&id)
                    .await
                    .map_err(|e| shown("cover photo removal", anyhow!(e)));
                answer(BusinessEvent::Saved(result));
            }
            BusinessCommand::Catalog(after) => {
                let first = after.is_none();
                let result = self
                    .catalog(client, after)
                    .await
                    .map_err(|e| shown("catalog", e));
                answer(BusinessEvent::Catalog { first, result });
            }
            BusinessCommand::Picture(url) => {
                let bytes = match fetch(client, &url).await {
                    Ok(bytes) => Some(bytes),
                    Err(error) => {
                        paths::debug_log(&format!("business: picture: {error:#}"));
                        None
                    }
                };
                answer(BusinessEvent::Picture { url, bytes });
            }
            BusinessCommand::ShareProduct { chat, product } => {
                let result = self
                    .share_product(client, &chat, &product)
                    .await
                    .map(|()| chat)
                    .map_err(|e| shown("product message", e));
                answer(BusinessEvent::Shared(result));
            }
            BusinessCommand::Order {
                chat,
                id,
                order_id,
                token,
                seller,
            } => {
                let result = async {
                    let seller: Jid = seller.parse().context("seller")?;
                    let order = client
                        .business()
                        .get_order(&seller, &order_id, &token)
                        .await?;
                    Ok::<_, anyhow::Error>(OrderDetails::of(&order))
                }
                .await
                .map_err(|e| shown("order", e));
                answer(BusinessEvent::Order { chat, id, result });
            }
            BusinessCommand::SetQuickReply(reply) => {
                client
                    .quick_replies()
                    .set_quick_reply(
                        &reply.id,
                        &reply.shortcut,
                        &reply.message,
                        reply.keywords.clone(),
                        reply.count,
                    )
                    .await
                    .context(said!("save the quick reply"))?;
                paths::debug_log("quick replies: saved");
                self.db
                    .write(|b| b.upsert_quick_reply(&reply, paths::now_secs()))?;
                answer(BusinessEvent::QuickReplies);
            }
            BusinessCommand::DeleteQuickReply(id) => {
                client
                    .quick_replies()
                    .delete_quick_reply(&id)
                    .await
                    .context(said!("delete the quick reply"))?;
                paths::debug_log("quick replies: deleted");
                self.db
                    .write(|b| b.delete_quick_reply(&id, paths::now_secs()))?;
                answer(BusinessEvent::QuickReplies);
            }
        }
        Ok(())
    }

    /// Our business profile: the library's query sent as it is, its answer read by the
    /// library's parser, and the fields it leaves out (coordinates, the cover photo) read here.
    async fn business_profile(&self, client: &Client) -> Result<Profile> {
        let me = own_jid(client)?;
        let spec = BusinessProfileSpec::new(&me);
        let answer = client
            .send_iq(spec.build_iq())
            .await
            .context(said!("business profile"))?;
        let root = answer.get();
        let Ok(read) = spec.parse_response(root);
        let read = read.ok_or_else(|| anyhow!(said!("this account has no business profile")))?;
        let mut profile = Profile {
            description: read.description.clone(),
            address: read.address.clone().unwrap_or_default(),
            email: read.email.clone().unwrap_or_default(),
            websites: read.website.clone(),
            categories: read
                .categories
                .iter()
                .map(|c| c.name.clone())
                .filter(|n| !n.is_empty())
                .collect(),
            hours: read.business_hours.business_config.as_deref().map(week_of),
            timezone: read.business_hours.timezone.clone(),
            ..Default::default()
        };
        if let Some(node) = root
            .get_optional_child("business_profile")
            .and_then(|b| b.get_optional_child("profile"))
        {
            // Which fields the answer has (never their values), for what to read next.
            let tags: Vec<&str> = node
                .children()
                .unwrap_or_default()
                .iter()
                .map(|c| c.tag())
                .collect();
            paths::debug_log(&format!("business: profile fields: {}", tags.join(", ")));
            let number = |tag: &str| {
                node.get_optional_child(tag)
                    .and_then(|n| n.content_as_string())
                    .and_then(|text| text.trim().parse::<f64>().ok())
                    .filter(|value| value.is_finite())
            };
            profile.latitude = number("latitude");
            profile.longitude = number("longitude");
            if let Some(cover) = node.get_optional_child("cover_photo") {
                let attr = |key: &str| {
                    cover
                        .get_attr(key)
                        .map(|v| v.as_str().into_owned())
                        .filter(|v| !v.is_empty())
                };
                profile.cover_id = attr("id");
                profile.cover_url = attr("url")
                    .or_else(|| {
                        cover
                            .get_optional_child("url")
                            .and_then(|n| n.content_as_string())
                            .map(|u| u.to_string())
                    })
                    .or_else(|| cover.content_as_string().map(|u| u.to_string()))
                    .filter(|u| u.starts_with("https://"));
            }
        }
        if let Some(url) = profile.cover_url.clone() {
            match fetch(client, &url).await {
                Ok(bytes) => profile.cover = Some(Arc::from(bytes)),
                Err(error) => paths::debug_log(&format!("business: cover photo: {error:#}")),
            }
        }
        // The verified name, which the phone sets; the profile name stands in.
        profile.name = client
            .contacts()
            .get_user_info(std::slice::from_ref(&me))
            .await
            .ok()
            .and_then(|users| users.into_values().find_map(|u| u.verified_name))
            .and_then(|v| v.name)
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| client.push_name());
        Ok(profile)
    }

    /// A cover photo: the picture (at most [`COVER_WIDTH`] wide, as a JPEG) uploaded unencrypted
    /// to `/pps/biz-cover-photo`, as WhatsApp's clients do (the library does not do this upload
    /// yet), then set on the profile with the receipt the upload answers.
    async fn set_cover(&self, client: &Client, path: &std::path::Path) -> Result<()> {
        let data = tokio::fs::read(path).await.with_context(|| {
            let file = path.display();
            said!("read {file}", file = file)
        })?;
        let jpeg = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
            let picture =
                image::load_from_memory(&data).context(crate::session::said_decode_picture())?;
            let picture = if picture.width() > COVER_WIDTH {
                picture.resize(COVER_WIDTH, u32::MAX, image::imageops::FilterType::Lanczos3)
            } else {
                picture
            };
            crate::session::encode_jpeg(&picture)
        })
        .await??;
        let receipt = upload_cover(client, jpeg).await?;
        client
            .business()
            .set_cover_photo(receipt)
            .await
            .context(said!("cover photo"))?;
        paths::debug_log("business: cover photo set");
        Ok(())
    }

    /// One page of our catalog, with the collections on the first.
    async fn catalog(&self, client: &Client, after: Option<String>) -> Result<CatalogChunk> {
        let me = own_jid(client)?;
        let mut options = CatalogOptions::default()
            .with_limit(CATALOG_PAGE)
            .with_image_dimensions(PICTURE_SIDE, PICTURE_SIDE);
        let first = after.is_none();
        if let Some(after) = after {
            options = options.with_after(after);
        }
        let business = client.business();
        let catalog = business
            .get_catalog(&me, &options)
            .await
            .context(said!("catalog"))?;
        let mut chunk = CatalogChunk {
            products: catalog.products.iter().map(Product::of).collect(),
            after: catalog.after_cursor.clone(),
            collections: Vec::new(),
        };
        if first {
            let options =
                CollectionOptions::default().with_image_dimensions(PICTURE_SIDE, PICTURE_SIDE);
            match business.get_collections(&me, &options).await {
                Ok(collections) => {
                    chunk.collections = collections
                        .collections
                        .iter()
                        .map(|c| Collection {
                            name: c.name.clone().unwrap_or_default(),
                            products: c.products.iter().map(|p| p.id.clone()).collect(),
                        })
                        .filter(|c| !c.name.is_empty() && !c.products.is_empty())
                        .collect();
                    // Products only a collection lists show in the grid too.
                    for product in collections.collections.iter().flat_map(|c| &c.products) {
                        if !chunk.products.iter().any(|p| p.id == product.id) {
                            chunk.products.push(Product::of(product));
                        }
                    }
                }
                Err(error) => paths::debug_log(&format!("business: collections: {error}")),
            }
        }
        paths::debug_log(&format!(
            "business: {} products, {} collections",
            chunk.products.len(),
            chunk.collections.len()
        ));
        Ok(chunk)
    }

    /// Sends a product as WhatsApp's product message: its first picture uploaded as the
    /// message's image, its name, price and description, and our number as its business.
    async fn share_product(&self, client: &Client, chat: &str, product: &Product) -> Result<()> {
        let me = own_jid(client)?;
        let image = match product
            .image_url
            .as_deref()
            .or(product.thumb_url.as_deref())
        {
            Some(url) => {
                let data = fetch(client, url).await.context(said!("product picture"))?;
                let thumbnail = crate::session::thumbnail(&data);
                let data = if data.starts_with(&[0xFF, 0xD8]) {
                    data
                } else {
                    crate::session::to_jpeg(&data)?
                };
                let upload = client
                    .upload(data, MediaType::Image, Default::default())
                    .await
                    .context(crate::session::said_upload())?;
                let mut options = ImageOptions::default();
                options.mimetype = Some("image/jpeg".to_owned());
                options.jpeg_thumbnail = thumbnail;
                media::image_message(upload, options)
                    .image_message
                    .into_option()
            }
            None => None,
        };
        let mut snapshot = wa::message::product_message::ProductSnapshot::default();
        snapshot.product_image = image.into();
        snapshot.product_id = Some(product.id.clone());
        snapshot.title = Some(product.name.clone()).filter(|t| !t.is_empty());
        snapshot.description = Some(product.description.clone()).filter(|d| !d.is_empty());
        snapshot.retailer_id = product.retailer_id.clone();
        snapshot.url = product.url.clone();
        snapshot.product_image_count = Some(product.image_count);
        if let Some(price) = &product.price {
            snapshot.price_amount1000 = Some(price.amount_1000);
            snapshot.currency_code = price.currency.clone();
        }
        if let Some(sale) = &product.sale_price {
            snapshot.sale_price_amount1000 = Some(sale.amount_1000);
        }
        let mut message = wa::Message::default();
        message.product_message = MessageField::some({
            let mut product_message = wa::message::ProductMessage::default();
            product_message.product = MessageField::some(snapshot);
            product_message.business_owner_jid = Some(me.to_string());
            product_message
        });
        self.send(client, chat, message).await
    }
}

/// A picture from WhatsApp's or Facebook's servers (catalog pictures, the cover photo).
async fn fetch(client: &Client, url: &str) -> Result<Vec<u8>> {
    anyhow::ensure!(url.starts_with("https://"), "not an https address");
    let response = client
        .http_client()
        .execute(whatsapp_rust::wacore::net::HttpRequest::get(url))
        .await
        .map_err(|e| crate::session::request_failed("picture download", &e))?;
    anyhow::ensure!(
        response.status_code == 200,
        "picture download: HTTP {}",
        response.status_code
    );
    anyhow::ensure!(
        response.body.len() <= PICTURE_MAX_BYTES,
        "picture download: too big"
    );
    Ok(response.body)
}

/// Uploads a cover photo to the media servers: unencrypted, named by the base64url of its
/// SHA-256, on the path WhatsApp's clients use for it; the answer carries the receipt the
/// profile change quotes back (`fbid`, `meta_hmac`, `ts`).
async fn upload_cover(client: &Client, jpeg: Vec<u8>) -> Result<whatsapp_rust::CoverPhotoUpload> {
    use base64::Engine as _;
    use sha2::Digest as _;
    let token =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(&jpeg));
    let conn = client
        .refresh_media_conn(false)
        .await
        .context(said!("media servers"))?;
    let body = bytes::Bytes::from(jpeg);
    let mut last = anyhow!(said!("no media server"));
    for host in &conn.hosts {
        let url = format!(
            "https://{}/pps/biz-cover-photo/{token}?auth={}&token={token}",
            host.hostname, conn.auth
        );
        let request = whatsapp_rust::wacore::net::HttpRequest::post(url)
            .with_header("Content-Type", "application/octet-stream")
            .with_header("Origin", "https://web.whatsapp.com")
            .with_body(body.clone());
        let response = match client.http_client().execute(request).await {
            Ok(response) => response,
            Err(error) => {
                last = crate::session::request_failed("cover upload", &error);
                continue;
            }
        };
        if response.status_code != 200 {
            last = anyhow!("cover upload: HTTP {}", response.status_code);
            continue;
        }
        return cover_receipt(&response.body);
    }
    Err(last).context(crate::session::said_upload())
}

/// The receipt in the cover photo upload's answer.
fn cover_receipt(body: &[u8]) -> Result<whatsapp_rust::CoverPhotoUpload> {
    let json: serde_json::Value = serde_json::from_slice(body).context("cover upload answer")?;
    let text = |key: &str| match &json[key] {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    };
    let id = text("fbid").ok_or_else(|| anyhow!("cover upload answer: no id"))?;
    let token = text("meta_hmac").ok_or_else(|| anyhow!("cover upload answer: no token"))?;
    let timestamp = text("ts")
        .and_then(|t| t.parse::<i64>().ok())
        .ok_or_else(|| anyhow!("cover upload answer: no time"))?;
    Ok(whatsapp_rust::CoverPhotoUpload {
        id,
        token,
        timestamp,
    })
}

#[cfg(test)]
mod tests {
    use crate::session::business::cover_receipt;

    #[test]
    fn the_cover_upload_receipt_reads() {
        let receipt =
            cover_receipt(br#"{"fbid":1234567890,"meta_hmac":"abc","ts":1700000000}"#).unwrap();
        assert_eq!(receipt.id, "1234567890");
        assert_eq!(receipt.token, "abc");
        assert_eq!(receipt.timestamp, 1_700_000_000);
        assert!(cover_receipt(br#"{"url":"x"}"#).is_err());
    }
}
