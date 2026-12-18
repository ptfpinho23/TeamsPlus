<p align="center">
  <img src="src-tauri/icons/logo.svg" width="112" alt="">
</p>

<h1 align="center">Teams+</h1>

<p align="center">
  <b>A small, fast desktop client for Microsoft Teams,<br>
  written in Rust for Windows, macOS and Linux.</b>
</p>

<p align="center">
  <a href="#download">Download</a> ·
  <a href="#features">Features</a> ·
  <a href="#set-up">Set up</a> ·
  <a href="#calls">Calls</a> ·
  <a href="#build">Build</a> ·
  <a href="docs/how-it-works.md">How it works</a>
</p>

<p align="center">
  <img src="docs/chat.png" width="49%" alt="A chat with a picture, a file and a quoted reply">
  <img src="docs/call.png" width="49%" alt="A group call showing four of twelve videos">
</p>

<p align="center"><sub>Screenshots from the test suite, with sample data and stand-in videos.</sub></p>

Teams+ is an independent project, not made or endorsed by Microsoft. It talks to your
organisation's Microsoft 365 through the public Microsoft Graph API, with your own sign-in.

## Download

Installers are on the [Releases page](../../releases/latest).

| System  | Intel / AMD                 | ARM                         |
| ------- | --------------------------- | --------------------------- |
| Windows | `-setup.exe`, `.msi`        | `-setup.exe`                |
| macOS   | —                           | `.dmg` (Apple Silicon)      |
| Linux   | `.deb`, `.rpm`, `.AppImage` | `.deb`, `.rpm`, `.AppImage` |

The installers are not signed with a paid certificate. Windows asks once (**More info → Run
anyway**), and so does macOS (**System Settings → Privacy & Security → Open Anyway**).

## Features

- **Chats and channels:** read, send, reply, react, edit and delete, with unread counts and
  desktop notifications.
- **In messages:** pictures, files, quoted replies and @mentions.
- **New chats:** one-to-one or group, with anyone in the organisation.
- **Search:** across all messages; a result opens the conversation at that message.
- **Activity:** the messages that mention you.
- **Calendar:** your week, meeting details and a **Join** button.
- **Status:** see other people's and set your own.
- **Calls:** open in Microsoft Teams, or [inside Teams+](#calls) once set up.
- **Look:** light and dark themes, Mica on Windows 11, vibrancy on macOS.

Not there yet: sending files, text formatting, the rest of the activity feed, cards and apps
inside messages, and changing calendar events.

## Set up

Teams+ signs in through an app registration in your organisation's Microsoft Entra ID.
Someone who can create one does this once:

1. In the [Entra admin centre](https://entra.microsoft.com), open **Applications → App
   registrations → New registration**, for this organisation only.
2. Add the redirect URI `http://localhost` on the platform **Public client/native (mobile &
   desktop)**.
3. Under **API permissions → Microsoft Graph → Delegated permissions**, add:

   ```
   User.Read  User.ReadBasic.All  Chat.ReadWrite  Team.ReadBasic.All  Channel.ReadBasic.All
   ChannelMessage.Read.All  ChannelMessage.Send  ChannelMessage.ReadWrite
   Presence.Read.All  Presence.ReadWrite  Calendars.Read  offline_access
   ```

4. Select **Grant admin consent**. Without it chats work, but channel messages do not load.
5. Copy the **Application (client) ID** and **Directory (tenant) ID** from **Overview**.

Teams+ asks for those two IDs on first start. They can also come from the environment variables
`TEAMS_PLUS_CLIENT_ID` and `TEAMS_PLUS_TENANT`, at run time or when building.

There is no client secret. Sign-in happens in your normal browser, so single sign-on,
multi-factor authentication and conditional access work as usual.

## Calls

By default, call and **Join** buttons open Microsoft Teams. Calls inside Teams+ (audio, video,
groups, meetings, screen sharing) are optional and experimental:

- They need an Azure Communication Services resource, which Microsoft bills per call minute.
- They have not been tested against a real one yet.
- Microsoft does not list embedded web views as supported for its calling library.
- They work on Windows and macOS only; on Linux calls always open in Microsoft Teams.

[How to set up calls](docs/calls.md)

## Build

You need [Rust](https://rustup.rs), [Node.js](https://nodejs.org) 20 or later and the Tauri CLI.
On Linux, install the system libraries first:

```sh
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev libjavascriptcoregtk-4.1-dev \
  librsvg2-dev libayatana-appindicator3-dev libdbus-1-dev pkg-config libssl-dev
```

Then:

```sh
npm install -g @tauri-apps/cli@^2
npm ci && npm run vendor       # bundles Microsoft's calling library into ui/vendor
cd src-tauri
tauri dev                      # run
tauri build                    # installers in target/release/bundle/
```

Tests: `cargo test --workspace` for the Rust side, and [`ui-tests/`](ui-tests/README.md) for
the two windows.

To publish a release, set the version in `src-tauri/Cargo.toml` and push a matching tag:

```sh
git tag v0.1.0 && git push origin v0.1.0
```

GitHub Actions then builds all the installers above and publishes them once every one has built.

## How it stays fast

- One native process on the system web view, with no framework and a page of a few dozen
  kilobytes.
- All network work is in Rust, and only for what is on screen. Nothing is polled while the
  window is hidden.
- In a call, a video is downloaded only while it is shown, and the number shown follows what
  the network and the computer can carry.
- Message content is sanitised in Rust, the page runs under a strict security policy, and only
  the refresh token is stored, in the system's credential store.

One thing to know: Microsoft's terms ask apps to receive new messages through notifications to
a server. Teams+ has no server, so it polls, gently and well inside the published limits.

[More on how it works, and on security](docs/how-it-works.md)

---

<sub>Microsoft Teams is a trademark of Microsoft. The name here only says what the app works with.</sub>
