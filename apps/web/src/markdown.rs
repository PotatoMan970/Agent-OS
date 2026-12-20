//! Safe Markdown to HTML for agent replies.
//!
//! Raw HTML from a model is treated as plain text. Links and images only keep
//! http(s), mailto, and relative targets.

use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd, html};

fn safe_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.starts_with('#') || lower.starts_with('/') {
        return true;
    }
    match lower.find(':') {
        Some(index) => {
            let scheme = &lower[..index];
            matches!(scheme, "http" | "https" | "mailto")
        }
        None => true,
    }
}

pub fn render(source: &str) -> String {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    let events = Parser::new_ext(source, options).map(|event| match event {
        Event::Html(html) => Event::Text(html),
        Event::InlineHtml(html) => Event::Text(html),
        Event::Start(Tag::Link {
            link_type,
            dest_url,
            title,
            id,
        }) => {
            let url = if safe_url(&dest_url) {
                dest_url
            } else {
                CowStr::Borrowed("#")
            };
            Event::Start(Tag::Link {
                link_type,
                dest_url: url,
                title,
                id,
            })
        }
        Event::Start(Tag::Image {
            link_type,
            dest_url,
            title,
            id,
        }) => {
            let url = if safe_url(&dest_url) {
                dest_url
            } else {
                CowStr::Borrowed("#")
            };
            Event::Start(Tag::Image {
                link_type,
                dest_url: url,
                title,
                id,
            })
        }
        Event::End(TagEnd::Link) => Event::End(TagEnd::Link),
        other => other,
    });
    let mut output = String::new();
    html::push_html(&mut output, events);
    output
}
