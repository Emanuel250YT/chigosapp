//! The document viewer, drawn over the chat like the picture viewer: PDFs page by page (zoom with
//! Ctrl + wheel, the bar's buttons or Ctrl + plus/minus), text files as selectable monospace
//! text, and a card with the file's details for anything else. The top bar always offers
//! "Save as…" and "Open in another app" (programs and scripts are only shown in their folder).

use std::path::Path;

use egui::{
    Align2, Color32, FontId, Key, Label, Modifiers, Rect, RichText, Sense, Stroke, TextStyle, Ui,
    UiBuilder, pos2, vec2,
};

use crate::app::{App, Media, open_file, reveal_file, safe_to_open};
use crate::docview::pages::{
    Pages, ZOOM_MAX, ZOOM_MIN, page_pixels, scale_step, step_scale, tiles_in, zoom_around,
};
use crate::docview::pdf::{PdfError, PdfView, TileKey};
use crate::docview::text::{LIMIT, TextDoc};
use crate::docview::{Content, DocView, Family, MediaKind, media_kind, type_family, type_label};
use crate::model::{Body, Message, clock};
use crate::theme::{self, glyph};
use crate::ui::chat::{save_as, size_label};
use crate::ui::{icon_button, paint_text};

const BAR: f32 = 56.0;
/// One click on the zoom buttons.
const ZOOM_STEP: f32 = 1.2;
/// The first zoom: the page's width fills the view, up to this.
const FIRST_ZOOM_MAX: f32 = 1.25;
/// Rendered ahead of the view, above and below, as a share of its height.
const AHEAD: f32 = 0.75;
/// Arrow keys scroll this far.
const LINE_STEP: f32 = 48.0;

/// What the bar's PDF controls asked for.
#[derive(Clone, Copy, PartialEq)]
enum ZoomAction {
    In,
    Out,
    Fit,
}

/// Shows the document of `message` over the chat; `state` is its download.
pub fn show(app: &mut App, ctx: &egui::Context, message: &Message, state: Option<&Media>) {
    let Body::Document { name, size, .. } = &message.body else {
        return;
    };
    // Kept in no language when the app named it: shown in the interface's.
    let name = crate::i18n::shown(name);
    let name = name.as_ref();
    let who = app.person_name(&message.sender);
    let screen = ctx.content_rect();
    // Escape and a click outside close an open menu first.
    let menu_open = egui::Popup::is_any_open(ctx);
    let mut close = !menu_open && ctx.input(|i| i.key_pressed(Key::Escape));
    egui::Area::new(egui::Id::unique("document-viewer"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let background = ui.allocate_rect(screen, Sense::click());
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(225));
            let bar = Rect::from_min_size(screen.min, vec2(screen.width(), BAR));
            // The bar carries controls in its middle too: keep the chat's header from showing
            // through behind them.
            ui.painter()
                .rect_filled(bar, 0.0, Color32::from_black_alpha(150));
            let area = Rect::from_min_max(pos2(screen.left(), bar.bottom()), screen.max);
            // Clicks on what `keep` covers do not close the viewer.
            let keep = match state {
                // A video, song or picture sent as a document plays or shows here.
                Some(Media::Ready(path)) if let Some(kind) = media_kind(path) => {
                    title(ui, bar, name, &details(&who, *size, path));
                    let keep = media(app, ui, message, path, kind, area);
                    bar_buttons(ui, bar, Some(path), &mut close);
                    keep
                }
                Some(Media::Ready(path)) => {
                    let key = (message.chat.clone(), message.id.clone());
                    let (doc, opened) = app.documents.view(ctx, &key, path);
                    if opened {
                        // Keys go to the viewer, not to the message box under it.
                        ctx.memory_mut(|m| m.stop_text_input());
                    }
                    let detail = details(&who, doc.size, &doc.path);
                    title(ui, bar, name, &detail);
                    let mut zoom = None;
                    if let Content::Pdf(pdf) = &mut doc.content
                        && let Some(pages) = &pdf.pages
                    {
                        zoom = pdf_controls(ui, bar, pdf, pages, area);
                    }
                    let keep = content(ui, doc, area, zoom);
                    bar_buttons(ui, bar, Some(path), &mut close);
                    keep
                }
                Some(Media::Failed(error)) => {
                    title(ui, bar, name, &details(&who, *size, Path::new(name)));
                    bar_buttons(ui, bar, None, &mut close);
                    notice(ui, area, glyph::ERROR, t!("Download failed"), error, None)
                }
                _ => {
                    title(ui, bar, name, &details(&who, *size, Path::new(name)));
                    bar_buttons(ui, bar, None, &mut close);
                    ui.painter().text(
                        area.center(),
                        Align2::CENTER_CENTER,
                        t!("Downloading…"),
                        theme::bold(16.0),
                        Color32::WHITE,
                    );
                    Rect::NOTHING
                }
            };
            if crate::ui::chat::viewer_menu(app, &background, message) {
                close = true;
            }
            if background.clicked() && !menu_open {
                let pointer = background.interact_pointer_pos().unwrap_or_default();
                if !keep.contains(pointer) && !bar.contains(pointer) {
                    close = true;
                }
            }
        });
    if close {
        // The document (its pages, renderer and textures) goes at the end of this frame, and so
        // does a video's player; a song stops.
        app.viewer = None;
        if let Some(voice) = app
            .voice
            .as_ref()
            .filter(|v| v.chat == message.chat && v.id == message.id)
        {
            voice.player.pause();
        }
    }
}

/// A document that is media, in `area`: a video playing with its controls, a song's player, or
/// the picture. Returns what keeps the viewer open when clicked.
fn media(
    app: &mut App,
    ui: &mut Ui,
    message: &Message,
    path: &Path,
    kind: MediaKind,
    area: Rect,
) -> Rect {
    match kind {
        MediaKind::Video => {
            let room = Rect::from_min_max(
                area.min + vec2(40.0, 10.0),
                area.max - vec2(40.0, 30.0 + crate::ui::player::HEIGHT + 16.0),
            );
            let key = (message.chat.clone(), message.id.clone());
            let ready = Media::Ready(path.to_path_buf());
            crate::ui::chat::play_video(app, ui, &key, Some(&ready), None, false, room)
                .into_iter()
                .fold(Rect::NOTHING, |all, rect| all.union(rect))
        }
        MediaKind::Audio => audio_player(app, ui, message, area),
        MediaKind::Picture => {
            let room = area.shrink2(vec2(40.0, 30.0));
            let uri = crate::paths::file_uri(path);
            app.loaded_uris.insert(uri.clone());
            match egui::Image::from_uri(uri).load_for_size(ui.ctx(), room.size()) {
                Ok(egui::load::TexturePoll::Ready { texture }) => {
                    let size = crate::playback::picture::contain(texture.size, room.size(), 2.0);
                    let rect = Rect::from_center_size(room.center(), size);
                    egui::Image::from_texture(texture).paint_at(ui, rect);
                    rect
                }
                Ok(egui::load::TexturePoll::Pending { .. }) => {
                    ui.painter().text(
                        room.center(),
                        Align2::CENTER_CENTER,
                        t!("Loading…"),
                        theme::bold(16.0),
                        Color32::WHITE,
                    );
                    Rect::NOTHING
                }
                Err(_) => notice(
                    ui,
                    area,
                    glyph::DOCUMENT,
                    t!("This picture cannot be shown"),
                    t!(
                        "It may be damaged or of a kind Chigosapp cannot read. Another app may still open it."
                    ),
                    Some(path),
                ),
            }
        }
    }
}

/// A song or recording sent as a document: a card with play and pause, the part played (a click
/// or a drag seeks), the time and the speed.
fn audio_player(app: &mut App, ui: &mut Ui, message: &Message, area: Rect) -> Rect {
    let card = Rect::from_center_size(
        area.center() - vec2(0.0, 20.0),
        vec2(area.width().min(460.0) - 20.0, 132.0),
    );
    ui.painter().rect_filled(card, 16.0, theme::BAR);
    let current = app
        .voice
        .as_ref()
        .filter(|v| v.chat == message.chat && v.id == message.id)
        .map(|v| &v.player);
    let started = current.is_some();
    let playing = current.is_some_and(|p| p.playing());
    let loaded = current.is_some_and(|p| p.loaded());
    let error = current.and_then(|p| p.error());
    let mut progress = current.map_or(0.0, |p| p.progress());
    let total = current.map_or(0.0, |p| p.times().1);

    let button_center = pos2(card.left() + 52.0, card.top() + 52.0);
    let button = ui.interact(
        Rect::from_center_size(button_center, vec2(56.0, 56.0)),
        egui::Id::unique(("document-audio-play", &message.chat, &message.id)),
        Sense::click(),
    );
    let bar = Rect::from_min_max(
        pos2(button_center.x + 46.0, button_center.y - 3.0),
        pos2(card.right() - 28.0, button_center.y + 3.0),
    );
    let seek = ui.interact(
        bar.expand2(vec2(6.0, 12.0)),
        egui::Id::unique(("document-audio-seek", &message.chat, &message.id)),
        Sense::click_and_drag(),
    );
    let at = |x: f32| ((x - bar.left()) / bar.width()).clamp(0.0, 1.0);
    if seek.dragged()
        && let Some(pointer) = seek.interact_pointer_pos()
    {
        progress = at(pointer.x);
    }
    let speed_pill = Rect::from_center_size(
        pos2(button_center.x, card.bottom() - 24.0),
        vec2(40.0, 20.0),
    );
    let speed = ui.interact(
        speed_pill,
        egui::Id::unique(("document-audio-speed", &message.chat, &message.id)),
        Sense::click(),
    );
    let seek_to = (seek.drag_stopped() || seek.clicked())
        .then(|| seek.interact_pointer_pos())
        .flatten()
        .map(|pointer| at(pointer.x));
    if let Some(fraction) = seek_to {
        progress = fraction;
        match current {
            Some(player) if loaded => player.seek(fraction),
            _ => {
                app.voice_notes.pending_seek =
                    Some(((message.chat.clone(), message.id.clone()), fraction));
                if !started {
                    app.toggle_audio(ui.ctx(), message);
                }
            }
        }
    } else if button.clicked() {
        app.toggle_audio(ui.ctx(), message);
    }
    if speed.clicked() {
        app.set_voice_speed(crate::ui::voice::next_speed(app.voice_speed));
    }
    // A seek asked for before the audio was decoded.
    if let Some((_, fraction)) = app
        .voice_notes
        .pending_seek
        .clone()
        .filter(|(k, _)| k.0 == message.chat && k.1 == message.id)
        && let Some(note) = app
            .voice
            .as_ref()
            .filter(|v| v.chat == message.chat && v.id == message.id)
        && (note.player.loaded() || note.player.error().is_some())
    {
        note.player.seek(fraction);
        app.voice_notes.pending_seek = None;
    }
    if button.hovered() || seek.hovered() || speed.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if playing {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(60));
    }

    ui.painter().circle_filled(
        button_center,
        26.0,
        theme::ACCENT.gamma_multiply(if button.hovered() { 0.34 } else { 0.24 }),
    );
    let loading = started && !loaded && error.is_none();
    if loading {
        ui.painter().text(
            button_center,
            Align2::CENTER_CENTER,
            "…",
            theme::bold(18.0),
            theme::ACCENT,
        );
    } else {
        ui.painter().text(
            button_center,
            Align2::CENTER_CENTER,
            if playing { glyph::PAUSE } else { glyph::PLAY },
            theme::icon(20.0),
            theme::ACCENT,
        );
    }
    ui.painter().rect_filled(bar, 3.0, theme::FAINT);
    let filled = Rect::from_min_max(
        bar.min,
        pos2(bar.left() + bar.width() * progress, bar.max.y),
    );
    ui.painter().rect_filled(filled, 3.0, theme::ACCENT);
    ui.painter().circle_filled(
        pos2(bar.left() + bar.width() * progress, bar.center().y),
        if seek.hovered() || seek.dragged() {
            8.0
        } else {
            7.0
        },
        theme::ACCENT,
    );
    let line = match &error {
        Some(error) => error.clone(),
        None if total > 0.0 => format!(
            "{} / {}",
            clock((f64::from(progress) * total) as u32),
            clock(total as u32)
        ),
        None => String::new(),
    };
    paint_text(
        ui,
        pos2(bar.left(), bar.bottom() + 22.0),
        &line,
        FontId::proportional(13.0),
        theme::MUTED,
        bar.width(),
    );
    ui.painter().rect_filled(
        speed_pill,
        10.0,
        theme::ACCENT.gamma_multiply(if speed.hovered() { 0.32 } else { 0.18 }),
    );
    ui.painter().text(
        speed_pill.center(),
        Align2::CENTER_CENTER,
        crate::ui::voice::speed_label(app.voice_speed),
        theme::bold(12.0),
        theme::ACCENT,
    );
    card
}

/// "Juan · 2.4 MB · PDF document".
fn details(who: &str, size: u64, path: &Path) -> String {
    [who.to_owned(), size_label(size), type_label(path)]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn title(ui: &Ui, bar: Rect, name: &str, detail: &str) {
    // Room up to the zoom controls in the middle.
    let width = (bar.width() / 2.0 - 190.0).max(120.0);
    paint_text(
        ui,
        pos2(bar.left() + 20.0, bar.center().y - 9.0),
        name,
        theme::bold(15.0),
        theme::BRIGHT,
        width,
    );
    paint_text(
        ui,
        pos2(bar.left() + 20.0, bar.center().y + 11.0),
        detail,
        FontId::proportional(12.5),
        theme::MUTED,
        width,
    );
}

/// An icon button centered at `center`.
fn button_at(ui: &mut Ui, center: egui::Pos2, glyph: &str, tooltip: &str) -> egui::Response {
    let mut child =
        ui.new_child(UiBuilder::new().max_rect(Rect::from_center_size(center, vec2(36.0, 36.0))));
    icon_button(&mut child, glyph, tooltip, 36.0)
}

/// Close at the right, then "Save as…" and "Open in another app" (or "Show in folder" for kinds
/// that never open directly) once the file is here.
fn bar_buttons(ui: &mut Ui, bar: Rect, path: Option<&Path>, close: &mut bool) {
    let y = bar.center().y;
    let mut x = bar.right() - 28.0;
    if button_at(ui, pos2(x, y), glyph::CLOSE, t!("Close")).clicked() {
        *close = true;
    }
    let Some(path) = path else {
        return;
    };
    x -= 44.0;
    if button_at(ui, pos2(x, y), glyph::DOWNLOAD, t!("Save as…")).clicked() {
        save_as(path);
    }
    x -= 44.0;
    if safe_to_open(path) {
        if button_at(
            ui,
            pos2(x, y),
            glyph::OPEN_OUTSIDE,
            t!("Open in another app"),
        )
        .clicked()
        {
            open_file(path);
        }
    } else if button_at(ui, pos2(x, y), glyph::FOLDER, t!("Show in folder")).clicked() {
        reveal_file(path);
    }
}

/// Zoom out, the zoom, zoom in, fit width and the page indicator, in the middle of the bar.
fn pdf_controls(
    ui: &mut Ui,
    bar: Rect,
    pdf: &PdfView,
    pages: &Pages,
    area: Rect,
) -> Option<ZoomAction> {
    let zoom = pdf.zoom?;
    let y = bar.center().y;
    let center = bar.center().x;
    let mut action = None;
    if button_at(ui, pos2(center - 120.0, y), glyph::ZOOM_OUT, t!("Zoom out")).clicked() {
        action = Some(ZoomAction::Out);
    }
    ui.painter().text(
        pos2(center - 76.0, y),
        Align2::CENTER_CENTER,
        format!("{:.0}%", zoom * 100.0),
        FontId::proportional(13.5),
        theme::TEXT,
    );
    if button_at(ui, pos2(center - 32.0, y), glyph::ZOOM_IN, t!("Zoom in")).clicked() {
        action = Some(ZoomAction::In);
    }
    if button_at(
        ui,
        pos2(center + 12.0, y),
        glyph::FIT_WIDTH,
        t!("Fit width"),
    )
    .clicked()
    {
        action = Some(ZoomAction::Fit);
    }
    let page = current_page(pdf, pages, zoom, area.height());
    ui.painter().text(
        pos2(center + 50.0, y),
        Align2::LEFT_CENTER,
        format!("{} / {}", page + 1, pages.len()),
        FontId::proportional(13.5),
        theme::TEXT,
    );
    action
}

/// The page most of the view is on; the last one once scrolled to the end.
fn current_page(pdf: &PdfView, pages: &Pages, zoom: f32, view_height: f32) -> usize {
    let bottom = pages.content_size(zoom).y - view_height;
    if pdf.offset.y >= bottom - 1.0 && bottom > 0.0 {
        return pages.len() - 1;
    }
    pages.page_at(pdf.offset.y + view_height * 0.4, zoom)
}

/// The document itself in `area`; returns the part that keeps the viewer open when clicked.
fn content(ui: &mut Ui, doc: &mut DocView, area: Rect, zoom: Option<ZoomAction>) -> Rect {
    let path = doc.path.clone();
    match &mut doc.content {
        Content::Pdf(pdf) => {
            pdf.poll(ui.ctx());
            match (&pdf.error, pdf.pages.is_some()) {
                (Some(PdfError::Password), _) => notice(
                    ui,
                    area,
                    glyph::LOCK,
                    t!("This PDF is protected with a password"),
                    t!("Chigosapp cannot unlock it. Open it in another app to type the password."),
                    Some(&path),
                ),
                (Some(PdfError::Broken(_)), _) => notice(
                    ui,
                    area,
                    glyph::ERROR,
                    t!("This PDF cannot be shown"),
                    t!("It may be damaged or not a real PDF. Another app may still open it."),
                    Some(&path),
                ),
                (None, true) => {
                    pdf_view(ui, pdf, area, zoom);
                    area
                }
                (None, false) => {
                    ui.painter().text(
                        area.center(),
                        Align2::CENTER_CENTER,
                        t!("Opening…"),
                        theme::bold(16.0),
                        Color32::WHITE,
                    );
                    area
                }
            }
        }
        Content::Text(text) => {
            text_view(ui, text, area);
            area
        }
        Content::Other => file_card(ui, area, &path, doc.size),
        Content::Unreadable(error) => notice(
            ui,
            area,
            glyph::ERROR,
            t!("This file cannot be read"),
            error,
            Some(&path),
        ),
    }
}

// ---- PDF ------------------------------------------------------------------------------------

/// Pages stacked in a scroll area, rendered as they come into view.
fn pdf_view(ui: &mut Ui, pdf: &mut PdfView, area: Rect, action: Option<ZoomAction>) {
    let Some(pages) = &pdf.pages else {
        return;
    };
    let view = area.size();
    let zoom = *pdf
        .zoom
        .get_or_insert_with(|| pages.fit_width(view.x).min(FIRST_ZOOM_MAX));
    let mut wanted_zoom = zoom;
    let mut anchor = view / 2.0;
    match action {
        Some(ZoomAction::In) => wanted_zoom = zoom * ZOOM_STEP,
        Some(ZoomAction::Out) => wanted_zoom = zoom / ZOOM_STEP,
        Some(ZoomAction::Fit) => wanted_zoom = pages.fit_width(view.x),
        None => {}
    }
    let pointer = ui
        .input(|i| i.pointer.hover_pos())
        .filter(|p| area.contains(*p));
    let wheel = ui.input(|i| i.zoom_delta());
    if let Some(pointer) = pointer
        && wheel != 1.0
    {
        wanted_zoom *= wheel;
        anchor = pointer - area.min;
    }
    ui.input_mut(|i| {
        if i.consume_key(Modifiers::COMMAND, Key::Plus)
            || i.consume_key(Modifiers::COMMAND, Key::Equals)
            || i.consume_key(Modifiers::NONE, Key::Plus)
        {
            wanted_zoom = zoom * ZOOM_STEP;
        }
        if i.consume_key(Modifiers::COMMAND, Key::Minus)
            || i.consume_key(Modifiers::NONE, Key::Minus)
        {
            wanted_zoom = zoom / ZOOM_STEP;
        }
        if i.consume_key(Modifiers::COMMAND, Key::Num0) {
            wanted_zoom = pages.fit_width(view.x);
        }
    });
    let wanted_zoom = wanted_zoom.clamp(ZOOM_MIN, ZOOM_MAX);
    if (wanted_zoom - zoom).abs() > 1e-4 {
        let from = pdf.scroll_to.unwrap_or(pdf.offset);
        pdf.scroll_to = Some(zoom_around(from, anchor, zoom, wanted_zoom));
        pdf.zoom = Some(wanted_zoom);
    }
    let zoom = wanted_zoom;
    if let Some(y) = key_scroll(ui, pdf.offset.y, view.y, pages.content_size(zoom).y) {
        pdf.scroll_to = Some(vec2(pdf.offset.x, y));
    }

    let tile = PdfView::tile(ui.ctx());
    let pixels_per_point = ui.ctx().pixels_per_point();
    let step = scale_step(zoom * pixels_per_point);
    // Dragging the pages moves them, like a hand tool.
    let mut scroll = egui::ScrollArea::both()
        .id_salt("pdf-pages")
        .auto_shrink([false, false])
        .scroll_source(egui::scroll_area::ScrollSource {
            drag: egui::scroll_area::DragScroll::Always,
            ..Default::default()
        });
    if let Some(offset) = pdf.scroll_to.take() {
        scroll = scroll.scroll_offset(offset);
    }
    let mut child = ui.new_child(UiBuilder::new().max_rect(area));
    let output = scroll.show_viewport(&mut child, |ui, viewport| {
        let origin = ui.max_rect().min;
        let size = pages.content_size(zoom);
        ui.allocate_rect(Rect::from_min_size(origin, size), Sense::hover());
        draw_pages(ui, pdf, pages, viewport, zoom, step, tile)
    });
    pdf.offset = output.state.clamped_offset();
    let (wanted, incomplete) = output.inner;
    pdf.want(&wanted, tile);
    // Keep what is wanted at this zoom, and older tiles only under pages still being rendered.
    pdf.retain(|key| {
        if key.step == step {
            wanted.contains(key)
        } else {
            incomplete.contains(&key.page)
        }
    });
}

/// Paints the pages in `viewport` with the tiles rendered so far (sharper ones on top). Returns
/// the tiles wanted at `step`, nearest the middle of the view first, and the visible pages
/// still missing some of theirs.
fn draw_pages(
    ui: &Ui,
    pdf: &PdfView,
    pages: &Pages,
    viewport: Rect,
    zoom: f32,
    step: i32,
    tile: u32,
) -> (Vec<TileKey>, Vec<u32>) {
    let origin = ui.max_rect().min.to_vec2();
    let pixels_per_point = ui.ctx().pixels_per_point();
    let scale = step_scale(step);
    let margin = viewport.height() * AHEAD;
    let reach = viewport.expand2(vec2(0.0, margin));
    let mut wanted: Vec<(bool, f32, TileKey)> = Vec::new();
    let mut incomplete = Vec::new();
    for page in pages.visible(reach.top(), reach.bottom(), zoom) {
        let mut rect = pages.page_rect(page, zoom, viewport.width());
        // Whole device pixels, so the page's texels land on the screen's.
        rect = rect.translate(
            ((rect.min.to_vec2() + origin) * pixels_per_point).round() / pixels_per_point
                - rect.min.to_vec2(),
        );
        let size = pages.size(page);
        let pixels = page_pixels(size, scale);
        // Content points to the page's device pixels at `scale`.
        let to_pixels = scale / zoom;
        let in_page = |region: Rect| {
            let local = region.translate(-rect.min.to_vec2());
            Rect::from_min_max(
                (local.min.to_vec2() * to_pixels).to_pos2(),
                (local.max.to_vec2() * to_pixels).to_pos2(),
            )
        };
        let on_screen = rect.intersects(viewport.translate(origin));
        let shown = in_page(viewport.translate(origin));
        let middle = viewport.center().y + origin.y;
        for [column, row] in tiles_in(pixels, tile, in_page(reach.translate(origin))) {
            let key = TileKey {
                page: page as u32,
                step,
                column,
                row,
            };
            let [left, top, right, bottom] = key.pixels(size, tile);
            let tile_rect = Rect::from_min_max(
                pos2(left as f32, top as f32),
                pos2(right as f32, bottom as f32),
            );
            let visible = on_screen && tile_rect.intersects(shown);
            let distance = (rect.top() + tile_rect.center().y / to_pixels - middle).abs();
            wanted.push((!visible, distance, key));
        }
        if !on_screen {
            continue;
        }
        let painter = ui.painter();
        painter.rect_filled(
            rect.translate(vec2(0.0, 2.0)).expand(1.0),
            3.0,
            Color32::from_black_alpha(110),
        );
        painter.rect_filled(rect, 0.0, Color32::WHITE);
        // Older renders first, nearest in sharpness last; the current step on top.
        let mut tiles: Vec<(&TileKey, &egui::TextureHandle)> =
            pdf.page_tiles(page as u32).collect();
        tiles.sort_by_key(|(key, _)| {
            let current = key.step == step;
            (current, std::cmp::Reverse((key.step - step).abs()))
        });
        let mut complete = true;
        for [column, row] in tiles_in(pixels, tile, shown) {
            let key = TileKey {
                page: page as u32,
                step,
                column,
                row,
            };
            if pdf.texture(&key).is_none() && !pdf.has_failed(&key) {
                complete = false;
            }
        }
        if !complete {
            incomplete.push(page as u32);
        }
        for (key, texture) in tiles {
            let [left, top, right, bottom] = key.pixels(size, tile);
            let to_points = zoom / step_scale(key.step);
            let tile_rect = Rect::from_min_max(
                rect.min + vec2(left as f32, top as f32) * to_points,
                rect.min + vec2(right as f32, bottom as f32) * to_points,
            );
            painter.image(
                texture.id(),
                tile_rect,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
    }
    wanted.sort_by(|a, b| {
        (a.0, a.1)
            .partial_cmp(&(b.0, b.1))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    (
        wanted.into_iter().map(|(_, _, key)| key).collect(),
        incomplete,
    )
}

/// Page Up/Down (and Space), Home, End and the arrow keys: the scroll position they ask for.
fn key_scroll(ui: &Ui, offset: f32, view: f32, content: f32) -> Option<f32> {
    let end = (content - view).max(0.0);
    ui.ctx().input_mut(|i| {
        let page = view * 0.9;
        let to = if i.consume_key(Modifiers::NONE, Key::PageDown)
            || i.consume_key(Modifiers::NONE, Key::Space)
        {
            offset + page
        } else if i.consume_key(Modifiers::NONE, Key::PageUp)
            || i.consume_key(Modifiers::SHIFT, Key::Space)
        {
            offset - page
        } else if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
            offset + LINE_STEP
        } else if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
            offset - LINE_STEP
        } else if i.consume_key(Modifiers::NONE, Key::Home)
            || i.consume_key(Modifiers::COMMAND, Key::Home)
        {
            0.0
        } else if i.consume_key(Modifiers::NONE, Key::End)
            || i.consume_key(Modifiers::COMMAND, Key::End)
        {
            end
        } else {
            return None;
        };
        Some(to.clamp(0.0, end))
    })
}

// ---- Text -----------------------------------------------------------------------------------

/// The text in a dark panel: line numbers, then the rows, selectable; long files scroll and only
/// the rows in view are laid out.
fn text_view(ui: &mut Ui, doc: &TextDoc, area: Rect) {
    let mut panel = Rect::from_min_max(
        pos2(area.left() + 40.0, area.top() + 6.0),
        pos2(area.right() - 40.0, area.bottom() - 24.0),
    );
    if let Some(total) = doc.cut {
        // Cut short at the panel's edge in a narrow window.
        paint_text(
            ui,
            pos2(panel.left(), panel.top() + 9.0),
            &t!(
                "Showing the first {shown} of {total}. Open it in another app to see all of it.",
                shown = size_label(LIMIT as u64),
                total = size_label(total)
            ),
            FontId::proportional(12.5),
            theme::YELLOW,
            panel.width(),
        );
        panel.min.y += 24.0;
    }
    ui.painter().rect(
        panel,
        8.0,
        theme::BAR,
        Stroke::new(1.0, theme::LINE),
        egui::StrokeKind::Inside,
    );
    let inner = panel.shrink2(vec2(4.0, 8.0));
    let font = TextStyle::Monospace.resolve(ui.style());
    let row_height = ui.text_style_height(&TextStyle::Monospace) + 3.0;
    let char_width = ui.ctx().fonts_mut(|f| f.glyph_width(&font, '0'));
    let digits = doc.lines.max(1).ilog10() as f32 + 1.0;
    let gutter = 16.0 + digits.max(3.0) * char_width;
    let text_width = doc.widest as f32 * char_width + 24.0;
    let mut child = ui.new_child(UiBuilder::new().max_rect(inner));
    egui::ScrollArea::both()
        .id_salt("text-file")
        .auto_shrink([false, false])
        .show_viewport(&mut child, |ui, viewport| {
            let origin = ui.max_rect().min;
            let size = vec2(gutter + text_width, row_height * doc.rows.len() as f32);
            ui.allocate_rect(Rect::from_min_size(origin, size), Sense::hover());
            let first = (viewport.top() / row_height).floor().max(0.0) as usize;
            let last = ((viewport.bottom() / row_height).ceil() as usize).min(doc.rows.len());
            for index in first..last {
                let row = &doc.rows[index];
                let top = origin.y + index as f32 * row_height;
                if row.line > 0 {
                    ui.painter().text(
                        pos2(origin.x + gutter - 14.0, top + row_height / 2.0),
                        Align2::RIGHT_CENTER,
                        row.line.to_string(),
                        font.clone(),
                        theme::FAINT,
                    );
                }
                let rect =
                    Rect::from_min_size(pos2(origin.x + gutter, top), vec2(text_width, row_height));
                ui.scope_builder(UiBuilder::new().id_salt(index).max_rect(rect), |ui| {
                    ui.add(
                        Label::new(RichText::new(doc.row(row)).font(font.clone()))
                            .extend()
                            .selectable(true),
                    );
                });
            }
        });
}

// ---- Cards ----------------------------------------------------------------------------------

/// Anything without a preview: a big file icon, the name, size and type, and buttons to open
/// it elsewhere. Returns the card.
fn file_card(ui: &mut Ui, area: Rect, path: &Path, size: u64) -> Rect {
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let card = Rect::from_center_size(area.center() - vec2(0.0, 20.0), vec2(420.0, 322.0));
    ui.painter().rect(
        card,
        16.0,
        theme::BAR,
        Stroke::new(1.0, theme::LINE),
        egui::StrokeKind::Inside,
    );
    let icon = Rect::from_center_size(pos2(card.center().x, card.top() + 92.0), vec2(84.0, 104.0));
    file_icon(ui, icon, &extension);
    let y = icon.bottom() + 30.0;
    paint_centered(
        ui,
        pos2(card.center().x, y),
        &name,
        theme::bold(17.0),
        theme::BRIGHT,
        380.0,
    );
    let detail = [type_label(path), size_label(size)]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    paint_centered(
        ui,
        pos2(card.center().x, y + 24.0),
        &detail,
        FontId::proportional(13.0),
        theme::MUTED,
        380.0,
    );
    let note = if safe_to_open(path) {
        t!("Chigosapp cannot preview this kind of file.")
    } else {
        t!("Programs and scripts never open from here: look at it in its folder first.")
    };
    paint_wrapped(
        ui,
        pos2(card.center().x, y + 52.0),
        note,
        FontId::proportional(12.5),
        theme::FAINT,
        380.0,
        2,
    );
    actions(
        ui,
        pos2(card.center().x, card.bottom() - 42.0),
        path,
        true,
        card.width() - 24.0,
    );
    card
}

/// A message instead of the document (locked, damaged, failed), with the ways out when the file
/// is here. Returns the card.
fn notice(
    ui: &mut Ui,
    area: Rect,
    icon: &str,
    heading: &str,
    text: &str,
    path: Option<&Path>,
) -> Rect {
    let card = Rect::from_center_size(area.center() - vec2(0.0, 20.0), vec2(460.0, 250.0));
    ui.painter().rect(
        card,
        16.0,
        theme::BAR,
        Stroke::new(1.0, theme::LINE),
        egui::StrokeKind::Inside,
    );
    let x = card.center().x;
    ui.painter().text(
        pos2(x, card.top() + 54.0),
        Align2::CENTER_CENTER,
        icon,
        theme::icon(36.0),
        theme::MUTED,
    );
    paint_centered(
        ui,
        pos2(x, card.top() + 106.0),
        heading,
        theme::bold(17.0),
        theme::BRIGHT,
        420.0,
    );
    paint_wrapped(
        ui,
        pos2(x, card.top() + 134.0),
        text,
        FontId::proportional(13.0),
        theme::MUTED,
        420.0,
        3,
    );
    if let Some(path) = path {
        actions(
            ui,
            pos2(x, card.bottom() - 42.0),
            path,
            false,
            card.width() - 24.0,
        );
    }
    card
}

/// What one of the card's buttons does.
#[derive(Clone, Copy)]
enum FileAction {
    Open,
    Reveal,
    Save,
}

/// "Open in another app" (harmless kinds only), "Show in folder" and "Save as…", centered on
/// `center`, together at most `max_width` wide (longer words get a smaller font).
fn actions(ui: &mut Ui, center: egui::Pos2, path: &Path, folder: bool, max_width: f32) {
    let mut buttons: Vec<(FileAction, &str, bool)> = Vec::new();
    if safe_to_open(path) {
        buttons.push((FileAction::Open, t!("Open in another app"), true));
    }
    if folder || !safe_to_open(path) {
        let primary = buttons.is_empty();
        buttons.push((FileAction::Reveal, t!("Show in folder"), primary));
    }
    buttons.push((FileAction::Save, t!("Save as…"), false));
    let gap = 10.0;
    let measure = |font: &FontId| -> Vec<f32> {
        buttons
            .iter()
            .map(|(_, label, _)| {
                ui.painter()
                    .layout_no_wrap((*label).to_owned(), font.clone(), Color32::WHITE)
                    .size()
                    .x
                    + 32.0
            })
            .collect()
    };
    let mut font = FontId::proportional(13.5);
    let mut widths = measure(&font);
    let total = |widths: &[f32]| widths.iter().sum::<f32>() + gap * (widths.len() - 1) as f32;
    if total(&widths) > max_width {
        // Shrink the words so the row fits; the buttons' padding stays.
        let text: f32 = widths.iter().map(|w| w - 32.0).sum();
        let room = max_width - 32.0 * widths.len() as f32 - gap * (widths.len() - 1) as f32;
        font = FontId::proportional((13.5 * room / text.max(1.0)).clamp(10.0, 13.5));
        widths = measure(&font);
    }
    let mut x = center.x - total(&widths) / 2.0;
    for ((action, label, primary), width) in buttons.into_iter().zip(widths) {
        let rect = Rect::from_min_size(pos2(x, center.y - 18.0), vec2(width, 36.0));
        x += width + gap;
        let response = ui.allocate_rect(rect, Sense::click());
        let fill = match (primary, response.hovered()) {
            (true, false) => theme::ACCENT,
            (true, true) => theme::ACCENT.gamma_multiply(0.85),
            (false, false) => theme::INPUT,
            (false, true) => theme::SELECTED,
        };
        ui.painter().rect_filled(rect, 18.0, fill);
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            font.clone(),
            if primary { theme::CHAT } else { theme::TEXT },
        );
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if response.clicked() {
            match action {
                FileAction::Open => open_file(path),
                FileAction::Reveal => reveal_file(path),
                FileAction::Save => save_as(path),
            }
        }
    }
}

/// The color of a file type (a lower-case extension), the same in the viewer's card and the
/// info panel's docs list: PDF red, Word blue, spreadsheets and tables green, slides orange,
/// archives grey.
pub fn type_color(extension: &str) -> Color32 {
    if matches!(extension, "csv" | "tsv") {
        return Color32::from_rgb(0x21, 0xa3, 0x66);
    }
    match type_family(extension) {
        Family::Word => Color32::from_rgb(0x2b, 0x7c, 0xd3),
        Family::Excel => Color32::from_rgb(0x21, 0xa3, 0x66),
        Family::PowerPoint => Color32::from_rgb(0xe0, 0x6c, 0x3c),
        Family::Pdf => Color32::from_rgb(0xe0, 0x4b, 0x4b),
        Family::Archive => Color32::from_rgb(0x7d, 0x86, 0x8f),
        Family::Android => Color32::from_rgb(0x5f, 0xb8, 0x4a),
        Family::Program => Color32::from_rgb(0x8a, 0x6c, 0xd6),
        Family::Text | Family::Generic => Color32::from_rgb(0x58, 0x66, 0x73),
    }
}

/// A sheet of paper with a folded corner, colored by the file's family, with its extension.
fn file_icon(ui: &Ui, rect: Rect, extension: &str) {
    let color = type_color(extension);
    let fold = 24.0;
    let painter = ui.painter();
    let outline = vec![
        rect.left_top(),
        pos2(rect.right() - fold, rect.top()),
        pos2(rect.right(), rect.top() + fold),
        rect.right_bottom(),
        rect.left_bottom(),
    ];
    painter.add(egui::Shape::convex_polygon(outline, color, Stroke::NONE));
    painter.add(egui::Shape::convex_polygon(
        vec![
            pos2(rect.right() - fold, rect.top()),
            pos2(rect.right() - fold, rect.top() + fold),
            pos2(rect.right(), rect.top() + fold),
        ],
        color.gamma_multiply(0.6),
        Stroke::NONE,
    ));
    painter.text(
        pos2(rect.center().x, rect.top() + 46.0),
        Align2::CENTER_CENTER,
        glyph::DOCUMENT,
        theme::icon(26.0),
        Color32::from_white_alpha(200),
    );
    let label: String = if extension.is_empty() {
        t!("FILE").to_owned()
    } else {
        extension.to_ascii_uppercase().chars().take(5).collect()
    };
    // A longer word for "FILE" shrinks to fit the sheet.
    let room = rect.width() - 8.0;
    let wide = painter
        .layout_no_wrap(label.clone(), theme::bold(15.0), Color32::WHITE)
        .size()
        .x;
    let size = if wide > room {
        (15.0 * room / wide).max(8.0)
    } else {
        15.0
    };
    painter.text(
        pos2(rect.center().x, rect.bottom() - 20.0),
        Align2::CENTER_CENTER,
        label,
        theme::bold(size),
        Color32::WHITE,
    );
}

/// Text centered under `top_center`, its first line where a single line would be centered on
/// it, wrapped at `max_width` to at most `rows` lines (cut with an ellipsis after them).
fn paint_wrapped(
    ui: &Ui,
    top_center: egui::Pos2,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
    rows: usize,
) {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, max_width);
    job.halign = egui::Align::Center;
    job.wrap.max_rows = rows;
    let galley = ui.painter().layout_job(job);
    let first = galley.rows.first().map_or(0.0, |row| row.height());
    ui.painter().galley(
        pos2(top_center.x, top_center.y - first / 2.0),
        galley,
        color,
    );
}

/// One line of text centered on `center`, cut with an ellipsis past `max_width`.
fn paint_centered(
    ui: &Ui,
    center: egui::Pos2,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_width);
    let galley = ui.painter().layout_job(job);
    let top_left = center - galley.size() / 2.0;
    ui.painter().galley(top_left, galley, color);
}

#[cfg(all(test, windows))]
mod tests {
    use std::time::{Duration, Instant};

    use egui::{Event, Key, Modifiers, MouseWheelUnit, RawInput, Rect, pos2, vec2};

    use crate::docview::pages::scale_step;
    use crate::docview::pdf::{PdfView, TileKey};
    use crate::ui::docview::{FIRST_ZOOM_MAX, ZoomAction, pdf_view};

    const SCREEN: Rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(1280.0, 820.0));
    const AREA: Rect = Rect::from_min_max(pos2(0.0, 56.0), pos2(1280.0, 820.0));

    /// One frame of the PDF view with `events`.
    fn frame(
        ctx: &egui::Context,
        pdf: &mut PdfView,
        events: Vec<Event>,
        action: Option<ZoomAction>,
    ) {
        // A tenth of a second per frame, so eased wheel zoom settles.
        let input = RawInput {
            screen_rect: Some(SCREEN),
            time: Some(ctx.input(|i| i.time) + 0.1),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            pdf.poll(ui.ctx());
            pdf_view(ui, pdf, AREA, action);
        });
        output.textures_delta.clear();
    }

    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// The viewer opens at fit width (capped), renders the first page, and Page Down, Ctrl +
    /// wheel, the buttons and Ctrl + 0 move and zoom it.
    #[test]
    fn pdf_view_scrolls_and_zooms() {
        let path = crate::demo::docs::roadmap_file();
        let ctx = egui::Context::default();
        let mut pdf = PdfView::open(&ctx, &path);
        let deadline = Instant::now() + Duration::from_secs(20);
        let first = |step| TileKey {
            page: 0,
            step,
            column: 0,
            row: 0,
        };
        loop {
            frame(&ctx, &mut pdf, Vec::new(), None);
            let step = pdf.zoom.map(|z| scale_step(z * ctx.pixels_per_point()));
            if step.is_some_and(|step| pdf.texture(&first(step)).is_some()) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "first page never rendered: {:?}",
                pdf.error
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let pages = pdf.pages.as_ref().expect("pages");
        let fit = pages.fit_width(AREA.width());
        let zoom = pdf.zoom.expect("zoom");
        assert!((zoom - fit.min(FIRST_ZOOM_MAX)).abs() < 1e-4, "{zoom}");
        assert_eq!(pdf.offset, vec2(0.0, 0.0));

        frame(
            &ctx,
            &mut pdf,
            vec![key(Key::PageDown, Modifiers::NONE)],
            None,
        );
        let down = pdf.offset.y;
        assert!((down - AREA.height() * 0.9).abs() < 1.0, "{down}");

        // Ctrl + wheel up over the middle zooms in around the pointer.
        let pointer = AREA.center();
        let wheel = Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::COMMAND,
        };
        frame(
            &ctx,
            &mut pdf,
            vec![
                Event::PointerMoved(pointer),
                Event::ModifiersChanged(Modifiers::COMMAND),
                wheel,
            ],
            None,
        );
        let zoomed = pdf.zoom.expect("zoom");
        assert!(zoomed > zoom, "{zoomed} after {zoom}");
        let kept = (down + (pointer.y - AREA.top())) * zoomed / zoom - (pointer.y - AREA.top());
        assert!(
            (pdf.offset.y - kept).abs() < 1.0,
            "{} vs {kept}",
            pdf.offset.y
        );

        // Ctrl goes up; the wheel's zoom may still ease in over a frame or two.
        for _ in 0..3 {
            frame(
                &ctx,
                &mut pdf,
                vec![Event::ModifiersChanged(Modifiers::NONE)],
                None,
            );
        }
        let zoomed = pdf.zoom.expect("zoom");
        frame(&ctx, &mut pdf, Vec::new(), Some(ZoomAction::Out));
        assert!(
            (pdf.zoom.expect("zoom") - zoomed / 1.2).abs() < 1e-3,
            "{:?} {zoomed}",
            pdf.zoom
        );
        frame(
            &ctx,
            &mut pdf,
            vec![key(Key::Num0, Modifiers::COMMAND)],
            None,
        );
        let fit = pdf.pages.as_ref().expect("pages").fit_width(AREA.width());
        assert!((pdf.zoom.expect("zoom") - fit).abs() < 1e-4);
        frame(&ctx, &mut pdf, vec![key(Key::End, Modifiers::NONE)], None);
        frame(&ctx, &mut pdf, Vec::new(), None);
        let content = pdf.pages.as_ref().expect("pages").content_size(fit).y;
        assert!((pdf.offset.y - (content - AREA.height())).abs() < 1.0);
        drop(pdf);
        let _ = std::fs::remove_file(path);
    }
}
