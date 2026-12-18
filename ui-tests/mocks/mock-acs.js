// A stand-in for Microsoft's calling library, for tests. It keeps count of every video view
// so the tests can prove the call window never holds more than it should.
(() => {
  const fake = {
    createDelay: 40, maxActive: 10,
    stats: { made: 0, disposed: 0, peak: 0, disposedWhileCreating: 0, failed: 0, active: new Set(), pending: 0, peakHeld: 0 },
    calls: [], agents: [], tokens: [], constraints: [], listeners: 0, cameras: 0, camerasClosed: 0,
    permission: { audio: true, video: true },
  };
  class Emitter {
    constructor() { this._l = new Map(); }
    on(e, f) { if (!this._l.has(e)) this._l.set(e, new Set()); this._l.get(e).add(f); fake.listeners++; }
    off(e, f) { if (this._l.get(e) && this._l.get(e).delete(f)) fake.listeners--; }
    emit(e, arg) { for (const f of [...(this._l.get(e) || [])]) f(arg); }
    count() { let n = 0; for (const s of this._l.values()) n += s.size; return n; }
  }
  let sid = 1;
  class Stream extends Emitter {
    constructor(type, label, hue) { super(); this.id = sid++; this.mediaStreamType = type; this.isAvailable = true; this.label = label; this.hue = hue; }
    setAvailable(v) { this.isAvailable = v; this.emit("isAvailableChanged"); }
  }
  class Participant extends Emitter {
    constructor(i, name) {
      super();
      const id = `00000000-0000-0000-0000-${String(i).padStart(12, "0")}`;
      this.identifier = { kind: "microsoftTeamsUser", rawId: `8:orgid:${id}`, microsoftTeamsUserId: id };
      this.displayName = name; this.isMuted = false; this.isSpeaking = false; this.videoStreams = []; this.state = "Connected"; this.i = i;
    }
    addStream(type = "Video") {
      const s = new Stream(type, this.displayName, (this.i * 47) % 360);
      this.videoStreams = [...this.videoStreams, s];
      this.emit("videoStreamsUpdated", { added: [s], removed: [] });
      return s;
    }
    removeStream(s) { this.videoStreams = this.videoStreams.filter((x) => x !== s); this.emit("videoStreamsUpdated", { added: [], removed: [s] }); }
    speak(v) { this.isSpeaking = v; this.emit("isSpeakingChanged"); }
    mute(v) { this.isMuted = v; this.emit("isMutedChanged"); }
  }
  class VideoStreamRenderer {
    constructor(stream) { this.stream = stream; this.creating = false; this.view = null; this.disposed = false; }
    async createView(options) {
      const st = fake.stats;
      const remote = this.stream instanceof Stream;
      this.creating = true;
      if (remote) { st.pending++; st.peakHeld = Math.max(st.peakHeld, st.pending + st.active.size); }
      await new Promise((r) => setTimeout(r, fake.createDelay));
      this.creating = false;
      if (remote) st.pending--;
      if (remote && st.active.size >= fake.maxActive) { st.failed++; throw Object.assign(new Error("Failed to create view, maximum number of active remote streams has been reached"), { code: 400, subCode: 43220 }); }
      const target = document.createElement("div");
      target.className = "fake-video";
      target.style.background = remote ? `hsl(${this.stream.hue} 45% 32%)` : "#225";
      target.style.display = "grid"; target.style.placeItems = "center"; target.style.color = "#fff"; target.style.font = "600 13px sans-serif";
      target.textContent = remote ? `${this.stream.mediaStreamType === "ScreenSharing" ? "SCREEN of " : "video of "}${this.stream.label}` : "you";
      target.dataset.scaling = options.scalingMode;
      const view = { target, scalingMode: options.scalingMode, isMirrored: !!options.isMirrored, dispose: () => {
        if (view.gone) return; view.gone = true; target.remove();
        if (remote) { st.active.delete(view); st.disposed++; }
      } };
      if (remote) { st.made++; st.active.add(view); st.peak = Math.max(st.peak, st.active.size); }
      this.view = view;
      return view;
    }
    dispose() {
      if (this.creating) { fake.stats.disposedWhileCreating++; throw Object.assign(new Error("Failed to dispose view, createView is in progress"), { subCode: 43209 }); }
      this.disposed = true;
      if (this.view) this.view.dispose();
    }
  }
  class LocalVideoStream { constructor(source) { this.source = source; this.mediaStreamType = "Video"; fake.cameras++; } dispose() { fake.camerasClosed++; } }
  class Feature extends Emitter {}
  class Call extends Emitter {
    constructor(how, target, options) {
      super();
      Object.assign(this, { how, target, options, state: "None", remoteParticipants: [], isMuted: !!(options && options.audioOptions && options.audioOptions.muted),
        isScreenSharingOn: false, isLocalVideoStarted: !!(options && options.videoOptions), callEndReason: undefined, log: [] });
      this.ovc = Object.assign(new Feature(), { optimalVideoCount: 4, lastOvcChangeReason: "unknown" });
      this.speakers = Object.assign(new Feature(), { dominantSpeakers: { speakersList: [], timestamp: new Date() } });
      fake.calls.push(this); fake.call = this;
      setTimeout(() => this.set("Connecting"), 10);
      if (!fake.neverConnect) setTimeout(() => this.set("Connected"), 60);
    }
    set(state, reason) { if (this.state === "Disconnected") return; this.state = state; if (reason) this.callEndReason = reason; this.emit("stateChanged"); }
    feature(f) { return f === "ovc" ? this.ovc : this.speakers; }
    setOvc(n, why) { this.ovc.optimalVideoCount = n; this.ovc.lastOvcChangeReason = why || "bandwidth"; this.ovc.emit("optimalVideoCountChanged"); }
    setSpeakers(list) { this.speakers.dominantSpeakers = { speakersList: list.map((p) => ({ ...p.identifier })), timestamp: new Date() }; this.speakers.emit("dominantSpeakersChanged"); }
    join(i, name, video = true) { const p = new Participant(i, name); if (video) p.videoStreams = [new Stream("Video", name, (i * 47) % 360)]; this.remoteParticipants = [...this.remoteParticipants, p]; this.emit("remoteParticipantsUpdated", { added: [p], removed: [] }); return p; }
    leave(p) { this.remoteParticipants = this.remoteParticipants.filter((x) => x !== p); this.emit("remoteParticipantsUpdated", { added: [], removed: [p] }); }
    async mute() { this.isMuted = true; this.emit("isMutedChanged"); }
    async unmute() { this.isMuted = false; this.emit("isMutedChanged"); }
    async startVideo(s) { this.log.push("startVideo"); this.isLocalVideoStarted = true; this.emit("isLocalVideoStartedChanged"); }
    async stopVideo(s) { this.log.push("stopVideo"); this.isLocalVideoStarted = false; this.emit("isLocalVideoStartedChanged"); }
    async startScreenSharing() { this.log.push("startScreenSharing"); this.isScreenSharingOn = true; this.emit("isScreenSharingOnChanged"); }
    async stopScreenSharing() { this.log.push("stopScreenSharing"); this.isScreenSharingOn = false; this.emit("isScreenSharingOnChanged"); }
    async setConstraints(c) { if (fake.constraintsFail) throw new Error("not supported"); fake.constraints.push(c.video.send); }
    async hangUp() { this.log.push("hangUp"); setTimeout(() => this.set("Disconnected", { code: 0, subCode: 0 }), 20); }
  }
  class Agent extends Emitter {
    constructor() { super(); fake.agents.push(this); fake.agent = this; }
    startCall(target, options) { return new Call("startCall", target, options); }
    join(locator, options) { return new Call("join", locator, options); }
    incoming(name) {
      const inc = Object.assign(new Emitter(), { id: "inc1", callerInfo: { displayName: name }, rejected: false,
        accept: async (options) => { inc.accepted = options; return new Call("accept", name, options); },
        reject: async () => { inc.rejected = true; } });
      fake.incoming = inc;
      this.emit("incomingCall", { incomingCall: inc });
      return inc;
    }
    async dispose() { this.gone = true; }
  }
  class CallClient {
    async createTeamsCallAgent(credential) { fake.tokens.push(await credential.getToken()); return new Agent(); }
    async getDeviceManager() { return { askDevicePermission: async (c) => { fake.asked = c; return { audio: fake.permission.audio, video: c.video && fake.permission.video }; },
      getCameras: async () => (fake.noCamera ? [] : [{ name: "Fake camera", id: "cam1" }]) }; }
    feature() { return { getEnvironmentInfo: async () => ({ isSupportedEnvironment: false }) }; }
  }
  class AzureCommunicationTokenCredential { constructor(o) { fake.credentialOptions = o; this.o = o; } async getToken() { return this.o.token || this.o.tokenRefresher(); } }
  window.__fake = fake;
  window.AcsCalling = { CallClient, VideoStreamRenderer, LocalVideoStream, AzureCommunicationTokenCredential,
    Features: { OptimalVideoCount: "ovc", DominantSpeakers: "speakers", DebugInfo: "debug" } };
})();
