// Teams+ — the call window.
//
// Calls run on Microsoft's calling library (Azure Communication Services), loaded here and
// nowhere else, and only when a call starts. Everything in this file is about spending as
// little as possible on video:
//
// - a remote video is only received while it has a renderer, so renderers exist only for the
//   videos actually on screen; everyone else is a name and initials;
// - how many videos are shown follows the library's own advice (its "optimal video count",
//   which drops when the network or the computer struggles), the room in the window, and the
//   data saver switch;
// - who gets a video follows who is speaking, with a few seconds of grace so tiles do not
//   swap back and forth;
// - the library asks the sender for a picture as big as the tile, so small tiles cost little;
// - when the window is hidden or minimised every renderer is thrown away: sound carries on,
//   no video is downloaded or decoded;
// - a shared screen takes the place of all but a few cameras;
// - what is sent is capped at 720p/30, and at 360p/15 with data saver on or when the library
//   reports that this computer is struggling;
// - screen changes are gathered and applied once per frame.

const invoke = window.__TAURI__.core.invoke;
const listen = window.__TAURI__.event.listen;
const $ = (id) => document.getElementById(id);

const MAX_TILES = 9;            // people on screen at once
const MAX_TILES_SHARING = 4;    // people beside a shared screen
const STICKY_MS = 3000;         // a video on screen is kept unless someone spoke this much more recently
const RETRY_MS = 5000;          // wait before trying a video that failed to start
const MIN_TILE_W = 180;
const MIN_TILE_H = 101;
const GAP = 8;
const SEND_NORMAL = { frameHeight: { max: 720 }, frameRate: { max: 30 }, bitrate: { max: 0 } };
const SEND_LEAN = { frameHeight: { max: 360 }, frameRate: { max: 15 }, bitrate: { max: 500000 } };
const MIC_OFF_ICON = "M12 3.5a3 3 0 0 0-3 3v5a3 3 0 0 0 6 0v-5a3 3 0 0 0-3-3zM6 11.5a6 6 0 0 0 12 0M12 17.5v3M4.5 4.5l15 15";

const S = {
  sdk: null,
  sdkPromise: null,
  client: null,
  agent: null,
  agentPromise: null,
  devices: null,
  environment: null,     // what the library says about this web view
  request: null,         // what the window was asked to do
  starting: false,       // a call is being placed
  call: null,
  leaving: false,
  connected: false,
  startedAt: 0,
  incoming: null,
  tone: null,
  camera: null,          // the LocalVideoStream being sent, while the camera is on
  cameraBusy: false,
  preview: null,         // { renderer, view, stream } for the small picture of yourself
  previewFailed: null,
  people: new Map(),     // RemoteParticipant -> person
  order: 0,
  ovc: null,             // the library's optimal video count feature
  limit: 0,              // the library refused more videos than this
  dataSaver: false,
  autoLean: false,       // the library says this computer is struggling
  sent: null,            // send limits last applied
  box: { w: 0, h: 0 },   // size of the stage
  shown: [],             // tiles in the grid, in order
  blocked: new Set(),    // addresses the security policy refused
  timers: {},
};

// ---------- small helpers ----------

function el(tag, cls, text) {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== undefined && text !== null) node.textContent = text;
  return node;
}

function icon(path) {
  const ns = "http://www.w3.org/2000/svg";
  const s = document.createElementNS(ns, "svg");
  s.setAttribute("viewBox", "0 0 24 24");
  s.setAttribute("aria-hidden", "true");
  const p = document.createElementNS(ns, "path");
  p.setAttribute("d", path);
  s.append(p);
  return s;
}

function initials(name) {
  const parts = String(name || "").trim().split(/\s+/).filter(Boolean);
  if (!parts.length) return "?";
  const first = [...parts[0]][0] || "";
  const last = parts.length > 1 ? [...parts[parts.length - 1]][0] || "" : "";
  return (first + last).toUpperCase();
}

function setText(node, text) {
  if (node.textContent !== text) node.textContent = text;
}

let toastTimer;
function toast(message) {
  const t = $("toast");
  t.textContent = message;
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (t.hidden = true), 5000);
}

function phase(name) {
  document.body.dataset.phase = name;
}

const windowDo = (action) => invoke("call_window", { action }).catch(() => {});

/** A stable name for a participant, to match the list of speakers against. */
function idKey(identifier) {
  if (!identifier) return "";
  return identifier.rawId || identifier.microsoftTeamsUserId || identifier.communicationUserId
    || identifier.phoneNumber || identifier.teamsAppId || identifier.id || "";
}

function errorText(e) {
  if (!e) return "Something went wrong.";
  if (typeof e === "string") return e;
  return e.message || String(e);
}

// ---------- the calling library ----------

function loadSdk() {
  if (!S.sdkPromise) {
    S.sdkPromise = new Promise((resolve, reject) => {
      const script = document.createElement("script");
      script.src = "vendor/acs-calling.js";
      script.onload = () => {
        if (window.AcsCalling) resolve(window.AcsCalling);
        else reject(new Error("The calling library did not start."));
      };
      script.onerror = () => reject(new Error("The calling library is missing from this copy of Teams+."));
      document.head.append(script);
    });
    S.sdkPromise.catch(() => (S.sdkPromise = null));
  }
  return S.sdkPromise;
}

/** A token for the library, with its expiry given outright (the token itself may not be readable). */
async function fetchToken() {
  const t = await invoke("call_token");
  // The service writes seven decimal places of seconds; three is what every web view parses.
  const when = Date.parse(String(t.expiresOn || "").replace(/(\.\d{3})\d+/, "$1"));
  return { token: t.token, expiresOnTimestamp: Number.isFinite(when) ? when : Date.now() + 10 * 60000 };
}

/** Signs in to the calling service once; later callers share the result. */
function ensureAgent() {
  if (!S.agentPromise) {
    const attempt = (async () => {
      if (!navigator.mediaDevices || !window.RTCPeerConnection) {
        throw new Error("This system's web view cannot carry live audio and video.");
      }
      const first = await fetchToken();   // before the library loads, so a setup problem is reported quickly
      const sdk = await loadSdk();
      S.sdk = sdk;
      const credential = new sdk.AzureCommunicationTokenCredential({
        tokenRefresher: fetchToken, token: first, refreshProactively: true,
      });
      const client = new sdk.CallClient();
      S.client = client;
      // Asked in the background; only used to explain a failure.
      try {
        client.feature(sdk.Features.DebugInfo).getEnvironmentInfo().then((info) => (S.environment = info), () => {});
      } catch { /* the check is optional */ }
      const agent = await client.createTeamsCallAgent(credential);
      agent.on("incomingCall", ({ incomingCall }) => ring(incomingCall));
      S.agent = agent;
      return agent;
    })();
    S.agentPromise = attempt;
    attempt.catch(() => {
      if (S.agentPromise === attempt) S.agentPromise = null;
    });
  }
  return S.agentPromise;
}

async function deviceManager() {
  if (!S.devices) S.devices = await S.client.getDeviceManager();
  return S.devices;
}

async function askPermission(video) {
  const access = await (await deviceManager()).askDevicePermission({ audio: true, video });
  if (!access.audio) {
    throw new Error("Teams+ is not allowed to use the microphone. Allow it in your system's privacy settings and try again.");
  }
  return access;
}

async function openCamera() {
  const cameras = await (await deviceManager()).getCameras();
  if (!cameras.length) throw new Error("No camera was found.");
  return new S.sdk.LocalVideoStream(cameras[0]);
}

function closeCamera(stream) {
  try {
    if (stream && typeof stream.dispose === "function") stream.dispose();
  } catch { /* already released */ }
}

// ---------- starting and ending ----------

async function takeRequest() {
  const request = await invoke("call_request").catch(() => null);
  if (!request) return;
  if (request.kind === "standby") {
    // Loaded in the background to ring for incoming calls. Problems show when a call is placed.
    ensureAgent().catch(() => {});
    return;
  }
  if (S.call || S.starting) {
    toast("You are already in a call.");
    windowDo("show");
    return;
  }
  if (S.incoming) {
    // Placing a call while another rings: stop ringing here; it can still be answered elsewhere.
    S.incoming = null;
    stopTone();
  }
  S.request = request;
  setTitle(request.title || "Call");
  if (request.kind === "meeting") {
    setText($("lobby-title"), request.title || "Meeting");
    $("lobby-mic").checked = true;
    $("lobby-camera").checked = !!request.video;
    phase("lobby");
    return;
  }
  start(request, { video: !!request.video, muted: false });
}

function setTitle(title) {
  setText($("title"), title);
  document.title = `${title} · Teams+`;
}

function message(title, text, { teams = false, close = true, detail = "" } = {}) {
  setText($("message-title"), title);
  setText($("message-text"), text);
  setText($("message-detail"), detail);
  $("message-detail").hidden = !detail;
  $("message-teams").hidden = !teams;
  $("message-close").hidden = !close;
  $("message-actions").hidden = !teams && !close;
  phase("message");
}

async function start(request, { video, muted }) {
  S.starting = true;
  message("Connecting…", request.title || "", { close: false });
  let camera = null;
  try {
    const agent = await ensureAgent();
    const access = await askPermission(video);
    if (video && access.video) camera = await openCamera().catch(() => null);
    if (video && !camera) toast("The camera could not be turned on. Joining with sound only.");
    const options = { audioOptions: { muted } };
    if (camera) options.videoOptions = { localVideoStreams: [camera] };
    const user = (id) => ({ microsoftTeamsUserId: id });
    let call;
    if (request.kind === "meeting") call = agent.join({ meetingLink: request.joinUrl }, options);
    else if (request.kind === "group") call = agent.startCall(request.userIds.map(user), { ...options, threadId: request.threadId });
    else call = agent.startCall(user(request.userIds[0]), options);
    S.camera = camera;
    attach(call);
  } catch (e) {
    closeCamera(camera);
    problem(e);
  } finally {
    S.starting = false;
  }
}

/** Explains a failure and offers the same call in the Microsoft Teams app. */
function problem(e) {
  let text = errorText(e);
  if (e && e.kind === "consent") {
    text = "Microsoft has not yet been asked to let Teams+ make calls for your account. In the main window, sign out and sign in again, then try this call once more.";
  }
  const details = [];
  if (e && e.code) details.push(`Code ${e.code}${e.subCode ? `/${e.subCode}` : ""}.`);
  if (S.blocked.size) details.push(`Blocked by Teams+'s security policy: ${[...S.blocked].join(", ")}.`);
  const env = S.environment;
  if (env && env.isSupportedEnvironment === false) {
    details.push("Microsoft does not list this system's web view as supported for calls, so this may not work here.");
  }
  const teams = !!(S.request && S.request.fallbackUrl);
  message("The call could not be placed here", text, { teams, detail: details.join(" ") });
  windowDo("show");
}

function attach(call) {
  S.call = call;
  S.leaving = false;
  S.connected = false;
  S.startedAt = 0;
  S.sent = null;
  S.limit = 0;
  S.autoLean = false;
  S.order = 0;
  S.people = new Map();
  S.shown = [];
  $("grid").replaceChildren();
  phase("call");
  measure();

  call.on("stateChanged", onState);
  call.on("remoteParticipantsUpdated", ({ added, removed }) => {
    for (const p of added) addPerson(p);
    for (const p of removed) removePerson(p);
    schedule();
  });
  for (const p of call.remoteParticipants) addPerson(p);
  call.on("isMutedChanged", drawControls);
  call.on("isScreenSharingOnChanged", drawControls);
  call.on("isLocalVideoStartedChanged", drawControls);

  try {
    S.ovc = call.feature(S.sdk.Features.OptimalVideoCount);
    S.ovc.on("optimalVideoCountChanged", onOptimalCount);
  } catch {
    S.ovc = null;
  }
  try {
    const speakers = call.feature(S.sdk.Features.DominantSpeakers);
    speakers.on("dominantSpeakersChanged", () => onSpeakers(speakers.dominantSpeakers.speakersList));
  } catch { /* speaking is also followed per person */ }

  onState();
  drawControls();
  syncPreview();
}

const STATE_TEXT = {
  Connecting: "Connecting…", Ringing: "Calling…", EarlyMedia: "Calling…",
  InLobby: "Waiting for someone to let you in…", LocalHold: "On hold", RemoteHold: "On hold",
  Disconnecting: "Leaving…",
};

function onState() {
  const call = S.call;
  if (!call) return;
  const state = call.state;
  if (state === "Disconnected") return ended(call);
  if (state === "Connected" && !S.connected) {
    S.connected = true;
    S.startedAt = Date.now();
    applySendLimits();
    reportPresence(true);
    S.timers.presence = setInterval(() => reportPresence(true), 240000);
    S.timers.clock = setInterval(drawClock, 1000);
  }
  if (state === "Connected") drawClock();
  else setText($("status"), STATE_TEXT[state] || "");
  drawControls();
  schedule();
}

function drawClock() {
  if (document.hidden || !S.connected || !S.call || S.call.state !== "Connected") return;
  const s = Math.floor((Date.now() - S.startedAt) / 1000);
  const two = (n) => String(n).padStart(2, "0");
  const h = Math.floor(s / 3600);
  setText($("status"), `${h ? `${h}:` : ""}${two(Math.floor(s / 60) % 60)}:${two(s % 60)}`);
}

function reportPresence(inCall) {
  invoke("call_presence", { inCall }).catch(() => {});
}

const END_TEXT = {
  603: "The call was declined.", 480: "There was no answer.", 408: "There was no answer.",
  486: "The other person is busy.", 404: "That person could not be reached.",
};

/** The call is over: release everything, say why if it was not the user's doing, then leave. */
function ended(call) {
  const reason = call.callEndReason;
  const wasConnected = S.connected;
  const leaving = S.leaving;
  releaseCall();
  const code = reason ? reason.code : 0;
  if (leaving || code === 0 || code === 487) {
    message("Call ended", "", { close: false });
    S.timers.leave = setTimeout(leave, 900);
    return;
  }
  if (END_TEXT[code]) {
    message("Call ended", END_TEXT[code]);
    return;
  }
  const detail = `Code ${code}${reason && reason.subCode ? `/${reason.subCode}` : ""}.`;
  if (wasConnected) {
    message("The call was cut off", "The connection to the call was lost.", { detail });
  } else {
    const hint = code === 403 ? " Your account may not be allowed to place this kind of call from here." : "";
    message("The call could not be placed here", `Microsoft's calling service refused it.${hint}`, {
      teams: !!(S.request && S.request.fallbackUrl), detail,
    });
  }
}

function releaseCall() {
  for (const name of ["presence", "clock", "hangup", "leave"]) {
    clearInterval(S.timers[name]);
    clearTimeout(S.timers[name]);
  }
  for (const p of [...S.people.keys()]) removePerson(p);
  if (S.ovc) {
    try {
      S.ovc.off("optimalVideoCountChanged", onOptimalCount);
    } catch { /* the call is gone */ }
  }
  S.ovc = null;
  const camera = S.camera;
  S.camera = null;
  S.call = null;
  S.connected = false;
  syncPreview().then(() => closeCamera(camera));
  showScreen(null);
  $("grid").replaceChildren();
  S.shown = [];
  $("note").hidden = true;
  $("count").hidden = true;
  $("sharing-note").hidden = true;
  setText($("status"), "");
  reportPresence(false);
}

async function hangUp() {
  const call = S.call;
  if (!call || S.leaving) return;
  S.leaving = true;
  drawControls();
  // If the service never confirms, leave anyway.
  S.timers.hangup = setTimeout(() => {
    if (S.call === call) ended(call);
  }, 4000);
  try {
    await call.hangUp();
  } catch {
    if (S.call === call) ended(call);
  }
}

/** Closes the window (or hides it, when Teams+ keeps it to ring for incoming calls). */
function leave() {
  if (S.call || S.starting || S.incoming) return;
  S.request = null;
  phase("idle");
  setTitle("Call");
  windowDo("close");
}

// ---------- incoming calls ----------

function ring(incoming) {
  // Busy: leave it ringing on the person's other devices.
  if (S.call || S.starting || S.incoming) return;
  const name = (incoming.callerInfo && incoming.callerInfo.displayName) || "Someone";
  S.incoming = incoming;
  S.request = { kind: "incoming", title: name, fallbackUrl: null };
  setTitle(name);
  setText($("incoming-name"), name);
  setText($("incoming-face"), initials(name));
  phase("incoming");
  windowDo("show");
  windowDo("attention");
  invoke("notify", { title: "Incoming call", body: `${name} is calling you` }).catch(() => {});
  startTone();
  incoming.on("callEnded", () => {
    if (S.incoming !== incoming) return;
    S.incoming = null;
    stopTone();
    leave();
  });
}

async function answer(video) {
  const incoming = S.incoming;
  if (!incoming) return;
  stopTone();
  S.incoming = null;
  S.starting = true;
  message("Connecting…", S.request.title, { close: false });
  let camera = null;
  try {
    const access = await askPermission(video);
    if (video && access.video) camera = await openCamera().catch(() => null);
    const options = camera ? { videoOptions: { localVideoStreams: [camera] } } : {};
    const call = await incoming.accept(options);
    S.camera = camera;
    attach(call);
  } catch (e) {
    closeCamera(camera);
    problem(e);
  } finally {
    S.starting = false;
  }
}

function declineIncoming() {
  const incoming = S.incoming;
  if (!incoming) return;
  S.incoming = null;
  stopTone();
  incoming.reject().catch(() => {});
}

/** A soft two-second ring, made here so no sound file is needed. */
function startTone() {
  stopTone();
  try {
    const ctx = new AudioContext();
    const gain = ctx.createGain();
    gain.gain.value = 0;
    gain.connect(ctx.destination);
    const tone = ctx.createOscillator();
    tone.frequency.value = 440;
    tone.connect(gain);
    tone.start();
    let on = false;
    const tick = () => {
      on = !on;
      gain.gain.setTargetAtTime(on ? 0.08 : 0, ctx.currentTime, 0.02);
    };
    tick();
    S.tone = { ctx, timer: setInterval(tick, 800) };
  } catch { /* no sound; the window and the notification still show */ }
}

function stopTone() {
  if (!S.tone) return;
  clearInterval(S.tone.timer);
  S.tone.ctx.close().catch(() => {});
  S.tone = null;
}

// ---------- people and their videos ----------

function makeTile() {
  const tile = el("div", "tile");
  const video = el("div", "video");
  const face = el("div", "face");
  const label = el("div", "label");
  const name = el("span", "name");
  const muted = icon(MIC_OFF_ICON);
  muted.setAttribute("class", "muted");
  label.append(name, muted);
  tile.append(video, face, label);
  return { tile, video, face, name, muted };
}

function addPerson(p) {
  if (S.people.has(p)) return;
  const person = {
    p, key: idKey(p.identifier), order: S.order++, lastSpoke: 0,
    streams: new Map(), ui: makeTile(), off: [],
  };
  const on = (event, fn) => {
    p.on(event, fn);
    person.off.push(() => p.off(event, fn));
  };
  on("videoStreamsUpdated", ({ added, removed }) => {
    for (const s of added) addStream(person, s);
    for (const s of removed) removeStream(person, s);
    schedule();
  });
  on("isSpeakingChanged", () => {
    if (p.isSpeaking) person.lastSpoke = Date.now();
    schedule();
  });
  on("isMutedChanged", schedule);
  on("displayNameChanged", schedule);
  on("stateChanged", schedule);
  for (const s of p.videoStreams) addStream(person, s);
  S.people.set(p, person);
}

function removePerson(p) {
  const person = S.people.get(p);
  if (!person) return;
  for (const off of person.off) {
    try {
      off();
    } catch { /* the participant is gone */ }
  }
  for (const stream of [...person.streams.keys()]) removeStream(person, stream);
  person.ui.tile.remove();
  S.people.delete(p);
}

function addStream(person, stream) {
  if (person.streams.has(stream)) return;
  const entry = {
    person, stream, screen: stream.mediaStreamType === "ScreenSharing",
    state: "idle",        // idle -> starting -> live -> idle
    wanted: false, gone: false, renderer: null, view: null, retryAt: 0,
    onAvailable: schedule,
  };
  stream.on("isAvailableChanged", entry.onAvailable);
  person.streams.set(stream, entry);
}

function removeStream(person, stream) {
  const entry = person.streams.get(stream);
  if (!entry) return;
  try {
    stream.off("isAvailableChanged", entry.onAvailable);
  } catch { /* the stream is gone */ }
  person.streams.delete(stream);
  entry.gone = true;
  entry.wanted = false;
  sync(entry);
}

const shouldShow = (entry) => entry.wanted && !entry.gone && entry.stream.isAvailable && !document.hidden;

/** Where a video goes on screen. */
const hostOf = (entry) => (entry.screen ? $("screen-video") : entry.person.ui.video);

/**
 * Brings one video in line with whether it should be showing. The library must finish making
 * a view before that view can be thrown away, so a video that is "starting" is left alone and
 * looked at again the moment it is ready.
 */
function sync(entry) {
  const should = shouldShow(entry);
  if (entry.state === "idle" && should && Date.now() >= entry.retryAt) {
    let renderer;
    try {
      renderer = new S.sdk.VideoStreamRenderer(entry.stream);
    } catch {
      entry.retryAt = Date.now() + RETRY_MS;
      return;
    }
    entry.state = "starting";
    entry.renderer = renderer;
    renderer.createView({ scalingMode: entry.screen ? "Fit" : "Crop" }).then((view) => {
      entry.view = view;
      entry.state = "live";
      if (shouldShow(entry)) mount(entry);
      else sync(entry);
      schedule();
    }, (err) => {
      try {
        renderer.dispose();
      } catch { /* nothing was made */ }
      entry.renderer = null;
      entry.state = "idle";
      entry.retryAt = Date.now() + RETRY_MS;
      // The library has its own ceiling on videos at once; stay under what worked.
      if (!entry.gone && tooMany(err)) S.limit = Math.max(1, liveCount());
      setTimeout(schedule, RETRY_MS + 50);
      schedule();
    });
  } else if (entry.state === "live" && !should) {
    const host = hostOf(entry);
    if (entry.view.target.parentNode === host) host.replaceChildren();
    if (!entry.screen) entry.person.ui.tile.classList.remove("has-video");
    try {
      entry.view.dispose();
    } catch { /* already gone */ }
    try {
      entry.renderer.dispose();
    } catch { /* already gone */ }
    entry.view = null;
    entry.renderer = null;
    entry.state = "idle";
  }
}

function mount(entry) {
  const host = hostOf(entry);
  if (entry.view.target.parentNode !== host) host.replaceChildren(entry.view.target);
  if (!entry.screen) entry.person.ui.tile.classList.add("has-video");
}

const tooMany = (err) => !!err && (err.subCode === 43220 || /maximum|too many/i.test(err.message || ""));

function liveCount() {
  let n = 0;
  for (const person of S.people.values()) {
    for (const entry of person.streams.values()) if (entry.state === "live") n++;
  }
  return n;
}

function onSpeakers(list) {
  const now = Date.now();
  const byKey = new Map([...S.people.values()].map((person) => [person.key, person]));
  list.forEach((identifier, i) => {
    const person = byKey.get(idKey(identifier));
    // The most dominant speaker counts as the most recent.
    if (person) person.lastSpoke = Math.max(person.lastSpoke, now - i * 50);
  });
  schedule();
}

function onOptimalCount() {
  const ovc = S.ovc;
  if (ovc) {
    // This computer is struggling: also send a smaller picture, until things clearly recover.
    if (ovc.lastOvcChangeReason === "performance" && ovc.optimalVideoCount <= 2) S.autoLean = true;
    else if (ovc.optimalVideoCount >= 4) S.autoLean = false;
    applySendLimits();
  }
  schedule();
}

async function applySendLimits() {
  const call = S.call;
  if (!call || call.state !== "Connected") return;
  const want = S.dataSaver || S.autoLean ? SEND_LEAN : SEND_NORMAL;
  if (S.sent === want) return;
  S.sent = want;
  try {
    await call.setConstraints({ video: { send: want } });
  } catch { /* some web views do not support limits; the library's own defaults apply */ }
}

// ---------- drawing ----------

let drawPending = false;

/** Gathers changes: the screen is brought up to date once, on the next frame. */
function schedule() {
  if (drawPending) return;
  drawPending = true;
  // A hidden window gets no frames; a timer still lets videos be released promptly.
  if (document.hidden) setTimeout(draw, 200);
  else requestAnimationFrame(draw);
}

function measure() {
  const stage = $("stage");
  S.box = { w: stage.clientWidth - 2 * GAP, h: stage.clientHeight - 2 * GAP };
}

function draw() {
  drawPending = false;
  const call = S.call;
  if (!call) return;
  const hidden = document.hidden;
  const people = [...S.people.values()];

  // What there is to show.
  let screen = null;
  const cameras = [];
  for (const person of people) {
    let camera = null;
    for (const entry of person.streams.values()) {
      if (!entry.stream.isAvailable) continue;
      if (entry.screen) screen = screen || entry;
      else camera = camera || entry;
    }
    person.camera = camera;
    if (camera) cameras.push(camera);
  }
  const sharing = !!screen;
  const narrow = sharing && S.box.w < 640;

  // How many people fit, and how many of them may have video.
  const { w, h } = S.box;
  let room;
  if (sharing) room = narrow ? 0 : Math.min(MAX_TILES_SHARING, Math.max(1, Math.floor((h + GAP) / (MIN_TILE_H + GAP))));
  else room = Math.min(MAX_TILES, Math.max(1, Math.floor((w + GAP) / (MIN_TILE_W + GAP)) * Math.floor((h + GAP) / (MIN_TILE_H + GAP))));
  let budget = S.ovc ? Math.max(1, S.ovc.optimalVideoCount || 1) : 4;
  if (S.limit) budget = Math.min(budget, S.limit);
  if (sharing) budget -= 1;               // the shared screen is one of the videos
  if (S.dataSaver) budget = sharing ? 0 : Math.min(budget, 1);
  budget = hidden ? 0 : Math.max(0, Math.min(budget, room));

  // Who gets video: whoever spoke most recently, with a head start for videos already on.
  const score = (entry) => entry.person.lastSpoke + (entry.state === "idle" ? 0 : STICKY_MS);
  const ranked = cameras.slice().sort((a, b) => score(b) - score(a) || a.person.order - b.person.order);
  const chosen = new Set(ranked.slice(0, budget));

  // Release first, then start. A video that is still starting up cannot be thrown away yet
  // and is already being received, so it counts: a new one waits until there is room.
  const cap = hidden ? 0 : chosen.size + (screen ? 1 : 0);
  const wanted = [];
  let held = 0;
  for (const person of people) {
    for (const entry of person.streams.values()) {
      entry.wanted = !hidden && (entry === screen || chosen.has(entry));
      if (!shouldShow(entry)) sync(entry);
      else wanted.push(entry);
      if (entry.state !== "idle") held++;
    }
  }
  for (const entry of wanted) {
    if (entry.state === "live") {
      mount(entry);
    } else if (entry.state === "idle" && held < cap) {
      sync(entry);
      if (entry.state !== "idle") held++;
    }
  }

  // Who is on screen: people with video first, then recent speakers; shown in the order they joined.
  const rank = (person) => (person.camera && chosen.has(person.camera) ? 1 : 0);
  const visible = people.slice()
    .sort((a, b) => rank(b) - rank(a) || b.lastSpoke - a.lastSpoke || a.order - b.order)
    .slice(0, room)
    .sort((a, b) => a.order - b.order);

  for (const person of visible) {
    const { p, ui } = person;
    const name = p.displayName || "Guest";
    setText(ui.name, name);
    setText(ui.face, initials(name));
    ui.muted.style.display = p.isMuted ? "" : "none";
    ui.tile.classList.toggle("speaking", !!p.isSpeaking && !p.isMuted);
    ui.tile.classList.toggle("small", sharing);
  }

  const stage = $("stage");
  stage.classList.toggle("sharing", sharing);
  stage.classList.toggle("narrow", narrow);
  showScreen(screen);
  layout(visible.length, sharing);

  // Touch the page only when the set of tiles really changed: moving a tile restarts its video.
  const tiles = visible.map((person) => person.ui.tile);
  if (tiles.length !== S.shown.length || tiles.some((t, i) => t !== S.shown[i])) {
    $("grid").replaceChildren(...tiles);
    S.shown = tiles;
  }

  const count = people.length + 1;
  setText($("count"), `${count} ${count === 1 ? "person" : "people"}`);
  $("count").hidden = false;
  drawNote(cameras.length, chosen.size, visible.length, people.length);
}

function showScreen(entry) {
  const box = $("screen");
  if (!entry) {
    box.hidden = true;
    return;
  }
  setText($("screen-label"), `${entry.person.p.displayName || "Someone"} is sharing`);
  box.hidden = false;
}

/** Sizes the tiles so that they fill the room at 16:9; one person alone fills it all. */
function layout(n, sharing) {
  const grid = $("grid");
  let tw;
  let th;
  if (sharing) {
    tw = 196;
    th = 110;
  } else if (n <= 1) {
    tw = S.box.w;
    th = S.box.h;
  } else {
    let best = 0;
    for (let cols = 1; cols <= n; cols++) {
      const rows = Math.ceil(n / cols);
      const width = Math.min((S.box.w - GAP * (cols - 1)) / cols, ((S.box.h - GAP * (rows - 1)) / rows) * (16 / 9));
      if (width > best) best = width;
    }
    tw = Math.floor(best);
    th = Math.floor((best * 9) / 16);
  }
  const key = `${tw}x${th}`;
  if (grid.dataset.size === key) return;
  grid.dataset.size = key;
  grid.style.setProperty("--tw", `${Math.max(1, tw)}px`);
  grid.style.setProperty("--th", `${Math.max(1, th)}px`);
}

function drawNote(withCamera, showing, visiblePeople, allPeople) {
  const parts = [];
  if (withCamera > showing) {
    let why = "";
    const reason = S.ovc && S.ovc.lastOvcChangeReason;
    if (S.dataSaver) why = "data saver is on";
    else if (showing < Math.min(withCamera, visiblePeople) && reason === "bandwidth") why = "to suit your connection";
    else if (showing < Math.min(withCamera, visiblePeople) && reason === "performance") why = "to keep this computer responsive";
    parts.push(`Showing ${showing} of ${withCamera} videos${why ? ` (${why})` : ""}`);
  } else if (allPeople > visiblePeople) {
    parts.push(`Showing ${visiblePeople} of ${allPeople} people`);
  }
  const note = $("note");
  setText(note, parts.join(" · "));
  note.hidden = !parts.length;
}

function drawControls() {
  const call = S.call;
  const live = !!call && !S.leaving;
  const set = (id, on, enabled = live) => {
    const b = $(id);
    b.classList.toggle("on", on === true);
    b.classList.toggle("off", on === false);
    b.setAttribute("aria-pressed", String(on === true));
    b.disabled = !enabled;
  };
  const muted = !!call && call.isMuted;
  set("mic", muted ? false : null);
  $("mic").title = `${muted ? "Unmute" : "Mute"} (Ctrl+Shift+M)`;
  set("camera", S.camera ? null : false, live && !S.cameraBusy);
  $("camera").title = `Turn the camera ${S.camera ? "off" : "on"} (Ctrl+Shift+O)`;
  const sharing = !!call && call.isScreenSharingOn;
  const canShare = !!(navigator.mediaDevices && navigator.mediaDevices.getDisplayMedia);
  set("share", sharing ? true : null, live && canShare);
  $("share").title = canShare ? (sharing ? "Stop sharing" : "Share your screen") : "This system's web view cannot share the screen";
  $("sharing-note").hidden = !sharing;
  set("saver", S.dataSaver ? true : null);
  $("leave").disabled = !call || S.leaving;
}

// ---------- your own camera ----------

let previewChain = Promise.resolve();

/** Brings the small picture of yourself in line with the camera. Steps run one after another. */
function syncPreview() {
  previewChain = previewChain.then(reconcilePreview, reconcilePreview);
  return previewChain;
}

async function reconcilePreview() {
  // Hidden window: the camera is still sent, but drawing it for nobody is wasted work.
  const want = S.call && !document.hidden ? S.camera : null;
  const box = $("self");
  if (S.preview && S.preview.stream !== want) {
    box.hidden = true;
    box.replaceChildren();
    try {
      S.preview.view.dispose();
    } catch { /* already gone */ }
    try {
      S.preview.renderer.dispose();
    } catch { /* already gone */ }
    S.preview = null;
  }
  if (want && !S.preview && S.previewFailed !== want) {
    let renderer;
    try {
      renderer = new S.sdk.VideoStreamRenderer(want);
      const view = await renderer.createView({ scalingMode: "Crop", isMirrored: true });
      S.preview = { renderer, view, stream: want };
      box.replaceChildren(view.target);
      box.hidden = false;
    } catch {
      S.previewFailed = want;   // do not try this camera again and again
      try {
        if (renderer) renderer.dispose();
      } catch { /* nothing was made */ }
    }
  }
}

async function toggleCamera() {
  const call = S.call;
  if (!call || S.cameraBusy || S.leaving) return;
  S.cameraBusy = true;
  drawControls();
  try {
    if (S.camera) {
      const camera = S.camera;
      S.camera = null;
      await syncPreview();
      await call.stopVideo(camera);
      closeCamera(camera);
    } else {
      const access = await (await deviceManager()).askDevicePermission({ audio: true, video: true });
      if (!access.video) throw new Error("Teams+ is not allowed to use the camera. Allow it in your system's privacy settings.");
      const camera = await openCamera();
      try {
        await call.startVideo(camera);
      } catch (e) {
        closeCamera(camera);
        throw e;
      }
      if (S.call === call) S.camera = camera;
      else closeCamera(camera);
    }
  } catch (e) {
    toast(errorText(e));
  } finally {
    S.cameraBusy = false;
    drawControls();
    syncPreview();
  }
}

async function toggleMute() {
  const call = S.call;
  if (!call || S.leaving) return;
  try {
    if (call.isMuted) await call.unmute();
    else await call.mute();
  } catch (e) {
    toast(errorText(e));
  }
  drawControls();
}

async function toggleShare() {
  const call = S.call;
  if (!call || S.leaving) return;
  try {
    if (call.isScreenSharingOn) await call.stopScreenSharing();
    else await call.startScreenSharing();
  } catch (e) {
    // Closing the system's "choose what to share" box is not an error worth showing.
    if (!/denied|abort|cancel|notallowed/i.test(`${e && e.name} ${e && e.message}`)) toast(errorText(e));
  }
  drawControls();
}

function toggleSaver() {
  S.dataSaver = !S.dataSaver;
  drawControls();
  applySendLimits();
  schedule();
}

// ---------- wiring ----------

$("mic").addEventListener("click", toggleMute);
$("camera").addEventListener("click", toggleCamera);
$("share").addEventListener("click", toggleShare);
$("saver").addEventListener("click", toggleSaver);
$("full").addEventListener("click", () => windowDo("fullscreen"));
$("leave").addEventListener("click", hangUp);

$("lobby-join").addEventListener("click", () => {
  if (S.request && !S.starting && !S.call) start(S.request, { video: $("lobby-camera").checked, muted: !$("lobby-mic").checked });
});
$("lobby-cancel").addEventListener("click", leave);
$("incoming-audio").addEventListener("click", () => answer(false));
$("incoming-video").addEventListener("click", () => answer(true));
$("incoming-decline").addEventListener("click", () => {
  declineIncoming();
  leave();
});
$("message-close").addEventListener("click", leave);
$("message-teams").addEventListener("click", () => {
  const url = S.request && S.request.fallbackUrl;
  if (url) invoke("open_link", { url }).catch((e) => toast(errorText(e)));
  leave();
});

document.addEventListener("keydown", (ev) => {
  if (!(ev.ctrlKey || ev.metaKey) || !ev.shiftKey) return;
  const key = ev.key.toLowerCase();
  if (key === "m") {
    ev.preventDefault();
    toggleMute();
  } else if (key === "o") {
    ev.preventDefault();
    toggleCamera();
  }
});

// Hidden or minimised: release every video now, without waiting for a frame that will not come.
document.addEventListener("visibilitychange", () => {
  draw();
  syncPreview();
  drawClock();
});

let resizeTimer;
new ResizeObserver(() => {
  // Dragging the window edge fires constantly; settle first.
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(() => {
    measure();
    schedule();
  }, 80);
}).observe($("stage"));

document.addEventListener("securitypolicyviolation", (ev) => {
  try {
    S.blocked.add(new URL(ev.blockedURI).host || ev.violatedDirective);
  } catch {
    S.blocked.add(ev.blockedURI || ev.violatedDirective);
  }
});

// The window is going away for good: end the call rather than leave it to time out.
window.addEventListener("pagehide", () => {
  try {
    if (S.call) S.call.hangUp();
    if (S.agent) S.agent.dispose();
  } catch { /* nothing more can be done */ }
});

// Listen first, then ask: a request sent while this page was loading is not missed.
listen("call-request", () => takeRequest());
// The user closed a window that Teams+ keeps for incoming calls.
listen("call-hangup", () => {
  if (S.call) hangUp();
  else if (S.incoming) {
    S.incoming = null;   // not declined: it may still be answered on another device
    stopTone();
  }
  if (!S.call && !S.starting) phase("idle");
});
drawControls();
takeRequest();
