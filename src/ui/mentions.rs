//! The list of people over the message box while a name is typed after `@` in a group: up and
//! down pick one, Enter, Tab or a click writes them in, Esc closes the list for that `@`.

use egui::text::{CCursor, CCursorRange};
use egui::{
    Color32, FontId, Frame, Key, Margin, Modifiers, Rect, Sense, Shadow, Stroke, TextEdit, Ui,
    Vec2, pos2, vec2,
};

use crate::app::App;
use crate::mentions::{Picker, complete, typing};
use crate::session::Command;
use crate::theme;

const ROW: f32 = 48.0;
/// Rows shown at once; the rest scroll.
const ROWS: usize = 6;

/// Drawn before the box, which it takes its keys from, where the box was last frame.
pub fn picker(app: &mut App, ui: &mut Ui, chat_id: &str) {
    let ctx = ui.ctx().clone();
    let id = crate::ui::chat::composer_id(chat_id);
    let over = std::mem::take(&mut app.mentions.picker.over);
    if !app.can_mention(chat_id) || !over.answers(&ctx, id) {
        return;
    }
    let Some(composer) = ctx.read_response(id).map(|r| r.interact_rect) else {
        return;
    };
    let draft = app.drafts.get(chat_id).cloned().unwrap_or_default();
    let cursor = TextEdit::load_state(&ctx, id)
        .and_then(|state| state.cursor.char_range())
        .filter(|range| range.is_empty())
        .map(|range| range.primary.index.0);
    let Some((at, typed)) = cursor.and_then(|cursor| typing(&draft, cursor)) else {
        app.mentions.picker = Picker::default();
        return;
    };
    let picker = &app.mentions.picker;
    let same = picker
        .at
        .as_ref()
        .is_some_and(|(chat, start)| chat == chat_id && *start == at);
    // Someone picked for this `@` closes the list until their name is changed. A name typed in
    // full is not a pick: with "Ana" picked before, "@Ana" may be on its way to "@Ana Luz".
    let whole = complete(&draft, at, typed, &app.mentioned_in(chat_id));
    if whole && (!same || app.mentions.picker.picked) {
        app.mentions.picker = Picker {
            at: Some((chat_id.to_owned(), at)),
            picked: true,
            ..Default::default()
        };
        return;
    }
    app.mentions.picker.picked = false;
    if !same {
        // A new `@`: the group's members are asked for again, someone may have joined or left.
        app.send(Command::Members(chat_id.to_owned()));
        app.mentions.picker = Picker {
            at: Some((chat_id.to_owned(), at)),
            ..Default::default()
        };
    }
    if !same || app.mentions.picker.query != typed || app.mentions.picker.stale {
        let found = app.people_to_mention(chat_id, typed);
        let picker = &mut app.mentions.picker;
        if picker.query != typed {
            picker.selected = 0;
            picker.offset = 0.0;
        }
        picker.query = typed.to_owned();
        picker.found = found;
        picker.stale = false;
    }
    let picker = &mut app.mentions.picker;
    if picker.dismissed || picker.found.is_empty() {
        return;
    }
    let last = picker.found.len() - 1;
    picker.selected = picker.selected.min(last);
    let (up, down, pick, escape) = ctx.input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::ArrowUp),
            i.consume_key(Modifiers::NONE, Key::ArrowDown),
            i.consume_key(Modifiers::NONE, Key::Enter) | i.consume_key(Modifiers::NONE, Key::Tab),
            i.consume_key(Modifiers::NONE, Key::Escape),
        )
    });
    if escape {
        picker.dismissed = true;
        app.focus_composer = true;
        return;
    }
    if up {
        picker.selected = picker.selected.checked_sub(1).unwrap_or(last);
    }
    if down {
        picker.selected = if picker.selected >= last {
            0
        } else {
            picker.selected + 1
        };
    }
    let height = ROW * picker.found.len().min(ROWS) as f32;
    let mut area = egui::ScrollArea::vertical()
        .id_salt("mention-picker")
        .max_height(height)
        .auto_shrink(false);
    if up || down {
        let top = picker.selected as f32 * ROW;
        picker.offset = picker.offset.clamp(top + ROW - height, top);
        area = area.vertical_scroll_offset(picker.offset);
    }
    let found = picker.found.clone();
    let mut selected = picker.selected;
    let mut chosen = pick.then_some(selected);
    let width = (composer.width() + 28.0).min(420.0);
    let pos = pos2(
        composer.left() - 14.0,
        composer.top() - 21.0 - height - 14.0,
    );
    let mut offset = picker.offset;
    let area = egui::Area::new(egui::Id::unique(("mention-picker", chat_id)))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(&ctx, |ui| {
            Frame::new()
                .fill(theme::BAR)
                .stroke(Stroke::new(1.0, theme::LINE))
                .corner_radius(12.0)
                .shadow(Shadow {
                    offset: [0, 4],
                    blur: 16,
                    spread: 0,
                    color: Color32::from_black_alpha(70),
                })
                .inner_margin(Margin::same(6))
                .show(ui, |ui| {
                    ui.set_width(width - 12.0);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let shown = area.show_rows(ui, ROW, found.len(), |ui, rows| {
                        for index in rows {
                            let person = &found[index];
                            let (rect, response) = ui.allocate_exact_size(
                                vec2(ui.available_width(), ROW),
                                Sense::click(),
                            );
                            if response.hovered() && ui.input(|i| i.pointer.delta() != Vec2::ZERO) {
                                selected = index;
                            }
                            if index == selected {
                                ui.painter().rect_filled(rect, 8.0, theme::SELECTED);
                            }
                            let picture = Rect::from_center_size(
                                pos2(rect.left() + 28.0, rect.center().y),
                                Vec2::splat(34.0),
                            );
                            crate::ui::avatar(app, ui, picture, &person.jid, &person.name);
                            let left = rect.left() + 56.0;
                            let room = rect.right() - left - 12.0;
                            let middle = rect.center().y;
                            let (name_y, number_y) = match person.number {
                                Some(_) => (middle - 9.0, middle + 10.0),
                                None => (middle, middle),
                            };
                            crate::ui::paint_text(
                                ui,
                                pos2(left, name_y),
                                &person.name,
                                theme::bold(14.0),
                                theme::TEXT,
                                room,
                            );
                            if let Some(number) = &person.number {
                                crate::ui::paint_text(
                                    ui,
                                    pos2(left, number_y),
                                    number,
                                    FontId::proportional(12.5),
                                    theme::MUTED,
                                    room,
                                );
                            }
                            if response.clicked() {
                                chosen = Some(index);
                            }
                        }
                    });
                    offset = shown.state.clamped_offset().y;
                });
        });
    let picker = &mut app.mentions.picker;
    picker.selected = selected;
    picker.offset = offset;
    let (over, clicked) = over.drawn(&ctx, area.response.rect);
    picker.over = over;
    app.focus_composer |= clicked;
    if let Some(person) = chosen.and_then(|index| found.get(index)) {
        let jid = person.jid.clone();
        write_in(app, &ctx, chat_id, at, &jid);
    }
}

/// Puts someone's name where the `@` being typed is, with the cursor after it.
fn write_in(app: &mut App, ctx: &egui::Context, chat_id: &str, at: usize, jid: &str) {
    let typed = 1 + app.mentions.picker.query.len();
    let label = app.mention_label(chat_id, jid);
    let draft = app.drafts.entry(chat_id.to_owned()).or_default();
    let end = (at + typed).min(draft.len());
    let space = if draft[end..].starts_with(' ') {
        ""
    } else {
        " "
    };
    draft.replace_range(at..end, &format!("{label}{space}"));
    let cursor = draft[..at].chars().count() + label.chars().count() + 1;
    let id = crate::ui::chat::composer_id(chat_id);
    let mut state = TextEdit::load_state(ctx, id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(CCursorRange::one(CCursor::new(cursor))));
    state.store(ctx, id);
    app.mentions.picker = Picker {
        at: Some((chat_id.to_owned(), at)),
        picked: true,
        ..Default::default()
    };
    ctx.memory_mut(|m| m.request_focus(id));
    app.typed();
}

#[cfg(test)]
mod tests {
    use egui::{Event, Key, Modifiers, PointerButton};

    use crate::ui::tests::Window;

    fn key(key: Key) -> Vec<Event> {
        vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]
    }

    /// The demo's football group with the message box focused.
    fn group() -> (Window, String) {
        let mut window = Window::demo();
        let ctx = window.ctx.clone();
        crate::demo::mentions(&mut window.app, &ctx, "");
        let chat = window.app.open.clone().expect("a group is open");
        for _ in 0..3 {
            window.frame(Vec::new());
        }
        (window, chat)
    }

    fn write(window: &mut Window, text: &str) {
        for c in text.chars() {
            window.frame(vec![Event::Text(c.to_string())]);
        }
        window.frame(Vec::new());
        window.frame(Vec::new());
    }

    #[test]
    fn an_at_sign_offers_the_group_and_enter_writes_the_person() {
        let (mut window, chat) = group();
        write(&mut window, "hola @");
        let all = window.app.mentions.picker.found.len();
        assert!(all >= 4, "every member but us: {all}");
        write(&mut window, "nic");
        let found: Vec<String> = window
            .app
            .mentions
            .picker
            .found
            .iter()
            .map(|p| p.name.clone())
            .collect();
        assert_eq!(found.len(), 1, "{found:?}");
        window.frame(key(Key::Enter));
        let draft = window.app.drafts[&chat].clone();
        let name = found[0].trim_start_matches('~');
        assert_eq!(draft, format!("hola @{name} "));
        // The next words go after the name, and the list is gone.
        write(&mut window, "vení");
        assert_eq!(window.app.drafts[&chat], format!("hola @{name} vení"));
        let (text, people) = window
            .app
            .take_mentions(&chat, &window.app.drafts[&chat].clone());
        assert_eq!(people.len(), 1);
        assert_eq!(
            text,
            format!("hola @{} vení", crate::model::jid_user(&people[0]))
        );
    }

    #[test]
    fn a_draft_put_aside_for_an_edit_keeps_its_mentions() {
        let (mut window, chat) = group();
        write(&mut window, "hola @");
        write(&mut window, "nic");
        window.frame(key(Key::Enter));
        let draft = window.app.drafts[&chat].clone();
        let mine = window.app.messages.iter().rev().find(|m| m.from_me);
        let mut mine = mine.cloned().expect("a message of ours");
        mine.ts = crate::paths::now_secs();
        for saved in [true, false] {
            window.app.start_edit(&mine);
            assert!(window.app.edits.editing.is_some());
            assert!(window.app.mentioned_in(&chat).is_empty(), "the edit's own");
            if saved {
                // What sending an edit does with its text.
                window.app.take_mentions(&chat, "cambiado");
                window.app.drafts.insert(chat.clone(), "cambiado".into());
                window.app.save_edit();
            } else {
                window.app.end_edit();
            }
            assert_eq!(window.app.drafts[&chat], draft);
            assert_eq!(window.app.mentioned_in(&chat).len(), 1);
        }
        let (_, people) = window.app.take_mentions(&chat, &draft);
        assert_eq!(people.len(), 1);
    }

    /// Nobody is on offer: the next Enter is the message's.
    fn closed(window: &Window) -> bool {
        let picker = &window.app.mentions.picker;
        picker.at.is_none() || picker.picked || picker.dismissed || picker.found.is_empty()
    }

    #[test]
    fn the_list_goes_once_someone_is_picked_also_with_longer_names_in_the_group() {
        let (mut window, chat) = group();
        // Three people the text after the pick could still name: two whose names go on, and one
        // whose own name ends in a space.
        let members = window.app.mentions.members[&chat].clone();
        for (jid, name) in members[1..]
            .iter()
            .zip(["Ana", "Ana Luz", "Ana Paz", "Eva "])
        {
            window.app.names.saved.insert(jid.clone(), name.to_owned());
        }
        write(&mut window, "hola @ana");
        assert_eq!(window.app.mentions.picker.found.len(), 3);
        let first = window.app.mentions.picker.found[0].name.clone();
        window.frame(key(Key::Enter));
        for _ in 0..3 {
            window.frame(Vec::new());
            assert!(closed(&window), "Enter picked: the list is over");
        }
        assert_eq!(window.app.drafts[&chat], format!("hola @{first} "));
        // Another `@` opens it again, up to a name that starts with the picked one.
        write(&mut window, "y @ana l");
        assert!(!closed(&window));
        assert_eq!(window.app.mentions.picker.found[0].name, "Ana Luz");
        window.frame(key(Key::Enter));
        window.frame(Vec::new());
        assert!(closed(&window));
        // Someone whose name ends in a space.
        write(&mut window, "y @ev");
        assert_eq!(window.app.mentions.picker.found.len(), 1);
        window.frame(key(Key::Enter));
        window.frame(Vec::new());
        assert!(closed(&window));
        assert_eq!(
            window.app.drafts[&chat],
            format!("hola @{first} y @Ana Luz y @Eva ")
        );
        // With the list gone, Enter sends.
        window.frame(key(Key::Enter));
        window.frame(Vec::new());
        let left = window.app.drafts.get(&chat).cloned().unwrap_or_default();
        assert_eq!(left, "", "the message went out");
    }

    #[test]
    fn a_picked_name_that_is_changed_offers_people_again() {
        let (mut window, _) = group();
        write(&mut window, "@nic");
        window.frame(key(Key::Enter));
        window.frame(Vec::new());
        assert!(closed(&window));
        // The space goes and the name is still whole; then its last letter goes.
        window.frame(key(Key::Backspace));
        window.frame(Vec::new());
        assert!(closed(&window));
        window.frame(key(Key::Backspace));
        window.frame(Vec::new());
        window.frame(Vec::new());
        assert!(!closed(&window));
    }

    #[test]
    fn a_click_picks_and_esc_closes_the_list() {
        let (mut window, chat) = group();
        write(&mut window, "@");
        let second = window.app.mentions.picker.found[1].clone();
        let at = window.find(&second.name).expect("the person is offered");
        window.click(at, PointerButton::Primary);
        let label = format!("@{} ", second.name.trim_start_matches('~'));
        assert_eq!(window.app.drafts[&chat], label);
        write(&mut window, "@");
        assert_eq!(window.app.drafts[&chat], format!("{label}@"));
        assert!(!window.app.mentions.picker.found.is_empty());
        window.frame(key(Key::Escape));
        assert!(window.app.mentions.picker.dismissed);
        window.frame(key(Key::ArrowDown));
        assert_eq!(window.app.drafts[&chat], format!("{label}@"));
        assert!(window.app.open.is_some(), "Esc only closed the list");
        write(&mut window, "x");
        assert_eq!(
            window.app.drafts[&chat],
            format!("{label}@x"),
            "the box still has the keyboard"
        );
    }

    #[test]
    fn nobody_is_offered_outside_groups_or_for_addresses() {
        let (mut window, chat) = group();
        write(&mut window, "mail@ni");
        assert!(window.app.mentions.picker.found.is_empty());
        window.app.drafts.remove(&chat);
        let ctx = window.ctx.clone();
        let direct = window
            .app
            .chats
            .iter()
            .find(|c| c.kind == crate::model::ChatKind::Direct)
            .expect("a direct chat")
            .id
            .clone();
        window.app.open_chat(&ctx, direct);
        window.app.focus_composer = true;
        window.frame(Vec::new());
        write(&mut window, "@n");
        assert!(window.app.mentions.picker.found.is_empty());
    }
}
