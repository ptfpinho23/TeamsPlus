"use strict";

// Teams+'s interface. All Microsoft Graph work happens in Rust; this file only draws and polls.
// Message HTML arrives already sanitised by the Rust side. Everything else is set as text.
//
// Polling is kept lean:
// - nothing is polled while the window is hidden; it catches up when it comes back;
// - the open chat asks only for messages changed since the last poll, and slows down from
//   every 3 s to every 20 s while nothing happens, and to 15 s or more when the window is not focused;
// - the chat list is refreshed every 15 s (45 s unfocused), presence every 60 s while focused;
// - the calendar is fetched one week per request, cached, and refreshed every 5 minutes only
//   while it is on screen;
// - pictures inside messages are fetched one at a time, only when they scroll into view, and
//   kept only for the conversation on screen;
// - mentions (the Activity list) are searched when Activity is opened and every 10 minutes.

const invoke = window.__TAURI__.core.invoke;
const $ = (id) => document.getElementById(id);

const HOUR_PX = 48;
const TEAMS_CALL = "https://teams.microsoft.com/l/call/0/0?users=";
const TEAMS_HOSTS = ["teams.microsoft.com", "gov.teams.microsoft.us", "dod.teams.microsoft.us"];
const MAX_IMAGES = 80;
const SEEN_KEY = "teamsplus.activitySeen";
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const state = {
  me: null,
  view: "chat",
  chats: [],
  teams: null,
  presence: new Map(),
  open: null,              // { key, conversation, title, sub, chat }
  messages: new Map(),     // id -> message, for the open conversation
  since: null,             // newest `modified` seen in the open conversation
  pending: [],             // messages being sent: { text, failed }
  expanded: new Set(),     // channel posts whose replies are all shown
  replyTo: null,           // channel post being replied to
  replyDraft: "",
  mentions: [],            // people picked with @ in the composer: { id, name }
  replyMentions: [],       // the same for the reply box
  editing: null,           // message being edited: { id, parent, draft }
  confirmDelete: null,     // "parent|id" of the message whose delete button was pressed once
  focusNext: null,         // class of the input to focus after the next redraw
  highlight: null,         // message to flash after jumping to it
  history: { loading: false, done: false },
  images: new Map(),       // "messageId:contentId" -> object URL, for the open conversation
  imagesFailed: new Set(),
  search: null,            // message search on screen: { query, hits, error }
  activity: { hits: null, error: null, loadedAt: 0 },
  callSetup: null,         // how calls are set up (see `call_setup`)
  lastInput: Date.now(),   // last key or pointer use, for the presence heartbeat
  chatsLoaded: false,
  lastActivity: 0,
  timers: {},
  failures: {},
  cal: { start: null, mode: "workweek", cache: new Map(), fetchedAt: new Map() },
};

// ---------- helpers ----------

function el(tag, cls, text) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== undefined && text !== null) node.textContent = text;
  return node;
}

function svg(path, viewBox = "0 0 24 24") {
  const ns = "http://www.w3.org/2000/svg";
  const s = document.createElementNS(ns, "svg");
  s.setAttribute("viewBox", viewBox);
  s.setAttribute("aria-hidden", "true");
  const p = document.createElementNS(ns, "path");
  p.setAttribute("d", path);
  s.append(p);
  return s;
}

function initials(name) {
  const parts = (name || "?").replace(/[^\p{L}\p{N} ]/gu, "").trim().split(/\s+/);
  return ((parts[0] || "?")[0] + (parts.length > 1 ? parts[parts.length - 1][0] : "")).toUpperCase();
}

const AVATAR_COLOURS = [
  ["#f9d9d9", "#8a1d1d"], ["#fde7c8", "#7a4100"], ["#dbefd8", "#24561e"], ["#d6ecf5", "#0b4a6f"],
  ["#e2dcf7", "#45307f"], ["#f6dcec", "#7a1f55"], ["#d9f0ec", "#145a4f"], ["#c3c5f0", "#2b2d77"],
];

function avatar(name, cls) {
  let h = 0;
  for (const c of name || "") h = (h * 31 + c.codePointAt(0)) >>> 0;
  const [bg, fg] = AVATAR_COLOURS[h % AVATAR_COLOURS.length];
  const a = el("span", `avatar${cls ? " " + cls : ""}`, initials(name));
  a.style.background = bg;
  a.style.color = fg;
  return a;
}

const GLYPHS = {
  group: "M9 11a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM3.5 19c0-3 2.5-5.5 5.5-5.5s5.5 2.5 5.5 5.5M16 11a2.5 2.5 0 1 0 0-5M17.5 13.8c1.9.6 3 2.4 3 4.7",
  meeting: "M5 5.5h14a1.5 1.5 0 0 1 1.5 1.5v11a1.5 1.5 0 0 1-1.5 1.5H5A1.5 1.5 0 0 1 3.5 18V7A1.5 1.5 0 0 1 5 5.5zM3.5 10h17M8 3.5v4M16 3.5v4",
};

function chatAvatar(chat) {
  if (chat.kind === "group" || chat.kind === "meeting") {
    const a = el("span", "avatar glyph");
    a.append(svg(GLYPHS[chat.kind]));
    return a;
  }
  return avatar(chat.title);
}

const timeFmt = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });
const dayFmt = new Intl.DateTimeFormat(undefined, { weekday: "short" });
const dateFmt = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "numeric" });
const longDayFmt = new Intl.DateTimeFormat(undefined, { weekday: "long", day: "numeric", month: "long" });
const msgDateFmt = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "numeric", hour: "numeric", minute: "2-digit" });
const weekdayFmt = new Intl.DateTimeFormat(undefined, { weekday: "long" });
const monthFmt = new Intl.DateTimeFormat(undefined, { month: "long", year: "numeric" });
const hourFmt = new Intl.DateTimeFormat(undefined, { hour: "numeric" });

const sameDay = (a, b) => a.toDateString() === b.toDateString();

function shortTime(iso) {
  const d = new Date(iso || "");
  if (isNaN(d)) return "";
  const now = new Date();
  if (sameDay(d, now)) return timeFmt.format(d);
  if (now - d < 6 * 86400000) return dayFmt.format(d);
  return dateFmt.format(d);
}

function stampOf(iso) {
  const d = new Date(iso || "");
  if (isNaN(d)) return "";
  return sameDay(d, new Date()) ? timeFmt.format(d) : msgDateFmt.format(d);
}

let toastTimer;
function toast(message) {
  const t = $("toast");
  t.textContent = message;
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (t.hidden = true), 6000);
}

/** Calls a Rust command. Sign-outs send the user back to the sign-in screen. */
async function call(command, args) {
  try {
    return await invoke(command, args);
  } catch (err) {
    const e = typeof err === "object" && err ? err : { kind: "error", message: String(err) };
    if (e.kind === "signedOut") showSignIn("Your session ended. Sign in again.");
    else if (e.kind === "notConfigured") showSetup();
    throw e;
  }
}

function openExternal(url) {
  invoke("open_link", { url }).catch((e) => toast(e.message || String(e)));
}

/** Runs `fn` again and again, `interval()` ms apart, never while the window is hidden. */
function loop(name, fn, interval) {
  clearTimeout(state.timers[name]);
  const tick = async () => {
    if (document.visibilityState === "visible") {
      try {
        await fn();
        state.failures[name] = 0;
      } catch (e) {
        if (e && (e.kind === "network" || e.kind === "error")) {
          state.failures[name] = Math.min(60000, (state.failures[name] || 2000) * 2);
        }
      }
    }
    state.timers[name] = setTimeout(tick, interval() + (state.failures[name] || 0));
  };
  state.timers[name] = setTimeout(tick, interval());
}

function stopTimers() {
  for (const t of Object.values(state.timers)) clearTimeout(t);
  state.timers = {};
}

const focused = () => document.hasFocus();

/** How often to poll the open conversation: fast while it is lively, slower as it goes quiet. */
function openInterval() {
  const idle = Date.now() - state.lastActivity;
  let ms = idle < 60000 ? 3000 : idle < 300000 ? 8000 : 20000;
  if (!focused()) ms = Math.max(ms, 15000);
  if (state.open && state.open.conversation.kind === "channel") ms = Math.max(ms, 10000);
  return ms;
}

const touch = () => (state.lastActivity = Date.now());

// ---------- screens ----------

function showOnly(id) {
  for (const s of ["setup", "signin", "app"]) $(s).hidden = s !== id;
}

function showSetup(settings) {
  stopTimers();
  showOnly("setup");
  if (settings) {
    $("client-id").value = settings.clientId || "";
    $("tenant").value = settings.tenant || "organizations";
  }
  $("client-id").focus();
}

function showSignIn(message) {
  stopTimers();
  showOnly("signin");
  const error = $("signin-error");
  error.hidden = !message;
  error.textContent = message || "";
  $("signin-button").disabled = false;
}

const tauriWindow = window.__TAURI__.window && window.__TAURI__.window.getCurrentWindow
  ? window.__TAURI__.window.getCurrentWindow()
  : null;

/** Matches the page to the window: system material, custom title bar buttons, macOS traffic lights. */
async function applyWindowStyle() {
  const style = await invoke("get_window_style").catch(() => null);
  if (!style) return;
  document.body.classList.add(`platform-${style.platform}`);
  document.body.classList.toggle("glass", style.glass);
  document.body.classList.toggle("custom-controls", style.customControls);
  $("winctl").hidden = !style.customControls;
}
$("win-min").addEventListener("click", () => tauriWindow && tauriWindow.minimize());
$("win-max").addEventListener("click", () => tauriWindow && tauriWindow.toggleMaximize());
$("win-close").addEventListener("click", () => tauriWindow && tauriWindow.close());

async function boot() {
  await applyWindowStyle();
  let status;
  try {
    status = await invoke("status");
  } catch (e) {
    showSignIn(e.message || String(e));
    return;
  }
  if (!status.configured) return showSetup(status.settings);
  if (!status.signedIn) return showSignIn();
  startApp(status.me);
}

$("setup-form").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const error = $("setup-error");
  error.hidden = true;
  try {
    await invoke("save_settings", { clientId: $("client-id").value, tenant: $("tenant").value });
    boot();
  } catch (e) {
    error.textContent = e.message || String(e);
    error.hidden = false;
  }
});

$("signin-button").addEventListener("click", async () => {
  const button = $("signin-button");
  button.disabled = true;
  $("signin-error").hidden = true;
  $("signin-hint").textContent = "Finish signing in in your browser…";
  try {
    startApp(await invoke("sign_in"));
  } catch (e) {
    showSignIn(e.message || String(e));
  } finally {
    $("signin-hint").textContent = "Your browser opens to sign in, then you come back here.";
  }
});

$("change-registration").addEventListener("click", async () => {
  const status = await invoke("status").catch(() => ({}));
  showSetup(status.settings);
});

// ---------- main app ----------

function startApp(me) {
  state.me = me;
  showOnly("app");
  const name = me.displayName || me.userPrincipalName || "You";
  for (const id of ["me-avatar", "me-avatar-big"]) {
    const a = avatar(name);
    $(id).textContent = a.textContent;
    $(id).style.background = a.style.background;
    $(id).style.color = a.style.color;
  }
  $("me-name").textContent = name;
  $("me-mail").textContent = me.mail || me.userPrincipalName || "";
  setView("chat");
  refreshChats().then(refreshPeerPresence).catch(() => {});
  refreshMyPresence().catch(() => {});
  loop("chats", refreshChats, () => (focused() ? 15000 : 45000));
  loop("presence", async () => {
    if (!focused()) return;
    await refreshMyPresence();
    await refreshPeerPresence();
  }, () => 60000);
  loop("calendar", async () => {
    if (state.view === "calendar") await loadWeek(true);
    else renderCalendarClock();
  }, () => 60000);
  // Mentions: once at start, then every 10 minutes while the window is visible.
  refreshActivity().catch(() => {});
  loop("activity", refreshActivity, () => 600000);
  // Tell Microsoft the user is here, as a Teams client would, while they are using Teams+.
  heartbeat();
  loop("heartbeat", heartbeat, () => 240000);
  refreshCallSetup();
}

async function heartbeat() {
  if (Date.now() - state.lastInput > 5 * 60000) return;
  await invoke("presence_heartbeat").catch(() => {});
}
for (const type of ["pointerdown", "keydown"]) {
  document.addEventListener(type, () => (state.lastInput = Date.now()), { capture: true, passive: true });
}

const PANE_TITLES = { activity: "Activity", chat: "Chat", teams: "Teams", calendar: "Calendar" };

function setView(view) {
  state.view = view;
  $("app").className = `view-${view}`;
  $("calendar").hidden = view !== "calendar";
  for (const b of document.querySelectorAll(".app-item[data-view]")) {
    b.classList.toggle("active", b.dataset.view === view);
  }
  state.search = null;
  $("pane-title").textContent = PANE_TITLES[view];
  $("search-back").hidden = true;
  $("newchat-button").hidden = view !== "chat";
  $("filter").value = "";
  $("filter").placeholder = {
    activity: "Search messages (Ctrl+E)", chat: "Search chats, Enter for messages (Ctrl+E)",
    teams: "Search channels, Enter for messages (Ctrl+E)", calendar: "Search this week (Ctrl+E)",
  }[view];
  if (view === "teams" && !state.teams) refreshTeams().catch((e) => toast(e.message));
  if (view === "activity") openActivity();
  if (view === "calendar") {
    if (!state.cal.start) state.cal.start = startOfWeek(new Date());
    loadWeek(false).catch((e) => toast(e.message));
    renderCalendar();
  } else {
    renderList();
  }
}

for (const b of document.querySelectorAll(".app-item[data-view]")) {
  b.addEventListener("click", () => setView(b.dataset.view));
}

async function refreshChats() {
  const previous = state.chatsLoaded ? state.chats : null;
  const chats = await call("list_chats");
  const openId = state.open && state.open.chat ? state.open.chat.id : null;
  for (const chat of chats) {
    // The chat on screen counts as read while Teams+ has focus.
    if (chat.id === openId && chat.unread && focused()) {
      chat.unread = false;
      invoke("mark_read", { chatId: chat.id }).catch(() => {});
    }
  }
  if (previous) notifyNew(previous, chats);
  state.chats = chats;
  state.chatsLoaded = true;
  updateBadge();
  if (state.view === "chat") renderList();
  if (openId) {
    const updated = state.chats.find((c) => c.id === openId);
    if (updated) state.open.chat = updated;
  }
}

function updateBadge() {
  const n = state.chats.filter((c) => c.unread).length;
  $("chat-badge").hidden = n === 0;
  $("chat-badge").textContent = n > 99 ? "99+" : String(n);
}

/** A desktop notification per chat with a new message from someone else, at most three at once. */
function notifyNew(previous, chats) {
  const before = new Map(previous.map((c) => [c.id, c.lastActivity]));
  let shown = 0;
  for (const chat of chats) {
    if (shown >= 3) break;
    if (!chat.unread || chat.lastFromMe || before.get(chat.id) === chat.lastActivity) continue;
    if (focused() && state.open && state.open.chat && state.open.chat.id === chat.id) continue;
    invoke("notify", { title: chat.title, body: chat.preview || "New message" }).catch(() => {});
    shown++;
  }
}

async function refreshTeams() {
  state.teams = await call("list_teams");
  if (state.view === "teams") renderList();
}

async function refreshMyPresence() {
  const p = await call("my_presence");
  $("me-presence").className = `presence ${p.availability}`;
  $("me-status").textContent = `Status: ${(p.availability || "Unknown").replace(/([a-z])([A-Z])/g, "$1 $2")}`;
}

async function refreshPeerPresence() {
  // Only people whose chats are in the list, and only those not already known this minute.
  const ids = [...new Set(state.chats.map((c) => c.peerId).filter(Boolean))].slice(0, 100);
  if (!ids.length) return;
  const list = await call("presences", { ids });
  state.presence = new Map(list.map(([id, p]) => [id, p.availability]));
  for (const dot of document.querySelectorAll(".dot[data-peer]")) {
    dot.className = `dot ${state.presence.get(dot.dataset.peer) || ""}`;
  }
}

const matches = (text, filter) => !filter || (text || "").toLowerCase().includes(filter);

function renderList() {
  if (state.view === "calendar") return renderCalendar();
  const list = $("list");
  const filter = $("filter").value.trim().toLowerCase();
  const empty = $("list-empty");
  const items = [];

  if (state.search || state.view === "activity") {
    const source = state.search || state.activity;
    for (const hit of source.hits || []) items.push(hitNode(hit, !state.search));
    list.replaceChildren(...items);
    empty.textContent = source.error
      ? source.error
      : source.hits === null
        ? (state.search ? "Searching…" : "Loading mentions…")
        : state.search ? "No messages match." : "Nobody has mentioned you recently.";
    empty.hidden = items.length > 0;
    return;
  }

  if (state.view === "chat") {
    for (const chat of state.chats) {
      if (!matches(chat.title + " " + chat.preview, filter)) continue;
      const li = el("li");
      li.setAttribute("role", "option");
      const key = `chat:${chat.id}`;
      if (state.open && state.open.key === key) li.classList.add("active");
      if (chat.unread) li.classList.add("unread");
      const av = chatAvatar(chat);
      if (chat.peerId) {
        const dot = el("span", `dot ${state.presence.get(chat.peerId) || ""}`);
        dot.dataset.peer = chat.peerId;
        av.append(dot);
      }
      li.append(av, el("span", "title", chat.title), el("span", "time", shortTime(chat.lastActivity)),
        el("span", "preview", chat.preview || " "));
      li.addEventListener("click", () => openChat(chat));
      items.push(li);
    }
    empty.textContent = state.chats.length ? "No chats match." : "Loading chats…";
  } else {
    for (const team of state.teams || []) {
      const channels = team.channels.filter((c) => matches(team.name + " " + c.name, filter));
      if (!channels.length) continue;
      const head = el("li", "section");
      const tile = el("span", "team-tile", initials(team.name));
      tile.style.background = AVATAR_COLOURS[team.name.length % AVATAR_COLOURS.length][1];
      head.append(tile, el("span", "", team.name));
      items.push(head);
      for (const channel of channels) {
        const li = el("li", "channel");
        const key = `channel:${team.id}:${channel.id}`;
        if (state.open && state.open.key === key) li.classList.add("active");
        li.append(el("span", "title", channel.name));
        li.addEventListener("click", () =>
          openConversation({ kind: "channel", teamId: team.id, channelId: channel.id }, key, channel.name, team.name, null));
        items.push(li);
      }
    }
    empty.textContent = state.teams === null ? "Loading teams…" : state.teams.length ? "No channels match." : "You are not in any teams.";
  }
  list.replaceChildren(...items);
  empty.hidden = items.length > 0;
}

$("filter").addEventListener("input", () => {
  // Typing filters the list at once; clearing the box leaves message search.
  if (state.search && !$("filter").value.trim()) closeSearch();
  else if (!state.search) renderList();
});
$("filter").addEventListener("keydown", (ev) => {
  if (ev.key === "Enter" && state.view !== "calendar") {
    ev.preventDefault();
    searchMessages($("filter").value);
  } else if (ev.key === "Escape" && state.search) {
    $("filter").value = "";
    closeSearch();
  }
});
$("search-back").addEventListener("click", () => {
  $("filter").value = "";
  closeSearch();
});

// ---------- message search and activity ----------

async function searchMessages(text) {
  const query = text.trim();
  if (query.length < 2) return;
  const search = { query, hits: null, error: null };
  state.search = search;
  $("pane-title").textContent = `Messages: ${query}`;
  $("search-back").hidden = false;
  $("newchat-button").hidden = true;
  renderList();
  try {
    search.hits = await call("search_messages", { query, mentionsOnly: false });
  } catch (e) {
    search.hits = [];
    search.error = e.message || "The search did not work.";
  }
  if (state.search === search) renderList();
}

function closeSearch() {
  state.search = null;
  $("pane-title").textContent = PANE_TITLES[state.view];
  $("search-back").hidden = true;
  $("newchat-button").hidden = state.view !== "chat";
  renderList();
}

// The newest mention the user has seen, kept between runs when the web view allows storage.
let seenMemory = "";
function activitySeen() {
  try {
    return localStorage.getItem(SEEN_KEY) || seenMemory;
  } catch {
    return seenMemory;
  }
}
function setActivitySeen(iso) {
  seenMemory = iso;
  try {
    localStorage.setItem(SEEN_KEY, iso);
  } catch { /* storage may be unavailable; the value then lasts for this run */ }
}
const msOf = (iso) => Date.parse(iso) || 0;
const newestOf = (hits) => (hits || []).reduce((max, h) => (msOf(h.created) > msOf(max) ? h.created : max), "");

/** Microsoft has no way to read the Teams activity feed, so Activity lists the messages that mention you. */
async function refreshActivity() {
  try {
    state.activity.hits = await call("search_messages", { query: "", mentionsOnly: true });
    state.activity.error = null;
  } catch (e) {
    if (state.activity.hits === null) state.activity.hits = [];
    state.activity.error = e.message || "Mentions could not be loaded.";
  }
  state.activity.loadedAt = Date.now();
  // The first time Teams+ runs, old mentions are not announced as new.
  if (!activitySeen()) setActivitySeen(newestOf(state.activity.hits) || new Date().toISOString());
  if (state.view === "activity" && !state.search) {
    markActivitySeen();
    renderList();
  }
  updateActivityBadge();
}

function markActivitySeen() {
  const newest = newestOf(state.activity.hits);
  if (!newest || msOf(newest) <= msOf(activitySeen())) return;
  state.activityShownAfter = activitySeen();   // what was new when the list was opened stays marked
  setActivitySeen(newest);
}

function updateActivityBadge() {
  const seen = msOf(activitySeen());
  const fresh = (state.activity.hits || []).filter((h) => msOf(h.created) > seen).length;
  $("activity-badge").hidden = fresh === 0;
  $("activity-badge").textContent = fresh > 99 ? "99+" : String(fresh);
}

function openActivity() {
  markActivitySeen();
  updateActivityBadge();
  if (Date.now() - state.activity.loadedAt > 60000) refreshActivity().catch(() => {});
}

function hitNode(hit, isActivity) {
  const li = el("li", "hit");
  li.setAttribute("role", "option");
  if (isActivity && state.activityShownAfter && msOf(hit.created) > msOf(state.activityShownAfter)) li.classList.add("new");
  const place = hitPlace(hit);
  li.append(avatar(hit.author), el("span", "title", isActivity ? `${hit.author} mentioned you` : hit.author),
    el("span", "time", shortTime(hit.created)), el("span", "preview", hit.summary || " "));
  if (place) li.append(el("span", "where", place));
  li.addEventListener("click", () => openHit(hit).catch((e) => toast(e.message || "That message could not be opened.")));
  return li;
}

/** Where a found message is, in words, from what is already loaded. */
function hitPlace(hit) {
  const c = hit.conversation;
  if (!c) return "";
  if (c.kind === "chat") {
    const chat = state.chats.find((x) => x.id === c.id);
    return chat ? chat.title : "Chat";
  }
  const team = (state.teams || []).find((t) => t.id === c.teamId);
  const channel = team && team.channels.find((ch) => ch.id === c.channelId);
  return team ? `${team.name} › ${channel ? channel.name : "channel"}` : "Channel";
}

async function openHit(hit) {
  const c = hit.conversation;
  if (!c) {
    if (hit.webUrl) openExternal(hit.webUrl);
    else toast("Microsoft did not say where that message is.");
    return;
  }
  if (c.kind === "chat") {
    const chat = state.chats.find((x) => x.id === c.id) || await call("chat_summary", { chatId: c.id });
    await openChat(chat);
  } else {
    if (!state.teams) await refreshTeams().catch(() => {});
    const team = (state.teams || []).find((t) => t.id === c.teamId);
    const channel = team && team.channels.find((ch) => ch.id === c.channelId);
    await openConversation(c, `channel:${c.teamId}:${c.channelId}`, channel ? channel.name : "Channel", team ? team.name : "", null);
  }
  await jumpToMessage(hit);
}

const hasMessage = (id) =>
  state.messages.has(id) || [...state.messages.values()].some((m) => m.replies.some((r) => r.id === id));

/** Scrolls to a message, loading up to six earlier pages of a chat to reach it. */
async function jumpToMessage(hit) {
  const open = state.open;
  const id = hit.messageId;
  if (!open) return;
  if (!hasMessage(id) && open.conversation.kind === "chat") {
    toast("Looking for that message…");
    for (let page = 0; page < 6 && !hasMessage(id) && state.open === open && !state.history.done; page++) {
      if (page) await sleep(1000);   // Microsoft allows one request a second per chat
      await loadEarlier();
    }
  }
  if (state.open !== open) return;
  if (!hasMessage(id)) {
    toast(hit.webUrl ? "That message is older than what Teams+ loaded. Opening it in Microsoft Teams." : "That message is older than what Teams+ loaded.");
    if (hit.webUrl) openExternal(hit.webUrl);
    return;
  }
  $("toast").hidden = true;
  for (const m of state.messages.values()) if (m.replies.some((r) => r.id === id)) state.expanded.add(m.id);
  state.highlight = id;
  renderMessages(false);
  const node = [...document.querySelectorAll("#messages [data-mid]")].find((n) => n.dataset.mid === id);
  if (node) node.scrollIntoView({ block: "center" });
  setTimeout(() => {
    if (state.highlight === id) state.highlight = null;
  }, 2600);
}

/** Loads the 50 messages before the oldest one on screen, keeping the view where it is. */
async function loadEarlier() {
  const open = state.open;
  if (!open || open.conversation.kind !== "chat" || state.history.loading || state.history.done) return;
  const oldest = sortedMessages()[0];
  const before = oldest ? new Date(oldest.created) : null;
  if (!before || isNaN(before)) return;
  state.history.loading = true;
  renderMessages(false);
  try {
    const older = await call("earlier_messages", { chatId: open.conversation.id, before: before.toISOString() });
    if (state.open !== open) return;
    const box = $("messages");
    const fromBottom = box.scrollHeight - box.scrollTop;
    let added = 0;
    for (const m of older) {
      if (!state.messages.has(m.id)) {
        state.messages.set(m.id, m);
        added++;
      }
    }
    if (older.length < 50 || !added) state.history.done = true;
    state.history.loading = false;
    renderMessages(false);
    box.scrollTop = box.scrollHeight - fromBottom;
  } catch (e) {
    toast(e.message || "Earlier messages could not be loaded.");
  } finally {
    if (state.open === open) {
      const wasLoading = state.history.loading;
      state.history.loading = false;
      if (wasLoading) renderMessages(false);
    }
  }
}

// ---------- conversation ----------

function openChat(chat) {
  const sub = { oneOnOne: "", group: "Group chat", meeting: "Meeting chat" }[chat.kind] ?? "";
  if (chat.unread) {
    chat.unread = false;
    updateBadge();
    invoke("mark_read", { chatId: chat.id }).catch(() => {});
  }
  return openConversation({ kind: "chat", id: chat.id }, `chat:${chat.id}`, chat.title, sub, chat);
}

async function openConversation(conversation, key, title, sub, chat) {
  state.open = { key, conversation, title, sub, chat };
  state.messages = new Map();
  state.since = null;
  state.pending = [];
  state.expanded = new Set();
  state.replyTo = null;
  state.replyDraft = "";
  state.mentions = [];
  state.replyMentions = [];
  state.editing = null;
  state.confirmDelete = null;
  state.highlight = null;
  state.history = { loading: false, done: false };
  forgetImages();
  hideMentions();
  touch();
  const channel = conversation.kind === "channel";
  $("conv-tab").textContent = channel ? "Posts" : "Chat";
  $("compose").placeholder = channel ? "Start a post" : "Type a message";
  $("conv-title").textContent = title;
  $("conv-sub").textContent = sub;
  $("conv-sub").hidden = !sub;
  const av = $("conv-avatar");
  const a = chat ? chatAvatar(chat) : avatar(sub || title);
  av.replaceChildren();
  av.className = a.className;
  if (a.firstChild && a.firstChild.nodeType === 1) av.append(a.firstChild);
  else av.textContent = a.textContent;
  av.style.background = a.style.background;
  av.style.color = a.style.color;
  av.hidden = false;
  $("conv-tabs").hidden = false;
  $("call-group").hidden = !canCall(chat);
  $("join-button").hidden = !(chat && chat.joinUrl);
  $("composer").hidden = false;
  $("messages").replaceChildren(el("div", "day", "Loading…"));
  renderList();
  $("compose").focus();
  await refreshMessages(true).catch((e) => {
    if (state.open && state.open.key === key) $("messages").replaceChildren(el("div", "day", e.message));
  });
  loop("open", () => refreshMessages(false), openInterval);
}

$("join-button").addEventListener("click", () => {
  const chat = state.open && state.open.chat;
  if (chat && chat.joinUrl) joinMeeting(chat.joinUrl, chat.title);
});
$("audio-call").addEventListener("click", () => startCall(false));
$("video-call").addEventListener("click", () => startCall(true));

// ---------- calls ----------
// With calls set up (Call settings), a call opens in Teams+'s own call window. Otherwise, and
// whenever that fails, it is handed to the Microsoft Teams app with a link.

const inAppCalls = () => !!(state.callSetup && state.callSetup.available);

async function refreshCallSetup() {
  state.callSetup = await invoke("call_setup").catch(() => null);
  const where = inAppCalls() ? "" : " (opens the Microsoft Teams app)";
  $("video-call").title = `Video call${where}`;
  $("audio-call").title = `Audio call${where}`;
  if (state.open) $("call-group").hidden = !canCall(state.open.chat);
  // Ring for incoming calls: the call window loads in the background and waits.
  if (inAppCalls() && state.callSetup.ring) invoke("open_call", { request: { kind: "standby" } }).catch(() => {});
}

function canCall(chat) {
  if (!chat) return false;
  if (chat.kind === "oneOnOne") return !!(chat.peerEmail || (inAppCalls() && chat.peerId));
  return chat.kind === "group" && inAppCalls();
}

function isTeamsLink(url) {
  try {
    const u = new URL(url);
    return u.protocol === "https:" && TEAMS_HOSTS.includes(u.hostname);
  } catch {
    return false;
  }
}

async function placeCall(request) {
  try {
    await invoke("open_call", { request });
  } catch (e) {
    if (request.fallbackUrl) {
      toast(`${e.message || "The call could not start here."} Opening Microsoft Teams instead.`);
      openExternal(request.fallbackUrl);
    } else {
      toast(e.message || "The call could not start.");
    }
  }
}

async function startCall(video) {
  const chat = state.open && state.open.chat;
  if (!chat) return;
  const fallbackUrl = chat.peerEmail
    ? TEAMS_CALL + encodeURIComponent(chat.peerEmail) + (video ? "&withVideo=true" : "")
    : null;
  if (!inAppCalls()) {
    if (fallbackUrl) openExternal(fallbackUrl);
    return;
  }
  if (chat.kind === "oneOnOne" && chat.peerId) {
    return placeCall({ kind: "user", userIds: [chat.peerId], title: chat.title, video, fallbackUrl });
  }
  if (chat.kind === "group") {
    try {
      const members = await call("chat_members", { chatId: chat.id });
      const userIds = members.map((p) => p.id).filter((id) => id !== state.me.id).slice(0, 50);
      if (!userIds.length) return toast("There is nobody else in this chat to call.");
      return placeCall({ kind: "group", userIds, threadId: chat.id, title: chat.title, video, fallbackUrl: null });
    } catch (e) {
      return toast(e.message || "The call could not start.");
    }
  }
  if (fallbackUrl) openExternal(fallbackUrl);
}

function joinMeeting(url, title) {
  if (inAppCalls() && isTeamsLink(url)) {
    placeCall({ kind: "meeting", joinUrl: url, title: title || "Meeting", video: false, fallbackUrl: url });
  } else {
    openExternal(url);
  }
}

async function refreshMessages(first) {
  const open = state.open;
  if (!open) return;
  const since = first ? null : state.since;
  const changed = await call("list_messages", { conversation: open.conversation, since });
  if (state.open !== open) return; // the user moved on while this was loading
  let different = first;
  for (const m of changed) {
    const old = state.messages.get(m.id);
    if (!old || JSON.stringify(old) !== JSON.stringify(m)) {
      state.messages.set(m.id, m);
      different = true;
    }
    if (!state.since || Date.parse(m.modified) > Date.parse(state.since)) state.since = m.modified;
  }
  if (different) {
    if (!first) touch();
    renderMessages(first);
  }
}

function sortedMessages() {
  const key = (m) => [Number(m.id) || Number.MAX_SAFE_INTEGER, m.created];
  return [...state.messages.values()].sort((a, b) => {
    const [x, y] = [key(a), key(b)];
    return x[0] - y[0] || (x[1] < y[1] ? -1 : x[1] > y[1] ? 1 : 0);
  });
}

function renderMessages(forceBottom) {
  if (state.open && state.open.conversation.kind === "channel") return renderPosts(forceBottom);
  const box = $("messages");
  box.classList.remove("posts");
  const nearBottom = box.scrollHeight - box.scrollTop - box.clientHeight < 80;
  const nodes = [];
  let lastDay = "";
  let lastAuthor = "";
  let lastTime = 0;
  const all = sortedMessages();

  // A full first page usually means there is more before it.
  if (all.length >= 50 && !state.history.done) {
    const more = el("button", "history", state.history.loading ? "Loading…" : "Show earlier messages");
    more.type = "button";
    more.disabled = state.history.loading;
    more.addEventListener("click", () => loadEarlier());
    nodes.push(more);
  }

  for (const m of all) {
    const d = new Date(m.created);
    const day = isNaN(d) ? "" : d.toDateString();
    if (day && day !== lastDay) {
      nodes.push(el("div", "day", sameDay(d, new Date()) ? "Today" : longDayFmt.format(d)));
      lastDay = day;
      lastAuthor = "";
    }
    const who = m.mine ? "\u0000me" : m.author;
    const continued = !m.system && who === lastAuthor && d - lastTime < 5 * 60000;
    nodes.push(messageNode(m, continued));
    lastAuthor = m.system ? "" : who;
    lastTime = d;
  }
  for (const p of state.pending) nodes.push(pendingNode(p));
  if (!nodes.length) nodes.push(el("div", "welcome", "No messages yet. Say hello."));

  const typing = redraw(box, nodes);
  if (forceBottom || (nearBottom && !typing)) box.scrollTop = box.scrollHeight;
}

/**
 * Replaces the message list. A reply or edit box being typed in is rebuilt with the rest, so
 * the focus and caret are put back. Returns true if the user is typing inside the list.
 */
function redraw(box, nodes) {
  const active = document.activeElement;
  const kind = active && box.contains(active)
    ? ["reply-input", "edit-input"].find((c) => active.classList.contains(c))
    : null;
  const caret = kind ? [active.selectionStart, active.selectionEnd] : null;
  imageObserver.disconnect();
  box.replaceChildren(...nodes);
  for (const img of box.querySelectorAll("img.hosted")) prepareImage(img);
  const want = state.focusNext || kind;
  state.focusNext = null;
  const input = want ? box.querySelector(`.${want}`) : null;
  if (!input) return false;
  // A list of people open for the old box now belongs to the new one.
  if (kind && want === kind && mention.owner === active) {
    mention.owner = input;
    if (mention.input === active) mention.input = input;
  }
  input.focus();
  if (want === kind && caret) input.setSelectionRange(caret[0], caret[1]);
  else input.setSelectionRange(input.value.length, input.value.length);
  return true;
}

const isEditing = (id, parent) =>
  !!state.editing && state.editing.id === id && (state.editing.parent || null) === (parent || null);

function contentNode(m, parent = null) {
  if (isEditing(m.id, parent)) return editNode();
  const content = el("div", "content");
  if (m.deleted) {
    content.textContent = "This message has been deleted.";
    return content;
  }
  for (const a of m.attachments || []) {
    if (a.kind !== "quote") continue;
    const quote = el("div", "quote");
    if (a.author) quote.append(el("b", "", a.author));
    quote.append(el("span", "", a.preview || ""));
    content.append(quote);
  }
  if (m.html) {
    const body = el("div");
    body.innerHTML = m.html; // sanitised in Rust (teams-plus-core::render)
    for (const img of body.querySelectorAll("img.hosted")) {
      // Which message the picture belongs to, for fetching it.
      img.dataset.mid = m.id;
      if (parent) img.dataset.parent = parent;
    }
    content.append(...body.childNodes);
  }
  const files = (m.attachments || []).filter((a) => a.kind !== "quote");
  if (files.length) {
    const row = el("div", "attachments");
    for (const a of files) row.append(attachmentNode(a));
    content.append(row);
  }
  return content;
}

const FILE_ICON = "M7 3.5h6.5L18 8v11a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 6 19V5a1.5 1.5 0 0 1 1-1.5zM13.5 3.5V8H18";

function attachmentNode(a) {
  if (a.kind === "file" && a.url) {
    const chip = el("button", "file-chip");
    chip.type = "button";
    chip.title = `Open ${a.name}`;
    chip.dataset.open = a.url;
    chip.append(svg(FILE_ICON), el("span", "", a.name));
    return chip;
  }
  const chip = el("div", "file-chip");
  const label = { file: a.name, meeting: `Meeting: ${a.name}`, card: `${a.name} (open Microsoft Teams to see it)` }[a.kind] || a.name;
  chip.append(svg(FILE_ICON), el("span", "", label));
  return chip;
}

// ---------- pictures inside messages ----------
// A picture is fetched through Rust (it needs the user's token) the first time it comes near
// the visible part of the list, one at a time, and kept for as long as the conversation is open.

const imageObserver = new IntersectionObserver((entries) => {
  for (const entry of entries) {
    if (!entry.isIntersecting) continue;
    imageObserver.unobserve(entry.target);
    imageQueue.push(entry.target);
  }
  pumpImages();
}, { root: $("messages"), rootMargin: "400px 0px" });
const imageQueue = [];
let imageBusy = false;

const imageKey = (img) => `${img.dataset.mid}:${img.dataset.hosted}`;

function prepareImage(img) {
  const key = imageKey(img);
  const url = state.images.get(key);
  if (url) showImage(img, url);
  else if (state.imagesFailed.has(key)) failImage(img);
  else imageObserver.observe(img);
}

function showImage(img, url) {
  img.src = url;
  img.classList.add("loaded");
}

function failImage(img) {
  img.classList.add("failed");
  img.alt = "This picture could not be loaded";
}

/** What kind of picture the bytes are, from their first bytes. Anything else is not shown. */
function imageType(bytes) {
  const b = new Uint8Array(bytes.slice(0, 12));
  const ascii = String.fromCharCode(...b);
  if (b[0] === 0x89 && ascii.slice(1, 4) === "PNG") return "image/png";
  if (b[0] === 0xff && b[1] === 0xd8 && b[2] === 0xff) return "image/jpeg";
  if (ascii.startsWith("GIF8")) return "image/gif";
  if (ascii.startsWith("RIFF") && ascii.slice(8, 12) === "WEBP") return "image/webp";
  if (ascii.startsWith("BM")) return "image/bmp";
  return null;
}

function sameImages(key) {
  return [...document.querySelectorAll("#messages img.hosted")].filter((n) => imageKey(n) === key);
}

async function pumpImages() {
  if (imageBusy) return;
  imageBusy = true;
  try {
    while (imageQueue.length) {
      const img = imageQueue.shift();
      const open = state.open;
      const key = imageKey(img);
      if (!open) continue;
      if (state.images.has(key)) {
        for (const node of sameImages(key)) showImage(node, state.images.get(key));
        continue;
      }
      // The list may have been redrawn since this picture was queued; the new node queues itself.
      if (!img.isConnected || state.imagesFailed.has(key)) continue;
      try {
        const bytes = await invoke("hosted_image", {
          conversation: open.conversation, parent: img.dataset.parent || null,
          messageId: img.dataset.mid, contentId: img.dataset.hosted,
        });
        if (state.open !== open) continue;
        const type = imageType(bytes);
        if (!type) throw new Error("not a picture");
        const url = URL.createObjectURL(new Blob([bytes], { type }));
        state.images.set(key, url);
        if (state.images.size > MAX_IMAGES) {
          const [oldest, oldUrl] = state.images.entries().next().value;
          state.images.delete(oldest);
          URL.revokeObjectURL(oldUrl);
        }
        for (const node of sameImages(key)) showImage(node, url);
      } catch {
        if (state.open !== open) continue;
        state.imagesFailed.add(key);
        for (const node of sameImages(key)) failImage(node);
      }
    }
  } finally {
    imageBusy = false;
  }
}

function forgetImages() {
  imageObserver.disconnect();
  imageQueue.length = 0;
  for (const url of state.images.values()) URL.revokeObjectURL(url);
  state.images = new Map();
  state.imagesFailed = new Set();
}

function showLightbox(src) {
  $("lightbox-img").src = src;
  $("lightbox").hidden = false;
}
$("lightbox").addEventListener("click", () => {
  $("lightbox").hidden = true;
  $("lightbox-img").removeAttribute("src");
});

// ---------- editing and deleting your own messages ----------

function editNode() {
  const box = el("form", "edit-box");
  const input = el("textarea", "edit-input");
  input.rows = Math.min(8, Math.max(1, state.editing.draft.split("\n").length));
  input.value = state.editing.draft;
  input.setAttribute("aria-label", "Edit message");
  input.addEventListener("input", () => {
    state.editing.draft = input.value;
    touch();
  });
  input.addEventListener("keydown", (ev) => {
    if (ev.key === "Enter" && !ev.shiftKey && !ev.isComposing) {
      ev.preventDefault();
      saveEdit();
    } else if (ev.key === "Escape") {
      ev.stopPropagation();
      cancelEdit();
    }
  });
  const row = el("div", "row");
  const cancel = el("button", "outline", "Cancel");
  cancel.type = "button";
  cancel.addEventListener("click", cancelEdit);
  const save = el("button", "primary", "Save");
  save.type = "submit";
  row.append(cancel, save);
  box.append(input, row);
  box.addEventListener("submit", (ev) => {
    ev.preventDefault();
    saveEdit();
  });
  return box;
}

function startEdit(id, parent) {
  const m = findMessage(id, parent);
  if (!m || m.text === null || m.text === undefined) return;
  state.editing = { id, parent, draft: m.text };
  state.focusNext = "edit-input";
  renderMessages(false);
}

function cancelEdit() {
  state.editing = null;
  renderMessages(false);
}

const escapeHtml = (text) =>
  text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");

/** Shows the new text at once, then tells Microsoft; puts the old text back if that fails. */
async function saveEdit() {
  const editing = state.editing;
  const open = state.open;
  if (!editing || !open) return;
  const text = editing.draft.trim();
  if (!text) return toast("A message cannot be empty. Delete it instead.");
  const m = findMessage(editing.id, editing.parent);
  state.editing = null;
  if (!m || text === m.text) return renderMessages(false);
  const before = { html: m.html, text: m.text, edited: m.edited };
  Object.assign(m, { html: escapeHtml(text).replace(/\r?\n/g, "<br>"), text, edited: true });
  renderMessages(false);
  try {
    await call("edit_message", { conversation: open.conversation, parent: editing.parent, messageId: editing.id, text });
    touch();
  } catch (e) {
    Object.assign(m, before);
    if (state.open === open) renderMessages(false);
    toast(e.message || "The change was not saved.");
  }
}

/** The first press asks "Delete?"; the second, within four seconds, deletes. */
function pressDelete(id, parent) {
  const key = `${parent || ""}|${id}`;
  if (state.confirmDelete !== key) {
    state.confirmDelete = key;
    renderMessages(false);
    setTimeout(() => {
      if (state.confirmDelete !== key) return;
      state.confirmDelete = null;
      renderMessages(false);
    }, 4000);
    return;
  }
  state.confirmDelete = null;
  deleteMessage(id, parent);
}

async function deleteMessage(id, parent) {
  const open = state.open;
  const m = findMessage(id, parent);
  if (!open || !m) return;
  try {
    await call("delete_message", { conversation: open.conversation, parent, messageId: id });
    Object.assign(m, { deleted: true, html: "", reactions: [], attachments: [], text: null });
    touch();
  } catch (e) {
    toast(e.message || "The message was not deleted.");
  }
  if (state.open === open) renderMessages(false);
}

function messageNode(m, continued) {
  if (m.system) return el("div", "msg system", m.html ? new DOMParser().parseFromString(m.html, "text/html").body.textContent : "Conversation updated");
  const node = el("div", "msg");
  node.dataset.mid = m.id;
  if (state.highlight === m.id) node.classList.add("flash");
  if (m.deleted) node.classList.add("deleted");
  if (continued) node.classList.add("cont");
  const when = stampOf(m.created) + (m.edited ? " · Edited" : "");
  const bubble = el("div", "bubble");
  if (m.mine) {
    node.classList.add("mine");
    node.append(el("div", "stamp", when));
  } else {
    node.append(avatar(m.author));
    const meta = el("div", "meta");
    meta.append(el("b", "", m.author), el("span", "", when));
    bubble.append(meta);
  }
  bubble.append(contentNode(m));
  if (!m.deleted && !isEditing(m.id, null)) {
    bubble.append(reactBar(m, null));
    const r = reactionsNode(m, null);
    if (r) bubble.append(r);
  }
  node.append(bubble);
  return node;
}

// ---------- reactions ----------

const QUICK_REACTIONS = ["👍", "❤️", "😆", "😮", "😢", "😡"];

const EDIT_ICON = "M4 20l1-4.5L15.5 5l3.5 3.5L8.5 19zM13.5 7l3.5 3.5";
const DELETE_ICON = "M5 7h14M10 7V4.5h4V7M7 7l.8 12a1.5 1.5 0 0 0 1.5 1.5h5.4a1.5 1.5 0 0 0 1.5-1.5L17 7M10.5 10.5v6M13.5 10.5v6";

/** The bar that appears over a message: quick reactions, and for your own messages edit and delete. */
function reactBar(m, parent) {
  const bar = el("div", "react-bar");
  const id = m.id;
  for (const emoji of QUICK_REACTIONS) {
    const b = el("button", "", emoji);
    b.type = "button";
    b.title = `React with ${emoji}`;
    b.dataset.react = emoji;
    b.dataset.id = id;
    if (parent) b.dataset.parent = parent;
    bar.append(b);
  }
  if (m.mine) {
    bar.append(el("span", "sep"));
    const action = (act, title, icon, cls) => {
      const b = el("button", `act ${cls || ""}`);
      b.type = "button";
      b.title = title;
      b.dataset.act = act;
      b.dataset.id = id;
      if (parent) b.dataset.parent = parent;
      if (icon) b.append(svg(icon));
      return b;
    };
    if (m.text !== null && m.text !== undefined) bar.append(action("edit", "Edit", EDIT_ICON));
    if (state.confirmDelete === `${parent || ""}|${id}`) {
      bar.classList.add("open");
      const confirm = action("delete", "Press again to delete this message", null, "confirm");
      confirm.textContent = "Delete?";
      bar.append(confirm);
    } else {
      bar.append(action("delete", "Delete", DELETE_ICON, "danger"));
    }
  }
  return bar;
}

function reactionsNode(m, parent) {
  if (!m.reactions || !m.reactions.length) return null;
  const row = el("div", "reactions");
  for (const r of m.reactions) {
    const b = el("button", r.mine ? "mine" : "");
    b.append(el("span", "e", r.emoji), el("span", "", String(r.count)));
    b.title = r.mine ? "Remove your reaction" : "React";
    b.type = "button";
    b.dataset.react = r.emoji;
    b.dataset.id = m.id;
    if (parent) b.dataset.parent = parent;
    row.append(b);
  }
  return row;
}

function findMessage(id, parent) {
  if (!parent) return state.messages.get(id);
  const post = state.messages.get(parent);
  return post && post.replies.find((r) => r.id === id);
}

/** Toggles a reaction at once on screen, then tells Microsoft; puts it back if that fails. */
async function toggleReaction(id, parent, emoji) {
  const open = state.open;
  const m = findMessage(id, parent);
  if (!open || !m) return;
  const before = JSON.parse(JSON.stringify(m.reactions || []));
  const existing = (m.reactions || []).find((r) => r.emoji === emoji);
  const on = !(existing && existing.mine);
  if (existing) {
    existing.count += on ? 1 : -1;
    existing.mine = on;
    if (existing.count <= 0) m.reactions = m.reactions.filter((r) => r !== existing);
  } else {
    m.reactions = [...(m.reactions || []), { emoji, count: 1, mine: true }];
  }
  renderMessages(false);
  try {
    await call("set_reaction", { conversation: open.conversation, parent, messageId: id, emoji, on });
    touch();
  } catch (e) {
    m.reactions = before;
    if (state.open === open) renderMessages(false);
    toast(e.message || "The reaction was not saved.");
  }
}

// ---------- channel posts ----------

function renderPosts(forceBottom) {
  const box = $("messages");
  box.classList.add("posts");
  const nearBottom = box.scrollHeight - box.scrollTop - box.clientHeight < 80;
  const nodes = [];
  for (const post of sortedMessages()) {
    if (post.system) continue;
    nodes.push(postNode(post));
  }
  for (const p of state.pending.filter((x) => !x.replyTo)) nodes.push(pendingNode(p));
  if (!nodes.length) nodes.push(el("div", "welcome", "No posts yet. Start a conversation."));
  const typing = redraw(box, nodes);
  if (forceBottom || (nearBottom && !typing)) box.scrollTop = box.scrollHeight;
}

function postNode(post) {
  const node = el("article", "post");
  node.dataset.mid = post.id;
  if (state.highlight === post.id) node.classList.add("flash");
  const main = el("div", "post-main");
  const body = el("div", "post-body");
  const meta = el("div", "meta");
  meta.append(el("b", "", post.author), el("span", "", stampOf(post.created) + (post.edited ? " · Edited" : "")));
  body.append(meta);
  if (post.subject) body.append(el("h4", "", post.subject));
  body.append(contentNode(post));
  if (!post.deleted && !isEditing(post.id, null)) {
    body.append(reactBar(post, null));
    const r = reactionsNode(post, null);
    if (r) body.append(r);
  }
  main.append(avatar(post.author), body);
  node.append(main);

  const replies = post.replies || [];
  const pending = state.pending.filter((p) => p.replyTo === post.id);
  if (replies.length || pending.length) {
    const box = el("div", "replies");
    const expanded = state.expanded.has(post.id);
    const shown = expanded ? replies : replies.slice(-2);
    if (shown.length < replies.length) {
      const names = [...new Set(replies.map((r) => r.author.split(" ")[0]))].slice(0, 3).join(", ");
      const more = el("button", "more", `${replies.length - shown.length} more ${replies.length - shown.length === 1 ? "reply" : "replies"} from ${names}`);
      more.type = "button";
      more.addEventListener("click", () => {
        state.expanded.add(post.id);
        renderPosts(false);
      });
      box.append(more);
    }
    for (const r of shown) box.append(replyNode(r, post.id));
    for (const p of pending) {
      const n = el("div", "reply");
      n.append(avatar(state.me.displayName || "Me"));
      const b = el("div", "reply-body");
      b.append(el("div", "meta", p.failed ? "Not sent" : "Sending…"), el("div", "content", p.text));
      n.append(b);
      box.append(n);
    }
    node.append(box);
  }

  const row = el("div", "reply-row");
  if (state.replyTo === post.id) {
    const form = el("form", "reply-box");
    const input = el("textarea", "reply-input");
    input.rows = 1;
    input.placeholder = "Reply";
    input.value = state.replyDraft;
    input.addEventListener("input", () => {
      state.replyDraft = input.value;
      touch();
      updateMentions(input);
    });
    input.addEventListener("blur", () => mentionBlur(input));
    input.addEventListener("keydown", (ev) => {
      if (mentionKey(ev)) return;
      if (ev.key === "Enter" && !ev.shiftKey && !ev.isComposing) {
        ev.preventDefault();
        form.requestSubmit();
      } else if (ev.key === "Escape") {
        state.replyTo = null;
        renderPosts(false);
      }
    });
    const sendButton = el("button", "send");
    sendButton.type = "submit";
    sendButton.title = "Send reply";
    sendButton.append(svg("M4 4.5l16.5 7.5L4 19.5l2.5-7.5z M6.5 12h7"));
    form.append(input, sendButton);
    form.addEventListener("submit", (ev) => {
      ev.preventDefault();
      const text = state.replyDraft;
      if (!text.trim()) return;
      const mentions = usedMentions(state.replyMentions, text);
      state.replyDraft = "";
      state.replyMentions = [];
      hideMentions();
      send(text, post.id, mentions);
    });
    row.append(form);
  } else {
    const replyButton = el("button", "reply-btn");
    replyButton.type = "button";
    replyButton.append(svg("M9.5 7L4.5 12l5 5M4.5 12H14a5.5 5.5 0 0 1 5.5 5.5V19"), el("span", "", "Reply"));
    replyButton.addEventListener("click", () => {
      state.replyTo = post.id;
      state.replyDraft = "";
      state.replyMentions = [];
      state.focusNext = "reply-input";
      renderPosts(false);
    });
    row.append(replyButton);
  }
  node.append(row);
  return node;
}

function replyNode(r, parent) {
  const node = el("div", "reply");
  node.dataset.mid = r.id;
  if (state.highlight === r.id) node.classList.add("flash");
  node.append(avatar(r.author));
  const body = el("div", "reply-body");
  const meta = el("div", "meta");
  meta.append(el("b", "", r.author), el("span", "", stampOf(r.created) + (r.edited ? " · Edited" : "")));
  body.append(meta, contentNode(r, parent));
  if (!r.deleted && !isEditing(r.id, parent)) {
    body.append(reactBar(r, parent));
    const rx = reactionsNode(r, parent);
    if (rx) body.append(rx);
  }
  node.append(body);
  return node;
}

function pendingNode(p) {
  const node = el("div", `msg mine ${p.failed ? "failed" : "pending"}`);
  node.append(el("div", "stamp", p.failed ? "Not sent" : "Sending…"));
  const bubble = el("div", "bubble");
  const content = el("div", "content", p.text);
  content.style.whiteSpace = "pre-wrap";
  bubble.append(content);
  node.append(bubble);
  if (p.failed) {
    const retry = el("button", "retry", "Try again");
    retry.type = "button";
    retry.addEventListener("click", () => {
      state.pending = state.pending.filter((x) => x !== p);
      send(p.text, null, p.mentions);
    });
    node.append(retry);
  }
  return node;
}

/** The people picked with @ whose name is still in the text. */
function usedMentions(picked, text) {
  return picked.filter((p) => text.includes(`@${p.name}`));
}

async function send(text, replyTo = null, mentions = []) {
  const open = state.open;
  if (!open || !text.trim()) return;
  touch();
  const pending = { text, failed: false, replyTo, mentions };
  state.pending.push(pending);
  renderMessages(!replyTo);
  try {
    const sent = await call("send_message", { conversation: open.conversation, text, replyTo, mentions });
    if (state.open !== open) return;
    state.pending = state.pending.filter((x) => x !== pending);
    if (replyTo) {
      const post = state.messages.get(replyTo);
      if (post && !post.replies.some((r) => r.id === sent.id)) post.replies.push(sent);
      state.expanded.add(replyTo);
    } else {
      state.messages.set(sent.id, sent);
    }
    renderMessages(!replyTo);
  } catch (e) {
    pending.failed = true;
    if (state.open === open) renderMessages(true);
    toast(e.message || "The message was not sent.");
  }
}

const compose = $("compose");
function fitComposer() {
  compose.style.height = "auto";
  compose.style.height = Math.min(compose.scrollHeight, 192) + "px";
}
compose.addEventListener("input", () => {
  fitComposer();
  touch();
  updateMentions(compose);
});
compose.addEventListener("blur", () => mentionBlur(compose));
compose.addEventListener("keydown", (ev) => {
  if (mentionKey(ev)) return;
  if (ev.key === "Enter" && !ev.shiftKey && !ev.isComposing) {
    ev.preventDefault();
    $("composer").requestSubmit();
  }
});
$("composer").addEventListener("submit", (ev) => {
  ev.preventDefault();
  const text = compose.value;
  if (!text.trim()) return;
  const mentions = usedMentions(state.mentions, text);
  compose.value = "";
  state.mentions = [];
  hideMentions();
  fitComposer();
  send(text, null, mentions);
});

// ---------- mentions ----------
// Typing @ and a few letters offers people: in a chat its members (no request needed after the
// first), in a channel a search of the organisation.

const mention = { owner: null, input: null, people: [], index: 0, start: 0, serial: 0, timer: null };

function hideMentions() {
  mention.serial++;
  clearTimeout(mention.timer);
  mention.owner = null;
  mention.input = null;
  $("mention-pop").hidden = true;
}

/** Leaving a text box closes the list, unless the list now belongs to another box. */
function mentionBlur(input) {
  setTimeout(() => {
    if (mention.owner === input) hideMentions();
  }, 150);
}

async function chatPeople() {
  const open = state.open;
  if (!open.members) {
    open.members = call("chat_members", { chatId: open.conversation.id })
      .then((people) => people.filter((p) => p.id !== state.me.id))
      .catch(() => {
        open.members = null;
        return [];
      });
  }
  return open.members;
}

function updateMentions(input) {
  const before = input.value.slice(0, input.selectionStart);
  const found = /(^|[\s(])@([\p{L}\p{N}._'-]*(?: [\p{L}\p{N}._'-]*)?)$/u.exec(before);
  if (!found || !state.open) {
    if (!mention.owner || mention.owner === input) hideMentions();
    return;
  }
  mention.owner = input;
  const query = found[2].toLowerCase();
  const serial = ++mention.serial;
  clearTimeout(mention.timer);
  const show = (people, note) => {
    if (serial !== mention.serial) return;
    mention.input = input;
    mention.start = before.length - found[2].length - 1;
    mention.people = people.slice(0, 6);
    mention.index = 0;
    if (!mention.people.length && !note) return hideMentions();
    drawMentions(note);
  };
  if (state.open.conversation.kind === "chat") {
    chatPeople().then((people) => show(people.filter((p) => p.name.toLowerCase().includes(query))));
  } else if (query.trim().length < 2) {
    show([], "Type two letters of a name");
  } else {
    // Wait for a pause in typing before asking the directory.
    mention.timer = setTimeout(() => {
      call("search_people", { term: query }).then((people) => show(people.filter((p) => p.id !== state.me.id)), () => show([]));
    }, 250);
  }
}

function personRow(p, active) {
  const li = el("li", active ? "active" : "");
  li.setAttribute("role", "option");
  li.append(avatar(p.name), el("span", "name", p.name), el("span", "mail", p.email || ""));
  return li;
}

function drawMentions(note) {
  const pop = $("mention-pop");
  const rows = mention.people.map((p, i) => {
    const li = personRow(p, i === mention.index);
    // mousedown, so the text box keeps its focus and caret
    li.addEventListener("mousedown", (ev) => {
      ev.preventDefault();
      pickMention(p);
    });
    return li;
  });
  if (note) rows.push(el("li", "note", note));
  pop.replaceChildren(...rows);
  const rect = mention.input.getBoundingClientRect();
  pop.style.left = `${Math.max(8, Math.min(rect.left, window.innerWidth - 316))}px`;
  pop.style.bottom = `${window.innerHeight - rect.top + 6}px`;
  pop.hidden = false;
}

function pickMention(p) {
  const input = mention.input;
  if (!input) return;
  const end = input.selectionStart;
  const inserted = `@${p.name} `;
  input.value = input.value.slice(0, mention.start) + inserted + input.value.slice(end);
  const caret = mention.start + inserted.length;
  input.setSelectionRange(caret, caret);
  const picked = input === compose ? state.mentions : state.replyMentions;
  if (!picked.some((x) => x.id === p.id)) picked.push({ id: p.id, name: p.name });
  if (input === compose) fitComposer();
  else state.replyDraft = input.value;
  hideMentions();
  input.focus();
}

/** Keys for the list of people while it is open. Returns true if the key was used. */
function mentionKey(ev) {
  if ($("mention-pop").hidden || !mention.people.length) {
    if (ev.key === "Escape" && !$("mention-pop").hidden) {
      hideMentions();
      return true;
    }
    return false;
  }
  if (ev.key === "ArrowDown" || ev.key === "ArrowUp") {
    const n = mention.people.length;
    mention.index = (mention.index + (ev.key === "ArrowDown" ? 1 : n - 1)) % n;
    drawMentions();
  } else if ((ev.key === "Enter" || ev.key === "Tab") && !ev.isComposing) {
    pickMention(mention.people[mention.index]);
  } else if (ev.key === "Escape") {
    ev.stopPropagation();
    hideMentions();
  } else {
    return false;
  }
  ev.preventDefault();
  return true;
}

// Links inside messages open in the system browser, never inside Teams+'s window.
$("messages").addEventListener("click", (ev) => {
  const reaction = ev.target.closest("button[data-react]");
  if (reaction) {
    toggleReaction(reaction.dataset.id, reaction.dataset.parent || null, reaction.dataset.react);
    return;
  }
  const action = ev.target.closest("button[data-act]");
  if (action) {
    const [id, parent] = [action.dataset.id, action.dataset.parent || null];
    if (action.dataset.act === "edit") startEdit(id, parent);
    else pressDelete(id, parent);
    return;
  }
  const file = ev.target.closest("button[data-open]");
  if (file) {
    openExternal(file.dataset.open);
    return;
  }
  const picture = ev.target.closest("img.hosted.loaded");
  if (picture) {
    showLightbox(picture.src);
    return;
  }
  const link = ev.target.closest("a[href]");
  if (!link) return;
  ev.preventDefault();
  openExternal(link.href);
});

// ---------- emoji picker ----------

const EMOJI = ("😀 😄 😂 🙂 😉 😊 😍 😘 🤔 😅 😎 🤩 😴 😬 🙃 😇 " +
  "👍 👎 👏 🙌 🙏 💪 👋 🤝 ❤️ 🔥 🎉 ✅ ❌ ⭐ 💡 🚀").split(" ");
for (const e of EMOJI) {
  const b = el("button", "", e);
  b.type = "button";
  b.addEventListener("click", () => {
    const at = compose.selectionStart ?? compose.value.length;
    compose.value = compose.value.slice(0, at) + e + compose.value.slice(compose.selectionEnd ?? at);
    compose.focus();
    compose.setSelectionRange(at + e.length, at + e.length);
    fitComposer();
    $("emoji-pop").hidden = true;
  });
  $("emoji-pop").append(b);
}
$("emoji-button").addEventListener("click", (ev) => {
  ev.stopPropagation();
  $("emoji-pop").hidden = !$("emoji-pop").hidden;
});
document.addEventListener("click", (ev) => {
  if (!$("emoji-pop").contains(ev.target)) $("emoji-pop").hidden = true;
});

// ---------- calendar ----------

function startOfWeek(d) {
  const x = new Date(d.getFullYear(), d.getMonth(), d.getDate());
  x.setDate(x.getDate() - ((x.getDay() + 6) % 7)); // Monday
  return x;
}

function addDays(d, n) {
  const x = new Date(d);
  x.setDate(x.getDate() + n);
  return x;
}

const weekKey = (start) => start.toISOString();
const localDate = (d) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;

/** One request per week. Cached weeks are reused; the visible one is refreshed at most every 5 minutes. */
async function loadWeek(refresh) {
  const start = state.cal.start;
  const key = weekKey(start);
  const age = Date.now() - (state.cal.fetchedAt.get(key) || 0);
  if (state.cal.cache.has(key) && !(refresh && age > 300000)) {
    renderCalendar();
    return;
  }
  const events = await call("list_events", { start: start.toISOString(), end: addDays(start, 7).toISOString() });
  state.cal.cache.set(key, events);
  state.cal.fetchedAt.set(key, Date.now());
  if (weekKey(state.cal.start) === key) renderCalendar();
}

function calendarDays() {
  const n = state.cal.mode === "week" ? 7 : 5;
  return Array.from({ length: n }, (_, i) => addDays(state.cal.start, i));
}

function eventClasses(ev, now) {
  const cls = ["event"];
  if (ev.cancelled) cls.push("cancelled");
  if (ev.showAs === "free") cls.push("free");
  if (ev.showAs === "tentative" || ev.response === "tentativelyAccepted" || ev.response === "notResponded") cls.push("tentative");
  if (!ev.allDay && new Date(ev.end) < now) cls.push("past");
  return cls.join(" ");
}

function joinable(ev, now) {
  if (!ev.joinUrl || ev.cancelled || ev.allDay) return false;
  return now >= new Date(ev.start) - 10 * 60000 && now <= new Date(ev.end);
}

/** Side-by-side columns for overlapping events within one day. */
function layoutDay(items) {
  items.sort((a, b) => a.s - b.s || b.e - a.e);
  const clusters = [];
  let cluster = [];
  let clusterEnd = -Infinity;
  for (const it of items) {
    if (cluster.length && it.s >= clusterEnd) {
      clusters.push(cluster);
      cluster = [];
    }
    cluster.push(it);
    clusterEnd = Math.max(clusterEnd, it.e);
  }
  if (cluster.length) clusters.push(cluster);
  for (const c of clusters) {
    const columns = [];
    for (const it of c) {
      let i = columns.findIndex((end) => end <= it.s);
      if (i < 0) {
        i = columns.length;
        columns.push(0);
      }
      columns[i] = it.e;
      it.col = i;
    }
    for (const it of c) it.cols = columns.length;
  }
  return items;
}

function renderCalendar() {
  if (state.view !== "calendar" || !state.cal.start) return;
  const days = calendarDays();
  const now = new Date();
  const filter = $("filter").value.trim().toLowerCase();
  const all = (state.cal.cache.get(weekKey(state.cal.start)) || [])
    .filter((ev) => matches(ev.subject + " " + ev.location + " " + ev.organizer, filter));
  const calendar = $("calendar");
  calendar.style.setProperty("--days", days.length);

  const first = days[0];
  const last = days[days.length - 1];
  $("cal-label").textContent = first.getMonth() === last.getMonth()
    ? monthFmt.format(first)
    : `${monthFmt.format(first)} – ${monthFmt.format(last)}`;

  // Day headers
  const heads = [el("div")];
  for (const d of days) {
    const h = el("div", `dayhead${sameDay(d, now) ? " today" : ""}`);
    h.append(el("div", "num", String(d.getDate())), el("div", "name", weekdayFmt.format(d)));
    heads.push(h);
  }
  $("cal-days").replaceChildren(...heads);

  // All-day row
  const cells = [el("div")];
  for (const d of days) {
    const cell = el("div", "cell");
    const ds = localDate(d);
    for (const ev of all.filter((e) => e.allDay && e.start <= ds && ds < e.end)) cell.append(eventNode(ev, now));
    cells.push(cell);
  }
  $("cal-allday").replaceChildren(...cells);

  // Hour grid
  const hours = el("div", "hours");
  for (let h = 0; h < 24; h++) {
    hours.append(el("div", "", h === 0 ? "" : hourFmt.format(new Date(2000, 0, 1, h))));
  }
  const cols = [hours];
  for (const d of days) {
    const col = el("div", `daycol${sameDay(d, now) ? " today" : ""}`);
    col.style.height = `${24 * HOUR_PX}px`;
    const dayStart = d.getTime();
    const dayEnd = addDays(d, 1).getTime();
    const items = all
      .filter((ev) => !ev.allDay)
      .map((ev) => ({ ev, s: Math.max(Date.parse(ev.start), dayStart), e: Math.min(Date.parse(ev.end), dayEnd) }))
      .filter((it) => it.e > dayStart && it.s < dayEnd && it.e >= it.s);
    for (const it of layoutDay(items)) {
      const node = eventNode(it.ev, now);
      const top = ((it.s - dayStart) / 3600000) * HOUR_PX;
      const height = Math.max(20, ((it.e - it.s) / 3600000) * HOUR_PX - 2);
      node.style.top = `${top}px`;
      node.style.height = `${height}px`;
      if (height < 40) node.classList.add("short");
      node.style.left = `calc(${(it.col / it.cols) * 100}% + 2px)`;
      node.style.width = `calc(${100 / it.cols}% - 6px)`;
      col.append(node);
    }
    if (sameDay(d, now)) {
      const line = el("div", "nowline");
      line.style.top = `${((now - dayStart) / 3600000) * HOUR_PX}px`;
      col.append(line);
    }
    cols.push(col);
  }
  const grid = $("cal-grid");
  const firstRender = !grid.childElementCount;
  grid.replaceChildren(...cols);
  const scroll = $("cal-scroll");
  calendar.style.setProperty("--scrollbar", `${scroll.offsetWidth - scroll.clientWidth}px`);
  if (firstRender) scroll.scrollTop = 7.5 * HOUR_PX;
}

/** Redraws "now" and the Join buttons once a minute without asking Microsoft for anything. */
function renderCalendarClock() {
  if (state.view === "calendar") renderCalendar();
}

function eventNode(ev, now) {
  const node = el("div", eventClasses(ev, now));
  node.tabIndex = 0;
  node.append(el("div", "subject", ev.subject));
  if (!ev.allDay) {
    const where = [`${timeFmt.format(new Date(ev.start))} – ${timeFmt.format(new Date(ev.end))}`, ev.location].filter(Boolean).join(" · ");
    node.append(el("div", "where", where));
  }
  if (joinable(ev, now)) {
    const join = el("button", "primary small join", "Join");
    join.addEventListener("click", (e) => {
      e.stopPropagation();
      joinMeeting(ev.joinUrl, ev.subject);
    });
    node.append(join);
  }
  node.addEventListener("click", (e) => {
    e.stopPropagation();
    showEventCard(ev, node);
  });
  node.addEventListener("keydown", (e) => {
    if (e.key === "Enter") showEventCard(ev, node);
  });
  return node;
}

function cardRow(icon, text) {
  const row = el("div", "row");
  row.append(svg(icon), el("span", "", text));
  return row;
}

const RESPONSES = {
  accepted: "You accepted", tentativelyAccepted: "You replied tentative", declined: "You declined",
  notResponded: "You have not replied", organizer: "You are the organiser", none: "",
};

function showEventCard(ev, anchor) {
  const card = $("event-card");
  const start = new Date(ev.start);
  const end = new Date(ev.end);
  const when = ev.allDay
    ? `${longDayFmt.format(new Date(ev.start + "T00:00"))} · All day`
    : `${longDayFmt.format(start)} · ${timeFmt.format(start)} – ${timeFmt.format(end)}`;
  const nodes = [el("h3", "", ev.cancelled ? `Cancelled: ${ev.subject}` : ev.subject),
    cardRow("M12 7v5l3 2M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17z", when)];
  if (ev.location) nodes.push(cardRow("M12 21s-6.5-6-6.5-11a6.5 6.5 0 0 1 13 0c0 5-6.5 11-6.5 11zM12 12.5a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5z", ev.location));
  if (ev.organizer) nodes.push(cardRow("M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM4.5 20.5c0-4 3.4-6.5 7.5-6.5s7.5 2.5 7.5 6.5", `Organiser: ${ev.organizer}`));
  const response = ev.isOrganizer ? RESPONSES.organizer : RESPONSES[ev.response];
  if (response) nodes.push(cardRow("M5 12.5l4.5 4.5L19 7.5", response));
  const actions = el("div", "actions");
  if (ev.joinUrl && !ev.cancelled) {
    const join = el("button", "primary", "Join");
    join.addEventListener("click", () => joinMeeting(ev.joinUrl, ev.subject));
    actions.append(join);
  }
  const close = el("button", "outline", "Close");
  close.addEventListener("click", () => (card.hidden = true));
  actions.append(close);
  nodes.push(actions);
  card.replaceChildren(...nodes);
  card.hidden = false;

  const host = $("calendar").getBoundingClientRect();
  const a = anchor.getBoundingClientRect();
  let left = a.right - host.left + 8;
  if (left + 340 > host.width) left = Math.max(8, a.left - host.left - 348);
  const top = Math.min(Math.max(8, a.top - host.top), host.height - card.offsetHeight - 8);
  card.style.left = `${left}px`;
  card.style.top = `${top}px`;
}

document.addEventListener("click", (ev) => {
  const card = $("event-card");
  if (!card.hidden && !card.contains(ev.target)) card.hidden = true;
});

function moveWeek(delta) {
  state.cal.start = delta === 0 ? startOfWeek(new Date()) : addDays(state.cal.start, 7 * delta);
  $("event-card").hidden = true;
  renderCalendar();
  loadWeek(false).catch((e) => toast(e.message));
}
$("cal-today").addEventListener("click", () => moveWeek(0));
$("cal-prev").addEventListener("click", () => moveWeek(-1));
$("cal-next").addEventListener("click", () => moveWeek(1));
for (const b of document.querySelectorAll(".segmented button")) {
  b.addEventListener("click", () => {
    state.cal.mode = b.dataset.mode;
    for (const x of document.querySelectorAll(".segmented button")) x.classList.toggle("active", x === b);
    renderCalendar();
  });
}

// ---------- account menu, keys, visibility ----------

function formatBytes(n) {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(0)} KB`;
  return `${(n / 1048576).toFixed(1)} MB`;
}

$("me-button").addEventListener("click", async (ev) => {
  ev.stopPropagation();
  const menu = $("me-menu");
  menu.hidden = !menu.hidden;
  if (!menu.hidden) {
    const s = await invoke("stats").catch(() => null);
    if (s) $("me-stats").textContent = `This session: ${s.requests} requests to Microsoft · ${formatBytes(s.bytes)} received`;
  }
});
document.addEventListener("click", (ev) => {
  if (!$("me-menu").contains(ev.target)) $("me-menu").hidden = true;
});
$("signout-button").addEventListener("click", async () => {
  $("me-menu").hidden = true;
  await invoke("sign_out").catch(() => {});
  state.open = null;
  state.chats = [];
  state.teams = null;
  state.search = null;
  state.activity = { hits: null, error: null, loadedAt: 0 };
  state.cal.cache.clear();
  forgetImages();
  hideMentions();
  showSignIn();
});

// ---------- your own status ----------

$("status-list").addEventListener("click", async (ev) => {
  const button = ev.target.closest("button[data-status]");
  if (!button) return;
  $("me-menu").hidden = true;
  const availability = button.dataset.status || null;
  try {
    // Microsoft applies a chosen status only while some app says the user is signed in.
    await invoke("presence_heartbeat").catch(() => {});
    await call("set_status", { availability });
    await sleep(1200);
    await refreshMyPresence();
  } catch (e) {
    toast(e.message || "The status was not changed.");
  }
});

// ---------- call settings ----------

const dialogError = (id, message) => {
  $(id).textContent = message || "";
  $(id).hidden = !message;
};

$("calls-button").addEventListener("click", async () => {
  $("me-menu").hidden = true;
  const setup = await invoke("call_setup").catch(() => null);
  if (!setup) return toast("Call settings are not available yet.");
  $("calls-endpoint").value = setup.acsEndpoint;
  $("calls-token-url").value = setup.tokenUrl;
  $("calls-key").value = "";
  $("calls-key").placeholder = setup.hasKey
    ? "A key is saved. Leave this empty to keep it."
    : "Paste the key (kept in your system's credential store)";
  $("calls-ring").checked = setup.ring;
  $("calls-summary").textContent = !setup.supported
    ? "On Linux the system web view cannot carry live audio and video, so calls always open in the Microsoft Teams app. These settings are kept for your other computers."
    : setup.available
      ? `Calls happen inside Teams+ (${setup.mode === "server" ? "through your token server" : "through your Azure resource"}).`
      : setup.mode === "direct"
        ? "The endpoint is saved, but the access key is missing. Calls open in the Microsoft Teams app until it is added."
        : "Calls open in the Microsoft Teams app.";
  dialogError("calls-error", "");
  $("calls").hidden = false;
  $("calls-endpoint").focus();
});
$("calls-cancel").addEventListener("click", () => ($("calls").hidden = true));
$("calls-form").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const wasAvailable = inAppCalls();
  try {
    await invoke("save_calling", {
      acsEndpoint: $("calls-endpoint").value, accessKey: $("calls-key").value,
      tokenUrl: $("calls-token-url").value, ring: $("calls-ring").checked,
    });
  } catch (e) {
    return dialogError("calls-error", (e && e.message) || "Those settings could not be saved.");
  }
  $("calls-key").value = "";
  $("calls").hidden = true;
  await refreshCallSetup();
  if (inAppCalls() && !wasAvailable) {
    toast("Saved. Sign out and in again once, so Microsoft can ask you to allow calls.");
  } else {
    toast("Call settings saved.");
  }
});

// ---------- new chat ----------

const newChat = { picked: [], results: [], index: 0, serial: 0, timer: null, busy: false };

function openNewChat() {
  if ($("app").hidden) return;
  Object.assign(newChat, { picked: [], results: [], index: 0, busy: false });
  $("newchat-input").value = "";
  $("newchat-topic").value = "";
  dialogError("newchat-error", "");
  drawNewChat();
  $("newchat").hidden = false;
  $("newchat-input").focus();
}

function closeNewChat() {
  newChat.serial++;
  clearTimeout(newChat.timer);
  $("newchat").hidden = true;
}

function drawNewChat(note) {
  const chips = newChat.picked.map((p) => {
    const chip = el("span", "chip", p.name);
    const remove = el("button", "", "×");
    remove.type = "button";
    remove.title = `Remove ${p.name}`;
    remove.addEventListener("click", () => {
      newChat.picked = newChat.picked.filter((x) => x.id !== p.id);
      drawNewChat();
      $("newchat-input").focus();
    });
    chip.append(remove);
    return chip;
  });
  $("newchat-chips").replaceChildren(...chips);
  const rows = newChat.results.map((p, i) => {
    const li = personRow(p, i === newChat.index);
    li.addEventListener("mousedown", (ev) => {
      ev.preventDefault();
      pickPerson(p);
    });
    return li;
  });
  if (note) rows.push(el("li", "note", note));
  $("newchat-results").replaceChildren(...rows);
  $("newchat-topic-row").hidden = newChat.picked.length < 2;
  $("newchat-start").disabled = !newChat.picked.length || newChat.busy;
  $("newchat-start").textContent = newChat.busy ? "Starting…" : newChat.picked.length > 1 ? "Start group chat" : "Start chat";
}

function pickPerson(p) {
  if (!newChat.picked.some((x) => x.id === p.id)) newChat.picked.push(p);
  newChat.results = [];
  newChat.serial++;
  $("newchat-input").value = "";
  drawNewChat();
  $("newchat-input").focus();
}

$("newchat-input").addEventListener("input", () => {
  const term = $("newchat-input").value.trim();
  const serial = ++newChat.serial;
  clearTimeout(newChat.timer);
  if (term.length < 2) {
    newChat.results = [];
    return drawNewChat();
  }
  // Wait for a pause in typing before asking the directory.
  newChat.timer = setTimeout(async () => {
    let people = [];
    let note = "";
    try {
      people = await call("search_people", { term });
    } catch (e) {
      note = e.message || "The search did not work.";
    }
    if (serial !== newChat.serial) return;
    const taken = new Set([state.me.id, ...newChat.picked.map((p) => p.id)]);
    newChat.results = people.filter((p) => !taken.has(p.id)).slice(0, 8);
    newChat.index = 0;
    drawNewChat(note || (newChat.results.length ? "" : "Nobody found with that name."));
  }, 250);
});
$("newchat-input").addEventListener("keydown", (ev) => {
  const n = newChat.results.length;
  if ((ev.key === "ArrowDown" || ev.key === "ArrowUp") && n) {
    ev.preventDefault();
    newChat.index = (newChat.index + (ev.key === "ArrowDown" ? 1 : n - 1)) % n;
    drawNewChat();
  } else if (ev.key === "Enter" && n && !ev.isComposing) {
    ev.preventDefault();
    pickPerson(newChat.results[newChat.index]);
  } else if (ev.key === "Backspace" && !$("newchat-input").value && newChat.picked.length) {
    newChat.picked.pop();
    drawNewChat();
  }
});
$("newchat-field").addEventListener("click", () => $("newchat-input").focus());
$("newchat-cancel").addEventListener("click", closeNewChat);
$("newchat-button").addEventListener("click", openNewChat);
$("newchat-form").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  if (!newChat.picked.length || newChat.busy) return;
  newChat.busy = true;
  dialogError("newchat-error", "");
  drawNewChat();
  try {
    const topic = newChat.picked.length > 1 ? $("newchat-topic").value.trim() || null : null;
    const chat = await call("create_chat", { userIds: newChat.picked.map((p) => p.id), topic });
    if (!state.chats.some((c) => c.id === chat.id)) state.chats.unshift(chat);
    closeNewChat();
    if (state.view !== "chat") setView("chat");
    else renderList();
    await openChat(chat);
    compose.focus();
  } catch (e) {
    dialogError("newchat-error", e.message || "The chat could not be started.");
  } finally {
    newChat.busy = false;
    if (!$("newchat").hidden) drawNewChat();
  }
});

// Clicking the dimmed area around a dialog closes it.
for (const id of ["newchat", "calls"]) {
  $(id).addEventListener("mousedown", (ev) => {
    if (ev.target === $(id)) $(id).hidden = true;
  });
}

document.addEventListener("keydown", (ev) => {
  const mod = ev.ctrlKey || ev.metaKey;
  const key = ev.key.toLowerCase();
  if (mod && (key === "e" || key === "k")) {
    ev.preventDefault();
    $("filter").focus();
    $("filter").select();
  } else if (mod && ["1", "2", "3", "4"].includes(ev.key)) {
    ev.preventDefault();
    if (!$("app").hidden) setView(["activity", "chat", "teams", "calendar"][Number(ev.key) - 1]);
  } else if (mod && key === "n") {
    ev.preventDefault();
    openNewChat();
  } else if (ev.key === "Escape") {
    $("me-menu").hidden = true;
    $("event-card").hidden = true;
    $("emoji-pop").hidden = true;
    $("lightbox").hidden = true;
    $("calls").hidden = true;
    if (!$("newchat").hidden) closeNewChat();
  }
});

// Catch up at once when the window comes back to the front.
document.addEventListener("visibilitychange", () => {
  if (document.visibilityState !== "visible" || $("app").hidden) return;
  refreshChats().catch(() => {});
  refreshMessages(false).catch(() => {});
  if (state.view === "calendar") loadWeek(true).catch(() => {});
});
window.addEventListener("focus", () => {
  if ($("app").hidden || !state.open) return;
  // Coming back to the window counts as activity, so the open chat polls quickly again.
  touch();
  loop("open", () => refreshMessages(false), openInterval);
});

boot();
