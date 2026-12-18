const { build, serve, chromium, shots: out } = require("./harness");
let failures = 0;
const check = (name, ok, detail = "") => { if (!ok) failures++; console.log(`${ok ? "  ok  " : "  FAIL"} ${name}${ok ? "" : "  -> " + detail}`); };
const wait = (ms) => new Promise((r) => setTimeout(r, ms));

(async () => {
  build();
  const { server, base } = await serve();
  const browser = await chromium.launch(process.env.CHROME ? { executablePath: process.env.CHROME } : {});
  const open = async (request, extra = "", size = { width: 1040, height: 660 }) => {
    const page = await browser.newPage({ viewport: size, deviceScaleFactor: 1.25, colorScheme: "dark" });
    page.errors = [];
    page.on("pageerror", (e) => page.errors.push(e.message));
    page.on("console", (m) => { if (m.type() === "error") page.errors.push(m.text()); });
    await page.goto(`${base}/call.html?request=${encodeURIComponent(JSON.stringify(request))}${extra}`);
    return page;
  };
  const stats = (page) => page.evaluate(() => { if (!window.__fake) return { active: 0, bad: 0, pending: 0, made: 0, failed: 0 }; const s = window.__fake.stats; return { made: s.made, disposed: s.disposed, active: s.active.size, peak: s.peak, peakHeld: s.peakHeld, bad: s.disposedWhileCreating, failed: s.failed, pending: s.pending }; });
  const phase = (page) => page.evaluate(() => document.body.dataset.phase);
  const invoked = (page, cmd) => page.evaluate((c) => window.__log.filter((x) => x[0] === c).map((x) => x[1]), cmd);
  const done = async (page, name) => {
    const v = await page.evaluate(() => window.__violations);
    check(`${name}: no page errors`, page.errors.length === 0, page.errors.join(" | "));
    check(`${name}: nothing blocked by the security policy`, v.length === 0, v.join(" | "));
    const s = await stats(page);
    check(`${name}: no view was thrown away while still being made`, s.bad === 0, JSON.stringify(s));
    await page.close();
  };
  const ANA = "aaaaaaaa-0000-0000-0000-000000000002";

  // ---- A. one-to-one video call
  {
    console.log("A. one-to-one video call");
    const page = await open({ kind: "user", userIds: [ANA], title: "Marta Ribeiro", video: true, fallbackUrl: "https://teams.microsoft.com/l/call/0/0?users=marta%40example.com" });
    await page.waitForFunction(() => window.__fake && window.__fake.call && window.__fake.call.state === "Connected");
    await wait(150);
    const info = await page.evaluate(() => { const c = window.__fake.call; return { how: c.how, target: c.target, cams: c.options.videoOptions.localVideoStreams.length, muted: c.options.audioOptions.muted, token: window.__fake.tokens[0], refresher: typeof window.__fake.credentialOptions.tokenRefresher, constraints: window.__fake.constraints }; });
    check("call placed to the Teams user", info.how === "startCall" && info.target.microsoftTeamsUserId === ANA, JSON.stringify(info.target));
    check("camera sent from the start, microphone on", info.cams === 1 && info.muted === false);
    check("token passed with an explicit expiry", info.token.token === "acs-token" && info.token.expiresOnTimestamp === Date.parse("2031-03-04T05:06:07.123+00:00"), JSON.stringify(info.token));
    check("sending capped at 720p / 30", info.constraints.length === 1 && info.constraints[0].frameHeight.max === 720 && info.constraints[0].frameRate.max === 30, JSON.stringify(info.constraints));
    check("phase is call", (await phase(page)) === "call");
    check("own picture shown", await page.evaluate(() => !document.getElementById("self").hidden && document.getElementById("self").children.length === 1));
    check("presence told about the call", (await invoked(page, "call_presence")).some((a) => a.inCall === true));
    await page.evaluate(() => { window.__marta = window.__fake.call.join(2, "Marta Ribeiro", true); });
    await wait(250);
    let s = await stats(page);
    check("the other person's video is on", s.active === 1 && (await page.locator(".tile.has-video").count()) === 1, JSON.stringify(s));
    const box = await page.locator(".tile").first().boundingBox();
    check("one person fills the room", box.width > 1000 && box.height > 500, JSON.stringify(box));
    await page.evaluate(() => window.__marta.speak(true));
    await wait(120);
    await page.screenshot({ path: `${out}/call-1-one-to-one.png` });
    // camera off and on
    await page.click("#camera"); await wait(200);
    let c = await page.evaluate(() => ({ log: window.__fake.call.log, closed: window.__fake.camerasClosed, selfHidden: document.getElementById("self").hidden }));
    check("camera off: stopped, released, own picture gone", c.log.includes("stopVideo") && c.closed === 1 && c.selfHidden, JSON.stringify(c));
    await page.click("#camera"); await wait(200);
    c = await page.evaluate(() => ({ log: window.__fake.call.log, selfHidden: document.getElementById("self").hidden }));
    check("camera on again", c.log.filter((x) => x === "startVideo").length === 1 && !c.selfHidden, JSON.stringify(c));
    await page.click("#mic"); await wait(50);
    check("mute works", await page.evaluate(() => window.__fake.call.isMuted && document.getElementById("mic").classList.contains("off")));
    // their video stops and comes back
    await page.evaluate(() => window.__marta.videoStreams[0].setAvailable(false)); await wait(150);
    s = await stats(page);
    check("their camera off: view released", s.active === 0 && (await page.locator(".tile.has-video").count()) === 0, JSON.stringify(s));
    await page.evaluate(() => window.__marta.videoStreams[0].setAvailable(true)); await wait(250);
    s = await stats(page);
    check("their camera back: view made again", s.active === 1 && s.made === 2, JSON.stringify(s));
    // hang up
    await page.click("#leave"); await wait(1300);
    s = await stats(page);
    const end = await page.evaluate(() => ({ log: window.__fake.call.log, closed: window.__fake.camerasClosed, cams: window.__fake.cameras, listeners: window.__marta.count() + window.__marta.videoStreams[0].count() }));
    check("hang up: every view released, camera released", s.active === 0 && end.log.includes("hangUp") && end.closed === end.cams, JSON.stringify({ s, end }));
    check("hang up: no listeners left on the other person", end.listeners === 0, String(end.listeners));
    check("hang up: window asked to close, presence cleared", (await invoked(page, "call_window")).some((a) => a.action === "close") && (await invoked(page, "call_presence")).at(-1).inCall === false);
    await done(page, "A");
  }

  // ---- B. a big call
  {
    console.log("B. twelve people with cameras");
    const page = await open({ kind: "group", userIds: [ANA], threadId: "19:abc@thread.v2", title: "Release crew", video: false });
    await page.waitForFunction(() => window.__fake && window.__fake.call && window.__fake.call.state === "Connected");
    const names = ["Marta Ribeiro", "Jonas Weber", "Inês Duarte", "Rui Martins", "Sofia Almeida", "Tomás Ferreira", "Daniel Costa", "Ana Lopes", "Bruno Sá", "Carla Nunes", "Diogo Reis", "Eva Matos"];
    await page.evaluate((names) => { window.__p = names.map((n, i) => window.__fake.call.join(i + 1, n, true)); }, names);
    await wait(400);
    let s = await stats(page);
    const call = await page.evaluate(() => ({ target: window.__fake.call.target.length, thread: window.__fake.call.options.threadId, video: window.__fake.call.options.videoOptions }));
    check("group call carries the chat it belongs to", call.thread === "19:abc@thread.v2" && call.target === 1 && call.video === undefined, JSON.stringify(call));
    check("4 videos on (the library's advice), not 12", s.active === 4 && s.peakHeld <= 4, JSON.stringify(s));
    check("9 people on screen", (await page.locator(".tile").count()) === 9);
    check("says how many videos are showing", (await page.textContent("#note")).startsWith("Showing 4 of 12 videos"), await page.textContent("#note"));
    check("counts everyone", (await page.textContent("#count")) === "13 people");
    await page.screenshot({ path: `${out}/call-2-twelve-people.png` });
    // someone off screen speaks
    await page.evaluate(() => { window.__p[10].speak(true); window.__fake.call.setSpeakers([window.__p[10]]); });
    await wait(400);
    s = await stats(page);
    const tenOn = await page.evaluate(() => [...document.querySelectorAll(".tile.has-video .name")].map((n) => n.textContent));
    check("the speaker gets a video, still only 4", s.active === 4 && s.peakHeld <= 4 && tenOn.includes("Diogo Reis"), JSON.stringify({ s, tenOn }));
    // quick chatter does not swap tiles back and forth
    const before = s.made;
    await page.evaluate(() => { window.__p[10].speak(false); });
    await wait(100);
    s = await stats(page);
    check("a pause in speech does not swap videos", s.made === before, JSON.stringify(s));
    // the library says the computer is struggling
    await page.evaluate(() => window.__fake.call.setOvc(1, "performance")); await wait(300);
    s = await stats(page);
    let cons = await page.evaluate(() => window.__fake.constraints.at(-1));
    check("struggling computer: 1 video, and a smaller picture is sent", s.active === 1 && cons.frameHeight.max === 360 && cons.frameRate.max === 15, JSON.stringify({ s, cons }));
    check("says why", (await page.textContent("#note")).includes("to keep this computer responsive"), await page.textContent("#note"));
    await page.evaluate(() => window.__fake.call.setOvc(6, "bandwidth")); await wait(500);
    s = await stats(page);
    cons = await page.evaluate(() => window.__fake.constraints.at(-1));
    check("recovered: 6 videos, full picture sent again", s.active === 6 && cons.frameHeight.max === 720 && s.peakHeld <= 6, JSON.stringify({ s, cons }));
    // data saver
    await page.click("#saver"); await wait(300);
    s = await stats(page);
    cons = await page.evaluate(() => window.__fake.constraints.at(-1));
    check("data saver: 1 video, smaller picture", s.active === 1 && cons.frameHeight.max === 360, JSON.stringify({ s, cons }));
    await page.click("#saver"); await wait(500);
    s = await stats(page);
    check("data saver off: back to 6", s.active === 6, JSON.stringify(s));
    // hidden window
    await page.evaluate(() => window.__setHidden(true)); await wait(150);
    s = await stats(page);
    check("window hidden: no video at all", s.active === 0 && s.pending === 0, JSON.stringify(s));
    await page.evaluate(() => { window.__p[3].speak(true); window.__fake.call.setOvc(5, "bandwidth"); }); await wait(400);
    s = await stats(page);
    check("still none while hidden, whatever happens in the call", s.active === 0 && s.pending === 0, JSON.stringify(s));
    await page.evaluate(() => window.__setHidden(false)); await wait(500);
    s = await stats(page);
    check("window back: videos return", s.active === 5, JSON.stringify(s));
    // hide and show quickly, while views are still being made
    await page.evaluate(() => { window.__fake.createDelay = 150; });
    for (let i = 0; i < 6; i++) { await page.evaluate((h) => window.__setHidden(h), i % 2 === 0); await wait(40); }
    await page.evaluate(() => window.__setHidden(false)); await wait(1200);
    s = await stats(page);
    check("rapid hide/show settles at the right number", s.active === 5 && s.pending === 0 && s.peakHeld <= 6, JSON.stringify(s));
    await page.evaluate(() => { window.__fake.createDelay = 40; });
    // screen share
    await page.evaluate(() => { window.__screen = window.__p[1].addStream("ScreenSharing"); }); await wait(600);
    s = await stats(page);
    const share = await page.evaluate(() => ({ shown: !document.getElementById("screen").hidden, scaling: document.querySelector("#screen-video .fake-video")?.dataset.scaling, tiles: document.querySelectorAll(".tile").length, label: document.getElementById("screen-label").textContent }));
    check("shared screen shown whole, with 4 people beside it", share.shown && share.scaling === "Fit" && share.tiles === 4 && share.label === "Jonas Weber is sharing", JSON.stringify(share));
    check("screen + 4 cameras = 5 videos", s.active === 5 && s.peakHeld <= 6, JSON.stringify(s));
    await page.screenshot({ path: `${out}/call-3-screen-share.png` });
    await page.click("#saver"); await wait(300);
    s = await stats(page);
    check("data saver with a shared screen: the screen only", s.active === 1 && (await page.locator("#screen-video .fake-video").count()) === 1, JSON.stringify(s));
    await page.click("#saver"); await wait(400);
    await page.evaluate(() => window.__p[1].removeStream(window.__screen)); await wait(500);
    s = await stats(page);
    check("sharing stopped: back to the grid", s.active === 5 && (await page.evaluate(() => document.getElementById("screen").hidden)) && (await page.locator(".tile").count()) === 9, JSON.stringify(s));
    // someone with video leaves
    const left = await page.evaluate(() => { const on = [...document.querySelectorAll(".tile.has-video .name")].map((n) => n.textContent); const p = window.__p.find((x) => x.displayName === on[0]); window.__gone = p; window.__fake.call.leave(p); return on[0]; });
    await wait(400);
    s = await stats(page);
    const after = await page.evaluate(() => ({ names: [...document.querySelectorAll(".tile .name")].map((n) => n.textContent), listeners: window.__gone.count() + window.__gone.videoStreams[0].count() }));
    check("someone leaves: tile gone, listeners gone, another video takes the place", !after.names.includes(left) && after.listeners === 0 && s.active === 5, JSON.stringify({ after, s }));
    // small window
    await page.setViewportSize({ width: 430, height: 330 }); await wait(500);
    s = await stats(page);
    const small = await page.locator(".tile").count();
    check("small window: 4 small tiles fit, so 4 people and at most 4 videos", small === 4 && s.active === 4, JSON.stringify({ small, s }));
    await page.screenshot({ path: `${out}/call-4-small-window.png` });
    await page.setViewportSize({ width: 1040, height: 660 }); await wait(500);
    // the library's own ceiling
    await page.evaluate(() => { window.__fake.maxActive = 5; window.__fake.call.setOvc(8, "bandwidth"); }); await wait(900);
    s = await stats(page);
    const madeThen = s.made + s.failed;
    await wait(1200);
    const s2 = await stats(page);
    check("library refuses more than 5: stays at 5 without hammering it", s2.active === 5 && s.failed === 3 && (s2.made + s2.failed) === madeThen, JSON.stringify({ s, s2 }));
    await wait(5200);
    const s3 = await stats(page);
    check("...and still not retrying six seconds later", s3.active === 5 && (s3.made + s3.failed) === madeThen, JSON.stringify(s3));
    // the service ends the call
    await page.evaluate(() => window.__fake.call.set("Disconnected", { code: 408, subCode: 10057 })); await wait(300);
    s = await stats(page);
    check("call cut off: views released and the reason shown", s.active === 0 && (await phase(page)) === "message" && (await page.textContent("#message-text")).length > 0, await page.textContent("#message-text"));
    await done(page, "B");
  }

  // ---- C. meeting lobby
  {
    console.log("C. joining a meeting");
    const link = "https://teams.microsoft.com/l/meetup-join/19%3ameeting_x%40thread.v2/0";
    const page = await open({ kind: "meeting", joinUrl: link, title: "Design review", video: false, fallbackUrl: link });
    await page.waitForFunction(() => document.body.dataset.phase === "lobby");
    check("nothing is loaded or connected before Join", await page.evaluate(() => !window.__fake));
    await page.screenshot({ path: `${out}/call-5-lobby.png` });
    await page.uncheck("#lobby-mic");
    await page.click("#lobby-join");
    await page.waitForFunction(() => window.__fake && window.__fake.call && window.__fake.call.state === "Connected");
    const info = await page.evaluate(() => { const c = window.__fake.call; return { how: c.how, link: c.target.meetingLink, muted: c.options.audioOptions.muted, video: c.options.videoOptions, asked: window.__fake.asked }; });
    check("joined by link, muted, without camera", info.how === "join" && info.link === link && info.muted === true && info.video === undefined && info.asked.video === false, JSON.stringify(info));
    await page.evaluate(() => window.__fake.call.set("InLobby")); await wait(100);
    check("waiting room is explained", (await page.textContent("#status")).includes("let you in"));
    await page.click("#share"); await wait(100);
    check("screen sharing starts and says so", await page.evaluate(() => window.__fake.call.log.includes("startScreenSharing") && !document.getElementById("sharing-note").hidden));
    await done(page, "C");
  }

  // ---- D. incoming call in a window kept in the background
  {
    console.log("D. incoming call");
    const page = await open({ kind: "standby" });
    await page.waitForFunction(() => window.__fake && window.__fake.agent);
    check("standby: signed in to the calling service, window not shown", (await invoked(page, "call_window")).length === 0 && (await phase(page)) === "idle");
    await page.evaluate(() => window.__fake.agent.incoming("Sofia Almeida")); await wait(150);
    check("rings: window shown and asks for attention", (await phase(page)) === "incoming" && (await invoked(page, "call_window")).map((a) => a.action).join() === "show,attention" && (await invoked(page, "notify")).length === 1);
    await page.screenshot({ path: `${out}/call-6-incoming.png` });
    await page.click("#incoming-audio");
    await page.waitForFunction(() => window.__fake.call && window.__fake.call.state === "Connected");
    check("answered", await page.evaluate(() => window.__fake.call.how === "accept" && document.body.dataset.phase === "call" && document.getElementById("title").textContent === "Sofia Almeida"));
    // a second call rings while busy: ignored here
    await page.evaluate(() => window.__fake.agent.incoming("Rui Martins")); await wait(100);
    check("a second call does not interrupt", (await phase(page)) === "call");
    // the user closes the kept window
    await page.evaluate(() => window.__emit("call-hangup")); await wait(1300);
    check("closing the window ends the call", await page.evaluate(() => window.__fake.call.log.includes("hangUp") && document.body.dataset.phase === "idle"));
    // a new call request reaches the same window
    await page.evaluate((id) => { window.__pending = { kind: "user", userIds: [id], title: "Tomás Ferreira", video: false }; window.__emit("call-request"); }, ANA);
    await page.waitForFunction(() => window.__fake.calls.length === 2 && window.__fake.call.state === "Connected");
    check("the kept window places the next call without signing in again", await page.evaluate(() => window.__fake.agents.length === 1 && window.__fake.call.how === "startCall"));
    // declined incoming
    await page.click("#leave"); await wait(1300);
    await page.evaluate(() => window.__fake.agent.incoming("Daniel Costa")); await wait(100);
    await page.click("#incoming-decline"); await wait(100);
    check("declining rejects the call", await page.evaluate(() => window.__fake.incoming.rejected === true && document.body.dataset.phase === "idle"));
    await page.evaluate(() => { const i = window.__fake.agent.incoming("Eva Matos"); setTimeout(() => i.emit("callEnded"), 80); }); await wait(250);
    check("caller gives up: ringing stops", (await phase(page)) === "idle");
    await done(page, "D");
  }

  // ---- E. failures
  {
    console.log("E. when it cannot work");
    const fb = "https://teams.microsoft.com/l/call/0/0?users=marta%40example.com";
    let page = await open({ kind: "user", userIds: [ANA], title: "Marta Ribeiro", video: false, fallbackUrl: fb }, `&tokenError=${encodeURIComponent(JSON.stringify({ kind: "consent", message: "AADSTS65001" }))}`);
    await page.waitForFunction(() => document.body.dataset.phase === "message" && !document.getElementById("message-teams").hidden);
    check("permission not granted yet: says to sign in again", (await page.textContent("#message-text")).includes("sign out and sign in again"));
    check("the library was not even loaded", await page.evaluate(() => !window.__fake));
    await page.screenshot({ path: `${out}/call-7-problem.png` });
    await page.click("#message-teams"); await wait(100);
    check("Open in Microsoft Teams instead opens the same call there, and closes", (await invoked(page, "open_link"))[0].url === fb && (await invoked(page, "call_window")).some((a) => a.action === "close"));
    page.errors = [];
    await done(page, "E1");

    page = await open({ kind: "user", userIds: [ANA], title: "Marta Ribeiro", video: false, fallbackUrl: fb });
    await page.waitForFunction(() => window.__fake && window.__fake.call && window.__fake.call.state === "Connected");
    await page.close();
    page = await open({ kind: "user", userIds: [ANA], title: "Marta Ribeiro", video: true, fallbackUrl: fb });
    await page.waitForFunction(() => window.__fake && window.__fake.call);
    await page.evaluate(() => { window.__fake.neverConnect = true; window.__fake.call.set("Disconnected", { code: 603, subCode: 0 }); }); await wait(200);
    check("declined by the other person: says so", (await page.textContent("#message-text")) === "The call was declined." && await page.evaluate(() => window.__fake.camerasClosed === window.__fake.cameras));
    await done(page, "E2");

    page = await open({ kind: "user", userIds: [ANA], title: "Marta Ribeiro", video: false, fallbackUrl: fb });
    await page.waitForFunction(() => window.__fake && window.__fake.call);
    await page.evaluate(() => window.__fake.call.set("Disconnected", { code: 403, subCode: 5000 })); await wait(200);
    check("refused by the service: offers Teams, shows the code", !(await page.evaluate(() => document.getElementById("message-teams").hidden)) && (await page.textContent("#message-detail")).includes("403/5000"));
    await done(page, "E3");
  }

  await browser.close();
  server.close();
  console.log(failures ? `\n${failures} CHECK(S) FAILED` : "\nALL CALL CHECKS PASSED");
  process.exit(failures ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(2); });
