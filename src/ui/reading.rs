//! Reading a chat: it comes back to where it was left (`crate::reading`), and a button at the
//! bottom right goes to its newest message.

use std::time::Duration;

use egui::{Align, Align2, Rect, Sense, Stroke, Ui, pos2, style::ScrollAnimation, vec2};

use crate::app::App;
use crate::reading::Place;
use crate::theme::{self, glyph};

/// This close to the end of the chat counts as being there.
const AT_END: f32 = 60.0;
/// The button shows from this far above the end.
const FAR: f32 = 160.0;
const RADIUS: f32 = 20.0;

/// The messages drawn in a pass, watched for the first one in view.
#[derive(Default)]
pub(super) struct Watch {
    first: Option<(String, f32)>,
}

impl Watch {
    /// A message was drawn in `row`: the chat goes back to it if it was left there.
    pub fn row(&mut self, app: &mut App, ui: &Ui, id: &str, row: Rect) {
        if let Some(place) = app.reading.returning_to(id) {
            // Aligned to the top, egui leaves an item's spacing over what it scrolls to.
            let top = row.top() - place.under_top + ui.spacing().item_spacing.y;
            ui.scroll_to_rect_animation(
                Rect::from_min_size(pos2(row.left(), top), vec2(1.0, 1.0)),
                Some(Align::TOP),
                ScrollAnimation::none(),
            );
            ui.ctx().request_repaint();
        }
        if self.first.is_none() && row.bottom() > ui.clip_rect().top() + 8.0 {
            self.first = Some((id.to_owned(), row.top()));
        }
    }

    /// The chat was drawn in `view`, with `below` points of it under the view.
    pub fn done(self, app: &mut App, ui: &Ui, view: Rect, below: f32) {
        let first = self.first.map(|(id, top)| Place {
            id,
            under_top: top - view.top(),
        });
        let at_end = !app.has_newer && below < AT_END;
        let now = ui.input(|i| i.time);
        if app.chat_drawn(first, at_end, now) {
            // Looked at again if it stops on the way.
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        newest_button(app, ui, view, below);
    }
}

/// The round button that goes to the newest message, with how many are unread down there.
fn newest_button(app: &mut App, ui: &Ui, view: Rect, below: f32) {
    if app.reading.at_end() {
        return;
    }
    let unread = app
        .open
        .as_ref()
        .and_then(|open| app.chats.iter().find(|c| c.id == *open))
        .map_or(0, |c| c.unread);
    if !app.has_newer && below < FAR && unread == 0 {
        return;
    }
    let center = view.right_bottom() - vec2(38.0, 34.0);
    let response = ui
        .interact(
            Rect::from_center_size(center, vec2(RADIUS, RADIUS) * 2.0),
            egui::Id::unique("newest-message"),
            Sense::click(),
        )
        .on_hover_text(t!("Go to the newest message"));
    let painter = ui.painter();
    let fill = if response.hovered() {
        theme::SELECTED
    } else {
        theme::BAR
    };
    painter.circle(center, RADIUS, fill, Stroke::new(1.0, theme::LINE));
    painter.text(
        center + vec2(0.0, 1.0),
        Align2::CENTER_CENTER,
        glyph::CHEVRON_DOWN,
        theme::icon(16.0),
        if response.hovered() {
            theme::BRIGHT
        } else {
            theme::MUTED
        },
    );
    if unread > 0 {
        let count = if unread > 99 {
            "99+".to_owned()
        } else {
            unread.to_string()
        };
        let galley = painter.layout_no_wrap(count, theme::bold(11.0), theme::CHAT);
        let pill = Rect::from_center_size(
            center - vec2(0.0, RADIUS),
            vec2((galley.size().x + 10.0).max(18.0), 18.0),
        );
        painter.rect_filled(pill, 9.0, theme::ACCENT);
        painter.galley(pill.center() - galley.size() / 2.0, galley, theme::CHAT);
    }
    if response.clicked() {
        app.go_to_newest();
    }
}

#[cfg(test)]
mod tests {
    use egui::{PointerButton, Pos2};

    use super::*;
    use crate::ui::tests::Window;

    const LEFT: PointerButton = PointerButton::Primary;

    /// The demo with a long chat open, at its end.
    fn long_chat() -> (Window, String) {
        let mut window = Window::demo();
        let ctx = window.ctx.clone();
        crate::demo::long_chat(&mut window.app, &ctx);
        settle(&mut window);
        let chat = window.app.open.clone().expect("the chat is open");
        (window, chat)
    }

    fn settle(window: &mut Window) {
        for _ in 0..30 {
            window.frame(Vec::new());
        }
    }

    fn bubble(window: &mut Window, chat: &str, id: &str) -> Option<Rect> {
        // What was drawn in the last frame.
        window.frame(Vec::new());
        let id = egui::Id::unique(("bubble", chat, id));
        window.ctx.read_response(id).map(|r| r.rect)
    }

    fn wheel(window: &mut Window, points: f32) {
        window.frame(vec![
            egui::Event::PointerMoved(Pos2::new(800.0, 400.0)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, points),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        settle(window);
    }

    fn button(window: &mut Window) -> Option<Pos2> {
        window.frame(Vec::new());
        let id = egui::Id::unique("newest-message");
        window.ctx.read_response(id).map(|r| r.rect.center())
    }

    fn other_chat(window: &Window, chat: &str) -> String {
        let other = window.app.chats.iter().find(|c| c.id != chat);
        other.expect("another chat").id.clone()
    }

    #[test]
    fn a_chat_comes_back_to_where_it_was_left() {
        let (mut window, chat) = long_chat();
        let ctx = window.ctx.clone();
        assert!(bubble(&mut window, &chat, "LONG120").is_some());
        assert_eq!(window.app.reading.place(&chat), None);
        assert_eq!(button(&mut window), None, "nothing newer to go to");
        wheel(&mut window, 900.0);
        let place = window.app.reading.place(&chat).cloned().expect("a place");
        let before = bubble(&mut window, &chat, &place.id).expect("in view");
        let other = other_chat(&window, &chat);
        for leave in ["another chat", "no chat", "an older part"] {
            match leave {
                "another chat" => window.app.open_chat(&ctx, other.clone()),
                "no chat" => window.app.close_chat(&ctx),
                _ => {
                    // Farther up than what a chat loads when it opens.
                    window.app.load_older();
                    window.app.reading.leave_at(&chat, "LONG30", -10.0);
                    window.app.close_chat(&ctx);
                }
            }
            settle(&mut window);
            window.app.open_chat(&ctx, chat.clone());
            settle(&mut window);
            if leave == "an older part" {
                let back = bubble(&mut window, &chat, "LONG30").expect("in view");
                assert!(bubble(&mut window, &chat, "LONG120").is_none());
                let place = window.app.reading.place(&chat).cloned().expect("kept");
                assert_eq!(place.id, "LONG30");
                assert!((place.under_top + 10.0).abs() < 1.0, "{place:?} {back:?}");
            } else {
                let back = bubble(&mut window, &chat, &place.id).expect("in view");
                assert!((back.top() - before.top()).abs() < 1.0, "{leave}: {back:?}");
            }
        }
    }

    #[test]
    fn the_button_goes_to_the_newest_message() {
        let (mut window, chat) = long_chat();
        let ctx = window.ctx.clone();
        // From an older part, whose newer messages are not even loaded.
        window.app.reading.leave_at(&chat, "LONG30", 0.0);
        window.app.close_chat(&ctx);
        window.app.open_chat(&ctx, chat.clone());
        settle(&mut window);
        assert!(bubble(&mut window, &chat, "LONG120").is_none());
        let spot = button(&mut window).expect("the button shows");
        window.click(spot, LEFT);
        settle(&mut window);
        assert!(bubble(&mut window, &chat, "LONG120").is_some());
        assert_eq!(button(&mut window), None, "it goes once there");
        // Left at its end, a chat comes back to its end.
        let other = other_chat(&window, &chat);
        window.app.open_chat(&ctx, other);
        settle(&mut window);
        window.app.open_chat(&ctx, chat.clone());
        settle(&mut window);
        assert!(bubble(&mut window, &chat, "LONG120").is_some());
    }

    #[test]
    fn unread_messages_wait_until_the_end_is_reached() {
        let (mut window, chat) = long_chat();
        let ctx = window.ctx.clone();
        let unread = |window: &Window| {
            let row = window.app.chats.iter().find(|c| c.id == chat);
            row.expect("listed").unread
        };
        window.app.focused = true;
        window.app.reading.leave_at(&chat, "LONG60", 0.0);
        window.app.close_chat(&ctx);
        window.app.open_chat(&ctx, chat.clone());
        settle(&mut window);
        assert_eq!(unread(&window), 4, "not seen yet");
        assert!(window.find("4").is_some(), "the button counts them");
        let spot = button(&mut window).expect("the button shows");
        window.click(spot, LEFT);
        settle(&mut window);
        assert_eq!(unread(&window), 0);
    }

    #[test]
    fn a_click_on_a_quote_goes_to_the_message_it_answers() {
        let (mut window, chat) = long_chat();
        assert!(bubble(&mut window, &chat, "LONG2").is_none());
        let answer = bubble(&mut window, &chat, "LONG119").expect("in view");
        window.click(answer.left_top() + vec2(30.0, 24.0), LEFT);
        let flashed = window.app.flash.clone().expect("it flashes");
        assert_eq!(
            (flashed.0.as_str(), flashed.1.as_str()),
            (chat.as_str(), "LONG2")
        );
        settle(&mut window);
        assert!(bubble(&mut window, &chat, "LONG2").is_some());
        // The rest of the bubble is not the quote.
        window.app.flash = None;
        window.app.go_to_newest();
        settle(&mut window);
        let answer = bubble(&mut window, &chat, "LONG119").expect("in view");
        window.click(answer.left_bottom() + vec2(30.0, -12.0), LEFT);
        assert!(window.app.flash.is_none());
    }

    #[test]
    fn a_quoted_message_that_is_not_here_says_so() {
        let (mut window, chat) = long_chat();
        let ctx = window.ctx.clone();
        let answer = window.app.messages.iter().find(|m| m.id == "LONG119");
        let mut answer = answer.cloned().expect("loaded");
        let quote = answer.quote.as_mut().expect("a quote");
        quote.id = "GONE".to_owned();
        // A group that is not ours is not opened, whatever the message says.
        quote.chat = Some("120363000000000099@g.us".to_owned());
        let quote = quote.clone();
        window.app.show_quoted(&ctx, &answer, &quote);
        assert_eq!(window.app.open.as_deref(), Some(chat.as_str()));
        assert!(window.app.flash.is_none());
        let (notice, _) = window.app.notice.clone().expect("a notice");
        assert_eq!(notice, "The quoted message is not on this computer");
    }
}
