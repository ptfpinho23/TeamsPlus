//! Graph client against a local mock server: authorisation headers, retries, token renewal.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use serde_json::json;
use teams_plus_core::{
    auth::{AuthConfig, Session, Tokens},
    graph::GraphClient,
    model::{Conversation, MentionInput},
    store::{MemoryStore, TokenStore},
    Error,
};
use url::Url;
use wiremock::{
    matchers::{body_json, body_string_contains, header, method, path, query_param},
    Mock, MockServer, ResponseTemplate,
};

const CLIENT: &str = "11111111-2222-3333-4444-555555555555";
const ME: &str = "aaaaaaaa-0000-0000-0000-000000000001";
const ANA: &str = "aaaaaaaa-0000-0000-0000-000000000002";
const STORE_KEY: &str = "refresh-token:organizations:11111111-2222-3333-4444-555555555555";

async fn client(server: &MockServer, access: &str, expires_in: Duration) -> (GraphClient, Arc<MemoryStore>) {
    let mut cfg = AuthConfig::new(CLIENT, "organizations").unwrap();
    cfg.authority = Url::parse(&format!("{}/", server.uri())).unwrap();
    let store = Arc::new(MemoryStore::default());
    let http = reqwest::Client::new();
    let session = Arc::new(Session::new(cfg, http.clone(), store.clone()));
    session
        .restore(Tokens {
            access_token: access.into(),
            refresh_token: Some("r1".into()),
            expires_at: Instant::now() + expires_in,
            tenant_id: None,
        })
        .await;
    let base = Url::parse(&format!("{}/v1.0/", server.uri())).unwrap();
    (GraphClient::with_base(http, session, base), store)
}

#[tokio::test]
async fn chats_are_summarised_with_bearer_token() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/chats"))
        .and(header("authorization", "Bearer at1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "value": [
                {
                    "id": "19:one@unq.gbl.spaces", "topic": null, "chatType": "oneOnOne",
                    "members": [
                        {"displayName": "Me Myself", "userId": ME},
                        {"displayName": "Ana Silva", "userId": ANA}
                    ],
                    "lastMessagePreview": {
                        "createdDateTime": "2026-12-01T10:00:00Z", "isDeleted": false,
                        "from": {"user": {"id": ME, "displayName": "Me Myself"}},
                        "body": {"contentType": "html", "content": "<p>See you &amp; bye</p>"}
                    }
                },
                {
                    "id": "19:group@thread.v2", "topic": "  Launch  ", "chatType": "group",
                    "members": [], "lastMessagePreview": null
                }
            ]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (graph, _) = client(&server, "at1", Duration::from_secs(3600)).await;
    let chats = graph.chats(ME).await.unwrap();
    assert_eq!(chats.len(), 2);
    assert_eq!(chats[0].title, "Ana Silva");
    assert_eq!(chats[0].preview, "You: See you & bye");
    assert_eq!(chats[0].peer_id.as_deref(), Some(ANA));
    assert_eq!(chats[1].title, "Launch");
    assert_eq!(chats[1].peer_id, None);
}

#[tokio::test]
async fn waits_and_retries_after_429() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": ME, "displayName": "Me"})))
        .with_priority(2)
        .mount(&server)
        .await;

    let (graph, _) = client(&server, "at1", Duration::from_secs(3600)).await;
    assert_eq!(graph.me().await.unwrap().id, ME);
}

#[tokio::test]
async fn renews_token_after_401_and_saves_rotated_refresh_token() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me"))
        .and(header("authorization", "Bearer old"))
        .respond_with(
            ResponseTemplate::new(401)
                .set_body_json(json!({"error": {"code": "InvalidAuthenticationToken", "message": "expired"}})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me"))
        .and(header("authorization", "Bearer new"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": ME})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/organizations/oauth2/v2.0/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains("refresh_token=r1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "new", "refresh_token": "r2", "expires_in": 3600
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (graph, store) = client(&server, "old", Duration::from_secs(3600)).await;
    assert_eq!(graph.me().await.unwrap().id, ME);
    assert_eq!(store.load(STORE_KEY).unwrap().as_deref(), Some("r2"));
}

#[tokio::test]
async fn expired_refresh_token_signs_out() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/organizations/oauth2/v2.0/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_grant",
            "error_description": "AADSTS70043: The refresh token has expired.\r\nTrace ID: x",
            "error_codes": [70043]
        })))
        .mount(&server)
        .await;

    // The access token is already inside the renewal margin, so the first call renews.
    let (graph, store) = client(&server, "old", Duration::from_secs(10)).await;
    store.save(STORE_KEY, "r1").unwrap();
    assert!(matches!(graph.me().await, Err(Error::SessionExpired)));
    assert_eq!(store.load(STORE_KEY).unwrap(), None);
    assert!(!graph.session().is_signed_in().await.unwrap());
}

#[tokio::test]
async fn sends_escaped_html_and_never_repeats_a_failed_send() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1.0/chats/19:abc@thread.v2/messages"))
        .and(body_string_contains("a &lt;b&gt; c<br>d"))
        .respond_with(ResponseTemplate::new(503))
        .expect(1)
        .mount(&server)
        .await;

    let (graph, _) = client(&server, "at1", Duration::from_secs(3600)).await;
    let conversation = Conversation::Chat { id: "19:abc@thread.v2".into() };
    let err = graph.send_message(&conversation, "a <b> c\nd", None, &[], ME).await.unwrap_err();
    assert!(matches!(err, Error::Graph { status: 503, .. }), "{err}");
}

#[tokio::test]
async fn messages_come_back_oldest_first_and_sanitised() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/teams/t1/channels/19:c@thread.tacv2/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "value": [
                {"id": "1700000000200", "messageType": "message", "createdDateTime": "2026-12-01T10:00:02Z",
                 "from": {"user": {"id": ANA, "displayName": "Ana"}},
                 "body": {"contentType": "html", "content": "<img src=x onerror=alert(1)>hi"}},
                {"id": "1700000000100", "messageType": "message", "createdDateTime": "2026-12-01T10:00:01Z",
                 "from": {"user": {"id": ME, "displayName": "Me"}},
                 "body": {"contentType": "text", "content": "first"}},
                {"id": "1700000000300", "messageType": "systemEventMessage", "createdDateTime": "2026-12-01T10:00:03Z",
                 "from": null, "body": {"contentType": "html", "content": "<systemEventMessage/>"}}
            ]
        })))
        .mount(&server)
        .await;

    let (graph, _) = client(&server, "at1", Duration::from_secs(3600)).await;
    let conversation = Conversation::Channel { team_id: "t1".into(), channel_id: "19:c@thread.tacv2".into() };
    let messages = graph.messages(&conversation, None, ME).await.unwrap();
    let ids: Vec<&str> = messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["1700000000100", "1700000000200", "1700000000300"]);
    assert!(messages[0].mine);
    assert!(!messages[1].html.contains("onerror"));
    assert!(messages[2].system);
    assert_eq!(messages[2].author, "System");
}

#[tokio::test]
async fn identifiers_cannot_escape_their_path_segment() {
    let server = MockServer::start().await;
    let (graph, _) = client(&server, "at1", Duration::from_secs(3600)).await;
    for bad in ["", "..", "."] {
        let conversation = Conversation::Chat { id: bad.into() };
        assert!(matches!(graph.messages(&conversation, None, ME).await, Err(Error::InvalidId(_))), "{bad:?}");
    }
    // A slash or query in an ID is encoded, so it stays inside the one segment.
    Mock::given(method("GET"))
        .and(path("/v1.0/chats/a%2F..%2Fme%3Fx=1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": []})))
        .expect(1)
        .mount(&server)
        .await;
    let conversation = Conversation::Chat { id: "a/../me?x=1".into() };
    assert!(graph.messages(&conversation, None, ME).await.unwrap().is_empty());
}

#[tokio::test]
async fn chat_list_reuses_cached_members_until_a_new_chat_appears() {
    let server = MockServer::start().await;
    let chat = |id: &str| {
        json!({
            "id": id, "topic": null, "chatType": "oneOnOne",
            "members": [{"displayName": "Ana Silva", "userId": ANA, "email": "ana@example.com"}],
            "lastMessagePreview": null
        })
    };
    let light = |ids: &[&str]| {
        let value: Vec<_> =
            ids.iter().map(|id| json!({"id": id, "chatType": "oneOnOne", "lastMessagePreview": null})).collect();
        json!({ "value": value })
    };
    Mock::given(method("GET"))
        .and(path("/v1.0/me/chats"))
        .and(query_param("$expand", "members,lastMessagePreview"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [chat("c1")]})))
        .up_to_n_times(1)
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/chats"))
        .and(query_param("$expand", "lastMessagePreview"))
        .respond_with(ResponseTemplate::new(200).set_body_json(light(&["c1"])))
        .up_to_n_times(1)
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;

    let (graph, _) = client(&server, "at1", Duration::from_secs(3600)).await;
    // First call: no cache, one request with members.
    let first = graph.chats(ME).await.unwrap();
    assert_eq!(first[0].title, "Ana Silva");
    assert_eq!(first[0].peer_email.as_deref(), Some("ana@example.com"));
    // Second call: one light request; names come from the cache.
    let second = graph.chats(ME).await.unwrap();
    assert_eq!(second[0].title, "Ana Silva");
    assert_eq!(graph.stats().requests, 2);

    // A chat the cache has never seen: the light list is followed by a full one.
    Mock::given(method("GET"))
        .and(path("/v1.0/me/chats"))
        .and(query_param("$expand", "lastMessagePreview"))
        .respond_with(ResponseTemplate::new(200).set_body_json(light(&["c2", "c1"])))
        .with_priority(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/chats"))
        .and(query_param("$expand", "members,lastMessagePreview"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [chat("c2"), chat("c1")]})))
        .with_priority(2)
        .mount(&server)
        .await;
    let third = graph.chats(ME).await.unwrap();
    assert_eq!(third.len(), 2);
    assert_eq!(graph.stats().requests, 4);
}

#[tokio::test]
async fn open_chat_polls_only_for_changes() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/chats/19:abc@thread.v2/messages"))
        .and(query_param("$filter", "lastModifiedDateTime gt 2026-12-18T09:00:00.123Z"))
        .and(query_param("$orderby", "lastModifiedDateTime desc"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": []})))
        .expect(1)
        .mount(&server)
        .await;

    let (graph, _) = client(&server, "at1", Duration::from_secs(3600)).await;
    let conversation = Conversation::Chat { id: "19:abc@thread.v2".into() };
    let changes = graph.messages(&conversation, Some("2026-12-18T09:00:00.123Z"), ME).await.unwrap();
    assert!(changes.is_empty());
    // Anything that is not a plain UTC timestamp never reaches the query.
    let err = graph.messages(&conversation, Some("2026-12-18T09:00:00Z&$top=999"), ME).await.unwrap_err();
    assert!(matches!(err, Error::InvalidId(_)));
}

#[tokio::test]
async fn refused_filter_falls_back_to_the_plain_list() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/chats/c1/messages"))
        .and(query_param("$orderby", "lastModifiedDateTime desc"))
        .respond_with(
            ResponseTemplate::new(400).set_body_json(json!({"error": {"code": "BadRequest", "message": "no"}})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/chats/c1/messages"))
        .and(query_param("$orderby", "createdDateTime desc"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [
            {"id": "1", "messageType": "message", "createdDateTime": "2026-12-18T09:00:00Z",
             "lastModifiedDateTime": "2026-12-18T09:05:00Z",
             "from": {"user": {"id": ANA, "displayName": "Ana"}}, "body": {"contentType": "text", "content": "hi"}}
        ]})))
        .mount(&server)
        .await;

    let (graph, _) = client(&server, "at1", Duration::from_secs(3600)).await;
    let conversation = Conversation::Chat { id: "c1".into() };
    let messages = graph.messages(&conversation, Some("2026-12-18T08:00:00Z"), ME).await.unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].modified, "2026-12-18T09:05:00Z");
}

#[tokio::test]
async fn calendar_week_is_one_request_with_utc_times() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/calendarView"))
        .and(query_param("startDateTime", "2026-12-14T00:00:00Z"))
        .and(query_param("endDateTime", "2026-12-21T00:00:00Z"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [
            {"id": "e1", "subject": "Planning", "isAllDay": false, "isCancelled": false, "showAs": "busy",
             "start": {"dateTime": "2026-12-18T09:00:00.0000000", "timeZone": "UTC"},
             "end": {"dateTime": "2026-12-18T09:30:00.0000000", "timeZone": "UTC"},
             "location": {"displayName": "Room 2"},
             "organizer": {"emailAddress": {"name": "Ana Silva", "address": "ana@example.com"}},
             "isOnlineMeeting": true, "onlineMeeting": {"joinUrl": "https://example.com/join/1"},
             "responseStatus": {"response": "accepted"}},
            {"id": "e2", "subject": "", "isAllDay": true,
             "start": {"dateTime": "2026-12-19T00:00:00.0000000", "timeZone": "UTC"},
             "end": {"dateTime": "2026-12-20T00:00:00.0000000", "timeZone": "UTC"},
             "isOnlineMeeting": true, "onlineMeeting": {"joinUrl": "javascript:alert(1)"}}
        ]})))
        .expect(1)
        .mount(&server)
        .await;

    let (graph, _) = client(&server, "at1", Duration::from_secs(3600)).await;
    let events = graph.events("2026-12-14T00:00:00Z", "2026-12-21T00:00:00Z").await.unwrap();
    assert_eq!(events[0].start, "2026-12-18T09:00:00.000Z");
    assert_eq!(events[0].join_url.as_deref(), Some("https://example.com/join/1"));
    assert_eq!(events[0].organizer, "Ana Silva");
    assert_eq!(events[1].subject, "(No title)");
    assert_eq!(events[1].start, "2026-12-19");
    assert_eq!(events[1].join_url, None);
    assert!(graph.events("2026-12-14", "2026-12-21T00:00:00Z").await.is_err());
}

#[tokio::test]
async fn unread_follows_the_read_marker_and_reactions_post_to_the_right_place() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/me/chats"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [
            {"id": "c1", "chatType": "oneOnOne",
             "members": [{"displayName": "Me", "userId": ME, "tenantId": "tid-1"}, {"displayName": "Ana", "userId": ANA}],
             "viewpoint": {"lastMessageReadDateTime": "2026-12-18T09:00:00.1Z"},
             "lastMessagePreview": {"createdDateTime": "2026-12-18T09:00:00.15Z", "isDeleted": false,
                "from": {"user": {"id": ANA}}, "body": {"contentType": "text", "content": "new"}}},
            {"id": "c2", "chatType": "oneOnOne", "members": [],
             "viewpoint": {"lastMessageReadDateTime": "2026-12-18T10:00:00Z"},
             "lastMessagePreview": {"createdDateTime": "2026-12-18T09:00:00Z", "isDeleted": false,
                "from": {"user": {"id": ANA}}, "body": {"contentType": "text", "content": "old"}}}
        ]})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1.0/chats/c1/markChatReadForUser"))
        .and(body_string_contains("tid-1"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1.0/teams/t1/channels/ch1/messages/p1/replies/r1/setReaction"))
        .and(body_string_contains("👍"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let (graph, _) = client(&server, "at1", Duration::from_secs(3600)).await;
    let chats = graph.chats(ME).await.unwrap();
    assert!(chats[0].unread);
    assert!(!chats[1].unread);
    graph.mark_read("c1", ME).await.unwrap();

    let channel = Conversation::Channel { team_id: "t1".into(), channel_id: "ch1".into() };
    graph.set_reaction(&channel, Some("p1"), "r1", "👍", true).await.unwrap();
    assert!(graph.set_reaction(&channel, None, "p1", "like", true).await.is_err());
}

#[tokio::test]
async fn channel_posts_bring_their_replies() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/teams/t1/channels/ch1/messages"))
        .and(query_param("$expand", "replies"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"value": [
            {"id": "100", "messageType": "message", "subject": "Release 0.5", "createdDateTime": "2026-12-18T09:00:00Z",
             "from": {"user": {"id": ANA, "displayName": "Ana"}}, "body": {"contentType": "text", "content": "post"},
             "reactions": [{"reactionType": "like", "user": {"user": {"id": ME}}}],
             "replies": [
                {"id": "102", "messageType": "message", "createdDateTime": "2026-12-18T09:02:00Z",
                 "from": {"user": {"id": ME, "displayName": "Me"}}, "body": {"contentType": "text", "content": "second"}},
                {"id": "101", "messageType": "message", "createdDateTime": "2026-12-18T09:01:00Z",
                 "from": {"user": {"id": ANA, "displayName": "Ana"}}, "body": {"contentType": "text", "content": "first"}}
             ]}
        ]})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1.0/teams/t1/channels/ch1/messages/100/replies"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!(
            {"id": "103", "messageType": "message", "createdDateTime": "2026-12-18T09:03:00Z",
             "from": {"user": {"id": ME, "displayName": "Me"}}, "body": {"contentType": "html", "content": "ok"}})))
        .expect(1)
        .mount(&server)
        .await;

    let (graph, _) = client(&server, "at1", Duration::from_secs(3600)).await;
    let channel = Conversation::Channel { team_id: "t1".into(), channel_id: "ch1".into() };
    let posts = graph.messages(&channel, None, ME).await.unwrap();
    assert_eq!(posts[0].subject.as_deref(), Some("Release 0.5"));
    assert_eq!(posts[0].reactions[0].emoji, "👍");
    assert!(posts[0].reactions[0].mine);
    let reply_ids: Vec<&str> = posts[0].replies.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(reply_ids, ["101", "102"]);
    let sent = graph.send_message(&channel, "ok", Some("100"), &[], ME).await.unwrap();
    assert_eq!(sent.id, "103");
    let chat = Conversation::Chat { id: "c1".into() };
    assert!(graph.send_message(&chat, "x", Some("100"), &[], ME).await.is_err());
}

#[tokio::test]
async fn pictures_are_fetched_by_id_from_the_message_they_belong_to() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/chats/c1/messages/m1/hostedContents/aWQ9eF8w/$value"))
        .and(header("authorization", "Bearer at1"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![0x89, b'P', b'N', b'G']))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/teams/t1/channels/ch1/messages/p1/replies/r1/hostedContents/abc/$value"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1, 2, 3]))
        .expect(1)
        .mount(&server)
        .await;

    let (graph, _) = client(&server, "at1", Duration::from_secs(3600)).await;
    let chat = Conversation::Chat { id: "c1".into() };
    assert_eq!(graph.hosted_image(&chat, None, "m1", "aWQ9eF8w").await.unwrap(), [0x89, b'P', b'N', b'G']);
    let channel = Conversation::Channel { team_id: "t1".into(), channel_id: "ch1".into() };
    assert_eq!(graph.hosted_image(&channel, Some("p1"), "r1", "abc").await.unwrap(), [1, 2, 3]);
    // An ID that could change the path never reaches the network.
    assert!(matches!(graph.hosted_image(&chat, None, "m1", "../../me").await, Err(Error::InvalidId(_))));
}

#[tokio::test]
async fn editing_and_deleting_use_the_documented_addresses() {
    let server = MockServer::start().await;
    Mock::given(method("PATCH"))
        .and(path("/v1.0/chats/c1/messages/m1"))
        .and(body_json(json!({ "body": { "contentType": "html", "content": "new &amp; improved" } })))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/v1.0/teams/t1/channels/ch1/messages/p1/replies/r1"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/v1.0/users/{ME}/chats/c1/messages/m1/softDelete")))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1.0/teams/t1/channels/ch1/messages/p1/softDelete"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let (graph, _) = client(&server, "at1", Duration::from_secs(3600)).await;
    let chat = Conversation::Chat { id: "c1".into() };
    let channel = Conversation::Channel { team_id: "t1".into(), channel_id: "ch1".into() };
    graph.edit_message(&chat, None, "m1", "new & improved", &[]).await.unwrap();
    graph.edit_message(&channel, Some("p1"), "r1", "reply", &[]).await.unwrap();
    assert!(graph.edit_message(&chat, None, "m1", "  ", &[]).await.is_err());
    graph.delete_message(&chat, None, "m1", ME).await.unwrap();
    graph.delete_message(&channel, None, "p1", ME).await.unwrap();
}

#[tokio::test]
async fn mentions_are_sent_with_the_message() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1.0/chats/c1/messages"))
        .and(body_json(json!({
            "body": { "contentType": "html", "content": "Thanks <at id=\"0\">Ana Silva</at>!" },
            "mentions": [{
                "id": 0, "mentionText": "Ana Silva",
                "mentioned": { "user": { "id": ANA, "displayName": "Ana Silva", "userIdentityType": "aadUser" } }
            }]
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "id": "1700000000001", "messageType": "message",
            "from": {"user": {"id": ME, "displayName": "Me"}},
            "body": {"contentType": "html", "content": "Thanks <at id=\"0\">Ana Silva</at>!"}
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (graph, _) = client(&server, "at1", Duration::from_secs(3600)).await;
    let chat = Conversation::Chat { id: "c1".into() };
    let ana = MentionInput { id: ANA.into(), name: "Ana Silva".into() };
    let sent = graph.send_message(&chat, "Thanks @Ana Silva!", None, &[ana], ME).await.unwrap();
    assert!(sent.html.contains(r#"<span class="mention">Ana Silva</span>"#), "{}", sent.html);
    // A message with a mention is not offered for editing as plain text.
    assert_eq!(sent.text, None);
}

#[tokio::test]
async fn people_search_and_new_chats() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/users"))
        .and(header("ConsistencyLevel", "eventual"))
        .and(query_param("$search", "\"displayName:ana s\" OR \"mail:ana s\" OR \"userPrincipalName:ana s\""))
        .and(query_param("$count", "true"))
        .and(query_param("$top", "8"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "value": [
            { "id": ANA, "displayName": "Ana Silva", "mail": "ana@example.com", "userPrincipalName": "ana@example.com" },
            { "id": "not-a-guid", "displayName": "Odd" }
        ] })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1.0/chats"))
        .and(body_json(json!({
            "chatType": "oneOnOne",
            "members": [
                { "@odata.type": "#microsoft.graph.aadUserConversationMember", "roles": ["owner"],
                  "user@odata.bind": format!("https://graph.microsoft.com/v1.0/users('{ME}')") },
                { "@odata.type": "#microsoft.graph.aadUserConversationMember", "roles": ["owner"],
                  "user@odata.bind": format!("https://graph.microsoft.com/v1.0/users('{ANA}')") }
            ]
        })))
        .respond_with(
            ResponseTemplate::new(201).set_body_json(json!({ "id": "19:new@unq.gbl.spaces", "chatType": "oneOnOne" })),
        )
        .expect(1)
        .mount(&server)
        .await;

    let (graph, _) = client(&server, "at1", Duration::from_secs(3600)).await;
    // Characters that could end the search phrase are dropped before the request.
    let people = graph.search_people(" ana\" s& ").await.unwrap();
    assert_eq!(people.len(), 1);
    assert_eq!((people[0].id.as_str(), people[0].name.as_str()), (ANA, "Ana Silva"));
    assert!(graph.search_people("a").await.unwrap().is_empty());

    let id = graph.create_chat(ME, &[ANA.to_string(), ME.to_string(), ANA.to_string()], Some("ignored")).await.unwrap();
    assert_eq!(id, "19:new@unq.gbl.spaces");
    assert!(graph.create_chat(ME, &[], None).await.is_err());
    assert!(graph.create_chat(ME, &["x') or 1 eq 1".to_string()], None).await.is_err());
}

#[tokio::test]
async fn message_search_history_and_status() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1.0/search/query"))
        .and(body_json(json!({ "requests": [{
            "entityTypes": ["chatMessage"], "query": { "queryString": "budget" }, "from": 0, "size": 25
        }] })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "value": [{ "hitsContainers": [{
            "total": 1, "moreResultsAvailable": false,
            "hits": [{ "hitId": "h1", "rank": 1, "summary": "the <c0>budget</c0> line",
                "resource": { "id": "1700", "createdDateTime": "2026-12-01T10:00:00Z", "chatId": "c1",
                    "from": { "emailAddress": { "name": "Ana Silva" } } } }]
        }] }] })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1.0/search/query"))
        .and(body_string_contains("IsMentioned:true"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "value": [{ "hitsContainers": [] }] })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/chats/c1/messages"))
        .and(query_param("$filter", "createdDateTime lt 2026-12-01T10:00:00.000Z"))
        .and(query_param("$orderby", "createdDateTime desc"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "value": [
            { "id": "1690", "messageType": "message", "createdDateTime": "2026-11-30T10:00:00Z",
              "from": {"user": {"id": ME, "displayName": "Me"}}, "body": {"contentType": "html", "content": "<p>older</p>"} }
        ] })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/v1.0/users/{ME}/presence/setUserPreferredPresence")))
        .and(body_json(json!({ "availability": "Offline", "activity": "OffWork" })))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/v1.0/users/{ME}/presence/clearUserPreferredPresence")))
        .and(body_json(json!({})))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/v1.0/users/{ME}/presence/setPresence")))
        .and(body_json(json!({
            "sessionId": CLIENT, "availability": "Busy", "activity": "InACall", "expirationDuration": "PT5M"
        })))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;

    let (graph, _) = client(&server, "at1", Duration::from_secs(3600)).await;
    let hits = graph.search_messages(" budget ", false).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].summary, "the budget line");
    assert_eq!(hits[0].conversation, Some(Conversation::Chat { id: "c1".into() }));
    assert!(graph.search_messages("ignored", true).await.unwrap().is_empty());
    assert!(graph.search_messages("  ", false).await.unwrap().is_empty());

    let earlier = graph.earlier_messages("c1", "2026-12-01T10:00:00.000Z", ME).await.unwrap();
    assert_eq!(earlier.len(), 1);
    // The user's own plain message can be edited as text.
    assert_eq!(earlier[0].text.as_deref(), Some("older"));
    assert!(graph.earlier_messages("c1", "yesterday", ME).await.is_err());

    graph.set_status(ME, Some("Offline")).await.unwrap();
    graph.set_status(ME, None).await.unwrap();
    assert!(graph.set_status(ME, Some("Invisible")).await.is_err());
    graph.presence_session(ME, CLIENT, true).await.unwrap();
}

#[tokio::test]
async fn marking_read_uses_the_tenant_from_sign_in_when_members_lack_it() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1.0/chats/c1/markChatReadForUser"))
        .and(body_json(json!({ "user": { "id": ME, "tenantId": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee" } })))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let (graph, _) = client(&server, "at1", Duration::from_secs(3600)).await;
    // No tenant known yet: nothing is sent, and nothing fails.
    graph.mark_read("c1", ME).await.unwrap();
    graph
        .session()
        .restore(Tokens {
            access_token: "at1".into(),
            refresh_token: Some("r1".into()),
            expires_at: Instant::now() + Duration::from_secs(3600),
            tenant_id: Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into()),
        })
        .await;
    graph.mark_read("c1", ME).await.unwrap();
}
