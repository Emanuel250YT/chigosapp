# Contributing to Chigosapp

Thanks for helping. Bug reports, fixes and features are all welcome.

## Before you start

- For anything bigger than a small fix, open an issue first so we can agree on the approach.
- Chigosapp talks to WhatsApp as a linked device of a person's own account. Do not add anything
  that automates accounts, sends messages on its own, messages people in bulk or scrapes groups
  and contacts.
- Never commit, paste or log session keys, pairing codes or QR codes. `debug.log` must never hold
  them, nor phone numbers, JIDs, message ids, names or message text.

## Setting up

You need Windows 10 or 11, Rust 1.95 or newer, Visual Studio 2022 with the C++ tools, and CMake
(calls build Opus with it, and transcripts build whisper.cpp; Ninja makes the latter faster when it
is on the PATH).

```powershell
cargo run -- --demo                        # made-up chats: no network and no account
cargo run -- --demo --demo-chat calls      # one of the scenes listed in the README
cargo run -- --demo-login                  # the link screen with a fake QR code
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The demo mode is the quickest way to work on the interface. `--screenshot <file.png>` saves the
window three seconds after startup and exits, and `--no-focus` keeps the window from taking the
focus, which is handy for before-and-after pictures.

## Code style

- Code, comments, logs, commit messages and pull requests are in English.
- Paths inside the crate are absolute (`crate::...`), never `super::`.
- Comments explain why, in plain sentences; names say what things are.
- Add a test with every fix or feature that can be tested without WhatsApp's servers.
- Keep memory in mind: load what is on screen, drop what is not used, and measure before and
  after when a change touches pictures, the chat list or history sync.

## Translations

- Interface text is written in English inside `t!(...)`: `t!("Mute")`, or with named blanks,
  `t!("{name} is typing…", name = name)`, since other languages put words in another order.
  Counts go through `tn!`. Write whole sentences, never pieces glued together, so each language
  can word them its own way.
- Each language is a file in `locales/` that maps the English text to its translation. A fix to
  a translation only touches that file.
- `cargo test` fails when a language lacks a text, keeps one the code no longer uses, or changes
  a blank. After adding or changing text, add it to every file in `locales/`;
  `cargo test texts_to_translate -- --ignored` lists what each language lacks in `target\i18n\`.
- To see a language without changing Windows: set `CHIGOSAPP_LANG=es` before `cargo run -- --demo`.

## Pull requests

1. Branch from `main` and keep the pull request to one topic.
2. Make sure `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test`
   pass; CI runs all three on Windows.
3. Describe what changed and how you checked it. Add a screenshot for interface changes, taken
   in the demo mode so it shows no one's real chats.

By contributing, you agree that your contributions are licensed under the [MIT License](LICENSE).
