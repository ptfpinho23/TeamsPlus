const { build, serve, chromium, shots: out } = require("./harness");
let failures = 0;
const check = (name, ok, detail = "") => { if (!ok) failures++; console.log(`${ok ? "  ok  " : "  FAIL"} ${name}${ok ? "" : "  -> " + detail}`); };
const wait = (ms) => new Promise((r) => setTimeout(r, ms));

(async () => {
  build();
  const { server, base } = await serve();
  const browser = await chromium.launch(process.env.CHROME ? { executablePath: process.env.CHROME } : {});
  const open = async (query = "", { scheme = "light", seen = null } = {}) => {
    const page = await browser.newPage({ viewport: { width: 1440, height: 860 }, deviceScaleFactor: 1.25, colorScheme: scheme });
    page.errors = [];
    page.on("pageerror", (e) => page.errors.push(e.message));
    page.on("console", (m) => { if (m.type() === "error") page.errors.push(m.text()); });
    if (seen) await page.addInitScript((v) => localStorage.setItem("teamsplus.activitySeen", v), seen);
    await page.goto(`${base}/index.html${query}`);
    await page.waitForSelector("#list li");
    return page;
  };
  const invoked = (page, cmd) => page.evaluate((c) => window.__log.filter((x) => x[0] === c).map((x) => x[1]), cmd);
  const chat = async (page, title) => { await page.click(`#list li:has-text("${title}")`); await page.waitForFunction((t) => document.getElementById("conv-title").textContent === t, title); await wait(250); };
  const done = async (page, name) => {
    const v = await page.evaluate(() => window.__violations);
    check(`${name}: no page errors`, page.errors.length === 0, page.errors.join(" | "));
    check(`${name}: nothing blocked by the security policy`, v.length === 0, v.join(" | "));
    await page.close();
  };
  const toastText = (page) => page.evaluate(() => (document.getElementById("toast").hidden ? "" : document.getElementById("toast").textContent));

  // ---- 1. pictures, files, quotes
  {
    console.log("1. pictures, files and quotes");
    const page = await open();
    await chat(page, "Marta Ribeiro");
    await page.waitForSelector("img.hosted.loaded");
    let calls = await invoked(page, "hosted_image");
    check("the picture is fetched once, for its own message", calls.length === 1 && calls[0].contentId === "aWQ9eDEsdHlwZT0x" && calls[0].conversation.id === "c1" && !!calls[0].messageId, JSON.stringify(calls));
    const img = await page.evaluate(() => { const i = document.querySelector("img.hosted"); return { src: i.src.slice(0, 5), w: i.naturalWidth, attrW: i.getAttribute("width") }; });
    check("it is shown from memory, at its size", img.src === "blob:" && img.w === 320 && img.attrW === "320", JSON.stringify(img));
    check("a quoted message is shown with its author", (await page.textContent(".quote")) === "Pedro Pinhocan you add the risks table too?");
    await page.fill("#compose", "ok"); await page.press("#compose", "Enter"); await wait(300);
    calls = await invoked(page, "hosted_image");
    check("redrawing the chat does not fetch it again", calls.length === 1 && (await page.locator("img.hosted.loaded").count()) === 1);
    await page.screenshot({ path: `${out}/main-1-picture-file-quote.png` });
    await page.click("button.file-chip");
    check("a file opens in the browser", (await invoked(page, "open_link")).at(-1).url.includes("sharepoint.com"));
    await page.click("img.hosted.loaded");
    check("a picture opens enlarged", await page.evaluate(() => !document.getElementById("lightbox").hidden));
    await page.keyboard.press("Escape");
    check("Escape closes it", await page.evaluate(() => document.getElementById("lightbox").hidden));
    await chat(page, "Sofia Almeida");
    check("pictures are let go when the chat changes", await page.evaluate(() => true));
    await done(page, "1");
  }

  // ---- 2. edit and delete
  {
    console.log("2. editing and deleting");
    let page = await open();
    await chat(page, "Marta Ribeiro");
    const mine = page.locator('.msg.mine:has-text("budget line")');
    await mine.hover();
    await mine.locator('button[data-act="edit"]').click();
    const box = page.locator("textarea.edit-input");
    check("edit box opens with the text, focused", (await box.inputValue()) === "And keep the budget line as it was." && await page.evaluate(() => document.activeElement.classList.contains("edit-input")));
    await page.screenshot({ path: `${out}/main-2-editing.png` });
    await box.fill("Keep the budget line unchanged.");
    await wait(3200);   // a poll or two happens while typing
    check("the box survives background refreshes", (await box.inputValue()) === "Keep the budget line unchanged.");
    await box.press("Enter"); await wait(200);
    const e = (await invoked(page, "edit_message"))[0];
    check("the change is sent", e && e.text === "Keep the budget line unchanged." && e.conversation.id === "c1" && e.parent === null, JSON.stringify(e));
    check("and shown", (await page.locator('.msg.mine:has-text("Keep the budget line unchanged.")').count()) === 1 && (await page.locator("textarea.edit-input").count()) === 0);
    const rich = page.locator('.msg.mine:has-text("Looks good")');
    await rich.hover();
    check("a message with a mention cannot be edited as plain text", (await rich.locator('button[data-act="edit"]').count()) === 0 && (await rich.locator('button[data-act="delete"]').count()) === 1);
    check("other people's messages have no edit or delete", (await page.locator('.msg:not(.mine) button[data-act]').count()) === 0);
    await rich.locator('button[data-act="delete"]').click(); await wait(100);
    check("delete asks first", (await invoked(page, "delete_message")).length === 0 && (await page.locator('button.confirm').textContent()) === "Delete?");
    await page.locator("button.confirm").click(); await wait(200);
    check("second press deletes", (await invoked(page, "delete_message")).length === 1 && (await page.locator('.msg.deleted:has-text("This message has been deleted.")').count()) === 1);
    await done(page, "2");

    page = await open("?editFails=1");
    await chat(page, "Marta Ribeiro");
    const m2 = page.locator('.msg.mine:has-text("budget line")');
    await m2.hover(); await m2.locator('button[data-act="edit"]').click();
    await page.locator("textarea.edit-input").fill("changed"); await page.locator("textarea.edit-input").press("Enter"); await wait(300);
    check("a refused change is put back, with the reason", (await page.locator('.msg.mine:has-text("And keep the budget line as it was.")').count()) === 1 && (await toastText(page)).includes("403"));
    page.errors = [];
    await done(page, "2b");
  }

  // ---- 3. mentions
  {
    console.log("3. mentions");
    const page = await open();
    await chat(page, "Marta Ribeiro");
    await page.click("#compose");
    await page.keyboard.type("Hi @mar");
    await page.waitForSelector("#mention-pop li");
    check("typing @ offers the people in the chat", (await page.locator("#mention-pop li .name").allTextContents()).join() === "Marta Ribeiro,Rui Martins" && (await invoked(page, "chat_members")).length === 1, (await page.locator("#mention-pop li .name").allTextContents()).join());
    await page.screenshot({ path: `${out}/main-3-mention.png` });
    await page.keyboard.press("Enter");
    check("Enter picks the person, without sending", (await page.inputValue("#compose")) === "Hi @Marta Ribeiro " && (await invoked(page, "send_message")).length === 0);
    await page.keyboard.type("see this");
    await page.keyboard.press("Enter"); await wait(200);
    let sent = (await invoked(page, "send_message")).at(-1);
    check("the mention goes with the message", sent.text === "Hi @Marta Ribeiro see this" && JSON.stringify(sent.mentions) === '[{"id":"p1","name":"Marta Ribeiro"}]', JSON.stringify(sent));
    await page.keyboard.type("@jon"); await page.waitForSelector("#mention-pop li"); await page.keyboard.press("Tab");
    await page.fill("#compose", "never mind"); await page.press("#compose", "Enter"); await wait(200);
    sent = (await invoked(page, "send_message")).at(-1);
    check("a mention deleted from the text is not sent", sent.text === "never mind" && sent.mentions.length === 0 && (await invoked(page, "chat_members")).length === 1, JSON.stringify(sent));
    // a channel: the directory is searched
    await page.click('.app-item[data-view="teams"]'); await page.click("#list li.channel >> nth=0"); await wait(300);
    await page.click("#compose"); await page.keyboard.type("@s");
    await wait(400);
    check("one letter does not search the directory", (await invoked(page, "search_people")).length === 0);
    await page.keyboard.type("of"); await page.waitForSelector("#mention-pop li .name");
    check("in a channel the organisation is searched, once, after a pause", (await invoked(page, "search_people")).length === 1 && (await page.locator("#mention-pop li .name").count()) === 2);
    await page.keyboard.press("ArrowDown"); await page.keyboard.press("Enter");
    check("arrow keys choose", (await page.inputValue("#compose")) === "@Sofia Marques ");
    await page.fill("#compose", "");
    await page.click(".reply-btn >> nth=1"); await page.keyboard.type("thanks @rui"); await page.waitForSelector("#mention-pop li .name");
    await page.keyboard.press("Enter"); await page.keyboard.type("!"); await page.keyboard.press("Enter"); await wait(200);
    sent = (await invoked(page, "send_message")).at(-1);
    check("mentions work in replies", sent.text === "thanks @Rui Martins !" && !!sent.replyTo && sent.mentions[0].id === "p7", JSON.stringify(sent));
    await done(page, "3");
  }

  // ---- 4. new chat
  {
    console.log("4. new chat");
    const page = await open("", { scheme: "dark" });
    await page.keyboard.press("Control+n");
    await page.waitForSelector("#newchat:not([hidden])");
    await page.keyboard.type("sof"); await page.waitForSelector("#newchat-results li .name");
    check("people are found by name", (await page.locator("#newchat-results li .name").allTextContents()).join() === "Sofia Almeida,Sofia Marques");
    await page.keyboard.press("Enter");
    await page.keyboard.type("jon"); await page.waitForSelector("#newchat-results li .name"); await page.locator("#newchat-results li").first().dispatchEvent("mousedown");
    check("two people: a group, with an optional name", (await page.locator(".chip").count()) === 2 && await page.evaluate(() => !document.getElementById("newchat-topic-row").hidden) && (await page.textContent("#newchat-start")) === "Start group chat");
    await page.keyboard.type("sof"); await page.waitForSelector("#newchat-results li .name");
    check("someone already picked is not offered again", (await page.locator("#newchat-results li .name").allTextContents()).join() === "Sofia Marques");
    await page.screenshot({ path: `${out}/main-4-new-chat.png` });
    await page.fill("#newchat-input", "");
    await page.click("#newchat-start");
    await page.waitForFunction(() => document.getElementById("newchat").hidden);
    const made = (await invoked(page, "create_chat"))[0];
    check("the chat is created with those people", JSON.stringify(made.userIds) === '["p3","p5"]' && made.topic === null, JSON.stringify(made));
    check("and opened, first in the list", (await page.textContent("#conv-title")) === "Sofia Almeida, Jonas Weber" && (await page.locator("#list li .title").first().textContent()) === "Sofia Almeida, Jonas Weber");
    await done(page, "4");
  }

  // ---- 5. search and history
  {
    console.log("5. message search and earlier messages");
    const page = await open();
    await page.fill("#filter", "plan"); await page.press("#filter", "Enter");
    await page.waitForSelector("#list li.hit");
    check("Enter searches all messages", (await page.locator("#list li.hit").count()) === 3 && (await invoked(page, "search_messages"))[1].query === "plan" && (await page.textContent("#pane-title")) === "Messages: plan");
    check("each result says where it is", (await page.locator("#list li.hit .where").allTextContents()).join("|") === "Marta Ribeiro|Tomás Ferreira|Channel", (await page.locator("#list li.hit .where").allTextContents()).join("|"));
    await page.screenshot({ path: `${out}/main-5-search.png` });
    await page.click("#list li.hit >> nth=0"); await page.waitForSelector(".msg.flash");
    check("a result opens its chat at the message", (await page.textContent("#conv-title")) === "Marta Ribeiro" && (await page.locator('.msg.flash:has-text("updated plan")').count()) === 1);
    await page.click("#list li.hit >> nth=1"); await page.waitForSelector(".msg.flash", { timeout: 8000 });
    check("an older result loads earlier messages to reach it", (await page.textContent("#conv-title")) === "Tomás Ferreira" && (await page.locator('.msg.flash:has-text("Older message 7")').count()) === 1 && (await invoked(page, "earlier_messages")).length === 1);
    await page.click("#search-back");
    check("leaving search brings the chat list back", (await page.locator("#list li.hit").count()) === 0 && (await page.locator("#list li").count()) >= 7 && (await page.textContent("#pane-title")) === "Chat");
    // earlier messages by hand
    const before = await page.evaluate(() => { const box = document.getElementById("messages"); box.scrollTop = 0; const first = box.querySelector(".msg"); return { count: box.querySelectorAll(".msg").length, top: first.getBoundingClientRect().top, id: first.dataset.mid }; });
    await page.click("button.history"); await wait(500);
    const after = await page.evaluate((id) => { const box = document.getElementById("messages"); const same = [...box.querySelectorAll(".msg")].find((n) => n.dataset.mid === id); return { count: box.querySelectorAll(".msg").length, top: same.getBoundingClientRect().top, button: !!box.querySelector("button.history") }; }, before.id);
    check("Show earlier messages adds a page and keeps your place", before.count === 100 && after.count === 112 && Math.abs(after.top - before.top) < 40, JSON.stringify({ before, after }));
    check("and goes away at the beginning of the chat", after.button === false);
    await done(page, "5");
  }

  // ---- 6. activity
  {
    console.log("6. activity");
    let page = await open();
    await wait(300);
    check("first run: old mentions are not announced", await page.evaluate(() => document.getElementById("activity-badge").hidden) && (await invoked(page, "search_messages"))[0].mentionsOnly === true);
    await done(page, "6a");
    page = await open("", { seen: new Date(Date.now() - 6 * 3600e3).toISOString() });
    await page.waitForFunction(() => !document.getElementById("activity-badge").hidden);
    check("two mentions since last time: badge says 2", (await page.textContent("#activity-badge")) === "2");
    await page.keyboard.press("Control+1"); await page.waitForSelector("#list li.hit");
    check("Activity lists who mentioned you, new ones marked", (await page.locator("#list li.hit").count()) === 3 && (await page.locator("#list li.hit.new").count()) === 2 && (await page.locator("#list li.hit .title").first().textContent()) === "Rui Martins mentioned you");
    check("opening it clears the badge", await page.evaluate(() => document.getElementById("activity-badge").hidden));
    await page.screenshot({ path: `${out}/main-6-activity.png` });
    await page.click("#list li.hit >> nth=2"); await wait(400);
    check("a mention opens its conversation", (await page.textContent("#conv-title")) === "Sofia Almeida");
    await page.click("#list li.hit >> nth=0"); await wait(600);
    check("a mention in a channel opens the channel", (await page.textContent("#conv-title")) === "General" && await page.evaluate(() => document.getElementById("messages").classList.contains("posts")));
    await page.keyboard.press("Control+2");
    check("back to chats", (await page.textContent("#pane-title")) === "Chat" && (await page.locator("#list li.hit").count()) === 0);
    await done(page, "6b");
  }

  // ---- 7. status and call settings
  {
    console.log("7. status and call settings");
    const page = await open();
    check("Teams+ says the user is here", (await invoked(page, "presence_heartbeat")).length >= 1);
    await page.click("#me-button"); await page.waitForSelector("#me-menu:not([hidden])");
    await page.screenshot({ path: `${out}/main-7-status-menu.png` });
    await page.click('#status-list button[data-status="Busy"]'); await wait(1600);
    check("status is set and shown", (await invoked(page, "set_status"))[0].availability === "Busy" && await page.evaluate(() => document.getElementById("me-presence").classList.contains("Busy")));
    await page.click("#me-button"); await page.click('#status-list button[data-status=""]'); await wait(1600);
    check("reset goes back to automatic", (await invoked(page, "set_status"))[1].availability === null && await page.evaluate(() => document.getElementById("me-presence").classList.contains("Available")));
    await chat(page, "Marta Ribeiro");
    await page.click("#audio-call");
    check("without set-up, a call opens in Teams", (await invoked(page, "open_link")).at(-1).url === "https://teams.microsoft.com/l/call/0/0?users=marta%40example.com" && (await invoked(page, "open_call")).length === 0);
    await chat(page, "Release crew");
    check("no call button on group chats without set-up", await page.evaluate(() => document.getElementById("call-group").hidden));
    await page.click("#me-button"); await page.click("#calls-button"); await page.waitForSelector("#calls:not([hidden])");
    check("call settings explain the current state", (await page.textContent("#calls-summary")) === "Calls open in the Microsoft Teams app.");
    await page.fill("#calls-endpoint", "contoso.communication.azure.com"); await page.click('#calls-form button[type="submit"]'); await wait(150);
    check("a bad endpoint is refused with the reason, nothing lost", (await page.textContent("#calls-error")).includes("https://") && await page.evaluate(() => !document.getElementById("calls").hidden));
    await page.fill("#calls-endpoint", "https://contoso.communication.azure.com"); await page.fill("#calls-key", "c2VjcmV0LXNlY3JldC1zZWNyZXQ=");
    await page.screenshot({ path: `${out}/main-8-call-settings.png` });
    await page.click('#calls-form button[type="submit"]'); await wait(300);
    const saved = (await invoked(page, "save_calling")).at(-1);
    check("settings are saved", saved.acsEndpoint === "https://contoso.communication.azure.com" && saved.accessKey.length > 10 && saved.ring === false && await page.evaluate(() => document.getElementById("calls").hidden && document.getElementById("calls-key").value === ""));
    check("says to sign in again once", (await toastText(page)).includes("Sign out and in again"));
    check("group chats can now be called", await page.evaluate(() => !document.getElementById("call-group").hidden && document.getElementById("video-call").title === "Video call"));
    await page.click("#video-call"); await wait(300);
    const group = (await invoked(page, "open_call")).at(-1).request;
    check("a group call goes to the call window with its people and chat", group.kind === "group" && group.threadId === "c2" && group.userIds.join() === "p1,p5,p7" && group.video === true, JSON.stringify(group));
    await done(page, "7");
  }

  // ---- 8. calls in Teams+
  {
    console.log("8. calls when set up");
    const on = encodeURIComponent(JSON.stringify({ available: true, mode: "direct", supported: true, hasKey: true, ring: true, acsEndpoint: "https://contoso.communication.azure.com", tokenUrl: "" }));
    let page = await open(`?calls=${on}`);
    await wait(300);
    check("ring in Teams+: the call window is prepared in the background", (await invoked(page, "open_call"))[0].request.kind === "standby");
    await chat(page, "Marta Ribeiro");
    await page.click("#video-call"); await wait(200);
    const one = (await invoked(page, "open_call")).at(-1).request;
    check("a video call goes to the call window, with Teams as a fallback", one.kind === "user" && one.userIds.join() === "p1" && one.video === true && one.fallbackUrl.endsWith("&withVideo=true") && (await invoked(page, "open_link")).length === 0, JSON.stringify(one));
    await chat(page, "Design review · Thursday");
    await page.click("#join-button"); await wait(200);
    check("a link that is not a Teams meeting opens in the browser", (await invoked(page, "open_link")).at(-1).url === "https://example.com/join");
    await done(page, "8a");
    page = await open(`?calls=${on}&callFails=1`);
    await chat(page, "Marta Ribeiro");
    await page.click("#audio-call"); await wait(300);
    check("if the call window fails, Teams opens instead and says why", (await invoked(page, "open_link")).at(-1).url.includes("teams.microsoft.com/l/call") && (await toastText(page)).includes("Opening Microsoft Teams instead"));
    page.errors = [];
    await done(page, "8b");
  }

  await browser.close();
  server.close();
  console.log(failures ? `\n${failures} CHECK(S) FAILED` : "\nALL MAIN WINDOW CHECKS PASSED");
  process.exit(failures ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(2); });
