//! Turns message bodies from Microsoft Graph into HTML that is safe to put in the page.
//!
//! Message content is written by other people, so it is untrusted. Everything goes through
//! `ammonia` with a short allow-list, after Teams-specific tags (mentions, emoji, inline images,
//! attachment markers) are rewritten. The sanitiser always runs last.

use std::{
    collections::{HashMap, HashSet},
    sync::OnceLock,
};

use ammonia::{Builder, UrlRelative};
use regex::Regex;

use crate::model::ItemBody;

const ALLOWED_TAGS: &[&str] = &[
    "a",
    "b",
    "blockquote",
    "br",
    "code",
    "del",
    "div",
    "em",
    "h1",
    "h2",
    "h3",
    "h4",
    "hr",
    "i",
    "img",
    "ins",
    "li",
    "ol",
    "p",
    "pre",
    "s",
    "span",
    "strike",
    "strong",
    "sub",
    "sup",
    "table",
    "tbody",
    "td",
    "th",
    "thead",
    "tr",
    "u",
    "ul",
];

/// Pictures pasted into a message are stored by Microsoft Graph ("hosted content") and need the
/// user's token to download. Only those are shown; pictures from anywhere else are not loaded.
const GRAPH_HOST: &str = "graph.microsoft.com";
const MAX_IMAGE_SIDE: u32 = 4096;

fn cleaner() -> Builder<'static> {
    let mut builder = Builder::default();
    builder
        .tags(ALLOWED_TAGS.iter().copied().collect())
        .clean_content_tags(HashSet::from(["script", "style", "template", "iframe", "object", "noscript"]))
        .generic_attributes(HashSet::new())
        .tag_attributes(HashMap::from([
            ("a", HashSet::from(["href"])),
            // An image never has a `src` here: the page loads it through Teams+ by its ID.
            ("img", HashSet::from(["data-hosted", "width", "height", "alt"])),
            ("td", HashSet::from(["colspan", "rowspan"])),
            ("th", HashSet::from(["colspan", "rowspan"])),
        ]))
        .allowed_classes(HashMap::from([("span", HashSet::from(["mention"])), ("img", HashSet::from(["hosted"]))]))
        .url_schemes(HashSet::from(["http", "https", "mailto"]))
        .url_relative(UrlRelative::Deny)
        .link_rel(Some("noopener noreferrer"))
        .strip_comments(true);
    builder
}

struct Rewrites {
    mention: Regex,
    emoji: Regex,
    image: Regex,
    image_src: Regex,
    image_width: Regex,
    image_height: Regex,
    attachment: Regex,
    line_end: Regex,
    block_open: Regex,
    tag: Regex,
    system: Regex,
    breaks: Regex,
    numeric_entity: Regex,
    spaces: Regex,
}

fn rewrites() -> &'static Rewrites {
    static R: OnceLock<Rewrites> = OnceLock::new();
    R.get_or_init(|| Rewrites {
        mention: Regex::new(r"(?is)<at\b[^>]*>(.*?)</at\s*>").unwrap(),
        emoji: Regex::new(r#"(?is)<emoji\b[^>]*?\balt="([^"]*)"[^>]*>(?:\s*</emoji\s*>)?"#).unwrap(),
        // `<image>` too: the HTML parser reads it as `<img>`.
        image: Regex::new(r"(?is)<(?:img|image)\b[^>]*>").unwrap(),
        image_src: Regex::new(r#"(?is)\bsrc\s*=\s*["']([^"']+)["']"#).unwrap(),
        image_width: Regex::new(r#"(?is)\bwidth\s*=\s*["']?(\d{1,5})"#).unwrap(),
        image_height: Regex::new(r#"(?is)\bheight\s*=\s*["']?(\d{1,5})"#).unwrap(),
        line_end: Regex::new(r"(?i)<br\s*/?>|</(?:p|div)\s*>").unwrap(),
        block_open: Regex::new(r"(?i)<(?:p|div)(?:\s[^>]*)?>").unwrap(),
        tag: Regex::new(r"(?s)<[^>]*>").unwrap(),
        attachment: Regex::new(r"(?is)<attachment\b[^>]*>(?:\s*</attachment\s*>)?").unwrap(),
        system: Regex::new(r"(?is)<systemEventMessage\b[^>]*/?>").unwrap(),
        breaks: Regex::new(r"(?i)<br\s*/?>|</(?:p|div|li|tr|h[1-6])\s*>").unwrap(),
        numeric_entity: Regex::new(r"&#(x[0-9a-fA-F]{1,6}|[0-9]{1,7});").unwrap(),
        spaces: Regex::new(r"\s+").unwrap(),
    })
}

/// The ID of a picture stored with a message, taken from an address such as
/// `https://graph.microsoft.com/v1.0/chats/{chat}/messages/{message}/hostedContents/{id}/$value`.
/// Anything else (another host, another shape) gives `None`.
pub fn hosted_content_id(src: &str) -> Option<String> {
    let url = url::Url::parse(&decode_entities(src.trim())).ok()?;
    if url.scheme() != "https" || url.host_str() != Some(GRAPH_HOST) {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.collect();
    let at = segments.iter().position(|s| *s == "hostedContents")?;
    if segments.get(at + 2).copied() != Some("$value") || !segments[..at].contains(&"messages") {
        return None;
    }
    let id = percent_encoding::percent_decode_str(segments.get(at + 1)?).decode_utf8().ok()?;
    is_hosted_content_id(&id).then(|| id.into_owned())
}

/// Hosted content IDs are base64-like text. Nothing else is ever put in a request path.
pub fn is_hosted_content_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 1024
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '=' | '+' | '.' | ',' | '~'))
}

/// An `<img>` from a message becomes either a placeholder the page fills in through Teams+, or
/// the text "[image]".
fn rewrite_image(tag: &str, keep: bool) -> String {
    let r = rewrites();
    let id = r.image_src.captures(tag).and_then(|c| hosted_content_id(&c[1]));
    let Some(id) = id.filter(|_| keep) else { return "[image]".into() };
    let side = |re: &Regex| {
        re.captures(tag).and_then(|c| c[1].parse::<u32>().ok()).filter(|n| (1..=MAX_IMAGE_SIDE).contains(n))
    };
    let mut out = format!(r#"<img class="hosted" data-hosted="{id}" alt="Image""#);
    if let (Some(width), Some(height)) = (side(&r.image_width), side(&r.image_height)) {
        out.push_str(&format!(r#" width="{width}" height="{height}""#));
    }
    out.push('>');
    out
}

/// Rewrites Teams-only tags into plain markup the sanitiser understands. With `rich`, pictures
/// stored with the message stay as placeholders and attachment markers are dropped (attachments
/// are shown separately); otherwise both become short text for previews.
fn rewrite_teams_tags(html: &str, rich: bool) -> String {
    let r = rewrites();
    let html = r.system.replace_all(html, "");
    let html = r.mention.replace_all(&html, r#"<span class="mention">${1}</span>"#);
    let html = r.emoji.replace_all(&html, "${1}");
    let html = r.attachment.replace_all(&html, if rich { "" } else { "[attachment]" });
    // Pictures last: the rewrites above remove or unwrap text, which could otherwise piece an
    // `<img>` together after this step had looked, carrying a placeholder the sender made up.
    let html = r.image.replace_all(&html, |caps: &regex::Captures| rewrite_image(&caps[0], rich));
    html.into_owned()
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Safe HTML for a message body.
pub fn message_html(body: &ItemBody) -> String {
    if body.content_type.eq_ignore_ascii_case("html") {
        cleaner().clean(&rewrite_teams_tags(&body.content, true)).to_string().trim().to_string()
    } else {
        escape(body.content.trim()).replace('\n', "<br>")
    }
}

/// Plain text for previews. The result is meant for `textContent`, never for `innerHTML`.
pub fn plain_text(body: &ItemBody, max_chars: usize) -> String {
    let text = if body.content_type.eq_ignore_ascii_case("html") {
        let r = rewrites();
        let html = rewrite_teams_tags(&body.content, false);
        let html = r.breaks.replace_all(&html, " ");
        let mut builder = cleaner();
        builder.tags(HashSet::new()).allowed_classes(HashMap::new()).tag_attributes(HashMap::new());
        decode_entities(&builder.clean(&html).to_string())
    } else {
        body.content.clone()
    };
    let text = rewrites().spaces.replace_all(text.trim(), " ");
    truncate(&text, max_chars)
}

fn decode_entities(s: &str) -> String {
    let s = rewrites().numeric_entity.replace_all(s, |caps: &regex::Captures| {
        let code = &caps[1];
        let n = match code.strip_prefix('x') {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => code.parse().ok(),
        };
        n.and_then(char::from_u32).map(String::from).unwrap_or_default()
    });
    s.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn truncate(s: &str, max_chars: usize) -> String {
    match s.char_indices().nth(max_chars) {
        Some((cut, _)) => format!("{}…", s[..cut].trim_end()),
        None => s.to_string(),
    }
}

/// Plain text from a snippet that may contain markup, such as a search summary with highlight
/// tags. Meant for `textContent`.
pub fn strip_markup(snippet: &str, max_chars: usize) -> String {
    let r = rewrites();
    let text = decode_entities(&r.tag.replace_all(snippet, ""));
    truncate(&r.spaces.replace_all(text.trim(), " "), max_chars)
}

/// The message as text the user can edit, or `None` if editing it as text would lose something:
/// formatting, a mention, a picture, a link. Paragraphs and line breaks become new lines.
pub fn editable_text(body: &ItemBody) -> Option<String> {
    if !body.content_type.eq_ignore_ascii_case("html") {
        return Some(body.content.trim().to_string());
    }
    let r = rewrites();
    let text = r.line_end.replace_all(&body.content, "\n");
    let text = r.block_open.replace_all(&text, "");
    if text.contains('<') {
        return None;
    }
    Some(decode_entities(&text).trim().to_string())
}

/// HTML for a message the user typed: text is escaped and line breaks kept.
pub fn compose_html(text: &str) -> String {
    escape(text.trim()).replace("\r\n", "\n").replace('\n', "<br>")
}

/// Like [`compose_html`], and turns `@Name` into a mention for each of `names` found in the
/// text. Returns the HTML and, for each mention made, the index of its name in `names`; the
/// position in that list is the mention's number in the `<at id="…">` tag.
pub fn compose_with_mentions(text: &str, names: &[&str]) -> (String, Vec<usize>) {
    let mut html = compose_html(text);
    // Longest names first, so "@Ana Silva" is not taken for a mention of "Ana".
    let mut order: Vec<usize> = (0..names.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(names[i].trim().chars().count()));
    let mut used = Vec::new();
    for index in order {
        let name = escape(names[index].trim());
        if name.is_empty() {
            continue;
        }
        let needle = format!("@{name}");
        // Skip matches that sit inside a mention already made.
        let mut from = 0;
        while let Some(found) = html[from..].find(&needle) {
            let at = from + found;
            let inside_tag = html[..at].rfind("<at ").is_some_and(|open| !html[open..at].contains("</at>"));
            if inside_tag {
                from = at + needle.len();
                continue;
            }
            let tag = format!(r#"<at id="{}">{name}</at>"#, used.len());
            html.replace_range(at..at + needle.len(), &tag);
            used.push(index);
            break;
        }
    }
    (html, used)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html(content: &str) -> ItemBody {
        ItemBody { content_type: "html".into(), content: content.into() }
    }

    #[test]
    fn strips_scripts_handlers_and_dangerous_urls() {
        let out = message_html(&html(
            r#"<p onclick="x()">hi<script>alert(1)</script><a href="javascript:alert(1)">a</a><img src=x onerror=alert(1)><iframe src="https://evil"></iframe></p>"#,
        ));
        assert!(!out.contains("script"), "{out}");
        assert!(!out.contains("onclick"), "{out}");
        assert!(!out.contains("onerror"), "{out}");
        assert!(!out.contains("javascript"), "{out}");
        assert!(!out.contains("iframe"), "{out}");
        assert!(out.contains("hi"));
        assert!(out.contains("[image]"));
    }

    #[test]
    fn keeps_safe_links_with_noopener() {
        let out = message_html(&html(r#"<a href="https://example.com/x" target="_blank" style="color:red">link</a>"#));
        assert!(out.contains(r#"href="https://example.com/x""#), "{out}");
        assert!(out.contains("noopener"), "{out}");
        assert!(!out.contains("target"), "{out}");
        assert!(!out.contains("style"), "{out}");
    }

    #[test]
    fn refuses_relative_and_data_urls() {
        let out = message_html(&html(r#"<a href="/local">a</a><a href="data:text/html,x">b</a>"#));
        assert!(!out.contains("href"), "{out}");
    }

    #[test]
    fn rewrites_mentions_and_emoji() {
        let out = message_html(&html(
            r#"<p>Hi <at id="0">Ana Silva</at> <emoji id="smile" alt="🙂" title="Smile"></emoji></p>"#,
        ));
        assert!(out.contains(r#"<span class="mention">Ana Silva</span>"#), "{out}");
        assert!(out.contains("🙂"), "{out}");
        assert!(!out.contains("emoji"), "{out}");
    }

    #[test]
    fn emoji_alt_cannot_smuggle_markup() {
        let out = message_html(&html(r#"<emoji alt="<img src=x onerror=alert(1)>"></emoji>"#));
        assert!(!out.contains("onerror"), "{out}");
    }

    #[test]
    fn class_other_than_mention_is_removed() {
        let out = message_html(&html(r#"<span class="mention evil">x</span><p class="mention">y</p>"#));
        assert!(!out.contains("evil"), "{out}");
        assert!(!out.contains(r#"<p class"#), "{out}");
    }

    #[test]
    fn text_bodies_are_escaped() {
        let body = ItemBody { content_type: "text".into(), content: "<b>no</b>\nline".into() };
        assert_eq!(message_html(&body), "&lt;b&gt;no&lt;/b&gt;<br>line");
    }

    #[test]
    fn plain_text_preview() {
        let body = html("<p>Hello&nbsp;<b>there</b></p><p>Tom &amp; Jerry &lt;3 &#x1F600;</p>");
        assert_eq!(plain_text(&body, 200), "Hello there Tom & Jerry <3 😀");
        assert_eq!(plain_text(&body, 5), "Hello…");
        assert_eq!(plain_text(&html("<systemEventMessage/>"), 50), "");
    }

    #[test]
    fn compose_escapes_and_keeps_lines() {
        assert_eq!(compose_html("  a < b\r\nc  "), "a &lt; b<br>c");
    }

    const HOSTED: &str = "https://graph.microsoft.com/v1.0/chats/19:abc@thread.v2/messages/1615971548136/hostedContents/aWQ9eF8wLWV1/$value";

    #[test]
    fn stored_pictures_become_placeholders_without_an_address() {
        let out = message_html(&html(&format!(
            r#"<p>Look</p><img height="63" src="{HOSTED}" width="67" style="vertical-align:bottom" onload="x()">"#
        )));
        assert!(out.contains(r#"class="hosted""#), "{out}");
        assert!(out.contains(r#"data-hosted="aWQ9eF8wLWV1""#), "{out}");
        assert!(out.contains(r#"width="67""#) && out.contains(r#"height="63""#), "{out}");
        assert!(!out.contains("src="), "{out}");
        assert!(!out.contains("onload") && !out.contains("style"), "{out}");
    }

    #[test]
    fn pictures_from_elsewhere_are_not_loaded() {
        for src in [
            "https://evil.example/track.png",
            "https://graph.microsoft.com.evil.example/v1.0/chats/a/messages/1/hostedContents/x/$value",
            "http://graph.microsoft.com/v1.0/chats/a/messages/1/hostedContents/x/$value",
            "https://graph.microsoft.com/v1.0/me/photo/$value",
            "data:image/png;base64,AAAA",
        ] {
            let out = message_html(&html(&format!(r#"<img src="{src}">"#)));
            assert_eq!(out, "[image]", "{src}");
        }
        // An ID that is not plain base64-like text is refused, even on the right host.
        assert_eq!(
            hosted_content_id("https://graph.microsoft.com/v1.0/chats/a/messages/1/hostedContents/..%2F..%2Fme/$value"),
            None
        );
        assert_eq!(hosted_content_id(HOSTED).as_deref(), Some("aWQ9eF8wLWV1"));
    }

    #[test]
    fn a_message_cannot_forge_a_placeholder() {
        let out = message_html(&html(r#"<img class="hosted" data-hosted="abc" onerror="x()">"#));
        assert_eq!(out, "[image]");
        // Nor by another spelling of the tag, or by having Teams+'s own rewrites assemble one.
        for forged in [
            r#"<image class="hosted" data-hosted="abc">"#,
            r#"<im<attachment id="1"></attachment>g class="hosted" data-hosted="abc">"#,
            r#"<emoji alt="<img class=hosted data-hosted=abc>"></emoji>"#,
            r#"<IMG
class="hosted" data-hosted="abc">"#,
        ] {
            let out = message_html(&html(forged));
            assert!(!out.contains("data-hosted"), "{forged} gave {out}");
            assert!(!out.contains("<img"), "{forged} gave {out}");
        }
    }

    #[test]
    fn previews_name_pictures_and_attachments() {
        let body = html(&format!(r#"<p>See <img src="{HOSTED}"></p><attachment id="1"></attachment>"#));
        assert_eq!(plain_text(&body, 100), "See [image] [attachment]");
        // In the message itself the attachment marker goes; attachments are drawn separately.
        assert!(!message_html(&body).contains("attachment"));
    }

    #[test]
    fn only_simple_messages_are_editable_as_text() {
        assert_eq!(
            editable_text(&html("<p>one &amp; two</p><p>three<br>four</p>")).as_deref(),
            Some("one & two\nthree\nfour")
        );
        assert_eq!(editable_text(&html("a &lt;b&gt; c")).as_deref(), Some("a <b> c"));
        assert_eq!(editable_text(&html("<p>has <b>bold</b></p>")), None);
        assert_eq!(editable_text(&html(r#"<p>Hi <at id="0">Ana</at></p>"#)), None);
        assert_eq!(editable_text(&html(&format!(r#"<img src="{HOSTED}">"#))), None);
        let text = ItemBody { content_type: "text".into(), content: " plain ".into() };
        assert_eq!(editable_text(&text).as_deref(), Some("plain"));
    }

    #[test]
    fn mentions_are_tagged_longest_name_first() {
        let (out, used) = compose_with_mentions("Hi @Ana Silva and @Ana, see <this>", &["Ana", "Ana Silva", "Rui"]);
        assert_eq!(out, r#"Hi <at id="0">Ana Silva</at> and <at id="1">Ana</at>, see &lt;this&gt;"#);
        assert_eq!(used, vec![1, 0]);
        let (out, used) = compose_with_mentions("no one here", &["Ana"]);
        assert_eq!(out, "no one here");
        assert!(used.is_empty());
    }

    #[test]
    fn typed_tags_never_become_mentions() {
        let (out, used) = compose_with_mentions(r#"<at id="9">@Ana</at>"#, &["Ana"]);
        assert!(out.starts_with("&lt;at id="), "{out}");
        assert_eq!(used, vec![0]);
        assert_eq!(out.matches("<at ").count(), 1);
    }

    #[test]
    fn search_summaries_lose_their_highlight_tags() {
        assert_eq!(strip_markup("<c0>Budget</c0> for Q1 &amp; Q2<ddd/>", 100), "Budget for Q1 & Q2");
    }
}
