//! Microsoft Graph v1.0 calls for chats, channels, presence and the calendar.
//!
//! The client tries to ask for as little as possible:
//! - an open chat is polled only for messages changed since the last poll, so a quiet chat
//!   costs an empty response;
//! - the chat list leaves out member lists (large for meeting chats) and reuses cached ones,
//!   fetching members again only for new chats or every few minutes;
//! - every list uses `$select` so only the fields Teams+ shows are sent;
//! - pictures inside messages are downloaded one at a time, only when asked for;
//! - all requests share one HTTP/2 connection with gzip.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use futures::future::join_all;
use regex::Regex;
use reqwest::{Method, Response, StatusCode};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use url::Url;

use crate::{
    auth::{is_guid, Session},
    model::*,
    render::{compose_with_mentions, editable_text, is_hosted_content_id, message_html, plain_text, strip_markup},
    Error, Result,
};

pub const GRAPH_BASE: &str = "https://graph.microsoft.com/v1.0/";

const MAX_RETRIES: u32 = 3;
const MAX_WAIT: Duration = Duration::from_secs(30);
/// Graph refuses chat messages much above 28 KB.
const MAX_MESSAGE_CHARS: usize = 20_000;
const PREVIEW_CHARS: usize = 120;
/// Graph stores pictures of up to 4 MB with a message; anything much larger is not a picture.
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_CHAT_MEMBERS: usize = 100;
const MAX_MENTIONS: usize = 20;
const SEARCH_HITS: usize = 25;
/// How long cached chat members are trusted before the chat list fetches them again.
const MEMBERS_TTL: Duration = Duration::from_secs(10 * 60);

const CHATS_LIGHT: &str = "$expand=lastMessagePreview&$top=50&$orderby=lastMessagePreview/createdDateTime%20desc";
const CHATS_FULL: &str =
    "$expand=members,lastMessagePreview&$top=50&$orderby=lastMessagePreview/createdDateTime%20desc";
const EVENT_FIELDS: &str = "subject,start,end,isAllDay,isCancelled,isOrganizer,showAs,location,organizer,\
isOnlineMeeting,onlineMeeting,responseStatus";

#[derive(Default)]
struct MemberCache {
    by_chat: HashMap<String, Vec<Member>>,
    fetched: Option<Instant>,
}

#[derive(Default)]
struct Counters {
    requests: AtomicU64,
    bytes: AtomicU64,
}

#[derive(Clone)]
pub struct GraphClient {
    http: reqwest::Client,
    base: Url,
    session: Arc<Session>,
    members: Arc<Mutex<MemberCache>>,
    counters: Arc<Counters>,
}

/// An ISO 8601 UTC timestamp such as `2026-12-18T09:30:00.123Z`. Only these are put in queries.
fn is_utc_timestamp(s: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{1,7})?Z$").unwrap()).is_match(s)
}

impl GraphClient {
    pub fn new(http: reqwest::Client, session: Arc<Session>) -> Self {
        Self::with_base(http, session, Url::parse(GRAPH_BASE).expect("valid constant URL"))
    }

    pub fn with_base(http: reqwest::Client, session: Arc<Session>, base: Url) -> Self {
        Self { http, base, session, members: Default::default(), counters: Default::default() }
    }

    pub fn session(&self) -> &Arc<Session> {
        &self.session
    }

    pub fn stats(&self) -> Stats {
        Stats {
            requests: self.counters.requests.load(Ordering::Relaxed),
            bytes: self.counters.bytes.load(Ordering::Relaxed),
        }
    }

    /// Builds an address from path segments. Each segment is percent-encoded, so an identifier
    /// can never add path segments or a query of its own. `query` is built only from constants
    /// and validated timestamps.
    fn url(&self, segments: &[&str], query: Option<&str>) -> Result<Url> {
        if let Some(bad) = segments.iter().find(|s| s.is_empty() || **s == "." || **s == "..") {
            return Err(Error::InvalidId(format!("{bad:?}")));
        }
        let mut url = self.base.clone();
        url.path_segments_mut().map_err(|_| Error::InvalidId(self.base.to_string()))?.pop_if_empty().extend(segments);
        url.set_query(query);
        Ok(url)
    }

    async fn send(&self, method: Method, url: Url, body: Option<&Value>) -> Result<Response> {
        self.send_with(method, url, body, false).await
    }

    /// `eventual` adds `ConsistencyLevel: eventual`, which directory searches require.
    async fn send_with(&self, method: Method, url: Url, body: Option<&Value>, eventual: bool) -> Result<Response> {
        let mut renewed = false;
        let mut attempt = 0;
        loop {
            let token = self.session.access_token().await?;
            let mut request = self.http.request(method.clone(), url.clone()).bearer_auth(token);
            if let Some(body) = body {
                request = request.json(body);
            }
            if eventual {
                request = request.header("ConsistencyLevel", "eventual");
            }
            self.counters.requests.fetch_add(1, Ordering::Relaxed);
            let response = request.send().await?;
            let status = response.status();
            if status.is_success() {
                return Ok(response);
            }
            if status == StatusCode::UNAUTHORIZED && !renewed {
                renewed = true;
                self.session.invalidate().await;
                continue;
            }
            // A 429 means the request was not processed, so even a POST is safe to repeat.
            // 503 and 504 are repeated only for reads, to never send a message twice.
            let retryable = status == StatusCode::TOO_MANY_REQUESTS
                || (method == Method::GET
                    && matches!(status, StatusCode::SERVICE_UNAVAILABLE | StatusCode::GATEWAY_TIMEOUT));
            if retryable && attempt < MAX_RETRIES {
                attempt += 1;
                let wait = retry_after(&response).unwrap_or(Duration::from_secs(1 << attempt));
                tokio::time::sleep(wait.min(MAX_WAIT)).await;
                continue;
            }
            return Err(graph_error(response).await);
        }
    }

    async fn read<T: DeserializeOwned>(&self, response: Response) -> Result<T> {
        let bytes = response.bytes().await?;
        self.counters.bytes.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        Ok(serde_json::from_slice(&bytes)?)
    }

    async fn get<T: DeserializeOwned>(&self, url: Url) -> Result<T> {
        let response = self.send(Method::GET, url, None).await?;
        self.read(response).await
    }

    async fn post<T: DeserializeOwned>(&self, url: Url, body: &Value) -> Result<T> {
        let response = self.send(Method::POST, url, Some(body)).await?;
        self.read(response).await
    }

    /// For actions that answer `204 No Content`.
    async fn post_empty(&self, url: Url, body: &Value) -> Result<()> {
        self.discard(self.send(Method::POST, url, Some(body)).await?).await
    }

    /// For actions and updates whose answer has nothing Teams+ needs.
    async fn discard(&self, response: Response) -> Result<()> {
        let bytes = response.bytes().await?;
        self.counters.bytes.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        Ok(())
    }

    /// Path segments of a message: a chat message, a channel post, or a reply to a post.
    fn message_path<'a>(conversation: &'a Conversation, parent: Option<&'a str>, id: &'a str) -> Vec<&'a str> {
        match conversation {
            Conversation::Chat { id: chat } => vec!["chats", chat.as_str(), "messages", id],
            Conversation::Channel { team_id, channel_id } => {
                let (team, channel) = (team_id.as_str(), channel_id.as_str());
                match parent {
                    Some(parent) => vec!["teams", team, "channels", channel, "messages", parent, "replies", id],
                    None => vec!["teams", team, "channels", channel, "messages", id],
                }
            }
        }
    }

    /// Adds (`on`) or removes a reaction. `emoji` is a single emoji such as "👍".
    pub async fn set_reaction(
        &self,
        conversation: &Conversation,
        parent: Option<&str>,
        message_id: &str,
        emoji: &str,
        on: bool,
    ) -> Result<()> {
        let emoji = emoji.trim();
        if emoji.is_empty() || emoji.chars().count() > 8 || emoji.chars().any(|c| c.is_ascii()) {
            return Err(Error::Rejected("That is not a reaction.".into()));
        }
        let mut segments = Self::message_path(conversation, parent, message_id);
        segments.push(if on { "setReaction" } else { "unsetReaction" });
        self.post_empty(self.url(&segments, None)?, &json!({ "reactionType": emoji })).await
    }

    /// The bytes of a picture stored with a message. `content_id` comes from the placeholder
    /// that `render::message_html` leaves in the message.
    pub async fn hosted_image(
        &self,
        conversation: &Conversation,
        parent: Option<&str>,
        message_id: &str,
        content_id: &str,
    ) -> Result<Vec<u8>> {
        if !is_hosted_content_id(content_id) {
            return Err(Error::InvalidId(format!("picture {content_id:?}")));
        }
        let mut segments = Self::message_path(conversation, parent, message_id);
        segments.extend(["hostedContents", content_id, "$value"]);
        let response = self.send(Method::GET, self.url(&segments, None)?, None).await?;
        if response.content_length().is_some_and(|n| n > MAX_IMAGE_BYTES as u64) {
            return Err(Error::Rejected("That picture is too large to show.".into()));
        }
        let bytes = response.bytes().await?;
        self.counters.bytes.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err(Error::Rejected("That picture is too large to show.".into()));
        }
        Ok(bytes.to_vec())
    }

    /// Replaces the text of one of the user's own messages.
    pub async fn edit_message(
        &self,
        conversation: &Conversation,
        parent: Option<&str>,
        message_id: &str,
        text: &str,
        mentions: &[MentionInput],
    ) -> Result<()> {
        let body = message_body(text, mentions)?;
        let url = self.url(&Self::message_path(conversation, parent, message_id), None)?;
        self.discard(self.send(Method::PATCH, url, Some(&body)).await?).await
    }

    /// Deletes one of the user's own messages. Others then see "This message has been deleted".
    pub async fn delete_message(
        &self,
        conversation: &Conversation,
        parent: Option<&str>,
        message_id: &str,
        my_id: &str,
    ) -> Result<()> {
        let mut segments = match conversation {
            // For chats the action is documented only under the user.
            Conversation::Chat { id } => vec!["users", my_id, "chats", id.as_str(), "messages", message_id],
            Conversation::Channel { .. } => Self::message_path(conversation, parent, message_id),
        };
        segments.push("softDelete");
        self.discard(self.send(Method::POST, self.url(&segments, None)?, None).await?).await
    }

    /// People in the organisation whose name or address starts with `term`, for starting a chat
    /// or mentioning someone. Returns nothing for fewer than two characters.
    pub async fn search_people(&self, term: &str) -> Result<Vec<Person>> {
        // Quotes and backslashes would end the search phrase; `&` is a known problem in it.
        let term: String = term
            .trim()
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(*c, ' ' | '.' | '-' | '_' | '@' | '\''))
            .take(60)
            .collect();
        if term.trim().chars().count() < 2 {
            return Ok(Vec::new());
        }
        let encoded = percent_encoding::utf8_percent_encode(term.trim(), percent_encoding::NON_ALPHANUMERIC);
        let query = format!(
            "$search=%22displayName:{encoded}%22%20OR%20%22mail:{encoded}%22%20OR%20%22userPrincipalName:{encoded}%22\
             &$orderby=displayName&$count=true&$top=8&$select=id,displayName,mail,userPrincipalName"
        );
        let response = self.send_with(Method::GET, self.url(&["users"], Some(&query))?, None, true).await?;
        let page: Page<User> = self.read(response).await?;
        Ok(page.value.into_iter().filter(|u| is_guid(&u.id)).map(person_from_user).collect())
    }

    /// The people in a chat, for mentions and group calls. Uses the list already fetched with
    /// the chats when it has one.
    pub async fn chat_members(&self, chat_id: &str) -> Result<Vec<Person>> {
        let cached = {
            let cache = self.members.lock().map_err(|_| poisoned())?;
            cache.by_chat.get(chat_id).filter(|m| !m.is_empty()).cloned()
        };
        let members = match cached {
            Some(members) => members,
            None => self.get::<Page<Member>>(self.url(&["chats", chat_id, "members"], None)?).await?.value,
        };
        Ok(members.iter().filter_map(person_from_member).take(MAX_CHAT_MEMBERS).collect())
    }

    /// Starts a chat with the given people (their user IDs) and returns its ID. With one person
    /// this is a one-to-one chat, and Microsoft returns the existing one if there is one.
    pub async fn create_chat(&self, my_id: &str, user_ids: &[String], topic: Option<&str>) -> Result<String> {
        let mut ids: Vec<&str> = Vec::new();
        for id in user_ids.iter().map(String::as_str).filter(|id| *id != my_id) {
            if !is_guid(id) {
                return Err(Error::InvalidId(format!("user {id:?}")));
            }
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        if ids.is_empty() {
            return Err(Error::Rejected("Pick at least one person.".into()));
        }
        if ids.len() >= MAX_CHAT_MEMBERS || !is_guid(my_id) {
            return Err(Error::Rejected("That is too many people for one chat.".into()));
        }
        let member = |id: &str| {
            json!({
                "@odata.type": "#microsoft.graph.aadUserConversationMember",
                "roles": ["owner"],
                "user@odata.bind": format!("{GRAPH_BASE}users('{id}')"),
            })
        };
        let group = ids.len() > 1;
        let mut members = vec![member(my_id)];
        members.extend(ids.iter().map(|id| member(id)));
        let chat_type = if group { "group" } else { "oneOnOne" };
        let mut body = json!({ "chatType": chat_type, "members": members });
        if let Some(topic) = topic.map(str::trim).filter(|t| group && !t.is_empty()) {
            body["topic"] = json!(topic.chars().take(250).collect::<String>());
        }
        let chat: Chat = self.post(self.url(&["chats"], None)?, &body).await?;
        // The next chat list must fetch members again, to learn this chat's.
        self.members.lock().map_err(|_| poisoned())?.fetched = None;
        Ok(chat.id)
    }

    /// One chat with its members, for opening a chat that is not in the list.
    pub async fn chat_summary(&self, chat_id: &str, my_id: &str) -> Result<ChatSummary> {
        let chat: Chat = self.get(self.url(&["chats", chat_id], Some("$expand=members"))?).await?;
        Ok(summarize_chat(&chat, my_id))
    }

    /// Up to 25 messages matching `query` across chats and channels, newest first. With
    /// `mentions_only`, the messages that mention the user (and `query` is ignored).
    pub async fn search_messages(&self, query: &str, mentions_only: bool) -> Result<Vec<SearchHitView>> {
        let query: String = if mentions_only {
            "IsMentioned:true".into()
        } else {
            query.trim().chars().filter(|c| !c.is_control()).take(200).collect()
        };
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let body = json!({ "requests": [{
            "entityTypes": ["chatMessage"],
            "query": { "queryString": query },
            "from": 0,
            "size": SEARCH_HITS,
        }] });
        let response: SearchResponse = self.post(self.url(&["search", "query"], None)?, &body).await?;
        Ok(response
            .value
            .into_iter()
            .flat_map(|r| r.hits_containers)
            .flat_map(|c| c.hits)
            .filter_map(search_hit_view)
            .collect())
    }

    /// The 50 chat messages before `before` (a message's `created` time), oldest first.
    pub async fn earlier_messages(&self, chat_id: &str, before: &str, my_id: &str) -> Result<Vec<MessageView>> {
        if !is_utc_timestamp(before) {
            return Err(Error::InvalidId(format!("timestamp {before:?}")));
        }
        let query = format!("$top=50&$orderby=createdDateTime%20desc&$filter=createdDateTime%20lt%20{before}");
        let page: Page<ChatMessage> = self.get(self.url(&["chats", chat_id, "messages"], Some(&query))?).await?;
        let mut views: Vec<MessageView> = page.value.iter().map(|m| message_view(m, my_id)).collect();
        views.sort_by(|a, b| order_key(a).cmp(&order_key(b)));
        Ok(views)
    }

    /// Sets the status the user chose (`Available`, `Busy`, `DoNotDisturb`, `BeRightBack`,
    /// `Away`, `Offline`), or with `None` goes back to the automatic one.
    pub async fn set_status(&self, my_id: &str, availability: Option<&str>) -> Result<()> {
        let Some(availability) = availability else {
            let url = self.url(&["users", my_id, "presence", "clearUserPreferredPresence"], None)?;
            return self.post_empty(url, &json!({})).await;
        };
        let activity = match availability {
            "Available" | "Busy" | "DoNotDisturb" | "BeRightBack" | "Away" => availability,
            "Offline" => "OffWork",
            _ => return Err(Error::Rejected("That is not a status.".into())),
        };
        let url = self.url(&["users", my_id, "presence", "setUserPreferredPresence"], None)?;
        self.post_empty(url, &json!({ "availability": availability, "activity": activity })).await
    }

    /// Tells Microsoft the user is active in Teams+ for the next five minutes, the way a Teams
    /// client does. Without a session like this, people who use only Teams+ show as offline
    /// and a chosen status has no effect. `session_id` is the app registration's client ID.
    pub async fn presence_session(&self, my_id: &str, session_id: &str, in_call: bool) -> Result<()> {
        let (availability, activity) = if in_call { ("Busy", "InACall") } else { ("Available", "Available") };
        let url = self.url(&["users", my_id, "presence", "setPresence"], None)?;
        let body = json!({
            "sessionId": session_id,
            "availability": availability,
            "activity": activity,
            "expirationDuration": "PT5M",
        });
        self.post_empty(url, &body).await
    }

    /// Marks a chat as read up to now, as opening it in Teams would.
    pub async fn mark_read(&self, chat_id: &str, my_id: &str) -> Result<()> {
        let from_members = {
            let cache = self.members.lock().map_err(|_| poisoned())?;
            cache
                .by_chat
                .values()
                .flatten()
                .find(|m| m.user_id.as_deref() == Some(my_id))
                .and_then(|m| m.tenant_id.clone())
        };
        // Member lists do not always carry the tenant; the sign-in does.
        let tenant = match from_members {
            Some(tenant) => Some(tenant),
            None => self.session.tenant_id().await,
        };
        // Without the tenant the call cannot be made; the chat simply stays unread in Teams.
        let Some(tenant) = tenant else { return Ok(()) };
        let url = self.url(&["chats", chat_id, "markChatReadForUser"], None)?;
        self.post_empty(url, &json!({ "user": { "id": my_id, "tenantId": tenant } })).await
    }

    pub async fn me(&self) -> Result<Me> {
        self.get(self.url(&["me"], Some("$select=id,displayName,mail,userPrincipalName"))?).await
    }

    /// The 50 most recently active chats. Member lists come from the cache when every chat is
    /// already known and the cache is recent; otherwise one request fetches them with the list.
    pub async fn chats(&self, my_id: &str) -> Result<Vec<ChatSummary>> {
        let cache_fresh = {
            let cache = self.members.lock().map_err(|_| poisoned())?;
            cache.fetched.is_some_and(|t| t.elapsed() < MEMBERS_TTL)
        };
        if cache_fresh {
            let mut page: Page<Chat> = self.get(self.url(&["me", "chats"], Some(CHATS_LIGHT))?).await?;
            let cache = self.members.lock().map_err(|_| poisoned())?;
            if page.value.iter().all(|c| cache.by_chat.contains_key(&c.id)) {
                for chat in &mut page.value {
                    chat.members = cache.by_chat.get(&chat.id).cloned();
                }
                return Ok(page.value.iter().map(|chat| summarize_chat(chat, my_id)).collect());
            }
        }
        let page: Page<Chat> = self.get(self.url(&["me", "chats"], Some(CHATS_FULL))?).await?;
        {
            let mut cache = self.members.lock().map_err(|_| poisoned())?;
            cache.by_chat = page.value.iter().map(|c| (c.id.clone(), c.members.clone().unwrap_or_default())).collect();
            cache.fetched = Some(Instant::now());
        }
        Ok(page.value.iter().map(|chat| summarize_chat(chat, my_id)).collect())
    }

    /// Messages of a chat or channel, oldest first.
    ///
    /// Without `since`: the latest 50. With `since` (the newest `modified` value the caller has
    /// seen) a chat returns only messages created, edited or deleted after it, usually none.
    /// Channels cannot be filtered that way, so they return their latest 30 posts at first and
    /// the latest 15 on each later check.
    pub async fn messages(
        &self,
        conversation: &Conversation,
        since: Option<&str>,
        my_id: &str,
    ) -> Result<Vec<MessageView>> {
        let page: Page<ChatMessage> = match conversation {
            Conversation::Chat { id } => match since {
                Some(since) => {
                    if !is_utc_timestamp(since) {
                        return Err(Error::InvalidId(format!("timestamp {since:?}")));
                    }
                    let query = format!(
                        "$top=50&$orderby=lastModifiedDateTime%20desc&$filter=lastModifiedDateTime%20gt%20{since}"
                    );
                    match self.get(self.url(&["chats", id, "messages"], Some(&query))?).await {
                        // If the service ever refuses the filter, fall back to the plain list.
                        Err(Error::Graph { status: 400, .. }) => self.latest_chat_messages(id).await?,
                        other => other?,
                    }
                }
                None => self.latest_chat_messages(id).await?,
            },
            Conversation::Channel { team_id, channel_id } => {
                let query = if since.is_some() { "$top=15&$expand=replies" } else { "$top=30&$expand=replies" };
                self.get(self.url(&["teams", team_id, "channels", channel_id, "messages"], Some(query))?).await?
            }
        };
        let mut views: Vec<MessageView> = page.value.iter().map(|m| message_view(m, my_id)).collect();
        views.sort_by(|a, b| order_key(a).cmp(&order_key(b)));
        Ok(views)
    }

    async fn latest_chat_messages(&self, chat_id: &str) -> Result<Page<ChatMessage>> {
        self.get(self.url(&["chats", chat_id, "messages"], Some("$top=50&$orderby=createdDateTime%20desc"))?).await
    }

    /// Sends a chat message or a channel post, or with `reply_to` a reply to a channel post.
    /// Each of `mentions` whose `@Name` appears in the text becomes a mention.
    pub async fn send_message(
        &self,
        conversation: &Conversation,
        text: &str,
        reply_to: Option<&str>,
        mentions: &[MentionInput],
        my_id: &str,
    ) -> Result<MessageView> {
        let body = message_body(text, mentions)?;
        let url = match (conversation, reply_to) {
            (Conversation::Chat { id }, None) => self.url(&["chats", id, "messages"], None)?,
            (Conversation::Chat { .. }, Some(_)) => {
                return Err(Error::Rejected("Replies are only for channel posts.".into()));
            }
            (Conversation::Channel { team_id, channel_id }, None) => {
                self.url(&["teams", team_id, "channels", channel_id, "messages"], None)?
            }
            (Conversation::Channel { team_id, channel_id }, Some(post)) => {
                self.url(&["teams", team_id, "channels", channel_id, "messages", post, "replies"], None)?
            }
        };
        let sent: ChatMessage = self.post(url, &body).await?;
        Ok(message_view(&sent, my_id))
    }

    /// Joined teams with their channels. A team whose channels cannot be listed is still shown,
    /// without channels, instead of failing the whole list.
    pub async fn teams(&self) -> Result<Vec<TeamView>> {
        let page: Page<Team> =
            self.get(self.url(&["me", "joinedTeams"], Some("$select=id,displayName,description"))?).await?;
        let mut teams: Vec<TeamView> = Vec::with_capacity(page.value.len());
        // Four teams at a time.
        for group in page.value.chunks(4) {
            teams.extend(join_all(group.iter().map(|team| self.team_view(team))).await);
        }
        teams.sort_by_key(|t| t.name.to_lowercase());
        Ok(teams)
    }

    async fn team_view(&self, team: &Team) -> TeamView {
        let channels = match self.url(&["teams", &team.id, "channels"], Some("$select=id,displayName,membershipType")) {
            Ok(url) => self.get::<Page<Channel>>(url).await.map(|p| p.value).unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        TeamView {
            name: team.display_name.clone().unwrap_or_else(|| "Untitled team".into()),
            id: team.id.clone(),
            channels: sorted_channels(channels),
        }
    }

    /// Calendar entries overlapping `[start, end)`, both UTC timestamps, recurring meetings
    /// expanded into single occurrences.
    pub async fn events(&self, start: &str, end: &str) -> Result<Vec<EventView>> {
        if !is_utc_timestamp(start) || !is_utc_timestamp(end) {
            return Err(Error::InvalidId(format!("calendar range {start:?} to {end:?}")));
        }
        let query =
            format!("startDateTime={start}&endDateTime={end}&$top=250&$orderby=start/dateTime&$select={EVENT_FIELDS}");
        let page: Page<Event> = self.get(self.url(&["me", "calendarView"], Some(&query))?).await?;
        Ok(page.value.iter().map(event_view).collect())
    }

    pub async fn my_presence(&self) -> Result<Presence> {
        self.get(self.url(&["me", "presence"], None)?).await
    }

    /// Presence for up to 650 people, keyed by user ID.
    pub async fn presences(&self, user_ids: &[String]) -> Result<Vec<(String, Presence)>> {
        #[derive(Deserialize)]
        struct Item {
            id: String,
            #[serde(flatten)]
            presence: Presence,
        }
        let ids: Vec<&String> = user_ids.iter().filter(|id| crate::auth::is_guid(id)).take(650).collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let url = self.url(&["communications", "getPresencesByUserId"], None)?;
        let page: Page<Item> = self.post(url, &json!({ "ids": ids })).await?;
        Ok(page.value.into_iter().map(|i| (i.id, i.presence)).collect())
    }
}

/// The JSON for a message the user typed: escaped text as HTML, plus the mentions found in it.
fn message_body(text: &str, mentions: &[MentionInput]) -> Result<Value> {
    let text = text.trim();
    if text.is_empty() {
        return Err(Error::Rejected("The message is empty.".into()));
    }
    if text.chars().count() > MAX_MESSAGE_CHARS {
        return Err(Error::Rejected(format!("Messages can be at most {MAX_MESSAGE_CHARS} characters.")));
    }
    let people: Vec<&MentionInput> =
        mentions.iter().filter(|m| is_guid(&m.id) && !m.name.trim().is_empty()).take(MAX_MENTIONS).collect();
    let names: Vec<&str> = people.iter().map(|m| m.name.as_str()).collect();
    let (html, used) = compose_with_mentions(text, &names);
    let mut body = json!({ "body": { "contentType": "html", "content": html } });
    if !used.is_empty() {
        let list: Vec<Value> = used
            .iter()
            .enumerate()
            .map(|(number, &index)| {
                let person = people[index];
                json!({
                    "id": number,
                    "mentionText": person.name.trim(),
                    "mentioned": { "user": {
                        "id": person.id,
                        "displayName": person.name.trim(),
                        "userIdentityType": "aadUser",
                    } },
                })
            })
            .collect();
        body["mentions"] = Value::Array(list);
    }
    Ok(body)
}

fn person_from_user(user: User) -> Person {
    let email = user.mail.or(user.user_principal_name).filter(|e| e.contains('@'));
    let name = user.display_name.filter(|n| !n.trim().is_empty()).or_else(|| email.clone());
    Person { id: user.id, name: name.unwrap_or_else(|| "Unknown".into()), email }
}

fn person_from_member(member: &Member) -> Option<Person> {
    let id = member.user_id.clone().filter(|id| is_guid(id))?;
    let email = member.email.clone().filter(|e| e.contains('@'));
    let name = member.display_name.clone().filter(|n| !n.trim().is_empty()).or_else(|| email.clone())?;
    Some(Person { id, name, email })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchResponse {
    #[serde(default)]
    value: Vec<SearchResult>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchResult {
    #[serde(default)]
    hits_containers: Vec<SearchContainer>,
}

#[derive(Deserialize)]
struct SearchContainer {
    #[serde(default)]
    hits: Vec<SearchHit>,
}

#[derive(Deserialize)]
struct SearchHit {
    #[serde(default)]
    summary: String,
    resource: Option<Value>,
}

/// Search results describe a message loosely, so the fields are read one by one and a hit
/// without an ID is dropped.
fn search_hit_view(hit: SearchHit) -> Option<SearchHitView> {
    let resource = hit.resource?;
    let text = |pointer: &str| resource.pointer(pointer).and_then(Value::as_str).filter(|s| !s.trim().is_empty());
    let conversation = match (text("/chatId"), text("/channelIdentity/teamId"), text("/channelIdentity/channelId")) {
        (Some(chat), _, _) => Some(Conversation::Chat { id: chat.to_string() }),
        (None, Some(team), Some(channel)) => {
            Some(Conversation::Channel { team_id: team.to_string(), channel_id: channel.to_string() })
        }
        _ => None,
    };
    let link = text("/webLink").or_else(|| text("/webUrl")).map(str::to_string);
    Some(SearchHitView {
        message_id: text("/id")?.to_string(),
        created: text("/createdDateTime").unwrap_or_default().to_string(),
        author: text("/from/emailAddress/name")
            .or_else(|| text("/from/user/displayName"))
            .or_else(|| text("/from/emailAddress/address"))
            .unwrap_or("Unknown")
            .to_string(),
        summary: strip_markup(&hit.summary, 240),
        conversation,
        web_url: https_only(link.as_ref()),
    })
}

/// Files, quoted messages, meetings and cards attached to a message.
fn attachment_views(attachments: &[Attachment]) -> Vec<AttachmentView> {
    let named = |a: &Attachment, fallback: &str| {
        a.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| fallback.to_string())
    };
    attachments
        .iter()
        .filter_map(|a| {
            let kind = a.content_type.as_deref().unwrap_or_default();
            match kind {
                "reference" => Some(AttachmentView {
                    kind: "file".into(),
                    name: named(a, "File"),
                    url: https_only(a.content_url.as_ref()),
                    author: None,
                    preview: None,
                }),
                "messageReference" | "forwardedMessageReference" => {
                    let content: Value = serde_json::from_str(a.content.as_deref()?).ok()?;
                    let text = |pointers: [&str; 2]| {
                        pointers.iter().find_map(|p| content.pointer(p).and_then(Value::as_str)).map(str::to_string)
                    };
                    let preview = text(["/messagePreview", "/originalMessageContent"])?;
                    Some(AttachmentView {
                        kind: "quote".into(),
                        name: String::new(),
                        url: None,
                        author: text(["/messageSender/user/displayName", "/originalMessageSender/user/displayName"]),
                        preview: Some(strip_markup(&preview, 280)),
                    })
                }
                "meetingReference" => Some(AttachmentView {
                    kind: "meeting".into(),
                    name: named(a, "Meeting"),
                    url: None,
                    author: None,
                    preview: None,
                }),
                card if card.starts_with("application/vnd.microsoft.card") => Some(AttachmentView {
                    kind: "card".into(),
                    name: named(a, "Card"),
                    url: None,
                    author: None,
                    preview: None,
                }),
                _ => None,
            }
        })
        .collect()
}

/// Makes Graph timestamps comparable as text: `2026-12-18T09:00:00.1Z` and
/// `2026-12-18T09:00:00.1230000Z` both become seven fractional digits without the `Z`.
fn comparable_time(ts: &str) -> String {
    let ts = ts.trim_end_matches('Z');
    let (whole, fraction) = ts.split_once('.').unwrap_or((ts, ""));
    format!("{whole}.{:0<7}", fraction.chars().take(7).collect::<String>())
}

/// Older clients react with names; newer ones with any emoji. Organisation-specific reactions
/// (`custom`) have a picture Teams+ does not load, so they are left out.
fn reaction_emoji(kind: &str) -> String {
    match kind {
        "like" => "👍",
        "heart" => "❤️",
        "laugh" => "😆",
        "surprised" => "😮",
        "sad" => "😢",
        "angry" => "😡",
        other if other.is_ascii() => "",
        other => other,
    }
    .to_string()
}

fn summarize_reactions(reactions: &[Reaction], my_id: &str) -> Vec<ReactionView> {
    let mut views: Vec<ReactionView> = Vec::new();
    for r in reactions {
        let emoji = reaction_emoji(&r.reaction_type);
        if emoji.is_empty() {
            continue;
        }
        let mine = r.user.as_ref().and_then(|u| u.user.as_ref()).and_then(|i| i.id.as_deref()) == Some(my_id);
        match views.iter_mut().find(|v| v.emoji == emoji) {
            Some(v) => {
                v.count += 1;
                v.mine |= mine;
            }
            None => views.push(ReactionView { emoji, count: 1, mine }),
        }
    }
    views
}

fn poisoned() -> Error {
    Error::Store("cache lock poisoned".into())
}

fn retry_after(response: &Response) -> Option<Duration> {
    let value = response.headers().get(reqwest::header::RETRY_AFTER)?.to_str().ok()?;
    value.trim().parse::<u64>().ok().map(Duration::from_secs)
}

async fn graph_error(response: Response) -> Error {
    #[derive(Deserialize)]
    struct Envelope {
        error: Inner,
    }
    #[derive(Deserialize)]
    struct Inner {
        #[serde(default)]
        code: String,
        #[serde(default)]
        message: String,
    }
    let status = response.status().as_u16();
    let text = response.text().await.unwrap_or_default();
    match serde_json::from_str::<Envelope>(&text) {
        Ok(e) => Error::Graph { status, code: e.error.code, message: e.error.message },
        Err(_) => Error::Graph { status, code: "unknown".into(), message: text.chars().take(200).collect() },
    }
}

fn display_name(sender: Option<&Sender>) -> Option<String> {
    let sender = sender?;
    sender
        .user
        .as_ref()
        .or(sender.application.as_ref())
        .and_then(|i| i.display_name.clone())
        .filter(|n| !n.trim().is_empty())
}

fn sender_id(sender: Option<&Sender>) -> Option<&str> {
    sender?.user.as_ref()?.id.as_deref()
}

/// Only `https` links are passed on for joining meetings.
fn https_only(url: Option<&String>) -> Option<String> {
    let url = url?;
    Url::parse(url).ok().filter(|u| u.scheme() == "https").map(|_| url.clone())
}

pub fn chat_title(chat: &Chat, my_id: &str) -> String {
    if let Some(topic) = chat.topic.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        return topic.to_string();
    }
    let others: Vec<&str> = chat
        .members
        .iter()
        .flatten()
        .filter(|m| m.user_id.as_deref() != Some(my_id))
        .filter_map(|m| m.display_name.as_deref())
        .filter(|n| !n.trim().is_empty())
        .collect();
    match others.as_slice() {
        [] if chat.chat_type == "oneOnOne" => "Notes to self".into(),
        [] => "Untitled chat".into(),
        [a] => a.to_string(),
        [a, b] => format!("{a} and {b}"),
        [a, b, c] => format!("{a}, {b} and {c}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} others", rest.len()),
    }
}

pub fn summarize_chat(chat: &Chat, my_id: &str) -> ChatSummary {
    let preview = match &chat.last_message_preview {
        None => String::new(),
        Some(p) if p.is_deleted => "Message deleted".into(),
        Some(p) => {
            let text = plain_text(&p.body, PREVIEW_CHARS);
            let who = if sender_id(p.from.as_ref()) == Some(my_id) {
                Some("You".to_string())
            } else if chat.chat_type != "oneOnOne" {
                display_name(p.from.as_ref()).map(|n| n.split_whitespace().next().unwrap_or(&n).to_string())
            } else {
                None
            };
            match (who, text.is_empty()) {
                (_, true) => String::new(),
                (Some(who), false) => format!("{who}: {text}"),
                (None, false) => text,
            }
        }
    };
    let last_from_me = chat.last_message_preview.as_ref().is_some_and(|p| sender_id(p.from.as_ref()) == Some(my_id));
    let read_up_to = chat.viewpoint.as_ref().and_then(|v| v.last_message_read_date_time.as_deref());
    let unread = match (&chat.last_message_preview, read_up_to) {
        (Some(p), Some(read)) if !last_from_me && !p.is_deleted => {
            p.created_date_time.as_deref().is_some_and(|created| comparable_time(created) > comparable_time(read))
        }
        _ => false,
    };
    let peer = if chat.chat_type == "oneOnOne" {
        chat.members.iter().flatten().find(|m| m.user_id.as_deref().is_some_and(|id| id != my_id))
    } else {
        None
    };
    ChatSummary {
        id: chat.id.clone(),
        title: chat_title(chat, my_id),
        preview,
        last_activity: chat
            .last_message_preview
            .as_ref()
            .and_then(|p| p.created_date_time.clone())
            .or_else(|| chat.last_updated_date_time.clone()),
        kind: chat.chat_type.clone(),
        peer_id: peer.and_then(|m| m.user_id.clone()),
        peer_email: peer.and_then(|m| m.email.clone()).filter(|e| e.contains('@')),
        join_url: https_only(chat.online_meeting_info.as_ref().and_then(|i| i.join_web_url.as_ref())),
        unread,
        last_from_me,
    }
}

pub fn message_view(message: &ChatMessage, my_id: &str) -> MessageView {
    let deleted = message.deleted_date_time.is_some();
    let system = !message.message_type.is_empty() && message.message_type != "message";
    let created = message.created_date_time.clone().unwrap_or_default();
    let mine = sender_id(message.from.as_ref()) == Some(my_id);
    let attachments = if deleted { Vec::new() } else { attachment_views(&message.attachments) };
    // Editing as text is offered only when nothing would be lost: no attachments of any kind.
    let text =
        if mine && !deleted && !system && message.attachments.is_empty() { editable_text(&message.body) } else { None };
    MessageView {
        id: message.id.clone(),
        author: display_name(message.from.as_ref())
            .unwrap_or_else(|| String::from(if system { "System" } else { "Unknown" })),
        mine,
        modified: message.last_modified_date_time.clone().unwrap_or_else(|| created.clone()),
        created,
        html: if deleted { String::new() } else { message_html(&message.body) },
        edited: message.last_edited_date_time.is_some() && !deleted,
        deleted,
        system,
        subject: message.subject.clone().filter(|s| !s.trim().is_empty() && !deleted),
        reactions: if deleted { Vec::new() } else { summarize_reactions(&message.reactions, my_id) },
        replies: {
            let mut replies: Vec<MessageView> =
                message.replies.iter().flatten().map(|r| message_view(r, my_id)).collect();
            replies.sort_by(|a, b| order_key(a).cmp(&order_key(b)));
            replies
        },
        attachments,
        text,
    }
}

/// Graph gives calendar times as `2026-12-18T09:00:00.0000000` plus a zone name. With the
/// default zone (UTC) this becomes `2026-12-18T09:00:00.000Z`, which every web view parses.
/// All-day events keep only the date, as they do not belong to a time zone.
fn calendar_time(t: Option<&DateTimeTimeZone>, all_day: bool) -> String {
    let Some(t) = t else { return String::new() };
    if all_day {
        return t.date_time.chars().take(10).collect();
    }
    let (whole, fraction) = t.date_time.split_once('.').unwrap_or((&t.date_time, ""));
    let millis: String = fraction.chars().filter(char::is_ascii_digit).chain("000".chars()).take(3).collect();
    let utc = t.time_zone.is_empty() || t.time_zone.eq_ignore_ascii_case("UTC");
    format!("{whole}.{millis}{}", if utc { "Z" } else { "" })
}

pub fn event_view(event: &Event) -> EventView {
    let organizer = event
        .organizer
        .as_ref()
        .and_then(|o| o.email_address.as_ref())
        .and_then(|e| e.name.clone().or_else(|| e.address.clone()))
        .unwrap_or_default();
    EventView {
        id: event.id.clone(),
        subject: event.subject.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "(No title)".into()),
        start: calendar_time(event.start.as_ref(), event.is_all_day),
        end: calendar_time(event.end.as_ref(), event.is_all_day),
        all_day: event.is_all_day,
        cancelled: event.is_cancelled,
        show_as: event.show_as.clone().unwrap_or_default(),
        location: event.location.as_ref().and_then(|l| l.display_name.clone()).unwrap_or_default(),
        organizer,
        is_organizer: event.is_organizer,
        join_url: if event.is_online_meeting {
            https_only(event.online_meeting.as_ref().and_then(|m| m.join_url.as_ref()))
        } else {
            None
        },
        response: event.response_status.as_ref().and_then(|r| r.response.clone()).unwrap_or_default(),
    }
}

/// Message IDs are creation times in milliseconds, which sort more reliably than timestamps
/// whose fractional seconds vary in length.
fn order_key(m: &MessageView) -> (u64, &str) {
    (m.id.parse().unwrap_or(u64::MAX), m.created.as_str())
}

fn sorted_channels(channels: Vec<Channel>) -> Vec<ChannelView> {
    let mut views: Vec<ChannelView> = channels
        .into_iter()
        .map(|c| ChannelView { name: c.display_name.unwrap_or_else(|| "Untitled channel".into()), id: c.id })
        .collect();
    views.sort_by_key(|c| (c.name != "General", c.name.to_lowercase()));
    views
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_allowed_in_queries() {
        assert!(is_utc_timestamp("2026-12-18T09:30:00Z"));
        assert!(is_utc_timestamp("2026-12-18T09:30:00.1234567Z"));
        assert!(!is_utc_timestamp("2026-12-18T09:30:00"));
        assert!(!is_utc_timestamp("2026-12-18T09:30:00Z&$top=999"));
        assert!(!is_utc_timestamp("2026-12-18T09:30:00Z or 1 eq 1"));
    }

    #[test]
    fn calendar_times_become_parseable_utc() {
        let t = DateTimeTimeZone { date_time: "2026-12-18T09:00:00.0000000".into(), time_zone: "UTC".into() };
        assert_eq!(calendar_time(Some(&t), false), "2026-12-18T09:00:00.000Z");
        let t = DateTimeTimeZone { date_time: "2026-12-18T09:00:00".into(), time_zone: "UTC".into() };
        assert_eq!(calendar_time(Some(&t), false), "2026-12-18T09:00:00.000Z");
        let t = DateTimeTimeZone { date_time: "2026-12-18T00:00:00.0000000".into(), time_zone: "UTC".into() };
        assert_eq!(calendar_time(Some(&t), true), "2026-12-18");
    }

    #[test]
    fn timestamps_compare_across_precisions() {
        assert!(comparable_time("2026-12-18T09:00:00.2Z") > comparable_time("2026-12-18T09:00:00.1234567Z"));
        assert!(comparable_time("2026-12-18T09:00:01Z") > comparable_time("2026-12-18T09:00:00.999Z"));
        assert_eq!(comparable_time("2026-12-18T09:00:00Z"), comparable_time("2026-12-18T09:00:00.000Z"));
    }

    #[test]
    fn reactions_are_grouped_and_named_types_mapped() {
        let r = |kind: &str, who: &str| Reaction {
            reaction_type: kind.into(),
            user: Some(ReactionUser { user: Some(Identity { id: Some(who.into()), display_name: None }) }),
        };
        let views = summarize_reactions(&[r("like", "a"), r("👍", "me"), r("heart", "b")], "me");
        assert_eq!(views.len(), 2);
        assert_eq!(views[0], ReactionView { emoji: "👍".into(), count: 2, mine: true });
        assert_eq!(views[1], ReactionView { emoji: "❤️".into(), count: 1, mine: false });
    }

    #[test]
    fn custom_and_unknown_named_reactions_are_left_out() {
        let r = |kind: &str| Reaction { reaction_type: kind.into(), user: None };
        let views = summarize_reactions(&[r("custom"), r("💯"), r("")], "me");
        assert_eq!(views, vec![ReactionView { emoji: "💯".into(), count: 1, mine: false }]);
    }

    #[test]
    fn message_body_carries_mentions_that_appear_in_the_text() {
        let ana = MentionInput { id: "aaaaaaaa-0000-0000-0000-000000000002".into(), name: "Ana Silva".into() };
        let rui = MentionInput { id: "aaaaaaaa-0000-0000-0000-000000000003".into(), name: "Rui".into() };
        let forged = MentionInput { id: "not-a-guid".into(), name: "Eve".into() };
        let body = message_body("Hi @Ana Silva and @Eve", &[rui, ana, forged]).unwrap();
        assert_eq!(body["body"]["content"], r#"Hi <at id="0">Ana Silva</at> and @Eve"#);
        assert_eq!(body["mentions"].as_array().unwrap().len(), 1);
        assert_eq!(body["mentions"][0]["id"], 0);
        assert_eq!(body["mentions"][0]["mentionText"], "Ana Silva");
        assert_eq!(body["mentions"][0]["mentioned"]["user"]["id"], "aaaaaaaa-0000-0000-0000-000000000002");
        assert!(message_body("plain", &[]).unwrap().get("mentions").is_none());
        assert!(message_body("   ", &[]).is_err());
    }

    #[test]
    fn attachments_become_files_quotes_and_cards() {
        let a = |kind: &str, name: Option<&str>, url: Option<&str>, content: Option<&str>| Attachment {
            id: Some("1".into()),
            content_type: Some(kind.into()),
            content_url: url.map(Into::into),
            content: content.map(Into::into),
            name: name.map(Into::into),
        };
        let quote = r#"{"messageId":"1","messagePreview":"Testing <b>this</b>","messageSender":{"user":{"displayName":"Alex"}}}"#;
        let views = attachment_views(&[
            a("reference", Some("Plan.docx"), Some("https://contoso.sharepoint.com/Plan.docx"), None),
            a("reference", Some("Bad.docx"), Some("javascript:alert(1)"), None),
            a("messageReference", None, None, Some(quote)),
            a("application/vnd.microsoft.card.adaptive", None, None, Some("{}")),
            a("tabReference", None, None, None),
        ]);
        assert_eq!(views.len(), 4);
        assert_eq!((views[0].kind.as_str(), views[0].name.as_str()), ("file", "Plan.docx"));
        assert_eq!(views[0].url.as_deref(), Some("https://contoso.sharepoint.com/Plan.docx"));
        assert_eq!(views[1].url, None);
        assert_eq!(views[2].kind, "quote");
        assert_eq!(views[2].author.as_deref(), Some("Alex"));
        assert_eq!(views[2].preview.as_deref(), Some("Testing this"));
        assert_eq!(views[3].kind, "card");
    }

    #[test]
    fn search_hits_point_at_their_conversation() {
        let hit = |resource: Value| SearchHit { summary: "<c0>hello</c0> there".into(), resource: Some(resource) };
        let chat = search_hit_view(hit(json!({
            "id": "1700", "createdDateTime": "2026-12-01T10:00:00Z", "chatId": "19:x@thread.v2",
            "channelIdentity": {}, "from": {"emailAddress": {"name": "Ana Silva", "address": "ana@example.com"}},
            "webLink": "https://teams.microsoft.com/l/message/x/1700"
        })))
        .unwrap();
        assert_eq!(chat.conversation, Some(Conversation::Chat { id: "19:x@thread.v2".into() }));
        assert_eq!((chat.author.as_str(), chat.summary.as_str()), ("Ana Silva", "hello there"));
        assert!(chat.web_url.is_some());
        let channel = search_hit_view(hit(json!({
            "id": "1701", "channelIdentity": {"teamId": "t1", "channelId": "19:c@thread.tacv2"}
        })))
        .unwrap();
        assert_eq!(
            channel.conversation,
            Some(Conversation::Channel { team_id: "t1".into(), channel_id: "19:c@thread.tacv2".into() })
        );
        assert!(search_hit_view(hit(json!({ "chatId": "19:x" }))).is_none());
    }

    #[test]
    fn join_links_must_be_https() {
        assert_eq!(
            https_only(Some(&"https://example.com/meet".to_string())).as_deref(),
            Some("https://example.com/meet")
        );
        assert_eq!(https_only(Some(&"javascript:alert(1)".to_string())), None);
        assert_eq!(https_only(Some(&"http://example.com".to_string())), None);
    }
}
