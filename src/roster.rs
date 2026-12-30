//! Who is in a group and who admins it, as far as the window needs it: to offer an admin to
//! remove people from their menu (`crate::ui::block`). Kept for the last group asked about only.

use std::time::{Duration, Instant};

use crate::app::App;
use crate::model::{ChatId, ChatKind, Member};
use crate::session::Command;

/// The members are asked for again once the answer is this old: someone may have joined, left
/// or become an admin.
const FRESH: Duration = Duration::from_secs(60);

pub struct Roster {
    chat: ChatId,
    asked: Instant,
    /// Empty until WhatsApp answers, and for groups nobody is removed from here.
    members: Vec<Member>,
}

impl App {
    /// Asks who is in a group, when it is not known or not lately.
    pub fn ask_roster(&mut self, chat: &str) {
        if self.demo || ChatKind::of(chat) != ChatKind::Group {
            return;
        }
        match &mut self.roster {
            Some(roster) if roster.chat == chat => {
                if roster.asked.elapsed() < FRESH {
                    return;
                }
                // What is known stays until the new answer.
                roster.asked = Instant::now();
            }
            _ => self.roster_arrived(chat.to_owned(), Vec::new()),
        }
        self.send(Command::Roster(chat.to_owned()));
    }

    pub fn roster_arrived(&mut self, chat: ChatId, members: Vec<Member>) {
        self.roster = Some(Roster {
            chat,
            asked: Instant::now(),
            members,
        });
    }

    /// Whether we can remove this person from a group: we admin it and they are in it. Whoever
    /// created the group cannot be removed.
    pub fn can_remove(&self, chat: &str, jid: &str) -> bool {
        let Some(roster) = self.roster.as_ref().filter(|r| r.chat == chat) else {
            return false;
        };
        !self.is_me(jid)
            && roster.members.iter().any(|m| m.admin && self.is_me(&m.jid))
            && roster
                .members
                .iter()
                .any(|m| !m.owner && self.same_person(&m.jid, jid))
    }

    /// Removes someone from a group, once we said yes.
    pub fn remove_member(&mut self, chat: &str, jid: &str) {
        if self.demo {
            self.member_removed(chat, jid);
            return;
        }
        self.send(Command::RemoveMember {
            chat: chat.to_owned(),
            person: jid.to_owned(),
        });
    }

    /// WhatsApp removed someone from a group for us: they leave the lists on screen too.
    pub fn member_removed(&mut self, chat: &str, jid: &str) {
        if let Some(mut roster) = self.roster.take() {
            if roster.chat == chat {
                roster.members.retain(|m| !self.same_person(&m.jid, jid));
            }
            self.roster = Some(roster);
        }
        if let Some(mut members) = self.mentions.members.remove(chat) {
            members.retain(|m| !self.same_person(m, jid));
            self.mentions.members.insert(chat.to_owned(), members);
        }
        if let Some(mut view) = self.profile.take() {
            if let Some(info) = view.info.as_mut().filter(|info| info.chat == chat) {
                let before = info.members.len();
                info.members.retain(|m| !self.same_person(&m.jid, jid));
                let gone = (before - info.members.len()) as u32;
                info.member_count = info.member_count.map(|n| n.saturating_sub(gone));
            }
            self.profile = Some(view);
        }
        let name = self.person_name(jid);
        self.notify(t!("{name} was removed from the group", name = name));
    }

    /// Whether two ids (a number, a LID) are the same person's.
    fn same_person(&self, one: &str, other: &str) -> bool {
        let number = |jid| self.names.aliases.get(jid).map_or(jid, String::as_str);
        number(one) == number(other)
    }
}

#[cfg(test)]
mod tests {
    use crate::model::Member;
    use crate::ui::tests::Window;

    const GROUP: &str = "1@g.us";

    fn member(jid: &str, admin: bool, owner: bool) -> Member {
        Member {
            jid: jid.to_owned(),
            admin,
            owner,
        }
    }

    #[test]
    fn only_admins_remove_members_and_never_the_creator() {
        let mut app = Window::demo().app;
        let me = app.me.clone().expect("the demo has an account");
        let (ana, lid) = ("5491100000077@s.whatsapp.net", "77@lid");
        let (admin, owner) = ("2@s.whatsapp.net", "3@s.whatsapp.net");
        app.names.aliases.insert(lid.to_owned(), ana.to_owned());
        let members = |mine: bool| {
            vec![
                member(&me, mine, false),
                member(ana, false, false),
                member(admin, true, false),
                member(owner, true, true),
            ]
        };
        assert!(!app.can_remove(GROUP, ana), "not known yet");
        app.roster_arrived(GROUP.to_owned(), members(false));
        assert!(!app.can_remove(GROUP, ana), "we do not admin it");
        app.roster_arrived(GROUP.to_owned(), members(true));
        assert!(app.can_remove(GROUP, ana));
        assert!(app.can_remove(GROUP, lid), "under either of their ids");
        assert!(app.can_remove(GROUP, admin), "other admins too");
        assert!(!app.can_remove(GROUP, owner));
        assert!(!app.can_remove(GROUP, &me), "we exit instead");
        assert!(!app.can_remove(GROUP, "4@s.whatsapp.net"), "not a member");
        assert!(!app.can_remove("2@g.us", ana), "another group");
        app.member_removed(GROUP, lid);
        assert!(!app.can_remove(GROUP, ana));
        assert!(app.can_remove(GROUP, admin), "only they left");
    }
}
