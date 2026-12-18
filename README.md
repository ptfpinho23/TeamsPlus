# Teams+

A small, fast desktop client for Microsoft Teams **chats, channels and calendar**, written in Rust with
[Tauri](https://tauri.app). It runs on macOS, Windows and Linux.

Teams+ is an independent project. It is not made, endorsed or supported by Microsoft. It talks
to your organisation's Microsoft 365 tenant through the public Microsoft Graph API, with your own
sign-in.
Microsoft Teams is a trademark of Microsoft; the name here only says what the app works with.

## What it does

- Chats: one-to-one, group and meeting chats, newest first, with search. Start a new chat or
  group chat with anyone in the organisation (Ctrl+N), and scroll back with **Show earlier
  messages**.
- Teams and channels: posts with their reply threads, starting posts and replying.
- Pictures inside messages, files as chips that open in the browser, and quoted replies.
- Editing and deleting your own messages.
- @mentions while typing, in chats, posts and replies.
- Message search: type in the search box and press Enter. Results open the conversation at
  the message.
- Activity: the messages that mention you, with a count of new ones.
- Unread chats in bold with a count on the Chat button, chats marked read when opened (also
  in Teams), and desktop notifications for new messages.
- Reactions: see who reacted with what, and react from a bar that appears on hover.
- Sending messages, with links opening in your normal browser.
- Calendar: work week or full week, overlapping meetings side by side, all-day events, the
  current time, meeting details and a **Join** button from 10 minutes before a meeting starts.
- Presence: a status dot for people in one-to-one chats, and your own status, which you can
  set from the account menu. While you use Teams+ it tells Microsoft you are active, so you
  do not show as offline when Teams+ is the only client you have open.
- Calls and meetings: by default the call buttons and every **Join** button open the official
  Teams app (or Teams on the web) at the right place. With the optional set-up below, audio
  and video calls, group calls, meetings and screen sharing happen in Teams+'s own call
  window instead (Windows and macOS; experimental, see [Calls inside Teams+](#calls-inside-teams)).
- A familiar layout: app bar on the left, search in the title bar, light and dark themes that
  follow the system. On Windows 11 the title bar and app bar use the Mica material with Teams+'s
  own window buttons; on macOS they use the system vibrancy behind the traffic lights. Linux keeps
  the system title bar.

What it does not do: sending files or pictures, formatting while typing, the rest of the Teams
activity feed (reactions, replies, missed calls: Microsoft offers no way to read it, so Activity
shows mentions), cards and apps inside messages, mentioning a whole team or channel, and
calendar changes (accepting, declining or creating meetings).

### Why it is faster

- One native process using the system web view (WebView2, WKWebView or WebKitGTK), with a page of
  a few dozen kilobytes and no framework. The installer is a few megabytes.
- All network work happens in Rust: one HTTP/2 connection pool, gzip responses, and requests made
  only for what is on screen.
- Few, small requests (the account menu shows the count and size for the session):
  - nothing is polled while the window is hidden; it catches up as soon as it is shown again;
  - the open chat asks only for messages changed since the last check, so a quiet chat costs an
    empty reply; checks slow from every 3 seconds to every 20 as the chat goes quiet, and to 15
    seconds or more while another window has focus;
  - the chat list leaves out member lists, which are large for meeting chats, and reuses cached
    ones, fetching them again only for a new chat or every 10 minutes;
  - a calendar week is one request, cached, and refreshed every 5 minutes only while on screen;
  - presence is checked once a minute, only while Teams+ has focus;
  - a picture inside a message is fetched only when it scrolls into view, one at a time, and
    kept only while that conversation is open;
  - mentions are searched once at start and every 10 minutes; people are searched only after a
    pause in typing;
  - every list asks only for the fields Teams+ shows (`$select`).
- When Microsoft asks clients to slow down (HTTP 429), Teams+ waits as long as it is told to.
- The calling library (6.6 MB) is loaded only in the call window, and only when a call starts.

One thing to know: Microsoft's terms for the Teams API say apps should get new messages through
change notifications, which need a server that Microsoft can reach, and should not poll a
resource more than once a day. A desktop app with no server cannot receive those notifications,
so Teams+ polls, as gently as described above and well inside the published rate limits. For a
whole organisation, the proper fix is a small relay service that receives the notifications;
Teams+ does not include one.

### How calls stay light

Video is the expensive part of a call, so the call window spends as little on it as it can:

- A remote video is only downloaded and decoded while it is on screen. Teams+ keeps a video
  open only for the people it is showing; everyone else is a name and initials.
- How many videos are shown follows the calling library's own advice, which drops when the
  network or the computer struggles, as well as the room in the window. Up to nine people are
  shown at once; the top of the window says so when not every video is showing.
- Whoever is speaking gets a video, with a few seconds of grace so tiles do not swap back and
  forth.
- The sender is asked for a picture only as large as the tile, so small tiles cost little.
- When the call window is hidden or minimised, every video is released. Sound carries on.
- A shared screen takes the place of all but four cameras.
- What you send is capped at 720p and 30 frames a second, and drops to 360p and 15 when the
  library reports that the computer is struggling.
- **Saver** in the call window receives one video at a time (or only the shared screen) and
  sends the smaller picture.
- Nothing is drawn over video (no blur, masks or filters), and screen updates are gathered and
  applied once per frame.

## Set up the app registration (once per organisation)

Teams+ signs in through an app registration in Microsoft Entra ID. Someone who can create app
registrations does this once:

1. In the [Entra admin centre](https://entra.microsoft.com), go to **Applications → App
   registrations → New registration**.
2. Name it `Teams+`. Under **Supported account types**, pick *Accounts in this organizational
   directory only*.
3. Under **Redirect URI**, pick the platform **Public client/native (mobile & desktop)** and enter
   `http://localhost`. Teams+ listens on a random local port; Entra accepts any port for
   `localhost`.
4. Open **API permissions → Add a permission → Microsoft Graph → Delegated permissions** and add:
   `User.Read`, `User.ReadBasic.All`, `Chat.ReadWrite`, `Team.ReadBasic.All`,
   `Channel.ReadBasic.All`, `ChannelMessage.Read.All`, `ChannelMessage.Send`,
   `ChannelMessage.ReadWrite`, `Presence.Read.All`, `Presence.ReadWrite`, `Calendars.Read` and
   `offline_access`.
5. Select **Grant admin consent**. `ChannelMessage.Read.All` and `ChannelMessage.ReadWrite` always
   need an administrator; without consent, chats work but channel messages do not load and
   channel posts cannot be edited or deleted.

What each permission is for: `User.ReadBasic.All` finds people for new chats and mentions;
`Chat.ReadWrite` reads, sends, edits and deletes chat messages, creates chats and searches
messages; `ChannelMessage.ReadWrite` edits and deletes your own channel posts;
`Presence.ReadWrite` sets your status. If you registered the app for an earlier version of
Teams+, add the new ones, grant consent again, then sign out of Teams+ and back in.
6. From **Overview**, copy the **Application (client) ID** and the **Directory (tenant) ID**.

On first start Teams+ asks for those two IDs. You can also set them with the environment variables
`TEAMS_PLUS_CLIENT_ID` and `TEAMS_PLUS_TENANT`, or build them into the binary by setting the same
variables at compile time (the CI workflow reads them from repository variables).

No client secret is used or needed. Sign-in uses the authorization code flow with PKCE in your
normal browser, so single sign-on, multi-factor authentication and conditional access all work as
usual.

## Calls inside Teams+

This part is optional and experimental. Without it, calls open in the Microsoft Teams app as before.

Microsoft has no public API for a desktop app to carry Teams audio and video directly. The one
supported route is Azure Communication Services (ACS), whose calling library can sign in as a
Teams user and place and receive Teams calls. Before you set it up, know that:

- **It has not been tested against a real ACS resource.** It was built against Microsoft's
  documentation and the library's own type definitions, and tested with a stand-in for the
  library. Expect to fix things on first contact.
- **Microsoft does not list embedded web views as supported** for the calling library (it
  supports Chrome, Edge and Safari as browsers). It may or may not work in WebView2 on Windows
  and WKWebView on macOS. On Linux the system web view cannot carry live audio and video, so
  calls always open in the Microsoft Teams app there.
- **ACS is being retired as a standalone product on 30 September 2028**, and the calling
  library is among the parts that will change before then. Treat this as something that works
  for a couple of years, not for ever.
- **Microsoft bills the ACS resource** for call minutes (at the time of writing, $0.004 per
  participant per minute for calls placed through the library), and some kinds of call may need
  a Teams Phone licence for the user. Check the current ACS pricing and licensing pages.
- If a call cannot be placed, the call window says why and offers **Open in Microsoft Teams instead**.

Set-up, once per organisation:

1. In the Azure portal, create a **Communication Services** resource. Copy its **endpoint**
   (`https://<name>.communication.azure.com`) and one **access key** (under **Keys**).
2. In the app registration, open **API permissions → Add a permission → APIs my organization
   uses**, search for **Azure Communication Services**, and add the delegated permissions
   `Teams.ManageCalls` and `Teams.ManageChats`. Grant admin consent. If the API is not listed,
   an administrator creates it once:
   `New-MgServicePrincipal -AppId "1fd5118e-2576-4263-8130-9503064c837a"`.
3. In Teams+, open the account menu → **Call settings…** and choose one of:
   - **For yourself:** enter the endpoint and the access key. The key is kept in the operating
     system's credential store and used only by Teams+'s Rust side to exchange your Microsoft
     sign-in for a short-lived calling token. An access key gives full control of the ACS
     resource, so do not hand it to other people.
   - **For a team:** leave the key empty and enter the address of a token server you run. Teams+
     sends `POST <address>` with `Authorization: Bearer <the user's token for the ACS API>` and
     the JSON body `{"userId": "<the user's object ID>"}`, and expects
     `{"token": "...", "expiresOn": "<ISO 8601 time>"}` back. The server holds the access key,
     checks the bearer token, and calls ACS's "exchange Teams user access token" operation.
     Teams+ does not include such a server.
4. Sign out of Teams+ and sign in again once, so Microsoft can ask you to allow calls.

**Ring in Teams+ for incoming calls** keeps the call window loaded in the background, signed in
to the calling service, so incoming calls ring in Teams+. It costs memory (the calling library
stays loaded), which is why it is off by default; with it off, incoming calls ring in the Teams
app as usual.

## Build

You need [Rust](https://rustup.rs) (stable), [Node.js](https://nodejs.org) 20 or later (only to
fetch and bundle the calling library) and the Tauri CLI:

```sh
cargo install tauri-cli --version "^2" --locked   # or: npm install -g @tauri-apps/cli@^2
npm ci && npm run vendor                          # writes ui/vendor/acs-calling.js
```

`npm run vendor` bundles Microsoft's `@azure/communication-calling` (pinned in `package.json`)
into one file for the call window. Without it Teams+ still builds and runs; the call window
then says the calling library is missing and offers the Microsoft Teams app. The library is Microsoft's,
under its own licence, which is copied next to the bundle.

On Linux, install the system libraries first (Debian and Ubuntu names):

```sh
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev libjavascriptcoregtk-4.1-dev \
  librsvg2-dev libayatana-appindicator3-dev libdbus-1-dev pkg-config libssl-dev
```

Then, from `src-tauri/`:

```sh
cargo tauri dev      # run with live reload of the ui/ folder
cargo tauri build    # installers in target/release/bundle/
```

Every push builds installers for all three systems in GitHub Actions (`.github/workflows/build.yml`):
`.deb`, `.rpm` and AppImage on Linux, `.msi` and `.exe` on Windows, and a universal `.dmg` on
macOS. The builds are not code-signed, so macOS and Windows warn on first open.

### Releases

Pushing a version tag publishes a release with installers (`.github/workflows/release.yml`):

```sh
# after setting the new version in src-tauri/Cargo.toml (the tag must match it)
git tag v0.1.0 && git push origin v0.1.0
```

| System  | Intel / AMD (x64)             | ARM (arm64)                 |
| ------- | ----------------------------- | --------------------------- |
| Linux   | `.deb`, `.rpm`, `.AppImage`   | `.deb`, `.rpm`, `.AppImage` |
| Windows | `-setup.exe`, `.msi`          | `-setup.exe`                |
| macOS   | `.dmg`                        | `.dmg` (Apple Silicon)      |

The release starts as a draft and is published once all six builds have added their files; if
one fails, the draft stays with the rest. Release files are named `TeamsPlus_…`, because
GitHub renames files with special characters.

The installers are not signed with a paid certificate. Windows shows a SmartScreen warning
(**More info → Run anyway**). The macOS apps carry an ad-hoc signature, which Apple Silicon needs
to run them at all; macOS still asks you to allow the app once under **System Settings → Privacy &
Security → Open Anyway**.

### Tests

```sh
cargo test -p teams-plus-core                          # needs libdbus-1-dev on Linux
cargo test -p teams-plus-core --no-default-features    # without the OS keyring, no system libraries
```

The tests run the Graph client against a local mock server: authorisation, 429 back-off, token
renewal after a 401, session expiry, path encoding of IDs, HTML sanitising, the member cache,
change-only polling of open chats, the calendar week request, pictures, editing and deleting,
mentions, people search and new chats, message search, status, and the signed request that
exchanges a sign-in for a calling token.

## Layout

```
crates/teams-plus-core   sign-in, token storage, Graph client, message sanitising, calling tokens (no UI, tested alone)
src-tauri            the desktop shell: windows, commands the pages may call, link handling
ui                   index.html, style.css, app.js: the main window. Plain files, no build step
ui/call.*            the call window, created only when a call starts
scripts, package.json   bundle the calling library into ui/vendor (not committed)
```

## Security

- Only the refresh token is stored, in the operating system's credential store (Keychain,
  Credential Manager, or the Secret Service on Linux). Access tokens stay in memory.
- Message content is untrusted. It is sanitised in Rust with `ammonia` against a short list of
  tags before the page sees it, and the page runs under a strict Content Security Policy with no
  inline scripts.
- The window can only show Teams+'s own pages. Links in messages open in the system browser, and
  only `http`, `https` and `mailto` links are allowed.
- The page has no access to files, the shell or arbitrary URLs. It can only call Teams+'s own
  commands.
- Pictures in messages are never loaded by the page from the network. The sanitiser keeps only
  the ID of a picture hosted by Teams; Rust fetches it with your token, and the page shows the
  bytes only if they are a PNG, JPEG, GIF, WebP or BMP.
- The call window is a separate page with its own, wider policy: it may reach Microsoft's
  calling services and run the calling library's workers. It shows no message content, and it
  alone may ask for a calling token. The main window, which does show other people's content,
  keeps the strict policy: no network access at all from the page.
- The ACS access key, if you use one, is stored in the credential store and never reaches
  either page.
- Identifiers from Graph are percent-encoded into a single path segment, so they cannot change
  which API is called.
