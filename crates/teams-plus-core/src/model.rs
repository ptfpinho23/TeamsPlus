//! Microsoft Graph resources as Teams+ reads them, and the simplified views sent to the interface.

use serde::{Deserialize, Serialize};

/// One page of a Graph collection.
#[derive(Debug, Clone, Deserialize)]
pub struct Page<T> {
    // Written as a path: a bare `default` would make serde demand `T: Default`.
    #[serde(default = "Vec::new")]
    pub value: Vec<T>,
    #[serde(rename = "@odata.nextLink")]
    pub next_link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Me {
    pub id: String,
    pub display_name: Option<String>,
    pub mail: Option<String>,
    pub user_principal_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub id: Option<String>,
    pub display_name: Option<String>,
}

/// The `from` field of a message: a person or an app (bot).
#[derive(Debug, Clone, Deserialize)]
pub struct Sender {
    pub user: Option<Identity>,
    pub application: Option<Identity>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemBody {
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub content: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: String,
    #[serde(default)]
    pub message_type: String,
    pub created_date_time: Option<String>,
    pub last_modified_date_time: Option<String>,
    pub last_edited_date_time: Option<String>,
    pub deleted_date_time: Option<String>,
    pub from: Option<Sender>,
    #[serde(default)]
    pub body: ItemBody,
    /// Channel posts can have a subject line.
    pub subject: Option<String>,
    #[serde(default)]
    pub reactions: Vec<Reaction>,
    /// Present on channel posts when listed with `$expand=replies`.
    pub replies: Option<Vec<ChatMessage>>,
    /// Files, quoted messages and cards. Each is anchored in the body by an `<attachment>` tag.
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: Option<String>,
    /// `reference` for a file, `messageReference` for a quoted message, a card type, and others.
    pub content_type: Option<String>,
    pub content_url: Option<String>,
    /// For quotes and cards: a JSON document as text.
    pub content: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reaction {
    #[serde(default)]
    pub reaction_type: String,
    pub user: Option<ReactionUser>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReactionUser {
    pub user: Option<Identity>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Viewpoint {
    pub last_message_read_date_time: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessagePreview {
    pub created_date_time: Option<String>,
    pub from: Option<Sender>,
    #[serde(default)]
    pub body: ItemBody,
    #[serde(default)]
    pub is_deleted: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub display_name: Option<String>,
    pub user_id: Option<String>,
    pub email: Option<String>,
    pub tenant_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnlineMeetingInfo {
    pub join_web_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chat {
    pub id: String,
    pub topic: Option<String>,
    #[serde(default)]
    pub chat_type: String,
    pub last_updated_date_time: Option<String>,
    pub members: Option<Vec<Member>>,
    pub last_message_preview: Option<MessagePreview>,
    pub online_meeting_info: Option<OnlineMeetingInfo>,
    /// What the signed-in user has read; only returned for delegated calls.
    pub viewpoint: Option<Viewpoint>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Team {
    pub id: String,
    pub display_name: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    pub id: String,
    pub display_name: Option<String>,
    pub membership_type: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Presence {
    #[serde(default)]
    pub availability: String,
    #[serde(default)]
    pub activity: String,
}

/// Where a message is read from or sent to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Conversation {
    Chat {
        id: String,
    },
    #[serde(rename_all = "camelCase")]
    Channel {
        team_id: String,
        channel_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSummary {
    pub id: String,
    pub title: String,
    pub preview: String,
    pub last_activity: Option<String>,
    pub kind: String,
    /// The other person in a one-to-one chat, for presence and calls.
    pub peer_id: Option<String>,
    pub peer_email: Option<String>,
    /// For meeting chats: the meeting's join link.
    pub join_url: Option<String>,
    /// The last message is newer than what the user has read, and not their own.
    pub unread: bool,
    pub last_from_me: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageView {
    pub id: String,
    pub author: String,
    pub mine: bool,
    pub created: String,
    /// Last change of any kind (edit, deletion, reaction); the next poll asks only for newer ones.
    pub modified: String,
    /// Sanitised HTML, safe to insert into the page.
    pub html: String,
    pub edited: bool,
    pub deleted: bool,
    pub system: bool,
    pub subject: Option<String>,
    pub reactions: Vec<ReactionView>,
    /// Replies to a channel post, oldest first. Always empty for chat messages.
    pub replies: Vec<MessageView>,
    pub attachments: Vec<AttachmentView>,
    /// The message as plain text, when it is the user's own and simple enough to edit as text
    /// without losing anything (no formatting, pictures, mentions or attachments).
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentView {
    /// `file`, `quote`, `meeting` or `card`.
    pub kind: String,
    pub name: String,
    /// Where a file opens (an `https` address), if it has one.
    pub url: Option<String>,
    /// For quotes: who wrote the quoted message, and its start.
    pub author: Option<String>,
    pub preview: Option<String>,
}

/// A person, for search results and member lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Person {
    pub id: String,
    pub name: String,
    pub email: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: String,
    pub display_name: Option<String>,
    pub mail: Option<String>,
    pub user_principal_name: Option<String>,
}

/// Someone mentioned in a message being sent: the text must contain `@` followed by `name`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MentionInput {
    pub id: String,
    pub name: String,
}

/// One message found by a search.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHitView {
    pub message_id: String,
    pub created: String,
    pub author: String,
    /// Plain text around the match.
    pub summary: String,
    /// Where the message is, when the search result says so.
    pub conversation: Option<Conversation>,
    /// The message in Teams on the web.
    pub web_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionView {
    pub emoji: String,
    pub count: u32,
    pub mine: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelView {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamView {
    pub id: String,
    pub name: String,
    pub channels: Vec<ChannelView>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DateTimeTimeZone {
    pub date_time: String,
    #[serde(default)]
    pub time_zone: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Location {
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailAddress {
    pub name: Option<String>,
    pub address: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Recipient {
    pub email_address: Option<EmailAddress>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnlineMeeting {
    pub join_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseStatus {
    pub response: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub id: String,
    pub subject: Option<String>,
    pub start: Option<DateTimeTimeZone>,
    pub end: Option<DateTimeTimeZone>,
    #[serde(default)]
    pub is_all_day: bool,
    #[serde(default)]
    pub is_cancelled: bool,
    #[serde(default)]
    pub is_organizer: bool,
    pub show_as: Option<String>,
    pub location: Option<Location>,
    pub organizer: Option<Recipient>,
    #[serde(default)]
    pub is_online_meeting: bool,
    pub online_meeting: Option<OnlineMeeting>,
    pub response_status: Option<ResponseStatus>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventView {
    pub id: String,
    pub subject: String,
    /// UTC with a `Z` suffix, or a plain `YYYY-MM-DD` date for all-day events.
    pub start: String,
    pub end: String,
    pub all_day: bool,
    pub cancelled: bool,
    pub show_as: String,
    pub location: String,
    pub organizer: String,
    pub is_organizer: bool,
    pub join_url: Option<String>,
    pub response: String,
}

/// Traffic to Microsoft Graph since the app started.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub requests: u64,
    pub bytes: u64,
}
