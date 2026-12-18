# How Teams+ works

[Back to the README](../README.md)

## Why it is fast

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

## How calls stay light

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

## Layout

```
crates/teams-plus-core   sign-in, token storage, Graph client, message sanitising, calling tokens (no UI, tested alone)
src-tauri                the desktop shell: windows, commands the pages may call, link handling
ui                       index.html, style.css, app.js: the main window. Plain files, no build step
ui/call.*                the call window, created only when a call starts
scripts, package.json    bundle the calling library into ui/vendor (not committed); rebuild the icons
ui-tests                 browser tests for the two windows
```

## Tests

```sh
cargo test -p teams-plus-core                          # needs libdbus-1-dev on Linux
cargo test -p teams-plus-core --no-default-features    # without the OS keyring, no system libraries
```

The tests run the Graph client against a local mock server: authorisation, 429 back-off, token
renewal after a 401, session expiry, path encoding of IDs, HTML sanitising, the member cache,
change-only polling of open chats, the calendar week request, pictures, editing and deleting,
mentions, people search and new chats, message search, status, and the signed request that
exchanges a sign-in for a calling token.
