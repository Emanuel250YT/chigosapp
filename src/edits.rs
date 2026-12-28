//! Editing and deleting messages as WhatsApp allows them: how long after sending "Edit" and
//! "Delete for everyone" are offered, which messages can be edited, the content an edit sends,
//! and the window's side of both: the message box editing a message, and the delete dialog
//! (`crate::ui::edits` draws them; `crate::session::message_actions` sends them).

use whatsapp_rust::prelude::{MessageBuilderExt, MessageExt, MessageField};
use whatsapp_rust::waproto::whatsapp as wa;

use crate::app::App;
use crate::model::{Body, ChatId, ChatKind, Message, Status};
use crate::paths;
use crate::session::{Command, MessageCommand};

/// "Edit" is offered for 15 minutes after sending, as on the phone: WhatsApp's
/// `message_edit_client_entry_point_limit_seconds`, 900 by default (the protocol library's
/// `wacore::iq::abprops`).
pub const EDIT_OFFERED_FOR: i64 = 15 * 60;

/// Receivers apply an edit written at most 20 minutes after its message
/// (`message_edit_window_duration_seconds`, 1200; `wacore::msg_secret::EDIT_PROCESSING_WINDOW_SECS`),
/// so none goes out later, whatever the window asked for.
pub const EDIT_APPLIED_FOR: i64 = 20 * 60;

/// "Delete for everyone" is offered for two days after sending, for our own messages and for a
/// group admin on the members' (WhatsApp Help Center, "How to delete messages").
pub const REVOKE_OFFERED_FOR: i64 = 2 * 24 * 3600;

/// The text an edit starts from: a text message's, or a photo's or video's caption.
pub fn editable_text(m: &Message) -> Option<String> {
    match &m.body {
        Body::Text(text) => Some(crate::i18n::written(text).into_owned()),
        Body::Image { caption, .. } | Body::Video { caption, .. } => {
            caption.clone().filter(|c| !c.trim().is_empty())
        }
        _ => None,
    }
}

/// The message reached WhatsApp's servers (it is neither waiting here nor failed).
fn sent(m: &Message) -> bool {
    !matches!(m.status, Status::Pending | Status::Failed)
}

/// Messages are edited and deleted for everyone in people's chats and in groups; channels have
/// their own updates, and broadcast lists neither.
fn chat_allows(chat: &str) -> bool {
    matches!(ChatKind::of(chat), ChatKind::Direct | ChatKind::Group)
}

/// How long ago the message was sent; a time ahead of this computer's counts as now.
fn age(m: &Message, now: i64) -> i64 {
    (now - m.ts).max(0)
}

/// Ours, sent, not forwarded (WhatsApp edits only what we wrote), a text or a caption.
fn editable(m: &Message) -> bool {
    m.from_me && sent(m) && !m.forwarded && chat_allows(&m.chat) && editable_text(m).is_some()
}

/// Whether a message's menu offers "Edit".
pub fn can_edit(m: &Message, now: i64) -> bool {
    editable(m) && age(m, now) < EDIT_OFFERED_FOR
}

/// Whether an edit of the message may still go out (the session's last check).
pub fn may_send_edit(m: &Message, now: i64) -> bool {
    editable(m) && age(m, now) < EDIT_APPLIED_FOR
}

/// Whether "Delete for everyone" is offered: for our own sent messages, and for a member's in a
/// group we admin (`admin`), for two days after sending.
pub fn can_revoke(m: &Message, now: i64, admin: bool) -> bool {
    if matches!(m.body, Body::Deleted | Body::Notice(_))
        || !chat_allows(&m.chat)
        || age(m, now) >= REVOKE_OFFERED_FOR
    {
        return false;
    }
    if m.from_me {
        sent(m)
    } else {
        admin && ChatKind::of(&m.chat) == ChatKind::Group
    }
}

/// Whether the delete dialog has to ask WhatsApp if we admin the group: someone else's message
/// that an admin could still delete for everyone.
pub fn asks_admin(m: &Message, now: i64) -> bool {
    !m.from_me && can_revoke(m, now, true)
}

/// Whether a message's menu has "Delete": every message but channel updates.
pub fn can_delete(m: &Message) -> bool {
    !matches!(m.body, Body::Notice(_)) && !crate::channels::is_channel(&m.chat)
}

/// The message Up arrow edits from an empty message box: our newest message of the chat, when
/// it can still be edited.
pub fn last_to_edit(messages: &[Message], now: i64) -> Option<&Message> {
    messages
        .iter()
        .rev()
        .find(|m| m.from_me && !matches!(m.body, Body::Notice(_) | Body::Deleted))
        .filter(|m| can_edit(m, now))
}

/// What an edit sends as the message's new content: the text alone, or for a photo or video the
/// same media message with the new caption (its file reference kept, as the protocol library's
/// `media_with_caption` makes it), without the original's quote or mentions.
pub fn edit_content(original: &wa::Message, text: &str) -> wa::Message {
    match original.media_with_caption(text) {
        Some(mut message) => {
            if let Some(image) = message.image_message.as_option_mut() {
                image.context_info = MessageField::none();
            }
            if let Some(video) = message.video_message.as_option_mut() {
                video.context_info = MessageField::none();
            }
            message
        }
        None => wa::Message::text(text),
    }
}

/// A stored message as it reads now, for quoting it: an edited one with its edit applied.
pub fn current_content(m: &Message, raw: &wa::Message) -> wa::Message {
    match editable_text(m) {
        Some(text) if m.edited => edit_content(raw, &text),
        _ => raw.clone(),
    }
}

/// The message the message box is editing.
#[derive(Clone, Debug, PartialEq)]
pub struct Editing {
    pub chat: ChatId,
    pub id: String,
    /// What it said before, shown above the box.
    pub original: String,
    /// When it was sent, for the edit window.
    pub ts: i64,
    /// A photo's or video's caption, not a text.
    pub caption: bool,
    /// The chat's draft from before the edit, put back when the edit ends.
    pub draft: String,
    /// The people picked for that draft, put back with it.
    pub picked: Vec<(String, String)>,
}

/// What saving an edit does with the text in the box.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Save {
    /// Nothing typed: the edit goes on (WhatsApp sends no empty message).
    Empty,
    /// The same text: the edit ends with nothing sent.
    Unchanged,
    /// Too long after sending: the edit ends with a notice.
    TooLate,
    /// The new text (trimmed, as messages are sent).
    Send(String),
}

impl Editing {
    pub fn save(&self, text: &str, now: i64) -> Save {
        let text = text.trim();
        if text.is_empty() {
            Save::Empty
        } else if text == self.original.trim() {
            Save::Unchanged
        } else if now - self.ts >= EDIT_OFFERED_FOR {
            Save::TooLate
        } else {
            Save::Send(text.to_owned())
        }
    }
}

/// The delete dialog's message.
#[derive(Clone, Debug, PartialEq)]
pub struct DeleteAsk {
    pub message: Message,
    /// For someone else's message in a group: whether we admin the group, `None` while WhatsApp
    /// is asked. Ours and people's chats need no answer (`Some(false)`).
    pub admin: Option<bool>,
}

/// Editing and deleting, on the window's side.
#[derive(Debug, Default)]
pub struct Edits {
    pub editing: Option<Editing>,
    /// An edit just began: the cursor goes to the end of its text on the next frame.
    pub cursor_to_end: bool,
    pub delete: Option<DeleteAsk>,
    /// The demo's message whose menu is shown open.
    pub demo_menu: Option<String>,
}

impl App {
    /// Puts our message into the message box to edit it, keeping the draft aside.
    pub fn start_edit(&mut self, m: &Message) {
        let now = paths::now_secs();
        let Some(original) = editable_text(m).filter(|_| can_edit(m, now)) else {
            return;
        };
        self.end_edit();
        self.reply_to = None;
        let picked = self.set_picked(&m.chat, Vec::new());
        // The people it mentions read as names in the box too.
        let original = self.with_mention_labels(m, &original);
        let draft = self.drafts.remove(&m.chat).unwrap_or_default();
        self.drafts.insert(m.chat.clone(), original.clone());
        self.edits.editing = Some(Editing {
            chat: m.chat.clone(),
            id: m.id.clone(),
            original,
            ts: m.ts,
            caption: !matches!(m.body, Body::Text(_)),
            draft,
            picked,
        });
        self.edits.cursor_to_end = true;
        self.focus_composer = true;
    }

    /// Leaves editing: the draft from before comes back.
    pub fn end_edit(&mut self) {
        let Some(editing) = self.edits.editing.take() else {
            return;
        };
        self.edits.cursor_to_end = false;
        self.set_picked(&editing.chat, editing.picked);
        if editing.draft.is_empty() {
            self.drafts.remove(&editing.chat);
        } else {
            self.drafts.insert(editing.chat, editing.draft);
        }
    }

    /// Enter or the tick: sends the edit (the demo writes it to its own store) and leaves editing.
    pub fn save_edit(&mut self) {
        let Some(editing) = self.edits.editing.clone() else {
            return;
        };
        let text = self.drafts.get(&editing.chat).cloned().unwrap_or_default();
        match editing.save(&text, paths::now_secs()) {
            Save::Empty => return,
            Save::Unchanged => {}
            Save::TooLate => self.notify(t!("This message can no longer be edited")),
            Save::Send(text) if self.demo => self.demo_edit(&editing, &text),
            Save::Send(text) => {
                let (text, mentions) = self.take_mentions(&editing.chat, &text);
                self.send(Command::Messages(MessageCommand::Edit {
                    chat: editing.chat.clone(),
                    id: editing.id.clone(),
                    text,
                    mentions,
                }))
            }
        }
        self.end_edit();
        self.focus_composer = true;
    }

    fn demo_edit(&mut self, editing: &Editing, text: &str) {
        let written = self.db.raw(&editing.chat, &editing.id).and_then(|raw| {
            let raw = raw.ok_or_else(|| anyhow::anyhow!("not stored"))?;
            let content = edit_content(&raw, text);
            self.db
                .write(|b| b.set_edit(&editing.chat, &editing.id, &content))
        });
        match written {
            Ok(_) => self.message_changed(&editing.chat, &editing.id),
            Err(error) => paths::debug_log(&format!("demo: edit: {error:#}")),
        }
    }

    /// The message's latest state from the store, in the open chat and the chat list.
    fn message_changed(&mut self, chat: &str, id: &str) {
        if self.open.as_deref() == Some(chat)
            && let Ok(Some(updated)) = self.db.message(chat, id)
            && let Some(slot) = self.messages.iter_mut().find(|m| m.id == id)
        {
            *slot = updated;
        }
        self.reload();
    }

    /// "Delete" in a message's menu: the dialog, asking WhatsApp first whether we admin the
    /// group when that decides "Delete for everyone".
    pub fn ask_delete(&mut self, m: &Message) {
        let admin = if asks_admin(m, paths::now_secs()) {
            if self.demo {
                Some(true)
            } else {
                self.send(Command::Messages(MessageCommand::CheckAdmin {
                    chat: m.chat.clone(),
                }));
                None
            }
        } else {
            Some(false)
        };
        self.edits.delete = Some(DeleteAsk {
            message: m.clone(),
            admin,
        });
    }

    /// WhatsApp said whether we admin a group.
    pub fn group_admin(&mut self, chat: &str, admin: bool) {
        if let Some(ask) = self.edits.delete.as_mut()
            && ask.message.chat == chat
        {
            ask.admin = Some(admin);
        }
    }

    /// "Delete for me": here and on the phone, never for the others.
    pub fn delete_for_me(&mut self, m: &Message) {
        self.edits.delete = None;
        if !self.demo {
            self.send(Command::Messages(MessageCommand::DeleteForMe {
                chat: m.chat.clone(),
                ids: vec![m.id.clone()],
            }));
            return;
        }
        let ids = std::slice::from_ref(&m.id);
        match self.db.write(|b| b.delete_for_me(&m.chat, ids)) {
            Ok(gone) => {
                self.deleted_for_me(&m.chat, &gone);
                self.reload();
            }
            Err(error) => paths::debug_log(&format!("demo: delete: {error:#}")),
        }
    }

    /// "Delete for everyone": the message shows as deleted here and for everyone in the chat.
    pub fn delete_for_everyone(&mut self, m: &Message) {
        self.edits.delete = None;
        if !self.demo {
            self.send(Command::Messages(MessageCommand::Revoke {
                chat: m.chat.clone(),
                id: m.id.clone(),
            }));
            return;
        }
        match self.db.write(|b| b.set_deleted(&m.chat, &m.id)) {
            Ok(_) => self.message_changed(&m.chat, &m.id),
            Err(error) => paths::debug_log(&format!("demo: delete: {error:#}")),
        }
    }

    /// A message changed: one deleted for everyone leaves the Media section and the info panel.
    pub fn media_lists_follow(&mut self, chat: &str, id: &str) {
        let listed = self
            .gallery
            .as_ref()
            .is_some_and(|g| g.message(chat, id).is_some())
            || self
                .profile
                .as_ref()
                .is_some_and(|p| p.message(chat, id).is_some());
        if !listed {
            return;
        }
        if let Ok(Some(message)) = self.db.message(chat, id)
            && matches!(message.body, Body::Deleted)
        {
            self.forget_media(chat, &[id.to_owned()]);
        }
    }

    /// Takes messages out of the Media section and the info panel.
    pub fn forget_media(&mut self, chat: &str, ids: &[String]) {
        if let Some(gallery) = self.gallery.as_mut() {
            gallery.forget(chat, ids);
        }
        if let Some(profile) = self.profile.as_mut() {
            profile.forget(chat, ids);
        }
    }

    /// A message changed or went away: an edit of it ends, and so does its delete dialog.
    pub fn edits_follow(&mut self, chat: &str, id: &str, gone: bool) {
        let deleted = gone
            || self
                .messages
                .iter()
                .any(|m| m.chat == chat && m.id == id && matches!(m.body, Body::Deleted));
        if !deleted {
            return;
        }
        if self
            .edits
            .editing
            .as_ref()
            .is_some_and(|e| e.chat == chat && e.id == id)
        {
            self.end_edit();
        }
        if self
            .edits
            .delete
            .as_ref()
            .is_some_and(|d| d.message.chat == chat && d.message.id == id)
        {
            self.edits.delete = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::edits::*;

    const ANA: &str = "5491111111111@s.whatsapp.net";
    const GROUP: &str = "120363000000000001@g.us";
    const NOW: i64 = 1_800_000_000;

    fn message(chat: &str, from_me: bool, ago: i64, body: Body) -> Message {
        Message {
            chat: chat.to_owned(),
            id: "M1".to_owned(),
            sender: if from_me {
                "5491100000000@s.whatsapp.net".to_owned()
            } else {
                ANA.to_owned()
            },
            push_name: None,
            from_me,
            ts: NOW - ago,
            body,
            status: if from_me {
                Status::Delivered
            } else {
                Status::None
            },
            quote: None,
            reactions: Vec::new(),
            edited: false,
            forwarded: false,
            forwarded_many: false,
            mentions: Vec::new(),
            link: None,
        }
    }

    fn text(chat: &str, from_me: bool, ago: i64) -> Message {
        message(chat, from_me, ago, Body::Text("hola".to_owned()))
    }

    fn photo(caption: Option<&str>) -> Body {
        Body::Image {
            caption: caption.map(str::to_owned),
            thumb: None,
            width: 10,
            height: 10,
        }
    }

    #[test]
    fn edit_is_offered_for_fifteen_minutes_on_our_texts_and_captions() {
        assert!(can_edit(&text(ANA, true, 0), NOW));
        assert!(can_edit(&text(ANA, true, 14 * 60 + 59), NOW));
        assert!(!can_edit(&text(ANA, true, 15 * 60), NOW));
        // A clock ahead of ours is not a reason to refuse.
        assert!(can_edit(&text(ANA, true, -30), NOW));
        assert!(can_edit(&text(GROUP, true, 60), NOW));
        assert!(!can_edit(&text(ANA, false, 60), NOW), "not ours");
        assert!(can_edit(&message(ANA, true, 60, photo(Some("vista"))), NOW));
        assert!(
            !can_edit(&message(ANA, true, 60, photo(None)), NOW),
            "a photo without a caption"
        );
        let sticker = Body::Sticker {
            animated: false,
            sound: false,
        };
        assert!(!can_edit(&message(ANA, true, 60, sticker), NOW));
        let mut forwarded = text(ANA, true, 60);
        forwarded.forwarded = true;
        assert!(!can_edit(&forwarded, NOW), "forwarded");
        for status in [Status::Pending, Status::Failed] {
            let mut waiting = text(ANA, true, 60);
            waiting.status = status;
            assert!(!can_edit(&waiting, NOW), "{status:?}");
        }
        assert!(
            !can_edit(&text("120363000000000009@newsletter", true, 60), NOW),
            "a channel update"
        );
        // The session's own check allows the 20 minutes receivers take edits for.
        assert!(may_send_edit(&text(ANA, true, 19 * 60), NOW));
        assert!(!may_send_edit(&text(ANA, true, 20 * 60), NOW));
    }

    #[test]
    fn delete_for_everyone_is_ours_or_a_group_admins_for_two_days() {
        let two_days = 2 * 24 * 3600;
        assert!(can_revoke(&text(ANA, true, two_days - 1), NOW, false));
        assert!(!can_revoke(&text(ANA, true, two_days), NOW, false));
        assert!(
            !can_revoke(&text(ANA, false, 60), NOW, true),
            "in a person's chat"
        );
        assert!(
            !can_revoke(&text(GROUP, false, 60), NOW, false),
            "not admin"
        );
        assert!(can_revoke(&text(GROUP, false, 60), NOW, true));
        assert!(!can_revoke(&text(GROUP, false, two_days), NOW, true));
        assert!(!can_revoke(
            &message(ANA, true, 60, Body::Deleted),
            NOW,
            false
        ));
        let mut failed = text(ANA, true, 60);
        failed.status = Status::Failed;
        assert!(!can_revoke(&failed, NOW, false), "never reached anyone");
        // Only a member's group message waits for the admin answer.
        assert!(asks_admin(&text(GROUP, false, 60), NOW));
        assert!(!asks_admin(&text(GROUP, true, 60), NOW));
        assert!(!asks_admin(&text(ANA, false, 60), NOW));
        assert!(!asks_admin(&text(GROUP, false, two_days), NOW));
        assert!(
            can_delete(&text(ANA, false, two_days * 10)),
            "delete for me"
        );
        assert!(!can_delete(&text(
            "120363000000000009@newsletter",
            false,
            60
        )));
    }

    #[test]
    fn up_arrow_takes_our_newest_message_only_while_it_can_be_edited() {
        let mut older = text(ANA, true, 120);
        older.id = "OLD".to_owned();
        let theirs = text(ANA, false, 60);
        let mut newest = text(ANA, true, 30);
        newest.id = "NEW".to_owned();
        let messages = vec![older.clone(), newest.clone(), theirs.clone()];
        assert_eq!(
            last_to_edit(&messages, NOW).map(|m| m.id.as_str()),
            Some("NEW")
        );
        // Our newest one is a sticker: nothing to edit, not an older text instead.
        let mut sticker = message(
            ANA,
            true,
            10,
            Body::Sticker {
                animated: false,
                sound: false,
            },
        );
        sticker.id = "STICKER".to_owned();
        let messages = vec![older.clone(), newest.clone(), sticker];
        assert_eq!(last_to_edit(&messages, NOW), None);
        // Deleted ones are passed over.
        let mut gone = message(ANA, true, 5, Body::Deleted);
        gone.id = "GONE".to_owned();
        let messages = vec![older, newest, gone];
        assert_eq!(
            last_to_edit(&messages, NOW).map(|m| m.id.as_str()),
            Some("NEW")
        );
        let old = vec![text(ANA, true, 16 * 60)];
        assert_eq!(last_to_edit(&old, NOW), None);
    }

    #[test]
    fn saving_sends_only_a_changed_text_in_time() {
        let editing = Editing {
            chat: ANA.to_owned(),
            id: "M1".to_owned(),
            original: "Salimos a las 10".to_owned(),
            ts: NOW - 60,
            caption: false,
            draft: String::new(),
            picked: Vec::new(),
        };
        assert_eq!(editing.save("  ", NOW), Save::Empty);
        assert_eq!(editing.save("Salimos a las 10 ", NOW), Save::Unchanged);
        assert_eq!(
            editing.save(" Salimos a las 11\n", NOW),
            Save::Send("Salimos a las 11".to_owned())
        );
        assert_eq!(
            editing.save("Salimos a las 11", editing.ts + EDIT_OFFERED_FOR),
            Save::TooLate
        );
    }

    #[test]
    fn a_text_edit_sends_the_text_and_a_caption_edit_the_media_with_its_new_caption() {
        let edit = edit_content(&wa::Message::text("viejo"), "nuevo");
        assert_eq!(edit.conversation.as_deref(), Some("nuevo"));
        assert!(edit.image_message.is_unset());

        let mut original = wa::Message::default();
        let image = original.image_message.get_or_insert_default();
        image.caption = Some("viejo".to_owned());
        image.media_key = Some(vec![7; 32]);
        image.direct_path = Some("/v/t62/demo".to_owned());
        image.context_info.get_or_insert_default().stanza_id = Some("QUOTED".to_owned());
        let edit = edit_content(&original, "nuevo");
        let image = edit.image_message.as_option().expect("still a photo");
        assert_eq!(image.caption.as_deref(), Some("nuevo"));
        assert_eq!(image.media_key.as_deref(), Some(&[7u8; 32][..]));
        assert_eq!(image.direct_path.as_deref(), Some("/v/t62/demo"));
        assert!(image.context_info.is_unset(), "no quote rides along");
        assert!(edit.conversation.is_none());

        let mut video = wa::Message::default();
        video.video_message.get_or_insert_default().caption = Some("a".to_owned());
        let edit = edit_content(&video, "b");
        assert_eq!(edit.video_message.caption.as_deref(), Some("b"));
    }

    #[test]
    fn a_quote_of_an_edited_message_carries_its_new_text() {
        let raw = wa::Message::text("antes");
        let mut m = text(ANA, true, 60);
        m.body = Body::Text("después".to_owned());
        assert_eq!(
            current_content(&m, &raw).conversation.as_deref(),
            Some("antes")
        );
        m.edited = true;
        assert_eq!(
            current_content(&m, &raw).conversation.as_deref(),
            Some("después")
        );
    }
}
