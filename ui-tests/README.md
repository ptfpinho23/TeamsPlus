# Browser tests for the two windows

These run the real `ui/` files in headless Chromium, with stand-ins for the Rust side
(`mocks/mock.js`, `mocks/mock-call.js`) and for Microsoft's calling library (`mocks/mock-acs.js`,
which counts every video view so the tests can prove how many are held at once). The pages are
served on localhost with the same Content-Security-Policy header the app uses.

```sh
npm install --no-save playwright && npx playwright install chromium
node ui-tests/main.test.js    # chats, pictures, editing, mentions, new chat, search, activity, status, calls
node ui-tests/call.test.js    # the call window: video budget, speakers, hidden window, screen share, incoming, failures
```

Set `CHROME` to use a browser you already have, and `PLAYWRIGHT` to the path of a Playwright
installed elsewhere. Screenshots go to `ui-tests/.shots/`.

They do not test Rust, Microsoft Graph or a real call.
