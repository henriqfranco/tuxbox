<p align="center"><img src="packaging/io.github.henriqfranco.TuxBox.png" width="160" alt=""></p>
<h1 align="center">TuxBox</h1>
<p align="center">102 everyday tools for Linux and Windows in one native app. Free, open source and written in Rust with <a href="https://www.gpui.rs">GPUI</a>.</p>

![The start page with the tools by category](assets/screenshots/home.png)

Trim a video, redact a PDF, transcribe a recording, find duplicates, read a QR code. TuxBox does it on your computer, so you don't have to upload your files to a website.

- **Everything from the keyboard.** <kbd>Ctrl</kbd> <kbd>K</kbd> finds any tool and <kbd>Ctrl</kbd> <kbd>Enter</kbd> runs it. Drop files on the window and TuxBox shows what it can do with them.
- **One set of tools, three ways in.** Use them in the app, on the command line, or from an AI app through MCP.
- **Careful with your files.** Results go into a new folder and originals stay as they are. Tools that rename, move or delete say so, and deleted files go to the Trash or the Recycle Bin.
- **Jobs in the background.** Start several, keep working, and get a notification when they're done.

| ![Redacting a PDF](assets/screenshots/redact.png) | ![Trimming a video](assets/screenshots/trim.png) |
| --- | --- |

## Tools

| Category | | Tools |
| --- | --- | --- |
| **Video** | 15 | Download Video, Burn In Subtitles, Change Speed, Extract Frames, Record Screen, Compress Video, Convert Video, Resize Video, Crop & Rotate Video, Media Info, Trim Video, Merge Videos, Mute Video, Replace Audio, Video to GIF |
| **Audio** | 5 | Clean Up Audio, Record Audio, Trim Audio, Extract Audio, Convert Audio |
| **Images** | 13 | Screenshot, Blur Faces, Beautify Screenshot, Remove Background, Convert Images, Compress Images, Resize Images, Rotate Images, Remove Metadata, Color Picker, Redact Image, Annotate Screenshot, Watermark |
| **Docs** | 23 | Scan Document, Redact PDF, Fill & Flatten Forms, Make PDF Searchable, PDF to Word, Sign PDF, Merge PDFs, Split PDF, Organize PDF, Delete Pages, Extract Pages, Images to PDF, Crop PDF, Compress PDF, Add Password, Remove Password, PDF to Images, Convert Documents, Word to PDF, PowerPoint to PDF, Excel to PDF, Web Page to PDF, Markdown to PDF |
| **Text & Speech** | 9 | Transcribe, Summarize, Extract Text, Capture Text, Translate, Text to Speech, Ask a Document, Word Counter, Case Converter |
| **Files** | 5 | QR Code, Batch Rename, Find Duplicates, Zip & Unzip, Organize Downloads |
| **System** | 18 | Network Speed Test, Clipboard History, Storage Explorer, Wi-Fi Password & QR, Disk Speed Test, Battery Health, Keep Awake, Uninstall App, Presentation Mode, Clean Keyboard, Dead Pixel Test, Eject All Disks, Login & Background Items, Fix an App That Won’t Open, Reset App Permissions, Hidden Settings, Display Control, Mouse Fixes |
| **Developer** | 14 | JSON Formatter, Base64 & Hex, Hash Generator, UUID Generator, JWT Decoder, Timestamp Converter, Diff Checker, Regex Tester, Clean Links, Coordinate Picker, Unicode Inspector, Lorem Ipsum, Password Generator, CSV & JSON |

## Install

Get the newest version from the [releases](https://github.com/henriqfranco/tuxbox/releases/latest):

| System | File | How to install it |
| --- | --- | --- |
| Windows 10 (version 2004 or newer) and 11 | `TuxBox-…-windows-x86_64-setup.exe` | Open it. It needs no administrator |
| | `TuxBox-…-windows-x86_64.zip` | Unpack it anywhere and open `tuxbox.exe` |
| Linux from 2024 or newer, such as Ubuntu 24.04 | `TuxBox-…-linux-x86_64.tar.gz` | Unpack it and run `./install.sh`, for your user only. `./install.sh --uninstall` removes it again |

TuxBox can update itself: **Settings → Updates** checks for a new version, downloads it and restarts. It also checks whenever it opens, unless you switch that off there.

### Other programs

Much of the hard work is done by well-known free programs: FFmpeg, ImageMagick 7, Poppler, Ghostscript, Tesseract, LibreOffice, Chromium, yt-dlp, whisper.cpp, eSpeak NG and 7-Zip, and on Linux also ddcutil and GStreamer. None of them comes with TuxBox. You only need the ones your tools use. If one is missing, the tool says so, and **Settings → Programs** installs it: with apt, dnf or pacman on Linux, and with winget or from its makers on Windows. On Linux, yt-dlp also comes from its makers, because the packages of most systems are too old for sites that change often. With it comes Deno, which it needs for YouTube. When a download fails and yt-dlp is old or lacks Deno, the tool offers to update it.

Transcribing and removing backgrounds need a model, which TuxBox downloads once when you ask it to. Summarize, Translate and Ask a Document use a language model in [Ollama](https://ollama.com) on this computer.

## Command line

```bash
tuxbox list                                          # all tools
tuxbox help compress-video                           # what a tool needs, and its settings
tuxbox compress-pdf report.pdf --out ~/Desktop
tuxbox merge-pdfs a.pdf b.pdf photo.jpg --json
echo '{"b":1,"a":2}' | tuxbox json-formatter - --sort
tuxbox batch-rename *.jpg --preview                  # only show what would happen
```

## AI apps

`tuxbox mcp` serves the tools over the [Model Context Protocol](https://modelcontextprotocol.io). **Settings → AI apps** connects Claude, Claude Code, Codex, Cursor, LM Studio, VS Code and Windsurf with one click, and lets you choose which tools they may use. For any other app:

```json
{ "mcpServers": { "tuxbox": { "command": "tuxbox", "args": ["mcp"] } } }
```

An AI app that is connected can read and write the files you have access to. Switch off the tools you don't want it to use. Wi-Fi Password is off until you switch it on.

## What goes online

Only what can't work otherwise: downloading videos and models, web pages you open, the network speed test (Cloudflare), the map and its search (OpenStreetMap), and shortened links you ask to expand. TuxBox also asks GitHub for a new version whenever it opens, unless you switch that off in **Settings → Updates**. TuxBox has no account and no tracking.

## Known limits

On both systems:

- Scrolling screenshots work for web pages, not for other apps.
- Choosing something in Clipboard History copies it. You paste it yourself.
- Display Control needs a monitor with DDC/CI.

On Linux:

- Mouse Fixes, Hidden Settings and Presentation Mode change GNOME settings and need GNOME. GNOME can't change the wheel speed or smooth scrolling.
- Screenshots, recordings, the color picker and shortcuts in every app go through your desktop's portal, so your desktop asks for permission and decides what is possible.
- Chromium from the Snap store can only read files in your home folder that aren't hidden.
- Display Control needs access to the monitor (`i2c` group on most distributions).
- Opening RAR archives needs 7-Zip with RAR support (`7zip-rar` on Debian and Ubuntu).

On Windows:

- Some of the Mouse Fixes and Hidden Settings only take effect after you sign in again. The tool says which.
- Choosing an area for a screenshot works on one display at a time.
- The program isn't signed yet, so Windows warns before it runs the first time.

## Development

```text
crates/tuxbox-core   The tools, without any interface
  catalog.rs         Every tool, in one list
  tool.rs            What a tool is: its name, input, settings and function
  job.rs             Running a tool: files, progress, cancelling, where results go
  engine.rs          Finding and installing other programs and models
  tools/             The tools themselves
  tools/linux/       What tools need from Linux
  tools/windows/     The same for Windows
crates/tuxbox        Everything people see
  cli.rs, mcp.rs     The command line and the MCP server
  ui/                The app, again with linux/ and windows/
  ui/screens/        Tools that need a screen of their own
packaging            What people download
windows-shaders      Compiled shaders for Windows, see .cargo/config.toml
```

A tool is described once, and the app, the command line and the MCP server all work from that description. To add one, write a function that takes a `Job` and returns an `Output`, and add an entry next to similar tools in `tools/`. It gets a form, options and a schema by itself. Give it a file in `ui/screens/` only if a form isn't enough.

You need [Rust](https://rustup.rs) and, on Linux, a few libraries:

```bash
# Debian, Ubuntu
sudo apt install build-essential pkg-config libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libfontconfig-dev libfreetype-dev libwayland-dev
```

`cargo run --release` starts the app. Before every commit:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets
cargo test --workspace
```

Tests that need a program such as FFmpeg are skipped where it isn't installed.

`./packaging/package.sh` builds the downloads for both systems in `dist`. It runs on Linux and also needs `sudo apt install mingw-w64 nsis zip` and `rustup target add x86_64-pc-windows-gnu`. The Linux program only runs on systems at least as new as the one that built it.

To publish a version, change it in `Cargo.toml` and push a tag such as `v0.2.0`. GitHub then tests it, builds the downloads and adds them to a new release.

## Contributing

Bug reports, ideas and pull requests are welcome. For a problem with a tool, say which system and which file type you used, and what the message said. Please report security problems [in private](https://github.com/henriqfranco/tuxbox/security/advisories/new).

## License

TuxBox is free software under the [MIT License](LICENSE). Software and files from others are listed in [THIRD-PARTY.md](THIRD-PARTY.md).
