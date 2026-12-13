# Security policy

## Reporting a vulnerability

Please do not open a public issue for security problems. Report them privately through
[GitHub's private vulnerability reporting](https://github.com/Emanuel250YT/chigosapp/security/advisories/new).
Include what is affected, how to reproduce it and what an attacker could do with it.

Never include your session files, a QR or pairing code, phone numbers or `debug.log` lines that
identify you or the people you talk to.

## What counts

- Anything that could expose the linked device's keys (`session.db`), for example through logs,
  crash output, hang dumps or files left on disk.
- Message text, phone numbers, names or media reaching `debug.log`, the clipboard or another
  program without the person asking for it.
- A message, file, sticker, link or profile picture from someone else that can run code, read
  or write files outside Chigosapp's folders, or exhaust memory or crash the client.
- Media from one chat standing in for another's, or a downloaded file that skips its hash check.
- An update installed without a valid signature by the release key, or a way around the app lock.

## Supported versions

Fixes go into the latest release only.
