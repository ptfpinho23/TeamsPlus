// Stand-in for the Rust side, with made-up people, so the page can be shown in a browser.
(() => {
  const params = new URLSearchParams(location.search);
  const screen = params.get("screen") || "app";
  const ME = "u-me";
  const now = Date.now();
  const ago = (min) => new Date(now - min * 60000).toISOString();
  const me = { id: ME, displayName: "Pedro Pinho", mail: "pedro@example.com", userPrincipalName: "pedro@example.com" };
  const chats = [
    { id: "c1", title: "Marta Ribeiro", preview: "Perfect, I'll send the draft before lunch", lastActivity: ago(4), kind: "oneOnOne", peerId: "p1", peerEmail: "marta@example.com", unread: false },
    { id: "c2", title: "Release crew", preview: "Jonas: build 0.4.2 is green on all three", lastActivity: ago(22), kind: "group", peerId: null, unread: true },
    { id: "c3", title: "Tomás Ferreira", preview: "You: thanks, that fixed it 🙌", lastActivity: ago(95), kind: "oneOnOne", peerId: "p2", peerEmail: "tomas@example.com" },
    { id: "c4", title: "Design review · Thursday", preview: "Inês: uploaded the new mockups", lastActivity: ago(60 * 26), kind: "meeting", peerId: null, joinUrl: "https://example.com/join" },
    { id: "c5", title: "Sofia Almeida", preview: "Can we move our 1:1 to Friday?", lastActivity: ago(60 * 50), kind: "oneOnOne", peerId: "p3", unread: true },
    { id: "c6", title: "Ana, Rui and 3 others", preview: "Rui: lunch at 12:30?", lastActivity: ago(60 * 24 * 4), kind: "group", peerId: null },
    { id: "c7", title: "Daniel Costa", preview: "Shared the onboarding checklist", lastActivity: ago(60 * 24 * 9), kind: "oneOnOne", peerId: "p4" },
  ];
  let n = 1700000000000;
  const msg = (author, mine, min, html, extra = {}) =>
    ({ id: String(n += 1000), author, mine, created: ago(min), modified: ago(min), html, edited: false, deleted: false,
       system: false, subject: null, reactions: [], replies: [], attachments: [],
       text: mine && !/<(?!\/?p>)/.test(html) ? html.replace(/<\/?p>/g, "") : null, ...extra });
  const conversations = {
    c1: [
      msg("Marta Ribeiro", false, 60 * 24 + 30, "<p>Morning! Did the client sign off on the Q1 scope?</p>"),
      msg("Pedro Pinho", true, 60 * 24 + 25, "<p>Not yet, they want one more pass on the timeline.</p>"),
      msg("Marta Ribeiro", false, 38, "<p>Here's the updated plan: <a href=\"https://example.com/plan\" rel=\"noopener noreferrer\">example.com/plan</a></p>"),
      msg("Marta Ribeiro", false, 37, "<p>Main changes are in <b>section 3</b>, the rollout is now in two waves.</p>",
        { reactions: [{ emoji: "👍", count: 1, mine: true }] }),
      msg("Pedro Pinho", true, 12, "<p>Looks good. <span class=\"mention\">Marta Ribeiro</span> can you add the risks table too?</p>"),
      msg("Pedro Pinho", true, 11, "<p>And keep the budget line as it was.</p>", { edited: true }),
      msg("Marta Ribeiro", false, 9, "<p>Here is the chart, and the file it came from.</p><img class=\"hosted\" data-hosted=\"aWQ9eDEsdHlwZT0x\" alt=\"Image\" width=\"320\" height=\"180\">",
        { attachments: [{ kind: "file", name: "Rollout plan Q1.xlsx", url: "https://contoso.sharepoint.com/sites/x/Rollout%20plan%20Q1.xlsx", author: null, preview: null }] }),
      msg("Marta Ribeiro", false, 8, "<p>Yes, added on page 2.</p>",
        { attachments: [{ kind: "quote", name: "", url: null, author: "Pedro Pinho", preview: "can you add the risks table too?" }] }),
      msg("Marta Ribeiro", false, 4, "<p>Perfect, I'll send the draft before lunch 👍</p>",
        { reactions: [{ emoji: "❤️", count: 1, mine: false }, { emoji: "😆", count: 2, mine: true }] }),
    ],
    posts: [
      msg("Jonas Weber", false, 60 * 20, "<p>Builds for all three systems are green. Installers are in the release.</p><ul><li>Faster chat list</li><li>Fixed sign-in on Linux</li><li>Smaller installer</li></ul>",
        { subject: "Release 0.4.2 is out 🎉", reactions: [{ emoji: "🎉", count: 5, mine: true }, { emoji: "👍", count: 3, mine: false }],
          replies: [
            msg("Inês Duarte", false, 60 * 19, "<p>Nice! Changelog is updated.</p>"),
            msg("Rui Martins", false, 60 * 18, "<p>Tested on Windows 11, all good.</p>"),
            msg("Sofia Almeida", false, 60 * 5, "<p>macOS too 🍏</p>", { reactions: [{ emoji: "👍", count: 1, mine: false }] }),
            msg("Pedro Pinho", true, 60 * 4, "<p>Thanks all. Next up is offline drafts.</p>"),
          ] }),
      msg("Rui Martins", false, 45, "<p>Who can review the notification changes today? <span class=\"mention\">Pedro Pinho</span></p>",
        { replies: [msg("Pedro Pinho", true, 30, "<p>I'll take it after lunch.</p>")] }),
    ],
    general: [
      msg("Teams", false, 60 * 30, "", { system: true }),
      msg("Jonas Weber", false, 60 * 3, "<p><b>Release 0.4.2</b> is out 🎉</p><ul><li>Faster chat list</li><li>Fixed sign-in on Linux</li><li>Smaller installer</li></ul>"),
      msg("Inês Duarte", false, 60 * 2 + 40, "<p>Nice! Notes for the changelog:</p><pre>cargo tauri build --target universal-apple-darwin</pre>"),
      msg("Pedro Pinho", true, 60 * 2, "<p>Thanks all. Next up is offline drafts.</p>"),
      msg("Rui Martins", false, 50, "<blockquote>Next up is offline drafts.</blockquote><p>I can take that one.</p>"),
    ],
  };
  conversations.c3 = Array.from({ length: 50 }, (_, i) =>
    msg(i % 3 ? "Tomás Ferreira" : "Pedro Pinho", i % 3 === 0, 200 + (50 - i) * 7, `<p>Message number ${i + 51} about the migration</p>`));
  const older = (from, count) => Array.from({ length: count }, (_, i) =>
    ({ ...msg(i % 2 ? "Tomás Ferreira" : "Pedro Pinho", i % 2 === 0, 60 * 24 * 3 + (count - i) * 5, `<p>Older message ${from + i}</p>`), id: String(1600000000000 + from + i) }));
  const people = [
    { id: "p1", name: "Marta Ribeiro", email: "marta@example.com" }, { id: "p2", name: "Tomás Ferreira", email: "tomas@example.com" },
    { id: "p3", name: "Sofia Almeida", email: "sofia@example.com" }, { id: "p4", name: "Daniel Costa", email: "daniel@example.com" },
    { id: "p5", name: "Jonas Weber", email: "jonas@example.com" }, { id: "p6", name: "Inês Duarte", email: "ines@example.com" },
    { id: "p7", name: "Rui Martins", email: "rui@example.com" }, { id: "p8", name: "Sofia Marques", email: "sofia.marques@example.com" },
  ];
  const calls = JSON.parse(params.get("calls") || "null") || { available: false, mode: "off", supported: true, hasKey: false, ring: false, acsEndpoint: "", tokenUrl: "" };
  const log = (window.__log = []);
  window.__violations = [];
  document.addEventListener("securitypolicyviolation", (e) => window.__violations.push(`${e.violatedDirective} ${e.blockedURI}`));
  let status = "Available";
  const picture = async () => {
    const c = document.createElement("canvas"); c.width = 320; c.height = 180;
    const g = c.getContext("2d");
    g.fillStyle = "#f4f5fb"; g.fillRect(0, 0, 320, 180);
    [[30, 110], [80, 70], [130, 95], [180, 50], [230, 75], [280, 30]].forEach(([x, y], i) => { g.fillStyle = i % 2 ? "#5b5fc7" : "#9aa0ee"; g.fillRect(x - 14, y, 28, 160 - y); });
    g.fillStyle = "#333"; g.font = "600 13px sans-serif"; g.fillText("Rollout by week", 12, 20);
    const blob = await new Promise((r) => c.toBlob(r, "image/png"));
    return blob.arrayBuffer();
  };
  const hits = (list) => list.map(([messageId, min, author, summary, conversation]) => ({ messageId, created: ago(min), author, summary, conversation, webUrl: "https://teams.microsoft.com/l/message/x" }));
  const teams = [
    { id: "t1", name: "Engineering", channels: [{ id: "general", name: "General" }, { id: "x1", name: "builds" }, { id: "x2", name: "incidents" }, { id: "x3", name: "releases" }] },
    { id: "t2", name: "Product", channels: [{ id: "general", name: "General" }, { id: "x4", name: "roadmap" }, { id: "x5", name: "research" }] },
    { id: "t3", name: "Lisbon office", channels: [{ id: "general", name: "General" }, { id: "x6", name: "lunch" }] },
  ];
  const presence = { p1: "Available", p2: "Busy", p3: "Away", p4: "Offline" };
  const handlers = {
    status: () => screen === "setup" ? { configured: false, signedIn: false, me: null, settings: null }
      : screen === "signin" ? { configured: true, signedIn: false, me: null, settings: null }
      : { configured: true, signedIn: true, me, settings: null },
    list_chats: () => chats,
    list_teams: () => teams,
    my_presence: () => ({ availability: status, activity: status }),
    presences: ({ ids }) => ids.map((id) => [id, { availability: presence[id] || "Offline", activity: "" }]),
    list_messages: ({ conversation, since }) => since ? [] :
      conversation.kind === "chat" ? (conversations[conversation.id] || conversations.c1) : conversations.posts,
    stats: () => ({ requests: 37, bytes: 184320 }),
    get_window_style: () => ({ platform: "windows", glass: true, customControls: true }),
    set_reaction: () => null,
    mark_read: () => null,
    notify: () => null,
    list_events: ({ start }) => {
      const monday = new Date(start);
      const at = (day, h, m = 0) => { const d = new Date(monday); d.setDate(d.getDate() + day); d.setHours(h, m, 0, 0); return d.toISOString(); };
      const today = (new Date().getDay() + 6) % 7;
      const nowH = new Date().getHours();
      const ev = (id, subject, day, h1, m1, h2, m2, extra = {}) => ({ id, subject, start: at(day, h1, m1), end: at(day, h2, m2),
        allDay: false, cancelled: false, showAs: "busy", location: "", organizer: "Marta Ribeiro", isOrganizer: false,
        joinUrl: "https://example.com/join/" + id, response: "accepted", ...extra });
      const iso = (day) => { const d = new Date(monday); d.setDate(d.getDate() + day); return d.toISOString().slice(0, 10); };
      return [
        ev("a", "Daily stand-up", 0, 9, 30, 9, 45), ev("b", "Daily stand-up", 1, 9, 30, 9, 45), ev("c", "Daily stand-up", 2, 9, 30, 9, 45),
        ev("d", "Daily stand-up", 3, 9, 30, 9, 45), ev("e", "Daily stand-up", 4, 9, 30, 9, 45),
        ev("f", "Q1 planning", 0, 11, 0, 12, 30, { location: "Room Tejo", organizer: "Pedro Pinho", isOrganizer: true }),
        ev("g", "Design review", 3, 14, 0, 15, 0, { organizer: "Inês Duarte" }),
        ev("h", "Customer call: rollout", 1, 15, 0, 16, 0, { response: "tentativelyAccepted", showAs: "tentative" }),
        ev("i", "1:1 Sofia", 2, 16, 30, 17, 0),
        ev("j", "Lunch", 2, 12, 30, 13, 30, { joinUrl: null, showAs: "free", location: "Cantina" }),
        ev("k", "Release sync", today, Math.max(8, nowH), 0, Math.max(8, nowH) + 1, 0, { location: "Online" }),
        ev("l", "Interview: frontend", today, Math.max(8, nowH), 30, Math.max(8, nowH) + 1, 30, { organizer: "Rui Martins" }),
        ev("m", "Vendor demo", 4, 10, 0, 11, 0, { cancelled: true }),
        { id: "n", subject: "Marta out of office", start: iso(3), end: iso(5), allDay: true, cancelled: false, showAs: "free",
          location: "", organizer: "Marta Ribeiro", isOrganizer: false, joinUrl: null, response: "none" },
      ];
    },
    send_message: ({ text }) => msg("Pedro Pinho", true, 0, `<p>${text}</p>`),
    presence_heartbeat: () => null,
    call_setup: () => calls,
    save_calling: (a) => { if (a.acsEndpoint && !a.acsEndpoint.startsWith("https://")) throw { kind: "calling", message: "calls are not available: the endpoint must start with https://" }; Object.assign(calls, { acsEndpoint: a.acsEndpoint, tokenUrl: a.tokenUrl, ring: a.ring, mode: a.acsEndpoint ? "direct" : "off", hasKey: !!a.accessKey, available: !!a.acsEndpoint && !!a.accessKey }); return null; },
    open_call: () => { if (params.get("callFails")) throw { kind: "calling", message: "calls are not available: the call window could not be shown" }; return null; },
    open_link: () => null,
    set_status: ({ availability }) => { status = availability || "Available"; return null; },
    edit_message: () => { if (params.get("editFails")) throw { kind: "forbidden", message: "Microsoft Graph returned 403" }; return null; },
    delete_message: () => null,
    hosted_image: () => picture(),
    earlier_messages: ({ before }) => { const round = log.filter((x) => x[0] === "earlier_messages").length; return round === 1 ? older(1, 50) : round === 2 ? older(-20, 12).map((m) => ({ ...m, created: ago(60 * 24 * 5), modified: ago(60 * 24 * 5) })) : []; },
    search_people: ({ term }) => people.filter((p) => (p.name + p.email).toLowerCase().includes(term.toLowerCase())),
    chat_members: () => [{ id: ME, name: "Pedro Pinho", email: "pedro@example.com" }, people[0], people[4], people[6]],
    create_chat: ({ userIds, topic }) => ({ id: "new1", title: topic || userIds.map((id) => people.find((p) => p.id === id).name).join(", "), preview: "", lastActivity: ago(0), kind: userIds.length > 1 ? "group" : "oneOnOne", peerId: userIds.length > 1 ? null : userIds[0], peerEmail: userIds.length > 1 ? null : people.find((p) => p.id === userIds[0]).email, unread: false }),
    chat_summary: ({ chatId }) => chats.find((c) => c.id === chatId),
    search_messages: ({ query, mentionsOnly }) => mentionsOnly
      ? hits([["m-a", 14, "Rui Martins", "Who can review the notification changes today? Pedro Pinho", { kind: "channel", teamId: "t1", channelId: "general" }],
              ["m-b", 60 * 5, "Marta Ribeiro", "Pedro Pinho the scope is signed, see section 3", { kind: "chat", id: "c1" }],
              ["m-c", 60 * 30, "Sofia Almeida", "Pedro Pinho can we move our 1:1 to Friday?", { kind: "chat", id: "c5" }]])
      : hits([[conversations.c1[2].id, 38, "Marta Ribeiro", "Here's the updated plan: example.com/plan", { kind: "chat", id: "c1" }],
              ["1600000000007", 60 * 24 * 3, "Tomás Ferreira", "Older message 7 — the plan for the migration", { kind: "chat", id: "c3" }],
              ["m-x", 60 * 24 * 9, "Jonas Weber", "Release plan for 0.4", { kind: "channel", teamId: "t1", channelId: "x3" }]]),
  };
  window.__TAURI__ = { window: { getCurrentWindow: () => ({ minimize() {}, toggleMaximize() {}, close() {} }) }, core: { invoke: async (cmd, args) => {
    log.push([cmd, structuredClone(args || {})]);
    if (!handlers[cmd]) throw { kind: "error", message: `no mock for ${cmd}` };
    return structuredClone(await handlers[cmd](args || {}));
  } } };
})();
