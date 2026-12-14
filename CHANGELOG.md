# Changelog

All notable changes to Chigosapp are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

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

[Unreleased]: https://github.com/Emanuel250YT/chigosapp/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/Emanuel250YT/chigosapp/releases/tag/v0.1.0
