use crate::{highlight, models::ImageInfo, util::xml_escape};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd, html};

/// Bumped whenever the HTML this produces changes, so stored posts are rendered again at startup.
pub const VERSION: &str = "3";

/// True when the text carries raw HTML or a link that runs script. The owner may write those in the
/// editor; text that arrives through an API key may not.
pub fn has_markup(md: &str) -> bool {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_FOOTNOTES;
    Parser::new_ext(md, options).any(|event| match event {
        Event::Html(_) | Event::InlineHtml(_) => true,
        Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
            let scheme: String =
                dest_url.chars().filter(|c| !c.is_whitespace() && !c.is_control()).take(11).collect::<String>().to_ascii_lowercase();
            ["javascript:", "data:", "vbscript:"].iter().any(|bad| scheme.starts_with(bad))
        }
        _ => false,
    })
}

/// Markdown to HTML, with fenced code highlighted. Uploaded images get their real size and every
/// stored width, so the page doesn't jump as they load; `info_of` looks a `/media/` file name up.
pub fn render(md: &str, info_of: &dyn Fn(&str) -> Option<ImageInfo>) -> String {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_FOOTNOTES;
    let mut events = Vec::new();
    let mut parser = Parser::new_ext(md, options);

    while let Some(event) = parser.next() {
        match event {
            Event::Start(Tag::Image { dest_url, title, .. }) => {
                let mut alt = String::new();
                for inner in parser.by_ref() {
                    match inner {
                        Event::End(TagEnd::Image) => break,
                        Event::Text(t) | Event::Code(t) => alt.push_str(&t),
                        _ => {}
                    }
                }
                let mut tag =
                    format!("<img src=\"{}\" alt=\"{}\" loading=\"lazy\" decoding=\"async\"", xml_escape(&dest_url), xml_escape(&alt));
                if let Some(info) = dest_url.strip_prefix("/media/").and_then(info_of) {
                    tag.push_str(&format!(" width=\"{}\" height=\"{}\"", info.width, info.height));
                    if !info.srcset.is_empty() {
                        tag.push_str(&format!(" srcset=\"{}\" sizes=\"(min-width: 48em) 40em, 100vw\"", info.srcset));
                    }
                }
                if !title.is_empty() {
                    tag.push_str(&format!(" title=\"{}\"", xml_escape(&title)));
                }
                tag.push('>');
                events.push(Event::InlineHtml(tag.into()));
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                let lang: String = match &kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().unwrap_or("").chars().filter(|c| c.is_ascii_alphanumeric()).collect()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                let mut code = String::new();
                for inner in parser.by_ref() {
                    match inner {
                        Event::End(TagEnd::CodeBlock) => break,
                        Event::Text(t) => code.push_str(&t),
                        _ => {}
                    }
                }
                let class = if lang.is_empty() { String::new() } else { format!(" class=\"language-{lang}\"") };
                events.push(Event::Html(format!("<pre><code{class}>{}</code></pre>\n", highlight::highlight(&lang, &code)).into()));
            }
            other => events.push(other),
        }
    }

    let mut out = String::with_capacity(md.len() * 3 / 2);
    html::push_html(&mut out, embed_videos(events).into_iter());
    out
}

/// The video id from a YouTube link, whichever of its address shapes was pasted.
fn youtube_id(url: &str) -> Option<&str> {
    let rest = url.trim().strip_prefix("https://")?;
    let rest = rest.strip_prefix("www.").or_else(|| rest.strip_prefix("m.")).unwrap_or(rest);
    let tail = if let Some(tail) = rest.strip_prefix("youtu.be/") {
        tail
    } else {
        let path = rest.strip_prefix("youtube.com/")?;
        match path.strip_prefix("shorts/").or_else(|| path.strip_prefix("embed/")).or_else(|| path.strip_prefix("live/")) {
            Some(tail) => tail,
            None => path.strip_prefix("watch?")?.split('&').find_map(|pair| pair.strip_prefix("v="))?,
        }
    };
    let id = tail.split(['?', '&', '#', '/']).next()?;
    (id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).then_some(id)
}

/// A paragraph that is nothing but a YouTube link becomes the player. The privacy-friendly
/// host is used, the same one the content policy allows frames from.
fn embed_videos(events: Vec<Event<'_>>) -> Vec<Event<'_>> {
    let mut out = Vec::with_capacity(events.len());
    let mut i = 0;
    while i < events.len() {
        if matches!(events[i], Event::Start(Tag::Paragraph)) {
            let mut text = String::new();
            let mut end = i + 1;
            while let Some(Event::Text(part)) = events.get(end) {
                text.push_str(part);
                end += 1;
            }
            if matches!(events.get(end), Some(Event::End(TagEnd::Paragraph)))
                && let Some(id) = youtube_id(&text)
            {
                let frame = format!(
                    "<iframe src=\"https://www.youtube-nocookie.com/embed/{id}\" title=\"YouTube video\" loading=\"lazy\" \
                     referrerpolicy=\"strict-origin-when-cross-origin\" allowfullscreen></iframe>\n"
                );
                out.push(Event::Html(frame.into()));
                i = end + 1;
                continue;
            }
        }
        out.push(events[i].clone());
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_get_dimensions() {
        let info = |f: &str| (f == "a.jpg").then(|| ImageInfo { width: 800, height: 600, srcset: "/media/a-s.webp 640w".into() });
        let html = render("![A \"cat\"](/media/a.jpg)", &info);
        assert!(html.contains("width=\"800\" height=\"600\""), "{html}");
        assert!(html.contains("srcset=\"/media/a-s.webp 640w\""), "{html}");
        assert!(html.contains("alt=\"A &quot;cat&quot;\""), "{html}");
        let html = render("![x](https://example.com/x.png)", &|_| None);
        assert!(!html.contains("width="), "{html}");
    }

    #[test]
    fn a_youtube_link_on_its_own_line_becomes_the_player() {
        for link in [
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://youtu.be/dQw4w9WgXcQ?t=42",
            "https://youtube.com/shorts/dQw4w9WgXcQ",
            "https://m.youtube.com/watch?feature=share&v=dQw4w9WgXcQ",
        ] {
            let html = render(&format!("Before.\n\n{link}\n\nAfter."), &|_| None);
            assert!(html.contains("<iframe src=\"https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ\""), "{link}: {html}");
        }
        let html = render("https://youtu.be/a_b-c_d-e_f", &|_| None);
        assert!(html.contains("/embed/a_b-c_d-e_f\""), "underscores in an id survive: {html}");
        for plain in ["See https://youtu.be/dQw4w9WgXcQ for more.", "https://youtu.be/short", "https://example.com/watch?v=dQw4w9WgXcQ"] {
            assert!(!render(plain, &|_| None).contains("<iframe"), "{plain}");
        }
    }

    #[test]
    fn raw_html_and_script_links_are_spotted() {
        for bad in [
            "<script>alert(1)</script>",
            "Hi <b>there</b>",
            "<meta http-equiv=\"refresh\" content=\"0;url=//x\">",
            "[x](javascript:alert(1))",
            "[x](JaVaScript:alert(1))",
            "![x](data:text/html,hi)",
        ] {
            assert!(has_markup(bad), "{bad}");
        }
        for fine in
            ["Plain **bold** and `<b>` in code", "```html\n<script>\n```", "[x](https://example.com)", "![x](/media/a.jpg)", "a < b > c"]
        {
            assert!(!has_markup(fine), "{fine}");
        }
    }

    #[test]
    fn code_blocks_are_highlighted_and_escaped() {
        let html = render("```rust\nfn main() { let x = \"<b>\"; }\n```", &|_| None);
        assert!(html.contains("<pre><code class=\"language-rust\">"), "{html}");
        assert!(html.contains("<span class=\"tk-k\">fn</span>"), "{html}");
        assert!(!html.contains("<b>"), "{html}");
        let html = render("```\n<script>\n```", &|_| None);
        assert!(html.contains("&lt;script&gt;"), "{html}");
    }
}
