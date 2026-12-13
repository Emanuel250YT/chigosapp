//! Channels (WhatsApp newsletters): what the window knows of one, the section's state, the
//! commands and events between the window and the session, and small helpers (follower counts,
//! channel links).
//!
//! A channel's updates are stored as the messages of a chat named by its JID (`…@newsletter`),
//! so the open chat draws them; what only channels have (reaction counts, poll tallies, the
//! server's id of each update) is kept beside them (`crate::db::channels`).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::model::ChatKind;
use crate::session::Command;

/// The viewer's place in a channel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    /// Not following it (a channel found in the directory, or by its link).
    #[default]
    Guest,
    Follower,
    Admin,
    Owner,
}

impl Role {
    pub fn code(self) -> i64 {
        match self {
            Role::Guest => 0,
            Role::Follower => 1,
            Role::Admin => 2,
            Role::Owner => 3,
        }
    }

    pub fn from_code(code: i64) -> Self {
        match code {
            1 => Role::Follower,
            2 => Role::Admin,
            3 => Role::Owner,
            _ => Role::Guest,
        }
    }

    /// Admins and the owner post updates; followers only read and react.
    pub fn can_post(self) -> bool {
        matches!(self, Role::Admin | Role::Owner)
    }
}

/// A channel as the window shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Channel {
    pub jid: String,
    pub name: String,
    pub description: Option<String>,
    pub followers: u64,
    pub verified: bool,
    /// The CDN path of its small picture, as the server names it (`/v/t61…`).
    pub picture: Option<String>,
    /// The code of its link (`https://whatsapp.com/channel/<code>`).
    pub invite: Option<String>,
    pub role: Role,
    /// Its updates make no sound and leave no dot.
    pub muted: bool,
    /// In the account's followed channels (admins and owners follow their own).
    pub followed: bool,
    /// Unix seconds.
    pub created: Option<i64>,
}

impl Channel {
    /// The address people open it by.
    pub fn link(&self) -> Option<String> {
        self.invite
            .as_deref()
            .filter(|code| !code.is_empty())
            .map(|code| format!("{LINK_PREFIX}{code}"))
    }
}

const LINK_PREFIX: &str = "https://whatsapp.com/channel/";

pub fn is_channel(jid: &str) -> bool {
    ChatKind::of(jid) == ChatKind::Channel
}

/// The invite code in a channel link (`https://whatsapp.com/channel/0029Va…`, with or without
/// `https://` and `www.`), or a code pasted alone.
pub fn invite_code(text: &str) -> Option<String> {
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    let after = ["https://", "http://"]
        .iter()
        .find_map(|scheme| lower.strip_prefix(scheme).map(|_| &text[scheme.len()..]))
        .unwrap_or(text);
    let after = after
        .strip_prefix("www.")
        .or_else(|| after.strip_prefix("WWW."))
        .unwrap_or(after);
    let code = match after.split_once('/') {
        Some((host, path)) if host.eq_ignore_ascii_case("whatsapp.com") => {
            let (kind, rest) = path.split_once('/')?;
            if !kind.eq_ignore_ascii_case("channel") {
                return None;
            }
            rest.split(['?', '#', '/']).next().unwrap_or_default()
        }
        Some(_) => return None,
        // A code alone: channel codes start with "0029", so a long word searched for is not
        // taken for one.
        None if after.starts_with("0029") => after,
        None => return None,
    };
    let fits = (16..=64).contains(&code.len()) && code.chars().all(|c| c.is_ascii_alphanumeric());
    fits.then(|| code.to_owned())
}

/// A follower count the way WhatsApp writes it: `950`, `1.2K`, `110K`, `3.4M` (in the
/// interface's language).
pub fn compact(n: u64) -> String {
    let (value, million) = match n {
        0..1_000 => return n.to_string(),
        1_000..1_000_000 => (n as f64 / 1_000.0, false),
        _ => (n as f64 / 1_000_000.0, true),
    };
    // One decimal below ten (1.2K), none above (110K); never "1.0K".
    let tenths = (value * 10.0).floor() as u64;
    let number = if value < 10.0 && !tenths.is_multiple_of(10) {
        let point = match crate::i18n::current() {
            crate::i18n::Language::English => '.',
            _ => ',',
        };
        format!("{}{point}{}", tenths / 10, tenths % 10)
    } else {
        (value.floor() as u64).to_string()
    };
    if million {
        t!("{n}M", n = number)
    } else {
        t!("{n}K", n = number)
    }
}

/// "110K followers".
pub fn followers(n: u64) -> String {
    // A shortened count takes the form of a round thousand ("1,2 тыс. подписчиков").
    let form = if n >= 1_000 { 1_000 } else { n };
    tn!(
        "{count} follower|{count} followers",
        n = form,
        count = compact(n)
    )
}

/// An update's reaction counts and poll tallies, and what we reacted.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Counts {
    /// The server's id of the update: reactions name it.
    pub server_id: u64,
    /// Emoji and how many people reacted with it, most first.
    pub reactions: Vec<(String, u64)>,
    /// Poll tallies by option: the SHA-256 of its name, in hex, and its votes.
    pub votes: Vec<(String, u64)>,
    /// Our own reaction.
    pub mine: Option<String>,
}

impl Counts {
    pub fn total(&self) -> u64 {
        self.reactions.iter().map(|(_, n)| n).sum()
    }

    /// The votes for a poll option, by its name as the poll carries it.
    pub fn votes_for(&self, option: &str) -> Option<u64> {
        let hash = option_hash(option);
        self.votes.iter().find(|(h, _)| *h == hash).map(|(_, n)| *n)
    }

    /// Our reaction moved from `mine` to `emoji` (empty: taken away), counted here at once.
    pub fn react(&mut self, emoji: &str) {
        if let Some(old) = self.mine.take()
            && let Some(slot) = self.reactions.iter_mut().find(|(e, _)| *e == old)
        {
            slot.1 = slot.1.saturating_sub(1);
        }
        if !emoji.is_empty() {
            match self.reactions.iter_mut().find(|(e, _)| e == emoji) {
                Some(slot) => slot.1 += 1,
                None => self.reactions.push((emoji.to_owned(), 1)),
            }
            self.mine = Some(emoji.to_owned());
        }
        self.reactions.retain(|(_, n)| *n > 0);
        self.reactions.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    }
}

/// The key channel polls count votes by: the SHA-256 of the option's name, in hex.
pub fn option_hash(option: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(option.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Which list of the directory "Explore channels" shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Directory {
    #[default]
    Recommended,
    Trending,
    Popular,
    New,
}

impl Directory {
    pub const ALL: [Directory; 4] = [
        Directory::Recommended,
        Directory::Trending,
        Directory::Popular,
        Directory::New,
    ];

    /// The directory view the server lists (the pills of WhatsApp's own directory).
    pub fn wire(self) -> &'static str {
        match self {
            Directory::Recommended => "RECOMMENDED",
            Directory::Trending => "TRENDING",
            Directory::Popular => "POPULAR",
            Directory::New => "NEW",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Directory::Recommended => t!("Recommended"),
            Directory::Trending => t!("Most active"),
            Directory::Popular => t!("Popular"),
            Directory::New => t!("New"),
        }
    }
}

#[derive(Debug)]
pub enum ChannelCommand {
    /// The section was opened: the followed channels, their newest updates and suggestions.
    Refresh,
    /// A directory list, or a search when `query` is not empty.
    Explore {
        view: Directory,
        query: String,
    },
    /// A channel was opened: its details, newest updates and our reactions.
    Open(String),
    /// Keeps reaction counts coming while the channel is on screen.
    Live(String),
    Follow(String),
    Unfollow(String),
    Mute {
        jid: String,
        muted: bool,
    },
    /// Reacts to an update (by its message id); an empty emoji takes the reaction away.
    React {
        jid: String,
        id: String,
        emoji: String,
    },
    Create {
        name: String,
        description: String,
        picture: Option<PathBuf>,
    },
    /// Finds a channel by its link or invite code.
    Lookup(String),
}

#[derive(Debug)]
pub enum ChannelEvent {
    /// The known channels changed in the store.
    Changed,
    Suggested(Result<Vec<Channel>, String>),
    Explored {
        view: Directory,
        query: String,
        result: Result<Vec<Channel>, String>,
    },
    /// A channel's updates or their counts were stored.
    Updates(String),
    /// Live counts are on for this long.
    Live {
        jid: String,
        seconds: u64,
    },
    /// A follow or an unfollow ended: whether the channel is followed now, or why it failed.
    Followed {
        jid: String,
        result: Result<bool, String>,
    },
    Created(Result<String, String>),
    Found(Result<Channel, String>),
}

/// How a list from the server is coming.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Loading {
    #[default]
    NotAsked,
    Asked,
    Failed(String),
    Done,
}

/// "Explore channels" on the right side.
#[derive(Clone, Debug, Default)]
pub struct Explore {
    pub view: Directory,
    /// What is typed in its search field.
    pub typed: String,
    /// The search the results answer (empty: the directory list).
    pub query: String,
    pub results: Vec<Channel>,
    pub loading: Loading,
    /// When typing settles, search.
    pub search_due: Option<Instant>,
    /// A channel link typed in the field: its channel, once found.
    pub found: Option<Channel>,
    pub found_loading: Loading,
}

/// "Create channel" on the right side.
#[derive(Clone, Debug, Default)]
pub struct CreateForm {
    pub name: String,
    pub description: String,
    pub picture: Option<PathBuf>,
    /// The picture's bytes, for the preview.
    pub preview: Option<std::sync::Arc<[u8]>>,
    pub sending: bool,
    pub error: Option<String>,
}

/// The longest name and description WhatsApp takes.
pub const NAME_MAX: usize = 100;
pub const DESCRIPTION_MAX: usize = 2048;

impl CreateForm {
    pub fn can_send(&self) -> bool {
        !self.sending && !self.name.trim().is_empty()
    }
}

/// The section's state.
#[derive(Default)]
pub struct Channels {
    /// Every channel the store knows (followed ones, and ones seen in the directory).
    pub known: Vec<Channel>,
    pub suggested: Vec<Channel>,
    pub suggested_loading: Loading,
    /// The left pane's search field.
    pub search: String,
    pub explore: Option<Explore>,
    pub create: Option<CreateForm>,
    /// The open channel's counts, by message id.
    pub counts: HashMap<String, Counts>,
    /// Which channel `counts` belong to.
    pub counts_of: Option<String>,
    /// When the section last asked for the followed channels.
    pub refreshed: Option<Instant>,
    /// The channel with live counts on, and when to ask again.
    pub live: Option<(String, Instant)>,
    /// A channel open without following it: its stored updates go when it closes.
    pub previewing: Option<String>,
    /// The section was on screen last frame.
    pub shown: bool,
    /// Follows and unfollows on their way.
    pub busy: HashSet<String>,
    /// The channel waiting for "Unfollow?".
    pub confirm_unfollow: Option<Channel>,
    /// The "+" menu at the pane's top is open.
    pub menu: bool,
}

impl Channels {
    pub fn get(&self, jid: &str) -> Option<&Channel> {
        self.known
            .iter()
            .chain(self.suggested.iter())
            .chain(self.explore.iter().flat_map(|e| e.results.iter()))
            .find(|c| c.jid == jid)
    }

    pub fn followed(&self) -> impl Iterator<Item = &Channel> {
        self.known.iter().filter(|c| c.followed)
    }

    pub fn is_followed(&self, jid: &str) -> bool {
        self.known.iter().any(|c| c.jid == jid && c.followed)
    }

    /// Suggestions not followed yet.
    pub fn to_follow(&self) -> impl Iterator<Item = &Channel> {
        self.suggested.iter().filter(|c| !self.is_followed(&c.jid))
    }

    /// A channel's details changed (followed, muted): every list shows the change.
    pub fn update(&mut self, channel: &Channel) {
        let lists = self
            .known
            .iter_mut()
            .chain(self.suggested.iter_mut())
            .chain(self.explore.iter_mut().flat_map(|e| e.results.iter_mut()));
        for slot in lists.filter(|c| c.jid == channel.jid) {
            *slot = channel.clone();
        }
        if !self.known.iter().any(|c| c.jid == channel.jid) {
            self.known.push(channel.clone());
        }
    }
}

/// How often opening the section asks the server again.
const REFRESH_EVERY: Duration = Duration::from_secs(5 * 60);
/// Live counts are renewed this long before the server's time runs out.
const LIVE_MARGIN: Duration = Duration::from_secs(10);

impl crate::app::App {
    /// The known channels, from the store.
    pub fn reload_channels(&mut self) {
        match self.db.channels() {
            Ok(known) => {
                // A channel whose picture was not known when it was first drawn: ask again.
                for channel in &known {
                    if channel.picture.is_some()
                        && self.avatars.get(&channel.jid).is_some_and(Option::is_none)
                        && !self
                            .channels
                            .known
                            .iter()
                            .any(|c| c.jid == channel.jid && c.picture == channel.picture)
                    {
                        self.avatars.remove(&channel.jid);
                    }
                }
                self.channels.known = known;
            }
            Err(error) => crate::paths::debug_log(&format!("channels: {error:#}")),
        }
    }

    pub fn channel_event(&mut self, ctx: &egui::Context, event: ChannelEvent) {
        match event {
            ChannelEvent::Changed => {
                self.reload_channels();
                self.reload_soon();
            }
            ChannelEvent::Suggested(result) => match result {
                Ok(list) => {
                    self.channels.suggested = list;
                    self.channels.suggested_loading = Loading::Done;
                }
                Err(error) => self.channels.suggested_loading = Loading::Failed(error),
            },
            ChannelEvent::Explored {
                view,
                query,
                result,
            } => {
                if let Some(explore) = self
                    .channels
                    .explore
                    .as_mut()
                    .filter(|e| e.view == view && e.query == query)
                {
                    match result {
                        Ok(list) => {
                            explore.results = list;
                            explore.loading = Loading::Done;
                        }
                        Err(error) => explore.loading = Loading::Failed(error),
                    }
                }
            }
            ChannelEvent::Updates(jid) => {
                if self.channels.counts_of.as_deref() == Some(jid.as_str()) {
                    self.load_channel_counts(&jid);
                }
                if self.open.as_deref() == Some(jid.as_str()) {
                    self.reload_open_chat();
                }
            }
            ChannelEvent::Live { jid, seconds } => {
                let due = Duration::from_secs(seconds).saturating_sub(LIVE_MARGIN);
                self.channels.live = Some((jid, Instant::now() + due.max(LIVE_MARGIN)));
            }
            ChannelEvent::Followed { jid, result } => {
                self.channels.busy.remove(&jid);
                match result {
                    Ok(followed) => {
                        self.reload_channels();
                        if let Some(mut channel) = self.channels.get(&jid).cloned() {
                            channel.followed = followed;
                            if !followed {
                                channel.role = Role::Guest;
                                channel.muted = false;
                            } else if channel.role == Role::Guest {
                                channel.role = Role::Follower;
                            }
                            self.channels.update(&channel);
                        }
                        let open = self.open.as_deref() == Some(jid.as_str());
                        if followed && self.channels.previewing.as_deref() == Some(jid.as_str()) {
                            self.channels.previewing = None;
                        } else if !followed && open {
                            // Its updates go when it is closed, as a channel only looked at.
                            self.channels.previewing = Some(jid.clone());
                        } else if !followed {
                            self.forget_channel(&jid);
                        }
                    }
                    Err(_) => self.notify(if self.channels.is_followed(&jid) {
                        t!("Could not unfollow the channel")
                    } else {
                        t!("Could not follow the channel")
                    }),
                }
            }
            ChannelEvent::Created(result) => match result {
                Ok(jid) => {
                    self.channels.create = None;
                    self.reload_channels();
                    self.open_channel(ctx, &jid);
                }
                Err(error) => {
                    if let Some(form) = &mut self.channels.create {
                        form.sending = false;
                        form.error = Some(error);
                    }
                }
            },
            ChannelEvent::Found(result) => {
                if let Some(explore) = &mut self.channels.explore {
                    match result {
                        Ok(channel) => {
                            explore.found = Some(channel);
                            explore.found_loading = Loading::Done;
                        }
                        Err(error) => explore.found_loading = Loading::Failed(error),
                    }
                }
            }
        }
    }

    /// Opens a channel: its stored updates at once, then its details and newest updates.
    pub fn open_channel(&mut self, ctx: &egui::Context, jid: &str) {
        self.channels.menu = false;
        self.pending.remove(jid);
        self.open_chat(ctx, jid.to_owned());
        if !self.channels.is_followed(jid) {
            self.channels.previewing = Some(jid.to_owned());
        }
        self.load_channel_counts(jid);
        self.send(Command::Channels(ChannelCommand::Open(jid.to_owned())));
        self.send(Command::Channels(ChannelCommand::Live(jid.to_owned())));
        self.channels.live = Some((jid.to_owned(), Instant::now() + Duration::from_secs(80)));
    }

    pub fn load_channel_counts(&mut self, jid: &str) {
        match self.db.channel_counts(jid) {
            Ok(counts) => {
                self.channels.counts = counts;
                self.channels.counts_of = Some(jid.to_owned());
            }
            Err(error) => crate::paths::debug_log(&format!("channels: counts: {error:#}")),
        }
    }

    pub fn follow_channel(&mut self, jid: &str) {
        if self.channels.busy.insert(jid.to_owned()) {
            self.send(Command::Channels(ChannelCommand::Follow(jid.to_owned())));
        }
    }

    pub fn unfollow_channel(&mut self, jid: &str) {
        if self.channels.busy.insert(jid.to_owned()) {
            self.send(Command::Channels(ChannelCommand::Unfollow(jid.to_owned())));
        }
    }

    pub fn mute_channel(&mut self, jid: &str, muted: bool) {
        if let Some(mut channel) = self.channels.get(jid).cloned() {
            channel.muted = muted;
            self.channels.update(&channel);
        }
        self.send(Command::Channels(ChannelCommand::Mute {
            jid: jid.to_owned(),
            muted,
        }));
    }

    /// Reacts to a channel update (an empty emoji takes our reaction away), counted at once.
    pub fn react_in_channel(&mut self, chat: &str, id: &str, emoji: &str) {
        if self.channels.counts_of.as_deref() == Some(chat) {
            self.channels
                .counts
                .entry(id.to_owned())
                .or_default()
                .react(emoji);
        }
        self.send(Command::Channels(ChannelCommand::React {
            jid: chat.to_owned(),
            id: id.to_owned(),
            emoji: emoji.to_owned(),
        }));
    }

    /// Opens "Explore channels" on the right side (closing an open channel), on `typed` when
    /// given.
    pub fn explore_channels(&mut self, ctx: &egui::Context, typed: Option<String>) {
        self.channels.menu = false;
        self.channels.create = None;
        self.close_chat(ctx);
        let explore = self.channels.explore.get_or_insert_with(Explore::default);
        if let Some(typed) = typed {
            explore.typed = typed;
            explore.search_due = Some(Instant::now());
        } else if explore.loading == Loading::NotAsked {
            explore.loading = Loading::Asked;
            let view = explore.view;
            self.send(Command::Channels(ChannelCommand::Explore {
                view,
                query: String::new(),
            }));
        }
    }

    /// Asks the directory for `view`, or searches what is typed.
    pub fn explore_now(&mut self) {
        let Some(explore) = &mut self.channels.explore else {
            return;
        };
        explore.search_due = None;
        let typed = explore.typed.trim().to_owned();
        if let Some(code) = invite_code(&typed) {
            explore.found = None;
            explore.found_loading = Loading::Asked;
            self.send(Command::Channels(ChannelCommand::Lookup(code)));
            return;
        }
        explore.found = None;
        explore.found_loading = Loading::NotAsked;
        explore.query = typed.clone();
        explore.loading = Loading::Asked;
        explore.results.clear();
        let view = explore.view;
        self.send(Command::Channels(ChannelCommand::Explore {
            view,
            query: typed,
        }));
    }

    pub fn create_channel_form(&mut self, ctx: &egui::Context) {
        self.channels.menu = false;
        self.channels.explore = None;
        self.close_chat(ctx);
        self.channels.create.get_or_insert_with(CreateForm::default);
    }

    pub fn create_channel(&mut self) {
        let Some(form) = &mut self.channels.create else {
            return;
        };
        if !form.can_send() {
            return;
        }
        form.sending = true;
        form.error = None;
        let command = ChannelCommand::Create {
            name: form.name.trim().to_owned(),
            description: form.description.trim().to_owned(),
            picture: form.picture.clone(),
        };
        self.send(Command::Channels(command));
    }

    /// Forgets the updates of a channel that is not followed.
    fn forget_channel(&mut self, jid: &str) {
        if self.channels.is_followed(jid) {
            return;
        }
        if let Err(error) = self.db.write(|b| b.forget_channel_updates(jid)) {
            crate::paths::debug_log(&format!("channels: not forgotten: {error:#}"));
        }
        self.reload_soon();
    }

    /// Run every frame: asks for the channels when the section opens, closes what belongs to
    /// another section, keeps live counts coming for the open channel and forgets a channel
    /// that was only looked at.
    pub fn channels_tick(&mut self, ctx: &egui::Context) {
        let shown = self.section == crate::app::Section::Channels;
        let open_channel = self
            .open
            .as_deref()
            .filter(|c| is_channel(c))
            .map(str::to_owned);
        if shown && !self.channels.shown {
            if self.open.is_some() && open_channel.is_none() {
                self.close_chat(ctx);
            }
            self.reload_channels();
            let due = self
                .channels
                .refreshed
                .is_none_or(|at| at.elapsed() > REFRESH_EVERY);
            if due && !self.demo {
                self.channels.refreshed = Some(Instant::now());
                if self.channels.suggested.is_empty() {
                    self.channels.suggested_loading = Loading::Asked;
                }
                self.send(Command::Channels(ChannelCommand::Refresh));
            }
        } else if !shown && self.channels.shown {
            if open_channel.is_some() {
                self.close_chat(ctx);
            }
            self.channels.menu = false;
        }
        self.channels.shown = shown;
        let open_channel = self
            .open
            .as_deref()
            .filter(|c| is_channel(c))
            .map(str::to_owned);
        if let Some(previewed) = self.channels.previewing.clone()
            && open_channel.as_deref() != Some(previewed.as_str())
        {
            self.channels.previewing = None;
            self.forget_channel(&previewed);
        }
        match &open_channel {
            Some(jid) => {
                if self.channels.counts_of.as_deref() != Some(jid.as_str()) {
                    self.load_channel_counts(jid);
                }
                let renew = match &self.channels.live {
                    Some((live, due)) => live != jid || Instant::now() >= *due,
                    None => true,
                };
                if renew && !self.demo {
                    self.send(Command::Channels(ChannelCommand::Live(jid.clone())));
                    self.channels.live =
                        Some((jid.clone(), Instant::now() + Duration::from_secs(80)));
                }
            }
            None => {
                self.channels.live = None;
            }
        }
        if let Some(explore) = &self.channels.explore
            && explore.search_due.is_some_and(|due| Instant::now() >= due)
        {
            self.explore_now();
        }
        if let Some(due) = self.channels.explore.as_ref().and_then(|e| e.search_due) {
            ctx.request_repaint_after(due.saturating_duration_since(Instant::now()));
        }
    }

    /// Followed channels with updates not looked at yet (muted ones aside), for the rail's dot.
    pub fn channels_have_news(&self) -> bool {
        self.chats.iter().any(|chat| {
            chat.unread > 0
                && is_channel(&chat.id)
                && self
                    .channels
                    .known
                    .iter()
                    .any(|c| c.jid == chat.id && c.followed && !c.muted)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_links_give_their_code() {
        let code = "0029VaABCDEFghijklmnop12";
        for link in [
            format!("https://whatsapp.com/channel/{code}"),
            format!("https://www.whatsapp.com/channel/{code}?utm=x"),
            format!("whatsapp.com/channel/{code}/"),
            format!("HTTPS://WhatsApp.com/channel/{code}"),
            format!("  {code} "),
        ] {
            assert_eq!(invite_code(&link).as_deref(), Some(code), "{link}");
        }
        for wrong in [
            "https://example.com/channel/0029VaABCDEFghijklmnop12",
            "https://whatsapp.com/group/0029VaABCDEFghijklmnop12",
            "https://chat.whatsapp.com/0029VaABCDEFghijklmnop12",
            "hello",
            "news channel",
            "cookingchannelforeveryone",
            "",
        ] {
            assert_eq!(invite_code(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn follower_counts_are_short() {
        crate::i18n::set_for_test(crate::i18n::Language::English);
        assert_eq!(compact(0), "0");
        assert_eq!(compact(950), "950");
        assert_eq!(compact(1_000), "1K");
        assert_eq!(compact(1_234), "1.2K");
        assert_eq!(compact(110_400), "110K");
        assert_eq!(compact(3_450_000), "3.4M");
        assert_eq!(compact(23_000_000), "23M");
        assert_eq!(followers(1), "1 follower");
        assert_eq!(followers(110_000), "110K followers");
        crate::i18n::set_for_test(crate::i18n::Language::Spanish);
        assert_eq!(compact(1_234), "1,2 mil");
        assert_eq!(followers(3_450_000), "3,4 M seguidores");
    }

    #[test]
    fn our_reaction_moves_the_counts() {
        let mut counts = Counts {
            reactions: vec![("👍".to_owned(), 10), ("❤️".to_owned(), 3)],
            ..Default::default()
        };
        counts.react("❤️");
        assert_eq!(counts.mine.as_deref(), Some("❤️"));
        assert_eq!(counts.total(), 14);
        counts.react("😂");
        assert_eq!(counts.total(), 14);
        assert!(counts.reactions.contains(&("😂".to_owned(), 1)));
        assert!(counts.reactions.contains(&("❤️".to_owned(), 3)));
        counts.react("");
        assert_eq!(counts.mine, None);
        assert_eq!(counts.total(), 13);
        assert!(!counts.reactions.iter().any(|(e, _)| e == "😂"));
    }

    #[test]
    fn poll_votes_are_found_by_option_name() {
        let counts = Counts {
            votes: vec![(option_hash("Yes"), 7), (option_hash("No"), 2)],
            ..Default::default()
        };
        assert_eq!(counts.votes_for("Yes"), Some(7));
        assert_eq!(counts.votes_for("No"), Some(2));
        assert_eq!(counts.votes_for("Maybe"), None);
        assert_eq!(option_hash("Yes").len(), 64);
    }

    #[test]
    fn roles_round_trip() {
        for role in [Role::Guest, Role::Follower, Role::Admin, Role::Owner] {
            assert_eq!(Role::from_code(role.code()), role);
        }
        assert!(Role::Owner.can_post() && Role::Admin.can_post());
        assert!(!Role::Follower.can_post() && !Role::Guest.can_post());
    }
}
