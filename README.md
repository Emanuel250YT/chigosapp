# Chigosapp

A native WhatsApp client for Windows, written in Rust. No Electron, no browser engine: one small
executable drawing its own window with [egui](https://github.com/emilk/egui), talking to WhatsApp
through the multi-device protocol of [whatsapp-rust](https://github.com/oxidezap/whatsapp-rust).

![Chigosapp showing a chat (demo data)](docs/screenshot.png)

> Unofficial client, not affiliated with WhatsApp or Meta. Using it may break Meta's terms of
> service and could get the account suspended. Messages stay end-to-end encrypted: the Signal keys
> live on this computer only.

## What works

- Linking as a companion device with a QR code or with a phone number and an 8-character code.
- History sync: chats, names, unread counts, pins, mutes and archives arrive from the phone and are
  kept in a local SQLite store, so the next launch opens on your chats before it connects.
- Text with WhatsApp formatting (`*bold*`, `_italic_`, `~strike~`, ` ```mono``` `) and clickable links.
- Replies (quotes), reactions, edits and deletions, in both directions.
- Photos (downloaded automatically, viewer with "Save as"), videos, voice notes, audio, documents,
  stickers, locations, contacts and polls.
- Documents open inside the app: PDFs page by page with Windows' own renderer (zoom with Ctrl +
  wheel, the bar's buttons or Ctrl + plus/minus, fit width, a page counter), text and source files
  as selectable text, and a card with "Open in another app", "Show in folder" and "Save as…" for
  everything else. Programs and scripts never open from the app; they are shown in their folder.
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
- Delivery ticks, read receipts, "typing…", online and last seen.
- Profile pictures, group subjects, saved contact names.
- Voice and video calls, direct and in groups: the webcam with a self-preview, screen sharing, a
  volume per person.
- Contact and group info (click the chat's name): the full number, About or description, members
  with their admins, and the chat's media, docs and links. Click the picture to see it full size.
- Your profile (click your picture above the chats): change your photo, name and About.
- Communities: their groups sit inside one folder row in the chat list.
- Windows clipboard keys everywhere: Ctrl+C/X/V, Shift+Delete, Ctrl+Insert, Shift+Insert. Drag
  over messages to select their text; Ctrl+V pastes the latest copy, so copied pictures and files
  become attachments and text goes into the message box. Ctrl+F searches the chats.

## Run

Needs Rust 1.95 or newer and the MSVC toolchain on Windows.

```powershell
cargo run --release
```

Data lives in `%LOCALAPPDATA%\Chigosapp`: `session.db` holds the linked-device keys, `messages.db`
the chats, `media\` the downloads and `debug.log` the client's own log (states and errors, never
message text).

Logging out (the button next to "Chats") unlinks the device and deletes everything stored there.

### Flags

| Flag | What it does |
| --- | --- |
| `--demo` | Made-up chats in memory, no account and no network. `--demo-chat group\|docs\|voice\|media\|attach\|call\|ring\|video\|video-ring\|profile\|group-info\|shared\|folders\|me\|photo\|attach-menu\|contact-picker\|location\|pdf\|pdf-broken\|textfile\|file\|emoji\|gifs` opens another chat (`voice`: a voice note paused part way; `attach`: files waiting to be sent; `call`: a group call going on; `ring`: a call ringing; `video`: a video call with drawn pictures, no camera used; `video-ring`: a video call ringing; `profile` and `group-info`: the info panel; `shared`: its media; `folders`: a community open in the chat list; `attach-menu`: the paperclip's menu; `contact-picker`: two contacts picked to send; `location`: the location dialog at a made-up position, Windows is never asked; `me`: your profile settings; `photo`: a profile photo full size; `pdf`: a PDF made at run time open in the document viewer; `pdf-broken`: a damaged PDF there; `textfile`: a text file there; `file`: a spreadsheet's card; `emoji`: the emoji panel searching "heart"; `gifs`: the GIF panel with made-up GIFs playing, converted from .gif at run time). |
| `--demo-viewer [video\|gif\|photo]` | With `--demo`: opens that message of the open chat in the viewer (videos start muted). |
| `--demo-login` | The link screen with a fake QR code. |
| `--screenshot <file.png>` | Saves the window after 3 s and exits. |
| `--no-focus` | Opens the window without taking focus. |
| `--probe-qr` | Opens a throwaway session and waits for WhatsApp's first QR code: checks the connection without linking anything. |

In demo runs, `CHIGOSAPP_DEMO_MEDIA=<folder>` gives the media chat real files (`gif.mp4`,
`video.mp4`, `sticker.webp`, `photo.jpg`, plus `photo.preview.png` for the bubble); without it the
bubbles show their thumbnails. `CHIGOSAPP_DEMO_SEARCH=<text>` types another emoji search in the
`emoji` scene (empty for the whole grid). `CHIGOSAPP_PLAYER_STATS=1` prints frames decoded,
dropped and shown and sound frames played when a player closes.

## Layout

| File | Role |
| --- | --- |
| `src/session.rs` | Runs the protocol client, stores what arrives, turns commands from the window into requests. |
| `src/db.rs` | The message store (SQLite, WAL): chats, messages with their decrypted protocol bytes, reactions, names, LID-to-number aliases. |
| `src/convert.rs` | Protocol messages into what the window draws. |
| `src/app.rs` | State between frames and the event pump. |
| `src/ui.rs`, `src/ui/chat.rs` | The link screen, the chat list and the chat. |
| `src/profile.rs`, `src/ui/profile.rs` | The contact and group info panel: what WhatsApp answers, and the chat's media, docs and links from the store. |
| `src/ui/me.rs`, `src/ui/photo.rs` | Your profile's settings, and profile photos full size. |
| `src/clipboard.rs` | Clipboard keys; Ctrl+V reads files, pictures and text from the latest copy. |
| `src/markup.rs` | WhatsApp text formatting and links. |
| `src/playback.rs`, `src/playback/` | Videos, GIFs and animated stickers: Media Foundation decoding, sound through `cpal`, frame pacing; a video's length, size and thumbnail before it is sent. |
| `src/ui/player.rs` | The viewer's play, seek and volume controls. |
| `src/ui/attach.rs` | The paperclip's menu and its contact and location dialogs. |
| `src/ui/expressions.rs`, `src/emoji.rs`, `src/ui/stickers.rs` | The emoji, GIF and sticker panel: emoji groups, search and recent ones, and the GIFs seen in your chats. |
| `src/playback/transcode.rs` | GIF files into the silent H.264 MP4s WhatsApp sends as GIFs (Media Foundation's Sink Writer). |
| `src/share.rs` | Contact cards (vCards) and locations to send, and reading map links and coordinates. |
| `src/locate.rs` | Where this computer is, from Windows location services. |
| `src/docview.rs`, `src/docview/`, `src/ui/docview.rs` | The document viewer: what kind a file is, PDF pages rendered by `Windows.Data.Pdf` on their own thread in tiles, text decoding, and the viewer over the chat. |

## Checks

```powershell
cargo clippy --all-targets -- -D warnings
cargo test
```

## License

MIT for the code. The icon (`assets/icon.png`, `assets/chigosapp.ico`) is artwork by @you_tonnn
and is not covered by the MIT license.
