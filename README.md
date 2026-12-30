<div align="center">

<img src="assets/icon.png" width="104" alt="Chigosapp logo">

# Chigosapp

**A native WhatsApp client for Windows, written in Rust.**<br>
No Electron, no browser engine: one executable that draws its own window.

[![CI](https://github.com/Emanuel250YT/chigosapp/actions/workflows/ci.yml/badge.svg)](https://github.com/Emanuel250YT/chigosapp/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/Emanuel250YT/chigosapp?label=release&color=2ea043)](https://github.com/Emanuel250YT/chigosapp/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/Emanuel250YT/chigosapp/total?color=2ea043)](https://github.com/Emanuel250YT/chigosapp/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
![Windows 10 and 11](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4?logo=windows&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-1.95%2B-CE422B?logo=rust&logoColor=white)

[**Download for Windows**](https://github.com/Emanuel250YT/chigosapp/releases/latest) ·
[Website](https://chigosapp.dev.ar/) ·
[Build from source](#build-from-source) ·
[Changelog](CHANGELOG.md)

<img src="docs/screenshots/chat.png" width="920" alt="Chigosapp showing a chat with made-up demo data">

</div>

> [!WARNING]
> **Unofficial.** Chigosapp is not made or endorsed by WhatsApp or Meta. Unofficial clients are
> against WhatsApp's Terms of Service and an account that uses one can be suspended. Use it at your
> own risk. Messages stay end-to-end encrypted: the Signal keys live on this computer only.

Chigosapp draws its window with [egui](https://github.com/emilk/egui) and talks to WhatsApp as a
linked device through the multi-device protocol of
[whatsapp-rust](https://github.com/oxidezap/whatsapp-rust).

## Highlights

|  |  |
|---|---|
| **Native and light** | egui on OpenGL, no browser engine: one process with about an eleventh of the WhatsApp app's memory. |
| **Your chats right away** | History syncs into a local store, so the next start opens on your chats before it connects. |
| **Calls and screen sharing** | Voice and video calls, one to one and in groups, with per-person volume and screen sharing. |
| **Voice notes with transcripts** | Record with a live waveform; transcripts are made on your computer by whisper.cpp, nothing is uploaded. |
| **More than chats** | Statuses, channels, communities, business tools, lists, starred messages, media of every chat, an app lock and nine languages. |

## Next to the WhatsApp app

Measured on one Windows 11 PC on 2026-12-13:

**11× less memory and 4.5× less disk space than the WhatsApp app.**

|  | Chigosapp | WhatsApp app | Chigosapp uses |
|---|---:|---:|---:|
| Memory | **146 MB** | 1,646 MB | **11× less** (−91%) |
| Size on disk | **49 MB** | 219 MB | **4.5× less** (−78%) |
| Processes | **1** | 9 | **9× fewer** (−89%) |
| Threads | **20** | 346 | **17× fewer** (−94%) |

Memory is the private memory summed over each app's processes: Chigosapp after an hour and a half
open with a linked account and its whole history, the WhatsApp app (WhatsApp Desktop 2.2647.101.0,
which runs on WebView2) after seven and a half hours. Size on disk compares `chigosapp.exe`, which
carries the speech-to-text engine (its 190 MB model downloads only if you turn transcripts on), with
WhatsApp's package folder, not counting the WebView2 runtime it also needs.

## Screenshots

<table>
  <tr>
    <td><img src="docs/screenshots/calls.png" alt="A video call in a small card over the chat, with mute, camera, screen sharing and hang-up buttons"></td>
    <td><img src="docs/screenshots/transcripts.png" alt="Voice messages in a chat, one with its transcript underneath"></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/channels.png" alt="A followed channel's updates with reaction counts and poll results"></td>
    <td><img src="docs/screenshots/business.png" alt="Business tools with the catalog open: six products with prices, one out of stock"></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/status.png" alt="The status viewer showing a photo with its caption, a reply box and quick reactions"></td>
    <td><img src="docs/screenshots/settings.png" alt="The Settings section"></td>
  </tr>
</table>

## Download

Get the file for your system from the
[latest release](https://github.com/Emanuel250YT/chigosapp/releases/latest):

| System | File |
| --- | --- |
| Windows 10 or 11, 64-bit | `Chigosapp-<version>-windows-x64.zip` |
| macOS 11 or later, Apple Silicon | `Chigosapp-<version>-macos-arm64.zip` |
| macOS 11 or later, Intel | `Chigosapp-<version>-macos-x64.zip` |
| Linux x86_64, glibc 2.35 or newer | `Chigosapp-<version>-linux-x64.tar.gz` |

1. Open it:
   - **Windows:** extract the zip and run `chigosapp.exe`. The executable is not signed, so
     Windows SmartScreen may warn you: choose **More info**, then **Run anyway**.
   - **macOS:** move `Chigosapp.app` to Applications. It is not signed with an Apple Developer
     ID: the first time, open it, then choose **Open Anyway** in System Settings > Privacy &
     Security.
   - **Linux:** extract it and run `./chigosapp`; its `README.txt` says how to add it to the
     applications menu.
2. On your phone, open WhatsApp, go to **Settings > Linked devices > Link a device** and scan the
   QR code, or choose to link with your phone number and type the code Chigosapp shows.

On Windows the Visual C++ runtime is in the zip, so nothing else has to be installed. Everything
is kept in `%LOCALAPPDATA%\Chigosapp`; closing the window keeps Chigosapp in
the notification area.

On Windows Chigosapp updates itself: it checks the GitHub releases, downloads a newer version and
installs it only if it carries a valid ed25519 signature by the release key built into Chigosapp.
The folder has to be writable, so keep it out of `Program Files`. On Linux and macOS, download
new versions from the releases page.

## Linux and macOS

Chigosapp also builds and runs on Linux (x86_64, Wayland and X11) and macOS (Apple Silicon and
Intel). Each release has a download for them (see [Download](#download)), or [build it from
source](#build-from-source); it does not update itself there. Windows stays the main platform; what
needs Windows' own media, PDF or location services falls back as this table says.

| | Linux | macOS |
| --- | --- | --- |
| Linking, chats, messages, photos, files, stickers, statuses, channels | Yes | Yes |
| Voice messages (recording and playing), transcripts with whisper.cpp | Yes | Yes |
| Audio files (MP3, AAC/M4A, WAV) played in the chat | Yes (symphonia) | Yes (symphonia) |
| Voice calls, one to one and in groups | Yes | Yes |
| Camera, screen sharing and the other side's video in calls | No: voice only, the buttons say why | No: voice only, the buttons say why |
| Videos, GIFs and PDFs inside the app | "Open in another app" (`xdg-open`) | "Open in another app" (`open`) |
| Opening a downloaded file | Only when its first bytes match its name's kind (a script named `.pdf` is not opened); otherwise its folder opens | Marked as downloaded (`com.apple.quarantine`), as browsers do, so Gatekeeper checks it |
| Sending a video or a moving GIF | Sent as a file | Sent as a file |
| Notifications | The desktop's notifications (D-Bus); a click opens the chat | Notification Center; a click does nothing |
| Icon that keeps it running when the window closes | On X11, where the panel shows StatusNotifierItem icons (KDE Plasma, or GNOME with the AppIndicator extension, among others). On Wayland, or without such a panel, closing the window quits | Menu bar icon |
| Unread count on the app's icon | No | Dock badge |
| Start at sign-in | XDG autostart entry (`~/.config/autostart/chigosapp.desktop`) | Launch agent (`~/Library/LaunchAgents/ar.dev.chigosapp.plist`) |
| Sending your location | A pasted map link or coordinates; the position is not looked up | A pasted map link or coordinates; the position is not looked up |
| Interface language | The system's locale | The system's preferred languages |
| Fonts | The system's sans-serif, monospace and color emoji fonts found through fontconfig (Noto Color Emoji draws in color) | San Francisco, Menlo and Apple Color Emoji |

Icons are [Fluent UI System Icons](https://github.com/microsoft/fluentui-system-icons) built into
the program (`assets/fonts/icons.ttf`), at the code points of Windows' Segoe Fluent Icons. CI runs clippy and the
tests on macOS; the app itself has not been tried on a Mac yet.

## Features


- Linking as a companion device with a QR code or with a phone number and an 8-character code.
- History sync: chats, names, unread counts, pins, mutes and archives arrive from the phone and are
  kept in a local SQLite store, so the next launch opens on your chats before it connects.
- Text with WhatsApp formatting (`*bold*`, `_italic_`, `~strike~`, ` ```mono``` `, `` `code` ``, `> ` quotes,
  `* ` / `- ` bullets and `1. ` numbered lists) and clickable links. The composer shows the formatting while you
  type; Ctrl+B, Ctrl+I, Ctrl+Shift+X and Ctrl+Shift+M (or a right-click) format the selection.
- Communities without a picture of their own show their busiest group's picture (right-click the folder to pick
  another group).
- The chat list's header has "New chat" and a ⋮ menu (new group, starred messages, select chats, lists, business
  tools, app lock, log out). Typing your name, your number, "me" or "yo" (in the interface's language) in the
  chat list's search or in "New chat" offers your own chat, to send yourself messages and notes, even before
  you ever wrote to it. "New chat" searches your contacts by name or number (with a dial pad), looks up any
  phone number or @username on WhatsApp, and starts new groups (members, name, icon, disappearing messages), new
  communities (name, description, icon, existing groups you admin) and new contacts (saved to your WhatsApp account
  and, when you leave "Sync contact to phone" on, to your phone's contacts). Nothing is created or saved until you
  press its button.
- Out of their folder (searching, filters) a community's groups show the community's name above theirs and its
  picture behind theirs. The filter chips are All, Unread, Favorites, Groups and your lists, with "▾" for every list
  and a new one. Archived chats have their own page with a back arrow.
- "Select chats" ticks chats and acts on them together: archive, mark read or unread, mute, pin (up to three) and
  delete (after a question; groups you are still in stay). "Mark as unread" is in the right-click menu too.
- The Communities section lists each community with its announcements group and two of its groups (last message,
  time, unread count, mention and mute marks); "See all" lists every group, and groups you are not in can be joined
  with their "Join" button (or asked for, when the community approves new members).
- With no chat open, the right side offers "Send document" (pick a chat, then files), "Add contact" and "Invite a
  friend" (an invitation with WhatsApp's download link, copied to the clipboard).
- Replies (quotes), reactions, edits and deletions, in both directions. A reply quotes the message as it reads
  now, edited or not. Your own texts and photo or video captions can be edited for 15 minutes after sending: "Edit"
  in the message's right-click menu, or Up arrow in an empty message box for your last one; the box shows what you
  are editing, Enter saves and Esc cancels. "Delete" asks "Delete for me" or "Delete for everyone": the second one
  works for two days on your own messages and, in groups you admin, on the members' messages.
- "Reply privately" on someone's message in a group opens their own chat with it quoted.
- A click on a quote goes to the message it answers. A chat opens where you left it until you have seen its
  newest message, and a button at the bottom right goes there, with how many are unread.
- Mentions: `@` in a group opens a list of its members that narrows as you type; arrows, Enter, Tab or a click
  pick one.
- What the phone does to a chat happens here too: deleting or clearing it, muting it (or its whole community), and
  locking it, which keeps it out of every list, search and notification on this computer.
- Photos (downloaded automatically, in HD when they were sent so, viewer with "Save as"), videos (round video notes too), voice
  notes, audio, documents, stickers, locations, contacts and polls (every poll version). Comments on
  a community announcement show as replies to it; events, group invitations, sticker packs and what
  businesses and AI chats send show as text; an album's photos show one by one.
- Group notices, in history and live: who joined, left, was added, removed or made admin, name,
  description and setting changes, pinned messages, and recent messages an admin shared with new
  members.
- Photos and stickers stay downloaded like on the phone: each one is fetched in the background as it
  arrives, in every chat (yours sent from the phone too), and a pass two minutes after connecting
  fetches those of the last 30 days that are not on disk yet, newest first. Two downloads run at a
  time; these never ask your phone for expired media, and the pass pauses and gives up quietly when
  downloads keep failing. Nothing deletes them.
- Downloads are named by a hash of their chat and message id, so a message in one chat can never
  stand in for another's file; files older versions named by the id alone are used only when their
  SHA-256 is the message's. Photos and stickers from others decode under fixed limits (16384 px a
  side, 256 MiB): a bigger one fails that one download and is counted in the log.
- View-once messages: WhatsApp gives their media to the phone only, so a received one shows as
  "View once message" (or photo, video, voice message when known) with "Open it on your phone", in
  the chat, the chat list and unread counts. Their media is never shown, downloaded, kept, searched or
  listed in the info panel. Photos and videos waiting to be sent have a "1" to send them view once
  (without a preview, as WhatsApp does); ours show as "View once photo" or "video", and "Opened" once
  played.
- Old media whose download link expired is asked from your phone again, as WhatsApp's own clients
  do; the new link is kept with the message. Stickers your phone no longer has leave the stickers
  tab for three days, then are tried again.
- Documents open inside the app: PDFs page by page with Windows' own renderer (zoom with Ctrl +
  wheel, the bar's buttons or Ctrl + plus/minus, fit width, a page counter), text and source files
  as selectable text, videos, songs and recordings sent as files playing in the viewer (with the
  voice messages' speeds; a song's row in the chat has its own play button too), pictures shown,
  and a card with "Open in another app", "Show in folder" and "Save as…" for everything else. A
  document's bubble shows its first page (the picture the sender's phone made, then the PDF's own
  first page once downloaded) and its page count. Programs and scripts never open from the app;
  they are shown in their folder.
- Sending text, replies, reactions and files (photos are sent as photos, everything else as a document).
  Drop files on the window to send them.
- The paperclip's menu: documents (pictures and videos too, sent untouched), photos and videos
  (MP4s in H.264 go as playable videos with their length and a thumbnail; other videos go as
  documents), contacts (one or several cards from the people you have a number for) and a location
  (where Windows location services say you are, or a pasted Google Maps link or "lat, long"; no
  maps or address lookups leave the computer).
- The smiley button opens emoji, GIFs and stickers above the message box. Emoji: every one the
  Windows emoji font draws, in WhatsApp's groups with a bar to jump between them, the ones you used
  last (kept in the data folder), a skin tone choice and English search by name and keywords; a
  click puts the emoji at the cursor. Country flags show as their two letters (the Windows emoji
  font has no flags) and arrive as flags. GIFs: every GIF seen in any chat, newest first and each
  file once, playing as they scroll into view; a click uploads the file again and sends it as a
  GIF, and "From file…" sends a .gif or an H.264 .mp4. A moving .gif picked as a photo, dropped or
  pasted also goes as a GIF (a still one goes as a photo): Media Foundation's H.264 encoder turns
  it into the silent MP4 WhatsApp sends (at most 640 px on the long side and 60 s, each frame
  keeping its delay on a steady frame rate). There is no web GIF search: Giphy and Tenor both need
  an API key. Messages of one to three emoji are drawn big.
- Stickers (the smiley panel's third tab): your favorites (synced with the phone both ways), the stickers
  sent and received lately and the ones made here; a click sends one (its file is uploaded again,
  never forwarded). The sticker maker turns a picture or a GIF (opened or pasted) into a 512×512
  WebP, fit or filled, with an optional meme caption at the top or the bottom and an optional
  sound (a clip of up to 10 seconds from an MP3, M4A, WAV or Ogg file). Sound stickers show a
  speaker, crossed out while silent and green while it plays; a click plays the sound once.
  Stickers move whenever their file is animated, whatever the message says, and WhatsApp's vector
  stickers (Lottie, `.was`) are drawn frame by frame on the CPU with velato and vello_cpu, after
  checking their size, length and how many shapes a frame draws.
- Voice messages: with nothing typed, the microphone next to the message box records one from
  Windows' default microphone (the chat sees "recording audio…"), with the time and the live
  levels; the bin throws it away (so does leaving the chat), the arrow or Enter sends it as
  WhatsApp's phones do (Ogg Opus, with its length and waveform). A recording under a second is not
  sent; one stops at 30 minutes.
- Audio messages are a single player card: the play button, a waveform (the one the sender's phone
  drew, or worked out once from the downloaded file and kept) that shows what played and seeks with
  a click or a drag, and the length or the time played. Once one plays, a pill under its button
  switches the speed between 1×, 1.5× and 2× (sped up without raising the voice's pitch); the speed
  stays for the next ones. Playing a received voice message tells the sender it was played (the
  blue microphone on the phone), and a microphone beside the button shows it: green while a
  received one is unplayed, blue once played. It goes on playing when you leave its chat, in a bar
  at the top of the window with the same controls; a click on the name goes back to the message.
- Transcripts of voice messages and audio, made on this computer only: "Transcribe" under the
  player (or in the message's menu) runs [whisper.cpp](https://github.com/ggml-org/whisper.cpp)
  locally; the audio never leaves the computer. The first time asks before downloading the speech
  model (whisper's multilingual "small", 190 MB, from Hugging Face; checked against its SHA-256 and
  kept in `models\`). The language is detected (Spanish, English and many more), the transcript is
  kept with the message and shows under the player, selectable; "Copy transcript" is in the menu.
  About 13 s for 10 s of speech on an 8-core Ryzen; it needs a processor with AVX2.
- Delivery ticks, read receipts, "typing…", online and last seen.
- Profile pictures, group subjects, saved contact names.
- Voice and video calls, direct and in groups: the webcam with a self-preview, screen sharing, a
  volume per person.
- The Calls section (the rail's phone): the call history, newest first, from the phone's call log
  (app-state sync and history sync) and the calls made and taken here; the phone's record of a call
  wins over ours. Each row shows the picture, the name (red when missed, with a count when the same
  call repeats in a row), an arrow for incoming or outgoing, voice or video, the time, and a button
  that calls back; a click opens the call's info (every call with that chat, its length or how it
  ended) and a right-click calls, opens the chat or deletes the call from the history (here only;
  the phone keeps its log). Favorites sit above with voice and video buttons. The search finds
  contacts and groups by name or number, offers to call a typed number, and looks up an
  `@username`. The rail's Calls button counts missed calls not yet seen. With nothing open the right
  side offers: Start call (up to 31 people, more than one makes a group call), New call link (voice
  or video, copied or sent to a chat), Call a number (a dial pad that checks the number is on
  WhatsApp before calling or messaging it) and Schedule call (a chat, a title, a day and time and
  voice or video, sent as WhatsApp's scheduled-call event with a link to join). Scheduled calls
  others send show in the chat with their time and link.
- Contact and group info (click the chat's name): the full number, About or description, members
  with their admins, and the chat's media, docs and links. Click the picture to see it full size.
  Media, docs and links each have a search field (captions and senders, file names, addresses and
  titles), sit under month headers and load more as you scroll. Every item has a picture: the
  thumbnail the phone sent, else the downloaded photo, a video's frame or a PDF's first page, else
  a badge in the file type's color (links show the preview the sender's phone made, or the site's
  letter; no address is ever fetched).
- Search inside a chat: the magnifier in the chat's header or Ctrl+F. It finds text, captions,
  file, contact and place names, poll questions and link titles, ignoring case and accents
  ("cancion" finds "Canción"); a result shows its message in the chat. Esc closes it.
- Links come with the preview the sender's phone attached: picture, title and site. A link opens
  in the browser with a click or with the mouse wheel (the middle button), as in browsers, and the
  pointer turns into a hand over links, buttons, menu entries and anything else a click opens.
- Your profile (click your picture above the chats): change your photo, name and About, and the
  interface's language.
- A contact with status updates up has a ring around their picture in the chat list, one segment
  per update, green while unseen and grey once seen; clicking the picture opens them.
- Status: the ring button above the chats (a green dot while updates wait) opens your contacts'
  status updates and the ones you posted from your phone, as "My status", "Recent updates" and
  "Viewed updates". Click one to watch it full window: photos for 5 seconds, videos to their end,
  texts on their colour; click the right or left half (or press the arrows) for the next or
  previous one, Space pauses, Esc closes. After someone's last update the next person's unseen
  ones follow. Only the update shown and the next one are downloaded. Updates are kept apart from
  the chats, disappear 24 hours after they were posted (their downloads too) and when their poster
  deletes them. Watching one sends the poster a view receipt, unless read receipts are off in your
  privacy settings.
- Communities: their groups sit inside one folder row in the chat list.
- Runs in the background: closing the window leaves Chigosapp in the notification area, still
  connected, with a dot on its icon while chats wait unread. Click the icon to bring the window
  back; its menu quits for real. Only one copy runs at a time: starting it again brings the
  running window back, and `--quit` closes the running copy once its session is saved.
- Right-click a chat in the list to archive it, mute it (8 hours, 1 week or always), pin it, mark it
  as read, clear its messages, delete it, or exit a group (a group is deleted once you have left it).
  A person's chat also has "Block" there. The open chat's title has the same menu, and so do a
  community's groups in Communities.
  Each change goes to your account, so the phone follows, and clearing or deleting asks first and
  also removes the chat's downloaded files. Chats cleared or deleted on the phone are emptied here too.
- Right-click a community to mute it: that mutes each of its groups you are in, as WhatsApp mutes
  groups one by one; a group joined later is muted too.
- Click someone in a group (their picture or name, a mention of them, or their row in the member
  list) for their menu: open their chat, call them, their info, and what the chat list offers for
  that chat, blocking included. Blocking asks first; the same menus unblock. In groups you admin
  the menu also removes them from the group, after a question (not the group's creator, and not from
  a community's announcements group, which would take them out of the whole community).
- Right-click a photo or video in the viewer, the Media section or a chat's info panel for its
  message's menu: show in chat, react, copy, save, forward, reply, pin, star, delete...
- Favorites and lists, like the phone's Lists: chips after All, Unread and Groups filter the chats
  by Favorites and by each list you made (they scroll sideways when there are many); "+" makes a
  list (a name and the chats in it, picked from all your chats), and a right-click on a list's chip
  edits or deletes it (Favorites: "Edit favorites"). A chat's right-click menu adds it to the
  favorites or takes it out, and "Add to list" ticks the lists it is in or starts a new one with it.
  Both live in the account's app state, so they sync with the phone both ways: lists are labels,
  their chats label associations, and favorites one ordered list of their own; the phone's lists
  made before this version are read from what the protocol library already keeps, and its favorites
  are fetched once by replaying their collection. Archived chats stay under Archived, as with the
  other filters.
- Pinned messages: a bar under the chat's header shows the pinned message (who sent it in a group),
  with a mark for each of up to three pins; a click shows the message in the chat and moves the bar
  to the next pin, and a right-click unpins it. A message's menu pins it for 24 hours, 7 days or 30
  days, or unpins it, for everyone, as the phone does. Pins arriving live and with history sync are
  kept apart from the messages, the newest change of each message winning; messages stored before
  this version are looked through once for pins. A pin runs out at its time (7 days when it names
  none, never more than 30), and a deleted message's pin goes with it. A change is dated by its
  sender's clock but never more than five minutes past the server's time for it, so nobody can date
  a pin ahead to outlast later unpins; what you pin or unpin here is the newest change when you make
  it.
- Business tools, for WhatsApp Business accounts (the briefcase on the rail shows once the account is
  known to be one: at each connection the app asks for its own business profile and verified name).
  The left side groups them as the official app does; a page opens on the right:
  - Business profile: cover photo and profile photo (changed or removed at once), the verified name,
    description, category, address with "Open in map" (a Google Maps search in the browser, opened
    only when clicked), business hours (hidden, always open, or per day: closed, open 24 hours, by
    appointment, or up to three ranges), email and two websites. It is read when the page opens;
    Save sends only the fields that changed (`update_profile`). The cover photo is uploaded to
    WhatsApp's media servers the way its own clients do (the library has no upload for it yet).
    Names, categories, the service area and the location notes change on the phone.
  - Catalog: your products in a grid with picture, name, price (sale price first), stock and
    hidden ones, filtered by collection, a page per product, "Send to a chat" (a product message
    with its picture, name and price) and "Copy link" (`wa.me/p/…`). Products are added and edited
    on the phone: the library cannot edit a catalog.
  - Orders: the order messages in your chats (found once among the stored messages, then only among
    new ones) with status, items, total and time; an order's page asks WhatsApp for its lines and
    totals and opens its chat. Order updates and payment requests are sent from the phone.
  - Quick replies: listed, added, edited and deleted, kept in step with the phone (app state, both
    ways; the ones made before this version are fetched once). Typing "/" in a chat shows the
    matching ones above the message box: arrows pick, Enter or a click puts the message in the box.
  - Lists open the list editor; Ads, Business broadcasts and the Business help center are Meta's
    own pages and open in the browser.
  - Order and product messages in chats show as text: the items, total and note, or the product's
    name, price and description.
- Channels, from the rail's megaphone: the channels you follow (picture, name, verified badge, the
  newest update and its time, unread count, muted ones marked), newest first, with a search box;
  "Find channels to follow" with suggestions (follower counts like "110K followers" and a "Follow"
  button); "Discover more" and "Create channel". A channel opens like a chat, its updates drawn
  as messages (text, photos and videos, which download like a chat's, polls with their tallies)
  with WhatsApp's reaction counts under them, kept live while it is open; a message's menu reacts
  (one reaction per update, taken back with a second click). Followers get "Mute" at the bottom,
  people not following a "Follow" button (a channel only looked at is forgotten when closed), and
  admins a box for text updates (photos and videos are posted from the phone: the protocol library
  cannot upload channel media). The header opens the channel info: picture, name, verified badge,
  followers, description, creation date, its link (copied with one click), follow, mute and
  unfollow (asked first). "Explore channels" lists WhatsApp's directory (Recommended, Most active,
  Popular, New) and searches it; a channel link pasted there, or in the left search box, opens
  that channel. "Create channel" takes a name, a description and a picture (cropped to a 640 px
  JPEG). The rail's Channels button carries a dot while followed, unmuted channels have unseen
  updates; channels stay out of the chat list, the Chats count and the taskbar badge, and their
  updates send no read receipts and do not flash the taskbar. Only reads go out on their own, and
  only when the section or a channel is opened (followed channels at most every five minutes);
  following, unfollowing, muting, reacting and creating go out only when you click for them.
- Starred messages: "Star" / "Unstar" in a message's menu stars it here and on the phone (app
  state), and a star goes in front of its time. Stars made on the phone arrive live, and history
  sync's are kept; the newest change of each message wins. "Starred messages" (the chats' menu, or
  a chat's info panel for that chat's only) lists them in place of the chat list, newest first, with
  who wrote each one, in which chat and when; a click shows the message in its chat, a right-click
  unstars it.
- Forwarding: "Forward" in a message's right-click menu sends texts, photos, videos, documents,
  voice messages and audio, stickers (with their sound), locations and contacts to up to five chats,
  marked forwarded as the phone does; files are uploaded again. View-once messages are never
  forwarded. Forwarded messages, received or sent, say "Forwarded" at their top, and "Forwarded
  many times" after a chain of five or more.
- Media of every chat (the rail's Media section): photos and videos, documents and links of all
  chats from the store, newest or oldest first, page by page, each tile saying who sent it (and a
  video's length). The search finds captions, file names, addresses and the names of chats and
  senders. A click opens a photo or video in the viewer, a document in the document viewer and a
  link in the browser; the right-click menu shows the message in its chat, selects it, and has all
  the message offers there. Select mode picks several to forward (each file uploaded again, marked
  forwarded, to up to five chats), save into a folder, or delete for you (here and on the phone,
  never for the others; messages deleted for you on the phone go here too). While it is open, older
  messages are sorted into media, documents and links in the background.
- The status viewer also has arrows at the window's sides to the previous and next person, a sound
  button for videos, the caption under the picture, and a menu to mute that person's updates (here
  and on the phone, both ways; muted people go to "Muted updates" and are skipped when the viewer
  moves on) or open their chat. Under someone else's status, "Type a reply…" (with an emoji button)
  answers it in their chat quoting it, and 😍 😂 😮 and the heart react to it, as WhatsApp does; a
  second click takes the reaction back. Nothing is sent but what you click.
- The taskbar button shows how many messages wait unread (not counting muted or archived chats),
  in a green badge like the phone's app icon.
- Updates itself from GitHub Releases: a minute after start and every six hours it looks for a
  newer version, downloads it in the background, checks the zip's SHA-256 and an ed25519
  signature of its `chigosapp.exe` by the release key built into the app, and installs it when
  the app quits. "Restart to update" (a card over the chat list, and your profile page, which
  also shows the version) installs it at once. Only `chigosapp.exe` is replaced, never leaving a
  second copy beside it; the request to GitHub carries a generic User-Agent and nothing else, and
  failures only reach the log. Builds from source (debug builds, or run from a Cargo `target`
  folder) never update themselves.
- The interface speaks English, Spanish, Portuguese (Brazil), French, German, Italian, Polish,
  Russian and Turkish. It starts in Windows' display language when it is one of those (else
  English), and "Language" on your profile page picks another one, applied at once and kept in
  `language.txt`. Messages are never translated. Group notices and chat previews are kept in no
  language and put into words when drawn, so a new language changes them too; the ones earlier
  versions kept in English are moved once when the store is opened.
- Windows clipboard keys everywhere: Ctrl+C/X/V, Shift+Delete, Ctrl+Insert, Shift+Insert. Drag
  over messages to select their text; Ctrl+V pastes the latest copy, so copied pictures and files
  become attachments and text goes into the message box. Ctrl+F searches the chats, or the open
  chat's messages.
- Settings (the gear on the rail, or Ctrl+,), with a search that finds a page by what is on it:
  - General: start with Windows (a `Chigosapp` value under
    `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` that starts it hidden in the
    notification area with `--hidden`, written or removed only when you turn the switch), what
    the window's close button does (keep running in the notification area, or quit), the
    language and the interface's size.
  - Account: security notifications (a notice in a chat when the contact's security code
    changes, off by default), where to ask for your account info (the phone), and the version
    with "Check for updates".
  - Privacy: last seen, online, profile photo, About, groups, read receipts and silencing unknown
    callers, read from WhatsApp when the page opens and changed only when you pick another
    choice; who sees your status (shown, changed on the phone); the default message timer for
    new chats; blocked contacts (unblock, or block one from your chats); the app lock.
  - App lock: a password you choose (at least 6 characters), kept only as a salted
    PBKDF2-HMAC-SHA256 (600,000 rounds) in `settings.json`. The window locks when it starts,
    after 1, 15 or 60 minutes without use (or never by itself), with Ctrl+L, and from the
    chats' menu; locked, it shows only the unlock screen, notifications name nobody, and five
    wrong passwords in a row make it wait 30 s. Turning it off or changing it asks for the
    current password; a forgotten one means logging out, which also removes the lock.
  - Chats: wallpapers (dark colours, doodles, dots, or a picture of yours, copied into the data
    folder), "Enter is send" (off: Ctrl+Enter sends), link previews (the account's setting,
    synced with the phone) and which photos and stickers download as they arrive.
  - Video and voice: the camera, microphone and speakers calls use (the microphone also records
    voice messages), with a microphone level meter and a camera preview that run only while
    their test is on.
  - Notifications: Windows notifications for messages, groups, reactions to your messages and
    incoming calls (ringing until answered), with or without the message's text and sounds.
  - Keyboard shortcuts, Help and feedback (WhatsApp's help center, contact page, privacy policy
    and terms, this project's page, licenses) and Log out.
- Windows notifications: shown under the AppUserModelID `Chigosapp.Desktop`, registered for your
  user only (`HKCU\Software\Classes\AppUserModelId\Chigosapp.Desktop`, a name and the icon
  copied to `notification-icon.png`) the first time one is shown and removed when you log out.
  Muted, archived and locked chats never notify (a call from a locked one rings without saying who it
  is), nor anything while the window has the focus; a click brings the window back and opens the chat. Windows' Do not disturb and focus settings apply;
  during full-screen games and presentations they go straight to the notification center.
- Keyboard shortcuts as WhatsApp's: Ctrl+N new chat, Ctrl+Shift+] / Ctrl+Tab next chat, Ctrl+Shift+[ /
  Ctrl+Shift+Tab previous chat, Ctrl+E archive, Ctrl+Shift+M mute, Ctrl+Shift+U mark as unread,
  Ctrl+Backspace delete (asked first), Ctrl+P profile, Ctrl+, settings, Ctrl+L lock. Ctrl+Shift+M
  and Ctrl+Backspace are the message box's (monospace, delete a word) while something is typed
  in it.

## Build from source

You need Rust 1.95 or newer and CMake (calls build Opus with it, transcripts build whisper.cpp),
plus each system's C and C++ compiler:

- **Windows:** Visual Studio 2022 with the C++ tools.
- **Linux:** a C/C++ compiler, CMake, pkg-config and the ALSA headers. On Debian and Ubuntu:

  ```sh
  sudo apt install build-essential cmake pkg-config libasound2-dev
  ```

  Fedora: `sudo dnf install gcc-c++ cmake pkgconf-pkg-config alsa-lib-devel`; Arch:
  `sudo pacman -S base-devel cmake alsa-lib`. For color emoji install Noto Color Emoji
  (`fonts-noto-color-emoji` on Debian and Ubuntu).
- **macOS:** the Xcode Command Line Tools (`xcode-select --install`) and CMake
  (`brew install cmake`).

```sh
cargo run --release
```

Data lives in `%LOCALAPPDATA%\Chigosapp` on Windows, `$XDG_DATA_HOME/chigosapp` (usually
`~/.local/share/chigosapp`) on Linux and `~/Library/Application Support/Chigosapp` on macOS,
where it is readable only by you (the app checks that, and does not start without a home
folder): `session.db` holds the linked-device keys, `messages.db` the chats, `media\` the downloads, `stickers\` the stickers made here and the ones the stickers tab
downloaded, `update\` a verified new version waiting to be installed, `models\` the speech model
for transcripts (once you agree to download it), `zoom.txt` and `language.txt` the interface's size
and language, `settings.json` the Settings section's choices (and the app lock's salted hash),
`wallpaper-*` a copy of the wallpaper picture you picked, `notification-icon.png` the notifications'
icon, and `debug.log` the client's own log (states and errors, never message text or
transcripts; every ten minutes, and when the window hides or shows, a line with the memory it
uses: private bytes, working set, the Rust heap, SQLite, textures and how many messages, chats
and profile pictures it keeps, counts and sizes only). If the window stops answering for more
than 10 seconds, a watchdog thread notes it in `debug.log` (and whether the message store was
locked) and writes, once per run, `hang-<time>.dmp`: the stack of every thread (no heap) to open
with the build's `chigosapp.pdb` in a debugger. A stack can still hold pieces of what a thread
was handling, so share a dump only privately.

Logging out (the ⋮ menu next to "Chats") unlinks the device and deletes everything stored there.

### Flags

| Flag | What it does |
| --- | --- |
| `--demo` | Made-up chats in memory, no account and no network. `--demo-chat group\|docs\|voice\|media\|attach\|attach-view-once\|view-once\|call\|ring\|video\|video-ring\|profile\|group-info\|shared\|shared-docs\|shared-links\|search\|folders\|me\|photo\|attach-menu\|contact-picker\|location\|pdf\|pdf-broken\|textfile\|audiofile\|file\|formatting\|long-draft\|stickers\|sticker-maker\|emoji\|gifs\|status\|status-viewer\|chat-menu\|chat-delete\|chat-exit\|chat-block\|member-remove\|update\|update-settings\|update-downloading\|lists\|list\|list-editor\|pinned\|voice-record\|voice-group\|voice-transcript\|voice-model\|calls\|calls-start\|calls-link\|calls-dial\|calls-schedule\|calls-info\|calls-menu\|calls-search\|message-menu\|edit\|delete\|reply\|business\|business-profile\|business-hours\|business-catalog\|business-product\|business-share\|business-orders\|business-order\|business-quick-replies\|business-quick-reply-editor\|business-lists\|business-chat\|quick-reply-picker\|mention\|private-reply\|scrolled\|listening\|channels\|channel\|channel-info\|channel-admin\|channel-preview\|channels-explore\|channel-create\|channels-menu\|channel-unfollow\|new-chat\|new-chat-dial\|new-contact\|new-group\|new-group-details\|new-community\|new-community-groups\|chats-menu\|lists-menu\|select\|select-delete\|archived\|communities\|community-groups\|community-rows\|search-me\|home\|send-document\|starred\|starred-chat\|gallery\|gallery-docs\|gallery-links\|gallery-select\|gallery-forward\|gallery-search\|status-typing\|status-menu\|status-video\|status-muted` opens another chat (`voice`: a voice note paused part way; `attach`: files waiting to be sent; `view-once`: a chat with view-once messages, received and sent, one opened; `attach-view-once`: two pictures drawn at run time waiting in that chat, one with its "1" on; `call`: a group call going on; `ring`: a call ringing; `video`: a video call with drawn pictures, no camera used; `video-ring`: a video call ringing; `profile` and `group-info`: the info panel; `shared`: its media; `shared-docs`: a group's documents; `shared-links`: links searched for "costa"; `search`: the chat searched for "cancion", the newest result shown; `folders`: a community open in the chat list; `attach-menu`: the paperclip's menu; `contact-picker`: two contacts picked to send; `location`: the location dialog at a made-up position, Windows is never asked; `me`: your profile settings; `photo`: a profile photo full size; `pdf`: a PDF made at run time open in the document viewer; `pdf-broken`: a damaged PDF there; `textfile`: a text file there; `audiofile`: a recording sent as a file, playing there; `file`: a spreadsheet's card; `stickers`: the stickers tab with drawn favorites, recent stickers (one with a sound) and made ones, and a sound sticker in the chat; `sticker-maker`: the sticker maker with a drawn picture, a caption and a sound; `formatting`: a list, a quote and code in a message, and a formatted draft; `long-draft`: eight lines typed in the message box; `emoji`: the emoji panel searching "heart"; `gifs`: the GIF panel with made-up GIFs playing, converted from .gif at run time; `status`: the Status pane with made-up updates, some seen; `status-viewer`: the status viewer on a drawn photo with a caption, the second of three; `chat-menu`: a group's right-click menu in the chat list; `chat-delete`, `chat-exit` and `chat-block`: the question before deleting a chat, before exiting a group and before blocking someone; `member-remove`: the question before removing someone from a group; `update`: the "Update ready" card over the chat list; `update-settings`: the profile page with an update ready; `update-downloading`: the profile page while one downloads; `lists`: the Favorites filter, with two made-up lists among the chips; `list`: the "Work" list's chats; `list-editor`: the editor making a new list with two groups picked; `pinned`: the football group with two pinned messages in the bar; `voice-record`: a voice message being recorded, with made-up levels and no microphone; `voice-group`: voice messages in a group, received and ours (quoting one, read), and an audio file whose waveform comes from a file made at run time; `voice-transcript`: a transcript under a voice message and another one being made; `voice-model`: the question before the speech model is downloaded, which the demo never downloads; `calls`: the Calls section with made-up history and favorites, two missed calls unseen on the rail; `calls-start`: Start call with two people picked; `calls-link`: a made-up video call link, nothing is asked; `calls-dial`: the dial pad with a number found on WhatsApp; `calls-schedule`: a video call being scheduled in a group for tomorrow; `calls-info`: a contact's call info; `calls-menu`: a call's right-click menu; `calls-search`: the search finding a contact and a group; `message-menu`: the right-click menu of your last message in Ana's chat, with "Edit" and "Delete"; `edit`: the message box editing it, a new time typed; `delete`: the question before deleting it, with "Delete for everyone"; `reply`: the message box replying to Ana's last text; `business`: the business tools of a made-up coffee shop with no page open; `business-profile`: its profile with a drawn cover photo; `business-hours`: its hours being edited, Sunday changed so Save shows; `business-catalog`: six products with drawn pictures in two collections; `business-product`: a product's page; `business-share`: sending a product to a chat; `business-orders`: three orders; `business-order`: an order's lines and totals; `business-quick-replies` and `business-quick-reply-editor`: the quick replies and the editor; `business-lists`: the lists; `business-chat`: an order and a product message in a chat; `quick-reply-picker`: "/" typed in a chat, with the quick replies above the box; `mention`: "@" typed in the football group, with its members above the box; `private-reply`: a group's message quoted in its author's chat; `scrolled`: a long chat opened again where it was left, with unread messages under it; `listening`: a voice message in the bar at the top, its chat left; `channels`: the Channels section with made-up followed channels and suggestions, nothing open; `channel`: a followed channel's updates with reaction counts and poll tallies; `channel-info`: its info panel; `channel-admin`: a channel of our own, with the update box; `channel-preview`: a suggested channel looked at before following; `channels-explore`: the channel directory; `channel-create`: the creation form filled in; `channels-menu`: the "+" menu; `channel-unfollow`: the question before unfollowing; `new-chat`: the new chat page with your contacts; `new-chat-dial`: its dial pad with a made-up number that is not on WhatsApp; `new-contact`: the new contact form filled in; `new-group` and `new-group-details`: a new group's members and its name and settings; `new-community` and `new-community-groups`: a new community's name and description and the groups picked for it; `chats-menu`: the ⋮ menu open; `lists-menu`: the "▾" chip's lists; `select` and `select-delete`: three chats ticked, and the question before deleting them; `archived`: the archived chats' page; `communities`: the Communities section with a mention mark; `community-groups`: every group of the community, made-up ones to join among them; `community-rows`: a search listing the community's groups with its name and picture; `search-me`: the chat list searched for "yo", offering your own chat; `home`: the right side with no chat open; `send-document`: its chat picker; `settings`: the Settings list; `settings-general\|account\|privacy\|chats\|media\|notifications\|shortcuts\|help`: that page; `settings-search`: the list searched for "notif"; `settings-sync`: the list while history syncs; `settings-lock-setup`: the app lock's password form; `settings-lock-on`: Privacy's end with the lock on; `settings-block`: Privacy's end with the contact picker for blocking open; `wallpaper`: a chat over the doodles wallpaper; `lock` and `lock-wrong`: the unlock screen, and after a wrong password. The demo writes no settings, registry values or notifications, and opens no camera or microphone; `starred`: four starred messages of three chats in the "Starred messages" list; `starred-chat`: Ana's starred messages only; `gallery`, `gallery-docs`, `gallery-links`: the Media section on each tab; `gallery-select`: select mode with two photos picked; `gallery-forward`: the forward dialog for them; `gallery-search`: the media searched for "ana"; `status-typing`: the status viewer with a reply typed; `status-menu`: the viewer's menu open; `status-video`: the viewer on a video status, with its sound button; `status-muted`: the Status pane with one person's updates muted; `voice-record`: a voice message being recorded, with made-up levels and no microphone; `voice-group`: voice messages in a group, received and ours (quoting one, read), and an audio file whose waveform comes from a file made at run time; `voice-transcript`: a transcript under a voice message and another one being made; `voice-model`: the question before the speech model is downloaded, which the demo never downloads). |
| `--demo-viewer [video\|gif\|photo]` | With `--demo`: opens that message of the open chat in the viewer (videos start muted). |
| `--demo-login [splash\|waiting\|phone\|language]` | The link screen with a fake QR code; `splash` the start-up screen (the logo alone), `waiting` the link screen before its code comes, `phone` linking by phone number with a code shown, `language` the language menu at the top right open. |
| `--screenshot <file.png>` | Saves the window after 3 s and exits. |
| `--no-focus` | Opens the window without taking focus (also when it comes back from the notification area). |
| `--hidden` | Starts in the notification area without showing the window (what the "Start Chigosapp when Windows starts" switch, or "when you sign in" elsewhere, runs); without the icon, the window shows anyway. |
| `--quit` | Asks the running copy to quit and waits until it has (exit code 1 if it did not within 45 s). With `--demo`, the demo's copy. |
| `--sign-release <zip>` | The release workflow's step: signs the `chigosapp.exe` inside the zip (it must be this very build) with the seed in `CHIGOSAPP_SIGNING_KEY`, refusing any key but the one built in, and writes `<zip>.sig`. |
| `--apply-update <exe> <pid> [--start]` | Internal: the update helper, run from the update folder. Waits for process `<pid>` to exit, puts itself in place of `<exe>`, and starts it with `--after-update` when asked. Every earlier version starts the next version's helper this way, so these arguments must not change. |
| `--probe-qr` | Opens a throwaway session and waits for WhatsApp's first QR code: checks the connection without linking anything. |

In demo runs, `CHIGOSAPP_DEMO_MEDIA=<folder>` gives the media chat real files (`gif.mp4`,
`video.mp4`, `sticker.webp`, `photo.jpg`, plus `photo.preview.png` for the bubble); without it the
bubbles show their thumbnails. `CHIGOSAPP_DEMO_SEARCH=<text>` types another emoji search in the
`emoji` scene (empty for the whole grid). `CHIGOSAPP_MEMORY_EVERY=<seconds>` writes the memory
line that often instead of every ten minutes. `CHIGOSAPP_PLAYER_STATS=1` prints frames decoded,
dropped and shown and sound frames played when a player closes. The demo runs in English;
`CHIGOSAPP_LANG=<code>` (`es`, `pt-BR`, `fr`, `de`, `it`, `pl`, `ru`, `tr`) starts it, or the app, in
another language, without saving it.

## Layout

| File | Role |
| --- | --- |
| `src/session.rs` | Runs the protocol client, stores what arrives, turns commands from the window into requests. |
| `src/db.rs` | The message store (SQLite, WAL): chats, messages with their decrypted protocol bytes, reactions, names, LID-to-number aliases, and each message's text folded for searching. |
| `src/search.rs`, `src/ui/search.rs` | Searching a chat: folding case and accents, what a message is found by, snippets, and the search panel. |
| `src/thumbs.rs` | Pictures for lists made from downloaded files (a video's frame, a PDF's first page), on their own thread. |
| `src/convert.rs`, `src/convert/legacy.rs` | Protocol messages into what the window draws; group notices as kept texts, and the English ones earlier versions kept read back into them. |
| `src/i18n.rs`, `src/i18n/composed.rs`, `src/i18n/said.rs`, `locales/` | The interface's languages: `t!("English text")` and `tn!` for plurals, one JSON file of English to translation per language built into the program, Windows' language and the one picked, dates in words; texts kept in no language (`say!`), with the English of each phrase as its key, and "you" where a notice names us; errors in the app's own words (`said!`), English in the log and translated in the window. |
| `src/app.rs` | State between frames and the event pump. |
| `src/images.rs` | Pictures drawn with egui's `Image`: decoded at the size they are drawn, kept only as a texture once uploaded, and let go after 20 s unused. |
| `src/memory.rs` | The memory line in `debug.log` (the process's private bytes, the counted Rust heap, SQLite, textures, what the window keeps) and handing memory back when the window hides. |
| `src/ui.rs`, `src/ui/chat.rs` | The link screen, the chat list and the chat. |
| `src/profile.rs`, `src/ui/profile.rs` | The contact and group info panel: what WhatsApp answers, and the chat's media, docs and links from the store, page by page and searchable. |
| `src/ui/me.rs`, `src/ui/photo.rs` | Your profile's settings and the interface's language, and profile photos full size. |
| `src/ui/chat_menu.rs`, `src/session/chat_actions.rs`, `src/db/chats.rs` | The chat list's right-click menu and its questions; the actions on the wire (app state, so the phone follows) and leaving groups; clearing and deleting chats in the store, which groups were left, and the JID the phone names each chat by. |
| `src/ui/chats_header.rs`, `src/ui/select.rs` | The chat list's header (new chat button and ⋮ menu) and the archived chats' header and note; select mode, its bar of bulk actions and the question before deleting chats. |
| `src/ui/new_chat.rs`, `src/ui/new_group.rs`, `src/session/groups_create.rs` | The pages that replace the chat list for a moment: new chat (contacts, dial pad, number and @username lookups), new contact, new group, new community and adding groups to one; and on the wire, the lookups, creating groups and communities, linking and joining groups and saving contacts. |
| `src/ui/communities.rs` | The Communities section: each community with its announcements and groups, every group of one with "Join", and "Create communities" on the right. |
| `src/ui/start.rs` | The right side with no chat open: "Send document", "Add contact" and "Invite a friend". |
| `src/lists.rs`, `src/ui/lists.rs` | Favorites and chat lists: what a list is and which are shown, their order, ids for new ones, the commands and the editor's changes; the filter chips, the list editor, the question before deleting a list and the chat menu's entries. |
| `src/db/lists.rs`, `src/session/lists.rs` | The lists store (definitions, the chats in each by the JID the phone names them by, the ordered favorites) and lists on the wire: label and favorites events, the library's own copy read at each connection, the one-time favorites replay, and changes sent as app-state mutations. |
| `src/business.rs`, `src/ui/business.rs`, `src/ui/business/` | Business tools: whether the account is a business one, the profile as its page edits it (hours, the changed fields Save sends), prices, products and orders as the pages show them, quick replies and the "/" matches, the commands and their answers; the section's left side, the profile, catalog, orders, quick replies and lists pages, their dialogs and the quick replies above the message box. |
| `src/db/business.rs`, `src/session/business.rs`, `src/demo/business.rs` | The business store (the account's kind, quick replies with the newest change winning, which stored messages are orders) and business tools on the wire: the account check at each connection, the profile's raw `w:biz` query, `update_profile`, the cover photo's upload, the catalog and its pictures, product messages, `get_order`, quick replies to and from the phone and their one-time replay; the demo's made-up business. |
| `src/channels.rs`, `src/ui/channels.rs` | Channels: what a channel is, follower counts and channel links, the section's state and what the window does with the session's answers; the left pane, "Discover channels", "Explore channels", "Create channel", the channel info panel, the footer instead of the composer, and reaction counts and poll tallies under updates. |
| `src/db/channels.rs`, `src/session/channels.rs` | The channels store (followed and seen channels; each update's server id, reaction counts, poll tallies and our reaction; the updates themselves are the channel chat's messages) and channels on the wire: followed list, history, live counts, the directory (MEX queries), follow, unfollow, mute, react, create and links. |
| `src/pins.rs`, `src/ui/pins.rs` | Pinned messages: reading `pinInChatMessage` (and history sync's pin records), the durations, the open chat's pins; the bar under the header and "Pin" / "Unpin" in a message's menu. |
| `src/db/pins.rs`, `src/session/pins.rs` | The pins store (newest change per message, expiry, the one-time look through stored messages) and pins on the wire: live and history pins, and pinning or unpinning with the library's `pin_message`. |
| `src/starred.rs`, `src/ui/starred.rs`, `src/db/starred.rs` | Starred messages: the open chat's stars and the "Starred messages" list; "Star" / "Unstar", the star in a bubble's time and the list's pane; the stars store (newest change per message, history sync's, LID-filed chats found under their number). |
| `src/gallery.rs`, `src/ui/gallery.rs`, `src/db/gallery.rs` | The media of every chat: the tabs' lists, paging, search and order on a thread of its own that also sorts older messages, select mode, saving into a folder; the Media section and its delete dialog; the queries across chats and deleting for me in the store. |
| `src/session/message_actions.rs` | Starring (and the phone's stars), deleting for me (both ways), editing, deleting for everyone (as a group admin too) and forwarding on the wire. |
| `src/edits.rs`, `src/ui/edits.rs` | Editing and deleting: how long WhatsApp allows each, what an edit sends, the message box while it edits, Up arrow, and the delete dialog. |
| `src/session/status_actions.rs` | Replying to a status (quoting it in the poster's chat), reacting to one, and muting a person's status updates (both ways). |
| `src/badge.rs` | The unread count on the taskbar button (a Windows overlay icon), or on the Dock icon on macOS. |
| `src/status.rs`, `src/ui/status.rs` | Status updates: what one shows, the pane's sections and order, the viewer's place and timing, their downloads; the header button, the Status pane and the full-window viewer. |
| `src/db/status.rs`, `src/session/status.rs` | The statuses store (apart from the chats; expiry after 24 hours, deletions, LID posters filed under their number) and statuses on the wire: live and history sync, downloads and their recovery, view receipts. |
| `src/instance.rs`, `src/tray.rs` | One copy at a time (a named mutex and events for "show" and "quit" on Windows; a locked file and a Unix socket in `$XDG_RUNTIME_DIR/chigosapp` or the data folder elsewhere), and the notification-area icon. |
| `src/clipboard.rs` | Clipboard keys; Ctrl+V reads files, pictures and text from the latest copy. |
| `src/markup.rs` | WhatsApp text formatting and links. |
| `src/ui/formatting.rs` | The composer's formatting shortcuts, menu and live formatting. |
| `src/playback.rs`, `src/playback/` | Videos, GIFs and animated stickers: Media Foundation decoding, sound through `cpal`, frame pacing; a video's length, size and thumbnail before it is sent; vector (Lottie) stickers drawn with velato and vello_cpu; voice messages sped up without changing their pitch (WSOLA). |
| `src/ui/player.rs` | The viewer's play, seek and volume controls. |
| `src/ui/attach.rs` | The paperclip's menu and its contact and location dialogs. |
| `src/ui/expressions.rs`, `src/emoji.rs`, `src/ui/stickers.rs` | The emoji, GIF and sticker panel: emoji groups, search and recent ones, and the GIFs seen in your chats. |
| `src/playback/transcode.rs` | GIF files into the silent H.264 MP4s WhatsApp sends as GIFs (Media Foundation's Sink Writer). |
| `src/share.rs` | Contact cards (vCards) and locations to send, and reading map links and coordinates. |
| `src/stickers.rs`, `src/stickers/` | Stickers to send: file hashes, the sticker and sound-sticker messages, favorites' app-state values; the maker's 512×512 framing, meme captions, lossy WebP fitted to 100 KB (500 KB animated) with the sticker-pack EXIF, and Ogg Opus sounds. |
| `src/db/stickers.rs`, `src/session/stickers.rs` | The stickers store (favorites, recent, made here, the last few messages each was seen in, which are unavailable) and stickers on the wire: sending, favorites to and from the phone, downloads and their recovery through those messages. |
| `src/session/reupload.rs` | Expired media: asking the phone to upload it again, storing the new path, downloading once more, and summing up the outcomes in the log. |
| `src/session/autodownload.rs` | Photos and stickers kept on disk: the two-at-a-time queue for those arriving, the pass over the last 30 days, CDN only. |
| `src/view_once.rs` | View-once messages: telling them apart, what the store keeps of them (never their media), the stub received ones become, and the shape ours are sent in. |
| `src/ui/stickers.rs` | The stickers tab, the sticker maker and sound stickers in chats. |
| `src/update.rs`, `src/update/` | Updates: the check every six hours and its state, GitHub Releases (`github.rs`, a generic User-Agent, a fallback through the release page when the API is rate limited), the zip reader (`zip.rs`), signatures and `--sign-release` (`sign.rs`, the public release key), the update folder (`stage.rs`) and the helper that swaps the executable once the app has quit (`swap.rs`). |
| `src/ui/updates.rs` | The version and update state on the profile page, and the "Update ready" card. |
| `src/settings.rs`, `src/settings/registry.rs` | The Settings section's choices in `settings.json` (read once, written when one changes; never in the demo or tests), the devices calls use, starting with Windows, and small HKCU registry helpers. |
| `src/ui/settings.rs`, `src/ui/settings/` | The Settings section: the list and its search, each page, the switches and dropdowns they share, the wallpapers drawn behind the chat, and the app lock's form and unlock screen. |
| `src/session/settings.rs` | Settings on the wire: privacy values, the status audience, the default timer (asked through usync), blocked contacts, link previews, marking a chat unread, security code notices and reactions for notifications. |
| `src/app_lock.rs` | The app lock: the salted PBKDF2 hash, checking a password on its own thread, waiting after wrong ones, locking after time without use. |
| `src/notify.rs`, `src/notify/desktop.rs` | Windows notifications: the toast XML, the AppUserModelID registration, which messages, reactions and calls notify, and clicks that open the chat; the same notifications over D-Bus on Linux and through Notification Center on macOS. |
| `src/shortcuts.rs` | The window's keyboard shortcuts and their list. |
| `src/locate.rs` | Where this computer is, from Windows location services. |
| `src/system_fonts.rs`, `assets/fonts/` | The system's text and emoji fonts on Linux (fontconfig) and macOS, and the built-in icon font with the script that makes it from Fluent UI System Icons (`build_icons.py`). |
| `src/voice_note.rs`, `src/voice_note/`, `src/ui/voice.rs` | Voice messages: recording from the microphone (through the calls' capture), waveforms from messages or files, the speech model's download and check, the transcription worker, and the composer's microphone, recording bar, player card and model question. |
| `src/voice_note/whisper.rs`, `src/voice_note/whisper_shim.cpp`, `build/whisper.rs`, `third_party/whisper.cpp/` | Local speech recognition: whisper.cpp 1.8.3 (MIT, CPU only, trimmed to what the build uses) built with CMake as static libraries, and a small C shim so no bindings need generating. |
| `src/db/audio.rs`, `src/session/voice.rs` | What the store keeps of audio messages (waveforms worked out here, transcripts) and voice messages on the wire: encoding, upload, sending, "recording audio…". |
| `src/calls.rs`, `src/ui/calls.rs`, `src/ui/calls/panels.rs` | The Calls section: what a call in the history is and how runs of them fold into rows, the numbers, usernames and times typed, the window's state and its commands; the pane (favorites, history, search) and the panels on the right (start, link, dial pad, schedule, call info). |
| `src/db/calls.rs`, `src/session/calls.rs` | The call history store (the phone's record wins, deletions stay, seen marks) and calls on the wire: the call log from app-state and history sync, calls made and taken here filed when they end, call links, number checks, username lookups and scheduled calls. |
| `src/docview.rs`, `src/docview/`, `src/ui/docview.rs` | The document viewer: what kind a file is, PDF pages rendered by `Windows.Data.Pdf` on their own thread in tiles, text decoding, and the viewer over the chat, where videos, songs and pictures sent as files play or show. |
| `src/roster.rs`, `src/session/roster.rs` | A group's members and admins, asked for when someone's menu opens in it, who can be removed, and removing them on the wire. |
| `src/mentions.rs`, `src/ui/mentions.rs` | Mentions: who can be mentioned and in which order, how a mention is written and sent (by number or LID), and the list over the message box. |
| `src/reading.rs`, `src/ui/reading.rs` | Where each chat was left, the button to its newest message, and going to a quoted message. |
| `src/ui/listening.rs` | The bar an audio message plays in once its chat is left. |
| `src/copies.rs`, `src/db/copies.rs` | The HD copies photos and videos are sent with: telling them apart, finding the message each belongs to (by its link, or by its look for older ones), and their store. |
| `src/ui/forward.rs` | The forward dialog, from a message's menu or the Media section: picking up to five chats and sending. |
| `site/`, `docs/` | The website (GitHub Pages, `docs/` on `main`) in the app's nine languages: `site/page.html` (the English page), `site/locales/*.json` (one dictionary per language) and the measured numbers in `site/build.py`; `python site/build.py` writes `docs/index.html` and `docs/<language>/index.html`. |

## Releases

Releases publish themselves (`.github/workflows/release.yml`). To release a version:

1. Set the new version in `Cargo.toml` (and run `cargo check` so `Cargo.lock` follows), and move
   the notes under `[Unreleased]` in `CHANGELOG.md` to a `## [X.Y.Z] - <date>` heading, with its
   link at the bottom (they become the release's notes).
2. Push it to `main`.

When CI passes on that push, the release workflow sees a version with a changelog section and no
release yet, and:

- on Windows runs the tests, builds the release executable, packs
  `Chigosapp-X.Y.Z-windows-x64.zip` (`chigosapp.exe`, `packaging/README.txt`, `LICENSE` and the
  Visual C++ runtime DLLs) with its `.sha256`, and signs it with `chigosapp.exe --sign-release`
  into `.sig`;
- on Ubuntu 22.04 builds `Chigosapp-X.Y.Z-linux-x64.tar.gz` (the program, `packaging/linux/`'s
  README and `.desktop` entry, the icon and `LICENSE`);
- on macOS builds `Chigosapp.app` (`packaging/macos/Info.plist`, an icon made from
  `assets/icon.png`, an ad-hoc signature) for Apple Silicon and for Intel, zipped as
  `Chigosapp-X.Y.Z-macos-arm64.zip` and `-macos-x64.zip`;
- publishes every file and its `.sha256` as release `vX.Y.Z`, tagging the commit CI passed.

Pushes whose version is already released, or has no changelog section yet, stop after the first
job. If a build fails nothing is published; run the workflow by hand on `main` (Actions >
Release > Run workflow) once it is fixed.

The signing key's private half is the repository secret `UPDATE_SIGNING_KEY` (base64 of the
32-byte ed25519 seed); it never goes in the repository. Its public half is `RELEASE_KEY` in
`src/update/sign.rs`. Installed copies take a release only when its signature matches that key
and the version it names, so a new key means a version people install by hand once.

`.github/workflows/ci.yml` checks formatting, runs clippy and the tests, and builds, on every
push to `main` and every pull request; clippy and the tests run on Linux and macOS too.

## Checks

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

A test checks that every language has every text the code passes to `t!`, `tn!`, `say!`, `say_n!`,
`said!` and `key!`, with the same blanks (`{name}`) and as many plural forms as the language has (one and
other; one, few and many in Polish and Russian), and no texts the code no longer uses.
`cargo test texts_to_translate -- --ignored` writes the texts each language lacks to
`target\i18n\`.

The build compiles whisper.cpp with CMake (Ninja when it is on the PATH; CMake ships it). One test
runs a real transcript when given a model and an audio file:

```powershell
$env:CHIGOSAPP_WHISPER_MODEL = "<path>\ggml-small-q5_1.bin"
$env:CHIGOSAPP_WHISPER_AUDIO = "<path>\speech.wav"
cargo test transcribes_a_real_file -- --ignored --nocapture
```

## Contributing

Issues and pull requests are welcome; read [CONTRIBUTING.md](CONTRIBUTING.md) first. Report
security problems privately, as [SECURITY.md](SECURITY.md) explains, and never paste phone
numbers, QR or pairing codes, or message text anywhere.

## License

MIT for the code. The icon (`assets/icon.png`, `assets/chigosapp.ico`) is artwork by @you_tonnn
and is not covered by the MIT license.

`third_party/whisper.cpp/` is whisper.cpp and ggml by the ggml authors, under their own MIT license
(`third_party/whisper.cpp/LICENSE`).

`assets/fonts/icons.ttf` is a subset of Fluent UI System Icons, Copyright (c) 2020 Microsoft
Corporation, under the MIT license (`assets/fonts/LICENSE-fluentui-system-icons.txt`).

WhatsApp is a trademark of WhatsApp LLC; this project is not affiliated with it or with Meta.
