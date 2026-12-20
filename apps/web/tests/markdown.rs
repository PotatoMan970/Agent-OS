#[path = "../src/markdown.rs"]
mod markdown;

#[test]
fn renders_common_markdown_blocks() {
    let html = markdown::render(
        "# Title\n\n- one\n- two\n\n**bold** and `code`\n\n```rust\nfn main() {}\n```\n\n| A | B |\n| - | - |\n| 1 | 2 |\n",
    );
    assert!(html.contains("<h1>Title</h1>"), "{html}");
    assert!(html.contains("<ul>"), "{html}");
    assert!(html.contains("<strong>bold</strong>"), "{html}");
    assert!(html.contains("<code>code</code>"), "{html}");
    assert!(html.contains("<pre><code"), "{html}");
    assert!(html.contains("<table>"), "{html}");
}

#[test]
fn escapes_raw_html_and_blocks_unsafe_links() {
    let html = markdown::render(
        "<script>alert(1)</script>\n\n[bad](javascript:alert(1)) [ok](https://example.com)",
    );
    assert!(!html.contains("<script>"), "{html}");
    assert!(html.contains("&lt;script&gt;"), "{html}");
    assert!(!html.contains("href=\"javascript:"), "{html}");
    assert!(html.contains("href=\"https://example.com\""), "{html}");
}
