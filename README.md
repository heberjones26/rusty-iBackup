# rusty-iBackup

Get your data out of an iPhone backup on your own computer. It's a command-line tool,
written in Rust, that:

- **lists** what's in a backup made with Apple Devices or iTunes
- **extracts** photos, messages, voice memos or any other file, including from encrypted backups
- **turns Apple Notes into one searchable web page**, with formatting, checklists, tables,
  photos and videos in place

It works offline, sends nothing anywhere, and only reads the backup.

> [!NOTE]
> This is an early version. It has been tested on Windows 11 with generated backups and one
> real encrypted backup. macOS and Linux are untested.

Only use it on your own backups, or with the owner's permission.

## Install

You need [Rust](https://rustup.rs) and a C compiler (on Windows, the Visual Studio
Build Tools that the Rust installer offers).

    git clone https://github.com/heberjones26/rusty-iBackup
    cd rusty-iBackup
    cargo build --release

The program is `target\release\iphone-backup.exe`.

## Make a backup

This tool doesn't talk to the phone. Make a **local** backup first with
[Apple Devices](https://apps.microsoft.com/detail/9np83lwlpz9k) or iTunes. Turn on
encryption and remember the password: unencrypted backups leave out some data, such as
call history.

## List and extract

    .\target\release\iphone-backup list
    .\target\release\iphone-backup list photos
    .\target\release\iphone-backup extract photos --out C:\iPhone
    .\target\release\iphone-backup extract --path report.pdf --out C:\iPhone
    .\target\release\iphone-backup extract --domain whatsapp --out C:\iPhone
    .\target\release\iphone-backup extract --all --out D:\iPhone

On Windows it finds the backup by itself. Use `--backup FOLDER` if you have several, or on
another system.

Kinds: `photos`, `messages`, `contacts`, `notes`, `calls`, `voicemail`, `voice-memos`.
Messages, contacts and calls are copied as the SQLite databases the phone uses. For readable
messages, try [imessage-exporter](https://github.com/ReagentX/imessage-exporter).

## Read Apple Notes

    .\target\release\iphone-backup extract notes --out C:\iPhone
    .\target\release\iphone-backup notes C:\iPhone

Then open `C:\iPhone\notes.html`. It links to the extracted files, so keep the folder together.

Most browsers can't show HEIC photos, so you'll see small previews of those. For full-size
JPEG copies, run this optional step (it needs Python) and then the `notes` command again:

    python -m venv .venv
    .\.venv\Scripts\python -m pip install -r requirements.txt
    .\.venv\Scripts\python convert-heic.py C:\iPhone

Locked notes are listed, but their text stays encrypted.

## Good to know

- **Extracted files are not encrypted.** Keep them somewhere private.
- Run the same `extract` command again to resume. Files already extracted are skipped.
- A file reported as "extracted, but is X bytes instead of Y" may still be fine. The phone can
  change a file while the backup is running, which leaves an out-of-date size in the index.
- Characters Windows doesn't allow in file names become `_`.
- While running, a decrypted copy of the backup's file index sits in your temp folder as
  `crabapple-Manifest.db`. It's deleted at the end, but if you stop the program with Ctrl+C,
  delete it yourself. Run one copy at a time.

## Development

    cargo test
    cargo clippy --all-targets -- -D warnings

The tests build their own small backups and notes, so they need no real data. Please don't
attach files from a real backup to an issue.

## Credits and license

Decryption is done by [crabapple](https://crates.io/crates/crabapple). The Notes format was
worked out by others, notably the
[apple_cloud_notes_parser](https://github.com/threeplanetssoftware/apple_cloud_notes_parser)
project.

Licensed under [GPL-3.0-or-later](LICENSE). Not affiliated with or endorsed by Apple.
