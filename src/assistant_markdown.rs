/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Structured, inert assistant text: no HTML renderer or link activation.

use std::ops::Range;

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Inline {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub strike: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BlockKind {
    Text,
    Heading(HeadingLevel),
    Item {
        depth: usize,
        marker: Option<String>,
    },
    Quote,
    Code,
    Rule,
}

pub(crate) struct Block {
    pub kind: BlockKind,
    pub text: String,
    pub spans: Vec<(Range<usize>, Inline)>,
}

#[derive(Default)]
struct Reader {
    out: Vec<Block>,
    current: Option<Block>,
    lists: Vec<Option<u64>>,
    items: Vec<Option<String>>,
    quote_depth: usize,
    bold: usize,
    italic: usize,
    strike: usize,
}

impl Reader {
    fn push_block(&mut self, kind: BlockKind) {
        self.flush();
        self.current = Some(Block {
            kind,
            text: String::new(),
            spans: Vec::new(),
        });
    }

    fn flush(&mut self) {
        if let Some(block) = self.current.take()
            && (!block.text.is_empty() || matches!(block.kind, BlockKind::Rule))
        {
            self.out.push(block);
        }
    }

    fn append(&mut self, text: &str, code: bool) {
        if text.is_empty() {
            return;
        }
        if self.current.is_none() {
            let depth = self.items.len();
            let kind = if let Some(marker) = self.items.last_mut() {
                BlockKind::Item {
                    depth,
                    marker: marker.take(),
                }
            } else if self.quote_depth > 0 {
                BlockKind::Quote
            } else {
                BlockKind::Text
            };
            self.push_block(kind);
        }
        let block = self.current.as_mut().expect("append creates the block");
        let start = block.text.len();
        block.text.push_str(text);
        let style = Inline {
            bold: self.bold > 0,
            italic: self.italic > 0,
            code,
            strike: self.strike > 0,
        };
        if style != Inline::default() && !matches!(block.kind, BlockKind::Code) {
            block.spans.push((start..block.text.len(), style));
        }
    }
}

pub(crate) fn parse_markdown(text: &str) -> Vec<Block> {
    let mut reader = Reader::default();
    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(text, options) {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                reader.push_block(BlockKind::Heading(level))
            }
            Event::Start(Tag::BlockQuote(_)) => {
                reader.flush();
                reader.quote_depth += 1;
            }
            Event::Start(Tag::CodeBlock(_)) => reader.push_block(BlockKind::Code),
            Event::Start(Tag::List(start)) => {
                reader.flush();
                reader.lists.push(start);
            }
            Event::Start(Tag::Item) => {
                reader.flush();
                let marker = match reader.lists.last_mut() {
                    Some(Some(next)) => {
                        let mark = format!("{next}.");
                        *next = next.saturating_add(1);
                        mark
                    }
                    _ => "•".into(),
                };
                reader.items.push(Some(marker));
            }
            Event::Start(Tag::Strong) => reader.bold += 1,
            Event::Start(Tag::Emphasis) => reader.italic += 1,
            Event::Start(Tag::Strikethrough) => reader.strike += 1,
            Event::End(
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::CodeBlock | TagEnd::HtmlBlock,
            ) => reader.flush(),
            Event::End(TagEnd::BlockQuote(_)) => {
                reader.flush();
                reader.quote_depth = reader.quote_depth.saturating_sub(1);
            }
            Event::End(TagEnd::List(_)) => {
                reader.flush();
                reader.lists.pop();
            }
            Event::End(TagEnd::Item) => {
                reader.flush();
                reader.items.pop();
            }
            Event::End(TagEnd::Strong) => reader.bold = reader.bold.saturating_sub(1),
            Event::End(TagEnd::Emphasis) => reader.italic = reader.italic.saturating_sub(1),
            Event::End(TagEnd::Strikethrough) => reader.strike = reader.strike.saturating_sub(1),
            Event::Text(s) | Event::InlineHtml(s) | Event::Html(s) => reader.append(&s, false),
            Event::Code(s) => reader.append(&s, true),
            Event::SoftBreak => reader.append(" ", false),
            Event::HardBreak => reader.append("\n", false),
            Event::Rule => {
                reader.push_block(BlockKind::Rule);
                reader.flush();
            }
            Event::TaskListMarker(true) => reader.append("✓ ", false),
            Event::TaskListMarker(false) => reader.append("☐ ", false),
            // Links and images contribute their visible label or alt text only.
            // Destination URLs, remote images, and markup never gain behavior.
            _ => {}
        }
    }
    reader.flush();
    reader.out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_the_reported_bullets_and_bold_with_unicode_offsets() {
        let blocks = parse_markdown("* девять млн\n* **Оценка** 4.8\n\n**Наша история**");
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].text, "девять млн");
        assert_eq!(blocks[1].text, "Оценка 4.8");
        assert_eq!(blocks[2].text, "Наша история");
        assert!(
            matches!(&blocks[0].kind, BlockKind::Item { depth: 1, marker: Some(m) } if m == "•")
        );
        let (span, style) = &blocks[1].spans[0];
        assert_eq!(&blocks[1].text[span.clone()], "Оценка");
        assert!(style.bold);
        assert!(blocks[2].spans[0].1.bold);
    }

    #[test]
    fn handles_headings_nested_lists_links_and_literal_code() {
        let blocks = parse_markdown(
            "## Тема\n\n3. первый\n   - вложенный\n4. второй\n\n**_ссылка_** [текст](https://example.com)\n\n> цитата\n\n```html\n<script>plain</script>\n```",
        );
        assert!(matches!(
            blocks[0].kind,
            BlockKind::Heading(HeadingLevel::H2)
        ));
        assert!(
            matches!(&blocks[1].kind, BlockKind::Item { depth: 1, marker: Some(m) } if m == "3.")
        );
        assert!(matches!(blocks[2].kind, BlockKind::Item { depth: 2, .. }));
        assert!(
            matches!(&blocks[3].kind, BlockKind::Item { depth: 1, marker: Some(m) } if m == "4.")
        );
        assert_eq!(blocks[4].text, "ссылка текст");
        assert!(blocks[4].spans[0].1.bold && blocks[4].spans[0].1.italic);
        assert!(matches!(blocks[5].kind, BlockKind::Quote));
        assert!(matches!(blocks[6].kind, BlockKind::Code));
        assert_eq!(blocks[6].text, "<script>plain</script>\n");
    }

    #[test]
    fn raw_html_is_only_text_and_breaks_keep_their_meaning() {
        let blocks = parse_markdown("первая  \nвторая с `кодом` и <b>текстом</b>");
        assert_eq!(blocks[0].text, "первая\nвторая с кодом и <b>текстом</b>");
        assert!(
            blocks[0]
                .spans
                .iter()
                .any(|(span, style)| style.code && &blocks[0].text[span.clone()] == "кодом")
        );
    }
}
