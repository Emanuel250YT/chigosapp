# Changelog

All notable changes to Chigosapp are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.4.0] - 2026-12-30

### Added

- Group admins can remove people: "Remove from group" in the menu of someone in the group (a click
  on their picture, their name, a mention of them or their row in the member list). It asks first.

## [0.3.0] - 2026-12-28

### Added

- "Reply privately" in the menu of someone else's message in a group: their own chat opens with
  the message quoted, and the quote says which group it is from.
- Mentions: typing `@` in a group opens a list of its members that narrows as you type (arrows,
  Enter, Tab or a click pick one), in messages, captions and edits. The person is notified.
- Chats locked on the phone ("Locked chats") stay out of the chat list, the searches, the Media
  section, the starred messages, the calls, the orders and the notifications; a call from one rings
  without saying who it is.
- A click on a reply's quote goes to the message it answers, in its group too when it was answered
  in private.
- An audio message goes on playing when you leave its chat: a bar at the top of the window, in every
  section, says who is heard, pauses, seeks, changes the speed, goes back to the message and stops.
- A button at the bottom right of a chat goes to its newest message, with how many are unread there.
- A click on someone in a group (their picture, their name, a mention of them or their row in the
  member list) opens a menu with their chat, calls, their info and all that the chat list offers
  for that chat.
- The Media section, the info panel's media, documents and links, and the viewer opened from them
  have the message's whole menu: react, reply, edit, forward, copy, save, pin, star, delete, and
  "Show in chat".

### Changed

- The unread count beside Chats leaves muted chats out.
- A chat opens where you left it, not at its end, until you have seen its newest message. Messages
  that arrive while you are scrolled up stay unread until you get to them.
- In a group's member list a click opens the person's menu, whose first entry opens their chat.

### Fixed

- A photo or video sent in HD showed twice. It is one message now, in HD; the ones already stored
  are put together once, at the first start.
- Muting a community also covers the groups joined later, and a community muted on the phone is
  muted here.
- The taskbar button no longer flashes for archived chats or group notices.
- Chats deleted or cleared on the phone go here too: some stayed for a message of yours dated a
  few seconds late, for a notice, or because the deletion came with the account's full state.
- Your messages take the server's time, as on the phone: with this computer's clock a few seconds
  off they were placed after messages that came first.
- The lists over the message box (quick replies) stay open while you click them, and Esc closes
  only them.
- Opening someone's chat from their menu in a group could close Chigosapp.

## [0.2.0] - 2026-12-27

### Added

- "Forward" in a message's menu: texts, photos, videos, documents, voice messages and audio,
  stickers (with their sound), locations and contacts go to up to five chats, marked forwarded.
- Voice messages and audio play at 1×, 1.5× or 2× without raising the voice's pitch.
- Playing a received voice message tells the sender it was played, and a microphone beside its
  button shows whether it was.
- WhatsApp's vector (Lottie) stickers download and move.
- A document's bubble shows its first page and its page count.
- Videos, songs, recordings and pictures sent as files play or show inside the document viewer;
  a song or recording also plays from the play button on its row in the chat.
- Forwarded messages say "Forwarded" (or "Forwarded many times") at their top.
- Searching your name, your number, "me" or "yo" (in the interface's language) in the chat list
  or in "New chat" offers your own chat, also before you ever wrote to it.
- Links open with the mouse wheel (the middle button) too, and the pointer turns into a hand over
  links, buttons, menu entries and anything else a click opens.
- Right-click in the viewer opens the message's menu (copy, save, forward, reply...), over photos,
  videos and pictures sent as files.
- Block or unblock someone with a right-click: on their chat, on the open chat's title, on their
  name or picture in a group, or in the group's member list.
- Mute a whole community (each group of it you are in) with a right-click on it, in the chat list
  or in Communities; its groups have the chat menu there too.

### Fixed

- Photos, GIFs and stickers keep their own shape everywhere: photos whose message did not say
  their size were stretched to 4:3 (and to the whole window in the viewer), and very long or very
  wide ones were squashed.
- The message box grows with its text (up to a third of the window) and scrolls from there on;
  it stayed one line tall.
- Photos sent from Chigosapp now carry their width and height.
- Photos taken sideways show upright in the chat and in the preview sent with them.
- Animated stickers whose message did not say so stood still.
- A sound sticker's speaker is crossed out while it is silent.
- Links in a message's text showed the text cursor instead of the hand.
- Audio files kept their real type on disk (MP3, M4A, AAC, WAV...) instead of all being named
  `.ogg`.

## [0.1.0] - 2026-12-13

The first public release.

### Added

- Linking as a companion device with a QR code, or with your phone number and an 8-character
  code. History syncs from the phone into a local store, so the next start opens on your chats
  before it connects.
- Chats: WhatsApp formatting while you type, replies, reactions, edits and deletions, mentions,
  pinned messages, disappearing messages, starred messages, search inside a chat (Ctrl+F) and
  across Media, Docs and Links.
- Editing your messages: "Edit" in a message's menu, or Up arrow in an empty message box, changes
  a text or a photo's or video's caption for 15 minutes after sending, and it shows as edited for
  everyone. "Delete" offers "Delete for me" and, for two days, "Delete for everyone", also on the
  members' messages in groups you admin. A reply to an edited message quotes its new text.
- Photos, videos, GIFs, voice notes, audio, documents (PDFs and text files open inside the app),
  stickers (favorites from the phone, a sticker maker, sound stickers), locations, contacts and
  polls. Photos and stickers download as they arrive; expired media is asked from the phone again.
- Voice messages recorded in the app, with a waveform you can seek, and transcripts made on your
  computer by whisper.cpp once you agree to download its model.
- Voice and video calls, one to one and in groups, with per-person volume and screen sharing; the
  Calls section with history, favorites, call links, a dial pad and scheduled calls.
- Statuses with a viewer (pause, mute, replies and reactions), Channels (follow, explore, react,
  create your own), Communities with their announcements and groups, an Archived page, lists and
  favorites, selecting several chats at once, and Media of every chat in one place.
- Business tools for business accounts: profile and opening hours, catalog, orders and quick
  replies (typed with "/").
- New chats, groups, communities and contacts; your profile, About and photo; privacy, blocked
  contacts, a default message timer, an app lock with a password, wallpapers, Windows
  notifications, start with Windows, keyboard shortcuts (Ctrl+N for a new chat) and device
  pickers for calls.
- The interface in English, Spanish, Brazilian Portuguese, French, German, Italian, Polish,
  Russian and Turkish, following Windows or the language picked in Settings.
- One copy at a time, the notification area when the window closes, an unread count on the
  taskbar icon, zoom with Ctrl and the mouse wheel, and signed automatic updates from GitHub.
- Light on memory: pictures are decoded at the size they are drawn and leave memory when they
  have not been drawn for a while, the window hidden in the notification area lets go of what it
  cannot show, and `debug.log` notes the memory in use every ten minutes.
- Linux (x86_64, Wayland and X11) and macOS (Apple Silicon and Intel), with their own downloads
  that do not update themselves: chats, media, voice messages and other audio (MP3, AAC, WAV),
  transcripts and voice calls work there; notifications, the notification-area icon (the Dock's unread badge on macOS), starting at
  sign-in and the interface's language use each system's own. Camera, screen sharing, video in
  calls, finding your position and the in-app video and PDF players need Windows: videos and PDFs
  open in another app, and videos and moving GIFs are sent as files. Downloads are quarantined
  on macOS, as browsers do, and on Linux open only when their content matches their name. Icons
  come from Fluent UI System Icons (MIT) built into the program. CI checks both systems next to
  Windows.

[Unreleased]: https://github.com/Emanuel250YT/chigosapp/compare/v0.4.0...HEAD
[0.4.0]: https://github.com/Emanuel250YT/chigosapp/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/Emanuel250YT/chigosapp/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/Emanuel250YT/chigosapp/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/Emanuel250YT/chigosapp/releases/tag/v0.1.0
