// Copyright 2025 Robert Sayre
// Licensed under the Apache License, Version 2.0
// http://www.apache.org/licenses/LICENSE-2.0

use pest::Parser;
use pest::iterators::Pairs;
use twitter_text_parser::highlighter::HighlightParser;
use twitter_text_parser::highlighter::Rule;

type Hit = (usize, usize);
pub const DEFAULT_HIGHLIGHT_TAG: &str = "em";

pub struct HitHighlighter {
    pub highlight_tag: String,
}

impl Default for HitHighlighter {
    fn default() -> Self {
        Self::new()
    }
}

impl HitHighlighter {
    pub fn new() -> HitHighlighter {
        HitHighlighter {
            highlight_tag: DEFAULT_HIGHLIGHT_TAG.to_string(),
        }
    }

    pub fn new_with_tag(highlight_tag: &str) -> HitHighlighter {
        HitHighlighter {
            highlight_tag: highlight_tag.to_string(),
        }
    }

    pub fn highlight(&self, text: &str, hits: Vec<Hit>) -> String {
        if hits.is_empty() {
            return String::from(text);
        }

        let mut builder = HighlightBuilder::new(text, &self.highlight_tag, &hits);
        let mut state = WalkState {
            hit_idx: 0,
            tag_open: false,
            open_depth: 0,
        };
        if let Ok(pairs) = HighlightParser::parse(Rule::hit_text, text) {
            Self::walk(pairs, &hits[..], &mut builder, &mut state, 0);
        } else {
            // Fallback for text that isn't well-formed HTML (e.g. bare '<'):
            // highlight directly as plain text instead of returning an empty string.
            Self::highlight_text(text, &hits[..], &mut builder, &mut state, 0);
            if state.tag_open {
                builder.append_close();
            }
        }

        builder.buffer()
    }

    fn highlight_text(
        s: &str,
        hits: &[Hit],
        builder: &mut HighlightBuilder,
        state: &mut WalkState,
        depth: usize,
    ) {
        for c in s.chars() {
            // Skip any empty or inverted hits (start >= end)
            while let Some(hit) = hits.get(state.hit_idx) {
                if hit.0 >= hit.1 {
                    state.hit_idx += 1;
                } else {
                    break;
                }
            }
            if !state.tag_open
                && let Some(hit) = hits.get(state.hit_idx)
                && builder.count() == hit.0
            {
                builder.append_open();
                state.tag_open = true;
                state.open_depth = depth;
                state.hit_idx += 1;
            }
            builder.append_char(c);
            if state.tag_open
                && depth == state.open_depth
                && builder.count() >= hits[state.hit_idx - 1].1
            {
                builder.append_close();
                state.tag_open = false;
            }
        }
    }

    fn walk(
        pairs: Pairs<Rule>,
        hits: &[Hit],
        builder: &mut HighlightBuilder,
        state: &mut WalkState,
        depth: usize,
    ) {
        for pair in pairs {
            let rule = pair.as_rule();
            match rule {
                Rule::element => {
                    Self::walk(pair.into_inner(), hits, builder, state, depth + 1);
                    // If a hit opened at this depth ended inside the child element,
                    // close the highlight tag immediately after the element's end tag
                    // to preserve valid HTML nesting.
                    if state.tag_open
                        && depth == state.open_depth
                        && builder.count() >= hits[state.hit_idx - 1].1
                    {
                        builder.append_close();
                        state.tag_open = false;
                    }
                }
                Rule::start_tag => builder.append_tag(pair.as_span().as_str()),
                Rule::end_tag => builder.append_tag(pair.as_span().as_str()),
                Rule::text => {
                    Self::highlight_text(pair.as_span().as_str(), hits, builder, state, depth);
                }
                Rule::EOI => {
                    if state.tag_open {
                        builder.append_close();
                        state.tag_open = false;
                    }
                }
                _ => unreachable!("Should only match silent rules."),
            }
        }
    }
}

struct WalkState {
    hit_idx: usize,
    tag_open: bool,
    open_depth: usize,
}

struct HighlightBuilder {
    buffer: String,
    char_count: usize,
    open: String,
    close: String,
}

impl HighlightBuilder {
    fn new(text: &str, tag: &str, hits: &[Hit]) -> HighlightBuilder {
        let capacity = text.len() + (hits.len() * (tag.len() + 2 + tag.len() + 3));
        HighlightBuilder {
            buffer: String::with_capacity(capacity),
            char_count: 0,
            open: ["<", tag, ">"].join(""),
            close: ["</", tag, ">"].join(""),
        }
    }

    fn append_open(&mut self) {
        self.buffer.push_str(self.open.as_str());
    }

    fn append_close(&mut self) {
        self.buffer.push_str(self.close.as_str());
    }

    fn append_tag(&mut self, text: &str) {
        self.buffer.push_str(text);
    }

    fn append_char(&mut self, c: char) {
        self.buffer.push(c);
        self.char_count += 1;
    }

    fn count(&self) -> usize {
        self.char_count
    }

    fn buffer(self) -> String {
        self.buffer
    }
}
