// No console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tauri::{
    window::{Effect, EffectsBuilder},
    Emitter, Manager, State, Url, WebviewUrl, WebviewWindowBuilder,
};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;
use teams_plus_core::{
    auth::{is_guid, AuthConfig, Session},
    calling::{self, CallToken},
    graph::GraphClient,
    model::{
        ChatSummary, Conversation, EventView, Me, MentionInput, MessageView, Person, Presence, SearchHitView, Stats,
        TeamView,
    },
    store::{KeyringStore, TokenStore},
    Error,
};
use tokio::sync::RwLock;

const KEYRING_SERVICE: &str = "dev.teamsplus.desktop";

/// The window calls happen in. It is created when a call starts, so the calling library costs
/// nothing until then.
const CALL_WINDOW: &str = "call";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Settings {
    client_id: String,
    tenant: String,
    /// The Azure Communication Services resource calls go through, when Teams+ does the token
    /// exchange itself. Its access key is in the credential store, never in this file.
    acs_endpoint: Option<String>,
    /// A token server that does the exchange instead. Takes precedence over `acs_endpoint`.
    token_url: Option<String>,
    /// Keep the call window loaded in the background so incoming calls ring in Teams+.
    ring: bool,
}

/// Where the token for calls comes from.
#[derive(Clone)]
enum CallBackend {
    Direct(Url),
    Server(Url),
}

fn call_backend(settings: &Settings) -> Result<Option<CallBackend>, Error> {
    let filled = |value: &Option<String>| value.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    if let Some(address) = filled(&settings.token_url) {
        return Ok(Some(CallBackend::Server(calling::parse_token_url(&address)?)));
    }
    if let Some(endpoint) = filled(&settings.acs_endpoint) {
        return Ok(Some(CallBackend::Direct(calling::parse_endpoint(&endpoint)?)));
    }
    Ok(None)
}

/// The name the access key is stored under in the credential store.
fn acs_key_name(endpoint: &Url) -> String {
    format!("acs-key:{}", endpoint.host_str().unwrap_or_default())
}

struct Connected {
    graph: GraphClient,
    me: Option<Me>,
    call: Option<CallBackend>,
    ring: bool,
}

/// What the call window is asked to do.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CallRequest {
    /// `user` (one person), `group` (a group chat), `meeting` (a join link) or `standby`
    /// (load in the background and wait for incoming calls).
    kind: String,
    #[serde(default)]
    user_ids: Vec<String>,
    thread_id: Option<String>,
    join_url: Option<String>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    video: bool,
    /// The same call in the Microsoft Teams app, offered if the call cannot be placed here.
    fallback_url: Option<String>,
}

/// Meeting links Teams+ will join itself. Anything else is opened in the browser instead.
fn is_teams_meeting_link(link: &str) -> bool {
    Url::parse(link).ok().is_some_and(|url| {
        url.scheme() == "https"
            && matches!(
                url.host_str(),
                Some("teams.microsoft.com" | "gov.teams.microsoft.us" | "dod.teams.microsoft.us")
            )
    })
}

fn check_call_request(request: &CallRequest) -> Result<(), Error> {
    let refused =
        |why: &str| -> Result<(), Error> { Err(Error::Rejected(format!("That call cannot be started: {why}."))) };
    if request.user_ids.len() > 50 || !request.user_ids.iter().all(|id| is_guid(id)) {
        return refused("the list of people is not valid");
    }
    if let Some(link) = &request.fallback_url {
        if !Url::parse(link).is_ok_and(|url| url.scheme() == "https") {
            return refused("the Teams link is not valid");
        }
    }
    match request.kind.as_str() {
        "standby" => Ok(()),
        "user" if request.user_ids.len() == 1 => Ok(()),
        "group" if !request.user_ids.is_empty() => match request.thread_id.as_deref() {
            Some(thread) if !thread.is_empty() && thread.len() <= 200 => Ok(()),
            _ => refused("the group chat is missing"),
        },
        "meeting" if request.join_url.as_deref().is_some_and(is_teams_meeting_link) => Ok(()),
        _ => refused("it is missing who to call"),
    }
}

/// How the window is drawn, so the page can match it.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
struct WindowStyle {
    platform: &'static str,
    /// The system material shows through the title bar and app bar (Mica or vibrancy).
    glass: bool,
    /// The page draws minimise, maximise and close itself.
    custom_controls: bool,
}

fn window_style() -> WindowStyle {
    #[cfg(target_os = "windows")]
    {
        // Mica exists from Windows 11 (build 22000). On Windows 10 the window stays opaque.
        let windows_11 = windows_version::OsVersion::current().build >= 22000;
        WindowStyle { platform: "windows", glass: windows_11, custom_controls: true }
    }
    #[cfg(target_os = "macos")]
    {
        WindowStyle { platform: "macos", glass: true, custom_controls: false }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        // Linux has no standard blur material, and undecorated GTK windows lose edge resizing,
        // so the system title bar stays.
        WindowStyle { platform: "linux", glass: false, custom_controls: false }
    }
}

struct AppState {
    style: WindowStyle,
    http: reqwest::Client,
    store: Arc<dyn TokenStore>,
    settings_path: PathBuf,
    connected: RwLock<Option<Connected>>,
    /// A call the main window asked for, waiting for the call window to pick it up.
    pending_call: Mutex<Option<CallRequest>>,
    /// Set by the call window while a call is connected, so presence says "in a call".
    in_call: AtomicBool,
}

/// Errors as the page sees them: a kind it can act on and a message it can show.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CommandError {
    kind: &'static str,
    message: String,
}

impl From<Error> for CommandError {
    fn from(e: Error) -> Self {
        let kind = match &e {
            Error::NotSignedIn | Error::SessionExpired => "signedOut",
            Error::ConsentRequired(_) => "consent",
            Error::Graph { status: 403, .. } => "forbidden",
            Error::Graph { status: 404, .. } => "notFound",
            Error::Http(_) => "network",
            Error::Rejected(_) => "rejected",
            Error::Calling(_) => "calling",
            _ => "error",
        };
        Self { kind, message: e.to_string() }
    }
}

impl CommandError {
    fn not_configured() -> Self {
        Self { kind: "notConfigured", message: "Teams+ has no app registration yet.".into() }
    }
}

type CmdResult<T> = Result<T, CommandError>;

fn read_settings_file(path: &Path) -> Settings {
    std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

fn write_settings_file(path: &Path, settings: &Settings) -> Result<(), Error> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, serde_json::to_vec_pretty(settings)?)?;
    Ok(())
}

/// The settings to use. The app registration comes from environment variables first, then the
/// settings file, then an ID built into this binary (set `TEAMS_PLUS_CLIENT_ID` when compiling).
/// Everything else comes from the settings file.
fn load_settings(path: &Path) -> Option<Settings> {
    let mut settings = read_settings_file(path);
    let env = |name: &str| std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    if let Some(client_id) = env("TEAMS_PLUS_CLIENT_ID") {
        settings.client_id = client_id;
        settings.tenant = env("TEAMS_PLUS_TENANT").unwrap_or_else(|| "organizations".into());
    }
    if settings.client_id.trim().is_empty() {
        if let Some(client_id) = option_env!("TEAMS_PLUS_CLIENT_ID").filter(|id| !id.is_empty()) {
            settings.client_id = client_id.to_string();
            settings.tenant =
                option_env!("TEAMS_PLUS_TENANT").filter(|t| !t.is_empty()).unwrap_or("organizations").to_string();
        }
    }
    (!settings.client_id.trim().is_empty()).then_some(settings)
}

fn connect(state: &AppState, settings: &Settings) -> Result<Connected, Error> {
    let mut cfg = AuthConfig::new(&settings.client_id, &settings.tenant)?;
    // Calls that are set up wrongly must not stop chats from working.
    let call = call_backend(settings).unwrap_or(None);
    if call.is_some() {
        // Ask for the calling permissions in the same sign-in as everything else.
        cfg.consent_scopes = calling::CALL_SCOPES.iter().map(|s| s.to_string()).collect();
    }
    let session = Arc::new(Session::new(cfg, state.http.clone(), state.store.clone()));
    Ok(Connected { graph: GraphClient::new(state.http.clone(), session), me: None, call, ring: settings.ring })
}

/// The Graph client and the signed-in user's ID, fetching the profile once if needed.
async fn client(state: &AppState) -> CmdResult<(GraphClient, String)> {
    let (graph, my_id) = {
        let guard = state.connected.read().await;
        let c = guard.as_ref().ok_or_else(CommandError::not_configured)?;
        (c.graph.clone(), c.me.as_ref().map(|m| m.id.clone()))
    };
    if let Some(id) = my_id {
        return Ok((graph, id));
    }
    let me = graph.me().await?;
    let id = me.id.clone();
    if let Some(c) = state.connected.write().await.as_mut() {
        c.me = Some(me);
    }
    Ok((graph, id))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    configured: bool,
    signed_in: bool,
    me: Option<Me>,
    settings: Option<Settings>,
}

#[tauri::command]
async fn status(state: State<'_, AppState>) -> CmdResult<Status> {
    let settings = load_settings(&state.settings_path);
    let graph = match state.connected.read().await.as_ref() {
        Some(c) => c.graph.clone(),
        None => return Ok(Status { configured: false, signed_in: false, me: None, settings }),
    };
    if !graph.session().is_signed_in().await? {
        return Ok(Status { configured: true, signed_in: false, me: None, settings });
    }
    match graph.me().await {
        Ok(me) => {
            if let Some(c) = state.connected.write().await.as_mut() {
                c.me = Some(me.clone());
            }
            Ok(Status { configured: true, signed_in: true, me: Some(me), settings })
        }
        Err(Error::SessionExpired | Error::NotSignedIn) => {
            Ok(Status { configured: true, signed_in: false, me: None, settings })
        }
        Err(e) => Err(e.into()),
    }
}

#[tauri::command]
async fn save_settings(state: State<'_, AppState>, client_id: String, tenant: String) -> CmdResult<()> {
    let mut settings = read_settings_file(&state.settings_path);
    settings.client_id = client_id.trim().to_string();
    settings.tenant = tenant.trim().to_string();
    let connected = connect(&state, &settings)?;
    write_settings_file(&state.settings_path, &settings)?;
    *state.connected.write().await = Some(connected);
    Ok(())
}

/// Whether calls can happen inside Teams+, and if not, why.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CallSetup {
    /// Calls are set up and this system can run them.
    available: bool,
    /// `direct`, `server` or `off`.
    mode: &'static str,
    /// False on Linux, where the system web view has no support for live audio and video.
    supported: bool,
    /// In `direct` mode: an access key is saved.
    has_key: bool,
    ring: bool,
    acs_endpoint: String,
    token_url: String,
}

#[tauri::command]
async fn call_setup(state: State<'_, AppState>) -> CmdResult<CallSetup> {
    let settings = load_settings(&state.settings_path).unwrap_or_default();
    let (backend, ring) = match state.connected.read().await.as_ref() {
        Some(c) => (c.call.clone(), c.ring),
        None => (None, false),
    };
    let supported = !cfg!(target_os = "linux");
    let (mode, has_key) = match &backend {
        Some(CallBackend::Server(_)) => ("server", false),
        Some(CallBackend::Direct(endpoint)) => ("direct", state.store.load(&acs_key_name(endpoint))?.is_some()),
        None => ("off", false),
    };
    Ok(CallSetup {
        available: supported && (mode == "server" || has_key),
        mode,
        supported,
        has_key,
        ring,
        acs_endpoint: settings.acs_endpoint.unwrap_or_default(),
        token_url: settings.token_url.unwrap_or_default(),
    })
}

/// Saves how calls are set up. An empty `access_key` keeps the one already saved.
#[tauri::command]
async fn save_calling(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    acs_endpoint: String,
    access_key: String,
    token_url: String,
    ring: bool,
) -> CmdResult<()> {
    let mut settings = load_settings(&state.settings_path).ok_or_else(CommandError::not_configured)?;
    let (endpoint, token_url, access_key) = (acs_endpoint.trim(), token_url.trim(), access_key.trim());
    // Check everything before anything is saved.
    let token_url = if token_url.is_empty() { None } else { Some(calling::parse_token_url(token_url)?) };
    let endpoint = if endpoint.is_empty() { None } else { Some(calling::parse_endpoint(endpoint)?) };
    if !access_key.is_empty() {
        calling::parse_key(access_key)?;
        let Some(endpoint) = &endpoint else {
            return Err(Error::Calling("an access key needs the resource endpoint it belongs to".into()).into());
        };
        state.store.save(&acs_key_name(endpoint), access_key)?;
    }
    settings.token_url = token_url.map(|url| url.to_string());
    settings.acs_endpoint = endpoint.map(|url| url.to_string());
    settings.ring = ring;
    let connected = connect(&state, &settings)?;
    // Only the calling fields go to the file: an app registration that came from the environment
    // stays out of it.
    let mut file = read_settings_file(&state.settings_path);
    file.token_url = settings.token_url.clone();
    file.acs_endpoint = settings.acs_endpoint.clone();
    file.ring = ring;
    write_settings_file(&state.settings_path, &file)?;
    *state.connected.write().await = Some(connected);
    // A call window loaded under the old settings would keep using them.
    close_call_window(&app, &state);
    Ok(())
}

/// Closes the call window for good, even one that is set to hide instead of closing.
fn close_call_window(app: &tauri::AppHandle, state: &AppState) {
    state.in_call.store(false, Ordering::Relaxed);
    if let Ok(mut pending) = state.pending_call.lock() {
        *pending = None;
    }
    if let Some(window) = app.get_webview_window(CALL_WINDOW) {
        let _ = window.destroy();
    }
}

#[tauri::command]
async fn sign_in(app: tauri::AppHandle, state: State<'_, AppState>) -> CmdResult<Me> {
    let graph =
        state.connected.read().await.as_ref().map(|c| c.graph.clone()).ok_or_else(CommandError::not_configured)?;
    graph
        .session()
        .sign_in(|url| {
            app.opener()
                .open_url(url, None::<&str>)
                .map_err(|e| Error::Auth(format!("could not open the browser: {e}")))
        })
        .await?;
    let me = graph.me().await?;
    if let Some(c) = state.connected.write().await.as_mut() {
        c.me = Some(me.clone());
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_focus();
    }
    Ok(me)
}

#[tauri::command]
async fn sign_out(app: tauri::AppHandle, state: State<'_, AppState>) -> CmdResult<()> {
    close_call_window(&app, &state);
    if let Some(c) = state.connected.write().await.as_mut() {
        c.me = None;
        c.graph.session().sign_out().await?;
    }
    Ok(())
}

#[tauri::command]
async fn list_chats(state: State<'_, AppState>) -> CmdResult<Vec<ChatSummary>> {
    let (graph, my_id) = client(&state).await?;
    Ok(graph.chats(&my_id).await?)
}

/// With `since`, only messages changed after that time (see `GraphClient::messages`).
#[tauri::command]
async fn list_messages(
    state: State<'_, AppState>,
    conversation: Conversation,
    since: Option<String>,
) -> CmdResult<Vec<MessageView>> {
    let (graph, my_id) = client(&state).await?;
    Ok(graph.messages(&conversation, since.as_deref(), &my_id).await?)
}

#[tauri::command]
async fn list_events(state: State<'_, AppState>, start: String, end: String) -> CmdResult<Vec<EventView>> {
    let (graph, _) = client(&state).await?;
    Ok(graph.events(&start, &end).await?)
}

/// Requests and bytes sent to Microsoft Graph since start, shown in the account menu.
#[tauri::command]
async fn stats(state: State<'_, AppState>) -> CmdResult<Stats> {
    Ok(state.connected.read().await.as_ref().map(|c| c.graph.stats()).unwrap_or_default())
}

/// With `reply_to`, a reply to that channel post. `mentions` are the people picked with `@`.
#[tauri::command]
async fn send_message(
    state: State<'_, AppState>,
    conversation: Conversation,
    text: String,
    reply_to: Option<String>,
    mentions: Option<Vec<MentionInput>>,
) -> CmdResult<MessageView> {
    let (graph, my_id) = client(&state).await?;
    let mentions = mentions.unwrap_or_default();
    Ok(graph.send_message(&conversation, &text, reply_to.as_deref(), &mentions, &my_id).await?)
}

#[tauri::command]
async fn edit_message(
    state: State<'_, AppState>,
    conversation: Conversation,
    parent: Option<String>,
    message_id: String,
    text: String,
) -> CmdResult<()> {
    let (graph, _) = client(&state).await?;
    Ok(graph.edit_message(&conversation, parent.as_deref(), &message_id, &text, &[]).await?)
}

#[tauri::command]
async fn delete_message(
    state: State<'_, AppState>,
    conversation: Conversation,
    parent: Option<String>,
    message_id: String,
) -> CmdResult<()> {
    let (graph, my_id) = client(&state).await?;
    Ok(graph.delete_message(&conversation, parent.as_deref(), &message_id, &my_id).await?)
}

/// The bytes of a picture inside a message, as raw data rather than JSON.
#[tauri::command]
async fn hosted_image(
    state: State<'_, AppState>,
    conversation: Conversation,
    parent: Option<String>,
    message_id: String,
    content_id: String,
) -> CmdResult<tauri::ipc::Response> {
    let (graph, _) = client(&state).await?;
    let bytes = graph.hosted_image(&conversation, parent.as_deref(), &message_id, &content_id).await?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// Chat messages older than `before`, for scrolling back.
#[tauri::command]
async fn earlier_messages(state: State<'_, AppState>, chat_id: String, before: String) -> CmdResult<Vec<MessageView>> {
    let (graph, my_id) = client(&state).await?;
    Ok(graph.earlier_messages(&chat_id, &before, &my_id).await?)
}

#[tauri::command]
async fn search_people(state: State<'_, AppState>, term: String) -> CmdResult<Vec<Person>> {
    let (graph, _) = client(&state).await?;
    Ok(graph.search_people(&term).await?)
}

#[tauri::command]
async fn chat_members(state: State<'_, AppState>, chat_id: String) -> CmdResult<Vec<Person>> {
    let (graph, _) = client(&state).await?;
    Ok(graph.chat_members(&chat_id).await?)
}

/// Starts a chat (or finds the existing one-to-one chat) and returns it.
#[tauri::command]
async fn create_chat(
    state: State<'_, AppState>,
    user_ids: Vec<String>,
    topic: Option<String>,
) -> CmdResult<ChatSummary> {
    let (graph, my_id) = client(&state).await?;
    let id = graph.create_chat(&my_id, &user_ids, topic.as_deref()).await?;
    Ok(graph.chat_summary(&id, &my_id).await?)
}

#[tauri::command]
async fn chat_summary(state: State<'_, AppState>, chat_id: String) -> CmdResult<ChatSummary> {
    let (graph, my_id) = client(&state).await?;
    Ok(graph.chat_summary(&chat_id, &my_id).await?)
}

/// Messages matching `query`, or with `mentions_only` the ones that mention the user.
#[tauri::command]
async fn search_messages(
    state: State<'_, AppState>,
    query: String,
    mentions_only: bool,
) -> CmdResult<Vec<SearchHitView>> {
    let (graph, _) = client(&state).await?;
    Ok(graph.search_messages(&query, mentions_only).await?)
}

/// Sets the user's status, or with no `availability` goes back to the automatic one.
#[tauri::command]
async fn set_status(state: State<'_, AppState>, availability: Option<String>) -> CmdResult<()> {
    let (graph, my_id) = client(&state).await?;
    Ok(graph.set_status(&my_id, availability.as_deref()).await?)
}

/// Says "active in Teams+" for five minutes (see `GraphClient::presence_session`). The page
/// calls this every few minutes while the user is actually using the window.
#[tauri::command]
async fn presence_heartbeat(state: State<'_, AppState>) -> CmdResult<()> {
    let (graph, my_id) = client(&state).await?;
    let session_id = graph.session().config().client_id.clone();
    let in_call = state.in_call.load(Ordering::Relaxed);
    Ok(graph.presence_session(&my_id, &session_id, in_call).await?)
}

/// The call window reports that a call connected or ended, and repeats it every few minutes
/// while connected. Presence then shows "in a call".
#[tauri::command]
async fn call_presence(window: tauri::WebviewWindow, state: State<'_, AppState>, in_call: bool) -> CmdResult<()> {
    only_call_window(&window)?;
    state.in_call.store(in_call, Ordering::Relaxed);
    let (graph, my_id) = client(&state).await?;
    let session_id = graph.session().config().client_id.clone();
    Ok(graph.presence_session(&my_id, &session_id, in_call).await?)
}

// ---------- calls ----------

fn window_error(e: tauri::Error) -> CommandError {
    Error::Rejected(format!("The call window could not be shown: {e}")).into()
}

fn only_call_window(window: &tauri::WebviewWindow) -> CmdResult<()> {
    if window.label() == CALL_WINDOW {
        Ok(())
    } else {
        Err(Error::Rejected("Only the call window may do that.".into()).into())
    }
}

/// Creates the call window. With `keep_alive` it hides instead of closing, so it can keep
/// listening for incoming calls.
fn build_call_window(app: &tauri::AppHandle, visible: bool, keep_alive: bool) -> tauri::Result<()> {
    let builder = WebviewWindowBuilder::new(app, CALL_WINDOW, WebviewUrl::App("call.html".into()))
        .title("Teams+ call")
        .inner_size(1040.0, 660.0)
        .min_inner_size(420.0, 320.0)
        .visible(visible)
        .on_navigation(is_app_url);
    // Microsoft's calling library refuses to start unless the page address is https (or
    // localhost, which is what macOS uses). On Windows the default would be http.
    #[cfg(target_os = "windows")]
    let builder = builder.use_https_scheme(true);
    let window = builder.build()?;
    if keep_alive {
        let app = app.clone();
        window.on_window_event(move |event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = app.emit_to(CALL_WINDOW, "call-hangup", ());
                if let Some(window) = app.get_webview_window(CALL_WINDOW) {
                    let _ = window.hide();
                }
            }
        });
    }
    Ok(())
}

/// Starts a call in the call window, creating it if needed.
#[tauri::command]
async fn open_call(app: tauri::AppHandle, state: State<'_, AppState>, request: CallRequest) -> CmdResult<()> {
    check_call_request(&request)?;
    let (configured, ring) = {
        let guard = state.connected.read().await;
        let c = guard.as_ref().ok_or_else(CommandError::not_configured)?;
        (c.call.is_some(), c.ring)
    };
    if !configured || cfg!(target_os = "linux") {
        return Err(Error::Calling("calls inside Teams+ are not set up on this computer".into()).into());
    }
    let standby = request.kind == "standby";
    let existing = app.get_webview_window(CALL_WINDOW);
    if standby && existing.is_some() {
        return Ok(());
    }
    *state.pending_call.lock().map_err(|_| Error::Store("call state lock poisoned".into()))? = Some(request);
    match existing {
        Some(window) => {
            app.emit_to(CALL_WINDOW, "call-request", ()).map_err(window_error)?;
            window.show().map_err(window_error)?;
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
        None => build_call_window(&app, !standby, ring).map_err(window_error)?,
    }
    Ok(())
}

/// The call window takes the request that opened it.
#[tauri::command]
fn call_request(window: tauri::WebviewWindow, state: State<'_, AppState>) -> CmdResult<Option<CallRequest>> {
    only_call_window(&window)?;
    let mut pending = state.pending_call.lock().map_err(|_| Error::Store("call state lock poisoned".into()))?;
    Ok(pending.take())
}

/// A token for the calling library, for the signed-in user. Only the call window may ask.
#[tauri::command]
async fn call_token(window: tauri::WebviewWindow, state: State<'_, AppState>) -> CmdResult<CallToken> {
    only_call_window(&window)?;
    let (graph, my_id) = client(&state).await?;
    let backend = state.connected.read().await.as_ref().and_then(|c| c.call.clone());
    let backend = backend.ok_or_else(|| Error::Calling("calls are not set up".into()))?;
    let entra_token = graph.session().token_for(calling::CALL_SCOPES).await?;
    let token = match backend {
        CallBackend::Server(address) => calling::from_server(&state.http, &address, &entra_token, &my_id).await?,
        CallBackend::Direct(endpoint) => {
            let key = state
                .store
                .load(&acs_key_name(&endpoint))?
                .ok_or_else(|| Error::Calling("the access key is missing; add it in Call settings".into()))?;
            let app_id = graph.session().config().client_id.clone();
            calling::exchange(&state.http, &endpoint, &calling::parse_key(&key)?, &entra_token, &app_id, &my_id).await?
        }
    };
    Ok(token)
}

/// Window actions for the call page, done here so the page needs no window permissions.
#[tauri::command]
async fn call_window(window: tauri::WebviewWindow, action: String) -> CmdResult<()> {
    only_call_window(&window)?;
    let result = match action.as_str() {
        "show" => window.show().and_then(|_| window.unminimize()).and_then(|_| window.set_focus()),
        "hide" => window.hide(),
        "close" => window.close(),
        "attention" => window.request_user_attention(Some(tauri::UserAttentionType::Critical)),
        "fullscreen" => window.is_fullscreen().and_then(|on| window.set_fullscreen(!on)),
        _ => return Err(Error::Rejected("Unknown window action.".into()).into()),
    };
    result.map_err(window_error)
}

#[tauri::command]
async fn set_reaction(
    state: State<'_, AppState>,
    conversation: Conversation,
    parent: Option<String>,
    message_id: String,
    emoji: String,
    on: bool,
) -> CmdResult<()> {
    let (graph, _) = client(&state).await?;
    Ok(graph.set_reaction(&conversation, parent.as_deref(), &message_id, &emoji, on).await?)
}

#[tauri::command]
async fn mark_read(state: State<'_, AppState>, chat_id: String) -> CmdResult<()> {
    let (graph, my_id) = client(&state).await?;
    Ok(graph.mark_read(&chat_id, &my_id).await?)
}

/// A desktop notification for a new message. Text only, and short.
#[tauri::command]
fn notify(app: tauri::AppHandle, title: String, body: String) -> CmdResult<()> {
    let title: String = title.chars().take(80).collect();
    let body: String = body.chars().take(200).collect();
    app.notification()
        .builder()
        .title(title)
        .body(body)
        .show()
        .map_err(|e| Error::Rejected(format!("Could not show a notification: {e}")).into())
}

#[tauri::command]
fn get_window_style(state: State<'_, AppState>) -> WindowStyle {
    state.style
}

#[tauri::command]
async fn list_teams(state: State<'_, AppState>) -> CmdResult<Vec<TeamView>> {
    let (graph, _) = client(&state).await?;
    Ok(graph.teams().await?)
}

#[tauri::command]
async fn my_presence(state: State<'_, AppState>) -> CmdResult<Presence> {
    let (graph, _) = client(&state).await?;
    Ok(graph.my_presence().await?)
}

#[tauri::command]
async fn presences(state: State<'_, AppState>, ids: Vec<String>) -> CmdResult<Vec<(String, Presence)>> {
    let (graph, _) = client(&state).await?;
    Ok(graph.presences(&ids).await?)
}

/// Opens a link from a message in the system browser. Only web and mail links are allowed.
#[tauri::command]
fn open_link(app: tauri::AppHandle, url: String) -> CmdResult<()> {
    let parsed = Url::parse(&url).map_err(|_| Error::Rejected("That link is not a valid address.".into()))?;
    if !matches!(parsed.scheme(), "http" | "https" | "mailto") {
        return Err(Error::Rejected("Only web and email links can be opened.".into()).into());
    }
    app.opener()
        .open_url(parsed.as_str(), None::<&str>)
        .map_err(|e| Error::Rejected(format!("Could not open the link: {e}")).into())
}

/// The window may only show Teams+'s own pages. Links in messages go to the system browser.
fn is_app_url(url: &Url) -> bool {
    let page = (url.scheme(), url.host_str());
    // The development server only counts in debug builds.
    let dev_server = cfg!(debug_assertions) && matches!(page, ("http", Some("localhost" | "127.0.0.1")));
    dev_server || matches!(page, ("tauri", _) | ("http" | "https", Some("tauri.localhost")))
}

fn main() {
    // On Linux the WebKitGTK web view has no WebRTC, so calls are always handed to Teams there.
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let settings_path = app.path().app_config_dir()?.join("settings.json");
            let http = reqwest::Client::builder()
                .user_agent(concat!("TeamsPlus/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(30))
                .build()?;
            let store: Arc<dyn TokenStore> = Arc::new(KeyringStore::new(KEYRING_SERVICE));
            let style = window_style();
            let mut state = AppState {
                style,
                http,
                store,
                settings_path,
                connected: RwLock::new(None),
                pending_call: Mutex::new(None),
                in_call: AtomicBool::new(false),
            };
            if let Some(settings) = load_settings(&state.settings_path) {
                match connect(&state, &settings) {
                    Ok(c) => state.connected = RwLock::new(Some(c)),
                    Err(e) => eprintln!("ignoring saved settings: {e}"),
                }
            }
            app.manage(state);

            let mut window = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("Teams+")
                .inner_size(1280.0, 800.0)
                .min_inner_size(760.0, 480.0)
                .on_navigation(is_app_url);
            if style.glass {
                #[cfg(target_os = "windows")]
                let effect = Effect::Mica;
                #[cfg(not(target_os = "windows"))]
                let effect = Effect::Sidebar;
                window = window.transparent(true).effects(EffectsBuilder::new().effect(effect).build());
            }
            if style.custom_controls {
                window = window.decorations(false);
            }
            #[cfg(target_os = "macos")]
            {
                // Keep the traffic lights, drawn over Teams+'s own title bar.
                window = window.title_bar_style(tauri::TitleBarStyle::Overlay).hidden_title(true);
            }
            let main = window.build()?;
            // Closing the main window quits Teams+. Without this, a call window kept hidden to
            // ring for incoming calls would leave Teams+ running with nothing on screen.
            let handle = app.handle().clone();
            main.on_window_event(move |event| {
                if matches!(event, tauri::WindowEvent::Destroyed) {
                    if let Some(call) = handle.get_webview_window(CALL_WINDOW) {
                        let _ = call.destroy();
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            status,
            save_settings,
            sign_in,
            sign_out,
            list_chats,
            list_messages,
            earlier_messages,
            list_events,
            stats,
            send_message,
            edit_message,
            delete_message,
            hosted_image,
            set_reaction,
            mark_read,
            notify,
            get_window_style,
            list_teams,
            my_presence,
            presences,
            set_status,
            presence_heartbeat,
            search_people,
            chat_members,
            create_chat,
            chat_summary,
            search_messages,
            call_setup,
            save_calling,
            open_call,
            call_request,
            call_token,
            call_window,
            call_presence,
            open_link,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Teams+");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(kind: &str) -> CallRequest {
        CallRequest {
            kind: kind.into(),
            user_ids: Vec::new(),
            thread_id: None,
            join_url: None,
            title: String::new(),
            video: false,
            fallback_url: None,
        }
    }

    #[test]
    fn call_requests_are_checked() {
        let ana = "aaaaaaaa-0000-0000-0000-000000000002".to_string();
        assert!(check_call_request(&request("standby")).is_ok());
        assert!(check_call_request(&CallRequest { user_ids: vec![ana.clone()], ..request("user") }).is_ok());
        assert!(check_call_request(&request("user")).is_err());
        assert!(check_call_request(&CallRequest { user_ids: vec!["x".into()], ..request("user") }).is_err());
        assert!(check_call_request(&CallRequest { user_ids: vec![ana.clone()], ..request("group") }).is_err());
        let group = CallRequest { user_ids: vec![ana], thread_id: Some("19:x@thread.v2".into()), ..request("group") };
        assert!(check_call_request(&group).is_ok());
        let meeting = |link: &str| CallRequest { join_url: Some(link.into()), ..request("meeting") };
        assert!(check_call_request(&meeting("https://teams.microsoft.com/l/meetup-join/abc")).is_ok());
        assert!(check_call_request(&meeting("https://teams.microsoft.com.evil.example/l/meetup-join/abc")).is_err());
        assert!(check_call_request(&meeting("http://teams.microsoft.com/l/meetup-join/abc")).is_err());
        let odd = CallRequest { fallback_url: Some("file:///etc/passwd".into()), ..request("standby") };
        assert!(check_call_request(&odd).is_err());
    }

    #[test]
    fn calls_need_a_valid_backend() {
        let mut settings = Settings::default();
        assert!(call_backend(&settings).unwrap().is_none());
        settings.acs_endpoint = Some("https://contoso.communication.azure.com".into());
        assert!(matches!(call_backend(&settings).unwrap(), Some(CallBackend::Direct(_))));
        settings.token_url = Some("https://calls.example.com/token".into());
        assert!(matches!(call_backend(&settings).unwrap(), Some(CallBackend::Server(_))));
        settings.token_url = Some("ftp://nope".into());
        assert!(call_backend(&settings).is_err());
    }

    #[test]
    fn only_app_pages_may_load() {
        assert!(is_app_url(&Url::parse("tauri://localhost/index.html").unwrap()));
        assert!(is_app_url(&Url::parse("http://tauri.localhost/index.html").unwrap()));
        assert!(!is_app_url(&Url::parse("https://example.com/").unwrap()));
        assert!(!is_app_url(&Url::parse("https://tauri.localhost.evil.com/").unwrap()));
        assert!(!is_app_url(&Url::parse("file:///etc/passwd").unwrap()));
    }
}
