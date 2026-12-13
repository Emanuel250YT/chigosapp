//! Group notices versions before 0.2 kept in English (`messages.notice`), read into the
//! [`Composed`] texts [`super::stub_notice`] and [`super::group_notice`] make now. The store is
//! moved to them once (`crate::db`), so old notices show in the interface's language too.

use crate::i18n::Composed;
use crate::model::PERSON;

/// How the notices were worded (the blanks: `who`, who made the change or "Someone"; `people`,
/// the members it names or "someone"; `name`, a group's name; `time`, how long messages last),
/// and the text each is kept as now when that is not the same English. Longer forms first where
/// one starts like another.
const FORMS: &[(&str, Option<&str>)] = &[
    ("{who} created this group", None),
    ("{who} created group \"{name}\"", None),
    ("{who} changed the group name to \"{name}\"", None),
    ("{who} changed the group description", None),
    ("{who} changed this group's icon", None),
    ("{people} joined using an invite link", None),
    ("{people} joined", None),
    ("{who} added {people}", None),
    ("{people} left", None),
    ("{who} removed {people}", None),
    ("{people} are now admins", None),
    ("{people} is now an admin", None),
    (
        "{people} no longer admin",
        Some("{people} is no longer an admin"),
    ),
    ("{who} changed their phone number", None),
    (
        "{who} changed this group's settings to allow only admins to send messages",
        None,
    ),
    (
        "{who} changed this group's settings to allow all members to send messages",
        None,
    ),
    (
        "{who} changed this group's settings to allow only admins to edit this group's info",
        None,
    ),
    (
        "{who} changed this group's settings to allow all members to edit this group's info",
        None,
    ),
    ("{who} turned off disappearing messages", None),
    (
        "{who} turned on disappearing messages: new messages disappear after {time}",
        None,
    ),
    ("{who} turned on admin approval to join this group", None),
    ("{who} turned off admin approval to join this group", None),
    ("{who} reset this group's invite link", None),
    ("This group was deleted", None),
];

/// An English notice an earlier version kept, as the text kept now; `None` when it is not one
/// of theirs (it then stays as it is).
pub fn notice(english: &str) -> Option<String> {
    match english {
        "📞 Missed voice call" => {
            return Some(
                Composed::text("📞 ")
                    .and(say!("Missed voice call"))
                    .encode(),
            );
        }
        "📹 Missed video call" => {
            return Some(
                Composed::text("📹 ")
                    .and(say!("Missed video call"))
                    .encode(),
            );
        }
        _ => {}
    }
    FORMS.iter().find_map(|(form, now)| {
        let blanks = matches(form, english)?;
        let several = blanks
            .iter()
            .any(|(name, value)| *name == "people" && value.matches(PERSON).count() > 2);
        let key = match now {
            Some(_) if several => "{people} are no longer admins",
            Some(now) => now,
            None => form,
        };
        let values = blanks
            .into_iter()
            .map(|(name, value)| (name, value_of(name, value)))
            .collect();
        Some(Composed::phrase(key, values).encode())
    })
}

/// What fills a blank: the words "Someone" and "someone" and a time become phrases again.
fn value_of(name: &str, value: &str) -> crate::i18n::Value {
    match (name, value) {
        ("who", "Someone") => say!("Someone").into(),
        ("people", "someone") => say!("someone").into(),
        ("time", time) => lasting(time).into(),
        (_, text) => text.into(),
    }
}

/// "7 days", "24 hours", "30 seconds" as the plural phrases `super::lasting` makes.
fn lasting(time: &str) -> Composed {
    let (count, unit) = time.split_once(' ').unwrap_or((time, ""));
    let Ok(n) = count.parse::<u64>() else {
        return Composed::text(time);
    };
    match unit {
        "day" | "days" => say_n!("{n} day|{n} days", n = n),
        "hour" | "hours" => say_n!("{n} hour|{n} hours", n = n),
        "second" | "seconds" => say_n!("{n} second|{n} seconds", n = n),
        _ => Composed::text(time),
    }
}

/// The blanks of `form` (`{name}`) filled so it reads `text`, each with what fills it (never
/// empty); `None` when `text` does not read like `form`.
fn matches<'a>(form: &'a str, text: &'a str) -> Option<Vec<(&'a str, &'a str)>> {
    // The form as words and blanks: "{who} added {people}" is "", who, " added ", people, "".
    let mut words = Vec::new();
    let mut names = Vec::new();
    let mut rest = form;
    while let Some(open) = rest.find('{') {
        let close = open + rest[open..].find('}')?;
        words.push(&rest[..open]);
        names.push(&rest[open + 1..close]);
        rest = &rest[close + 1..];
    }
    words.push(rest);
    let mut text = text.strip_prefix(words[0])?;
    let mut blanks = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let next = words[i + 1];
        let last = i + 1 == names.len();
        let end = if last {
            // Checked first: the cut must fall between characters.
            if !text.ends_with(next) {
                return None;
            }
            text.len() - next.len()
        } else {
            text.find(next)?
        };
        let value = &text[..end];
        if value.is_empty() || !text[end..].starts_with(next) {
            return None;
        }
        blanks.push((*name, value));
        text = &text[end + next.len()..];
    }
    text.is_empty().then_some(blanks)
}

#[cfg(test)]
mod tests {
    use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction as GroupAction;
    use whatsapp_rust::waproto::whatsapp as wa;

    use crate::convert::{group_notice, legacy_notice, stub_notice};
    use crate::i18n::{Composed, Language, set_for_test, shown};
    use crate::model::person;

    #[test]
    fn old_notices_become_the_ones_made_now() {
        use wa::web_message_info::StubType as T;
        set_for_test(Language::English);
        let (ana, leo) = ("1@s.whatsapp.net", "2@s.whatsapp.net");
        let (a, l) = (person(ana), person(leo));
        let leo_only = [leo.to_owned()];
        let both = [ana.to_owned(), leo.to_owned()];
        // What an earlier version kept, what is made now, and how that reads in English.
        let cases = [
            (
                format!("{a} added {l}"),
                stub_notice(Some(T::GROUP_PARTICIPANT_ADD), &leo_only, ana),
                format!("{a} added {l}"),
            ),
            (
                format!("{l} left"),
                stub_notice(Some(T::GROUP_PARTICIPANT_LEAVE), &leo_only, ""),
                format!("{l} left"),
            ),
            (
                format!("{a} changed the group name to \"Asado \"del\" sábado\""),
                stub_notice(
                    Some(T::GROUP_CHANGE_SUBJECT),
                    &["Asado \"del\" sábado".to_owned()],
                    ana,
                ),
                format!("{a} changed the group name to \"Asado \"del\" sábado\""),
            ),
            (
                format!("{a}, {l} no longer admin"),
                stub_notice(Some(T::GROUP_PARTICIPANT_DEMOTE), &both, "g@g.us"),
                format!("{a}, {l} are no longer admins"),
            ),
            (
                format!("{l} no longer admin"),
                stub_notice(Some(T::GROUP_PARTICIPANT_DEMOTE), &leo_only, ""),
                format!("{l} is no longer an admin"),
            ),
            (
                "Someone reset this group's invite link".to_owned(),
                group_notice(&GroupAction::RevokeInvite, "", &[]),
                "Someone reset this group's invite link".to_owned(),
            ),
            (
                "📹 Missed video call".to_owned(),
                stub_notice(Some(T::CALL_MISSED_VIDEO), &[], ""),
                "📹 Missed video call".to_owned(),
            ),
            (
                "Someone created this group".to_owned(),
                stub_notice(Some(T::GROUP_CREATE), &[], ""),
                "Someone created this group".to_owned(),
            ),
        ];
        for (old, now, english) in cases {
            let now = now.expect("a notice");
            assert_eq!(legacy_notice(&old).as_ref(), Some(&now), "{old}");
            assert_eq!(shown(&now), english);
        }
        let old =
            format!("{a} turned on disappearing messages: new messages disappear after 7 days");
        let now = legacy_notice(&old).expect("a notice");
        assert_eq!(shown(&now), old);
        assert_eq!(
            Composed::decode(&now),
            say!(
                "{who} turned on disappearing messages: new messages disappear after {time}",
                who = a.as_str(),
                time = super::super::lasting(604_800),
            )
        );
        assert_eq!(legacy_notice("Messages are end-to-end encrypted"), None);
        assert_eq!(legacy_notice("hola"), None);
        assert_eq!(legacy_notice(" left"), None);
        // Shorter than a form's ending, in characters wider than a byte.
        assert_eq!(legacy_notice("👋👋"), None);
        set_for_test(Language::Spanish);
        assert_eq!(
            shown(&legacy_notice(&format!("{a} added {l}")).unwrap()),
            format!("{a} añadió a {l}")
        );
    }
}
