// Copyright 2025 Robert Sayre
// Licensed under the Apache License, Version 2.0
// http://www.apache.org/licenses/LICENSE-2.0

use crate::entity;
use crate::entity::Entity;
use crate::extractor::{Extract, Extractor, ParserBackend, validate_url_nom};
use crate::nom_parser::{self, NomEntityType};
use std::borrow::Cow;

/// Get the character at a given UTF-16 offset in a string.
fn char_at_utf16_offset(text: &str, utf16_offset: i32) -> Option<char> {
    let mut current_utf16 = 0i32;
    for c in text.chars() {
        if current_utf16 == utf16_offset {
            return Some(c);
        }
        current_utf16 += c.len_utf16() as i32;
    }
    None
}

type Attributes = Vec<(String, String)>;
const HREF: &str = "href";
const CLASS: &str = "class";
const TARGET: &str = "target";
const TITLE: &str = "title";

/**
 * Default CSS class for auto-linked list URLs
 */
pub const DEFAULT_LIST_CLASS: &str = "tweet-url list-slug";

/**
 * Default CSS class for auto-linked username URLs
 */
pub const DEFAULT_USERNAME_CLASS: &str = "tweet-url username";

/**
 * Default CSS class for auto-linked hashtag URLs
 */
pub const DEFAULT_HASHTAG_CLASS: &str = "tweet-url hashtag";

/**
 * Default CSS class for auto-linked cashtag URLs
 */
pub const DEFAULT_CASHTAG_CLASS: &str = "tweet-url cashtag";

/**
 * Default href for username links (the username without the @ will be appended)
 */
pub const DEFAULT_USERNAME_URL_BASE: &str = "https://twitter.com/";

/**
 * Default href for list links (the username/list without the @ will be appended)
 */
pub const DEFAULT_LIST_URL_BASE: &str = "https://twitter.com/";

/**
 * Default href for hashtag links (the hashtag without the # will be appended)
 */
pub const DEFAULT_HASHTAG_URL_BASE: &str = "https://twitter.com/search?q=%23";

/**
 * Default href for cashtag links (the cashtag without the $ will be appended)
 */
pub const DEFAULT_CASHTAG_URL_BASE: &str = "https://twitter.com/search?q=%24";

/**
 * Default attribute for invisible span tag
 */
pub const DEFAULT_INVISIBLE_TAG_ATTRS: &str = "style='position:absolute;left:-9999px;'";

/**
 * Trait for modifying HTML attributes on generated links.
 */
pub trait LinkAttributeModifier {
    fn modify(&self, entity: &Entity, attributes: &mut Attributes);
}

/**
 * A modifier that adds a custom attribute to links of specific entity types.
 */
#[derive(Clone)]
pub struct AddAttributeModifier {
    pub entity_types: Vec<entity::Type>,
    pub key: String,
    pub value: String,
}

impl AddAttributeModifier {
    pub fn new(entity_types: Vec<entity::Type>, key: String, value: String) -> Self {
        AddAttributeModifier {
            entity_types,
            key,
            value,
        }
    }
}

impl LinkAttributeModifier for AddAttributeModifier {
    fn modify(&self, entity: &Entity, attributes: &mut Attributes) {
        if self.entity_types.contains(&entity.t) {
            attributes.push((self.key.clone(), self.value.clone()));
        }
    }
}

/**
 * A modifier that replaces the class attribute value.
 */
#[derive(Clone)]
pub struct ReplaceClassModifier {
    pub new_class: String,
}

impl ReplaceClassModifier {
    pub fn new(new_class: String) -> Self {
        ReplaceClassModifier { new_class }
    }
}

impl LinkAttributeModifier for ReplaceClassModifier {
    fn modify(&self, _entity: &Entity, attributes: &mut Attributes) {
        for (key, value) in attributes.iter_mut() {
            if key == "class" {
                *value = self.new_class.clone();
            }
        }
    }
}

/**
 * Trait for modifying the text content of generated links.
 */
pub trait LinkTextModifier {
    fn modify(&self, entity: &Entity, text: &str) -> String;
}

/**
 * Adds HTML links to hashtag, username and list references in Tweet text.
 */
pub struct Autolinker<'a> {
    pub no_follow: bool,
    pub url_class: &'a str,
    pub url_target: &'a str,
    pub symbol_tag: &'a str,
    pub text_with_symbol_tag: &'a str,
    pub list_class: &'a str,
    pub username_class: &'a str,
    pub hashtag_class: &'a str,
    pub cashtag_class: &'a str,
    pub username_url_base: &'a str,
    pub list_url_base: &'a str,
    pub hashtag_url_base: &'a str,
    pub cashtag_url_base: &'a str,
    pub invisible_tag_attrs: &'a str,
    pub username_include_symbol: bool,
    /// When true, adds `data-screen-name` attribute to username links (like Old JS twitter-text).
    /// Default is false for conformance with the canonical test suite.
    pub include_data_screen_name: bool,
    pub extractor: Extractor,
    pub link_attribute_modifier: Option<Box<dyn LinkAttributeModifier + 'a>>,
    pub link_text_modifier: Option<Box<dyn LinkTextModifier + 'a>>,
}

impl<'a> Autolinker<'a> {
    /// An [Autolinker] with default properties.
    pub fn new(no_follow: bool) -> Autolinker<'a> {
        Self::with_parser_backend(no_follow, ParserBackend::default())
    }

    /// An [Autolinker] with a specific TLD matching strategy.
    pub fn with_parser_backend(no_follow: bool, parser_backend: ParserBackend) -> Autolinker<'a> {
        let mut extractor = Extractor::with_parser_backend(parser_backend);
        extractor.set_extract_url_without_protocol(false);
        Autolinker {
            no_follow,
            url_class: "",
            url_target: "",
            symbol_tag: "",
            text_with_symbol_tag: "",
            list_class: DEFAULT_LIST_CLASS,
            username_class: DEFAULT_USERNAME_CLASS,
            hashtag_class: DEFAULT_HASHTAG_CLASS,
            cashtag_class: DEFAULT_CASHTAG_CLASS,
            username_url_base: DEFAULT_USERNAME_URL_BASE,
            list_url_base: DEFAULT_LIST_URL_BASE,
            hashtag_url_base: DEFAULT_HASHTAG_URL_BASE,
            cashtag_url_base: DEFAULT_CASHTAG_URL_BASE,
            invisible_tag_attrs: DEFAULT_INVISIBLE_TAG_ATTRS,
            username_include_symbol: false,
            include_data_screen_name: false,
            extractor,
            link_attribute_modifier: None,
            link_text_modifier: None,
        }
    }

    #[inline]
    fn has_modifiers(&self) -> bool {
        self.link_attribute_modifier.is_some() || self.link_text_modifier.is_some()
    }

    #[inline]
    fn write_tagged_symbol(&self, sym: char, buf: &mut String) {
        if self.symbol_tag.is_empty() {
            buf.push(sym);
        } else {
            buf.push('<');
            buf.push_str(self.symbol_tag);
            buf.push('>');
            buf.push(sym);
            buf.push_str("</");
            buf.push_str(self.symbol_tag);
            buf.push('>');
        }
    }

    #[inline]
    fn write_tagged_text(&self, text: &str, buf: &mut String) {
        if self.text_with_symbol_tag.is_empty() {
            escape_html_into(text, buf);
        } else {
            buf.push('<');
            buf.push_str(self.text_with_symbol_tag);
            buf.push('>');
            escape_html_into(text, buf);
            buf.push_str("</");
            buf.push_str(self.text_with_symbol_tag);
            buf.push('>');
        }
    }

    #[inline]
    fn write_tagged_text2(&self, part1: &str, part2: &str, buf: &mut String) {
        if self.text_with_symbol_tag.is_empty() {
            escape_html_into(part1, buf);
            escape_html_into(part2, buf);
        } else {
            buf.push('<');
            buf.push_str(self.text_with_symbol_tag);
            buf.push('>');
            escape_html_into(part1, buf);
            escape_html_into(part2, buf);
            buf.push_str("</");
            buf.push_str(self.text_with_symbol_tag);
            buf.push('>');
        }
    }

    fn link_to_text(
        &self,
        entity: &Entity,
        original_text: &str,
        attributes: &mut Attributes,
        buf: &mut String,
    ) {
        if self.no_follow {
            attributes.push((String::from("rel"), String::from("nofollow")));
        }

        // Call link attribute modifier if set
        if let Some(ref modifier) = self.link_attribute_modifier {
            modifier.modify(entity, attributes);
        }

        // Call link text modifier if set
        let text: Cow<'_, str> = if let Some(ref modifier) = self.link_text_modifier {
            Cow::Owned(modifier.modify(entity, original_text))
        } else {
            Cow::Borrowed(original_text)
        };

        buf.push_str("<a");
        for (k, v) in attributes {
            buf.push(' ');
            escape_html_into(k, buf);
            buf.push_str("=\"");
            escape_html_into(v, buf);
            buf.push('"');
        }
        buf.push('>');
        buf.push_str(&text);
        buf.push_str("</a>");
    }

    fn link_to_text_with_symbol(
        &self,
        entity: &Entity,
        sym: &str,
        original_text: &str,
        attributes: &mut Attributes,
        buf: &mut String,
    ) {
        let tagged_symbol = match self.symbol_tag {
            "" => String::from(sym),
            _ => format!("<{}>{}</{}>", self.symbol_tag, sym, self.symbol_tag),
        };
        let text = escape_html(original_text);
        let tagged_text: Cow<'_, str> = match self.text_with_symbol_tag {
            "" => text,
            _ => Cow::Owned(format!(
                "<{}>{}</{}>",
                self.text_with_symbol_tag, text, self.text_with_symbol_tag
            )),
        };
        let inc_sym =
            self.username_include_symbol || !(sym.contains('@') || sym.contains('\u{FF20}'));

        if inc_sym {
            self.link_to_text(entity, &(tagged_symbol + &tagged_text), attributes, buf);
        } else {
            buf.push_str(tagged_symbol.as_str());
            self.link_to_text(entity, &tagged_text, attributes, buf);
        }
    }

    #[inline]
    fn write_hashtag_link(&self, hash_char: char, hashtag: &str, is_rtl: bool, buf: &mut String) {
        let inc_sym =
            self.username_include_symbol || !(hash_char == '@' || hash_char == '\u{FF20}');
        if !inc_sym {
            self.write_tagged_symbol(hash_char, buf);
        }
        buf.push_str("<a href=\"");
        escape_html_into(self.hashtag_url_base, buf);
        escape_html_into(hashtag, buf);
        buf.push_str("\" title=\"#");
        escape_html_into(hashtag, buf);
        buf.push_str("\" class=\"");
        escape_html_into(self.hashtag_class, buf);
        if is_rtl {
            buf.push_str(" rtl");
        }
        if self.no_follow {
            buf.push_str("\" rel=\"nofollow\">");
        } else {
            buf.push_str("\">");
        }
        if inc_sym {
            self.write_tagged_symbol(hash_char, buf);
        }
        self.write_tagged_text(hashtag, buf);
        buf.push_str("</a>");
    }

    #[inline]
    fn write_cashtag_link(&self, cashtag: &str, buf: &mut String) {
        buf.push_str("<a href=\"");
        escape_html_into(self.cashtag_url_base, buf);
        escape_html_into(cashtag, buf);
        buf.push_str("\" title=\"$");
        escape_html_into(cashtag, buf);
        buf.push_str("\" class=\"");
        escape_html_into(self.cashtag_class, buf);
        if self.no_follow {
            buf.push_str("\" rel=\"nofollow\">");
        } else {
            buf.push_str("\">");
        }
        self.write_tagged_symbol('$', buf);
        self.write_tagged_text(cashtag, buf);
        buf.push_str("</a>");
    }

    #[inline]
    fn write_mention_link(
        &self,
        at_char: char,
        value: &str,
        list_slug: &str,
        is_list: bool,
        buf: &mut String,
    ) {
        let inc_sym = self.username_include_symbol || !(at_char == '@' || at_char == '\u{FF20}');
        if !inc_sym {
            self.write_tagged_symbol(at_char, buf);
        }
        buf.push_str("<a class=\"");
        if is_list {
            escape_html_into(self.list_class, buf);
            buf.push_str("\" href=\"");
            escape_html_into(self.list_url_base, buf);
            escape_html_into(value, buf);
            escape_html_into(list_slug, buf);
        } else {
            escape_html_into(self.username_class, buf);
            buf.push_str("\" href=\"");
            escape_html_into(self.username_url_base, buf);
            escape_html_into(value, buf);
            if self.include_data_screen_name {
                buf.push_str("\" data-screen-name=\"");
                escape_html_into(value, buf);
            }
        }
        if self.no_follow {
            buf.push_str("\" rel=\"nofollow\">");
        } else {
            buf.push_str("\">");
        }
        if inc_sym {
            self.write_tagged_symbol(at_char, buf);
        }
        if is_list {
            self.write_tagged_text2(value, list_slug, buf);
        } else {
            self.write_tagged_text(value, buf);
        }
        buf.push_str("</a>");
    }

    #[inline]
    fn write_simple_url_link(&self, url: &str, buf: &mut String) {
        buf.push_str("<a href=\"");
        escape_html_into(url, buf);
        if !self.url_class.is_empty() {
            buf.push_str("\" class=\"");
            escape_html_into(self.url_class, buf);
        }
        if !self.url_target.is_empty() {
            buf.push_str("\" target=\"");
            escape_html_into(self.url_target, buf);
        }
        if self.no_follow {
            buf.push_str("\" rel=\"nofollow\">");
        } else {
            buf.push_str("\">");
        }
        escape_html_into(url, buf);
        buf.push_str("</a>");
    }

    fn link_to_hashtag(&self, entity: &Entity, hash_char: char, is_rtl: bool, buf: &mut String) {
        let hashtag = entity.get_value();
        if !self.has_modifiers() {
            self.write_hashtag_link(hash_char, hashtag, is_rtl, buf);
            return;
        }

        let mut attrs: Attributes = Vec::with_capacity(4);
        attrs.push((HREF.to_string(), self.hashtag_url_base.to_owned() + hashtag));
        attrs.push((TITLE.to_string(), "#".to_owned() + hashtag));

        if is_rtl {
            attrs.push((CLASS.to_string(), self.hashtag_class.to_owned() + " rtl"));
        } else {
            attrs.push((CLASS.to_string(), self.hashtag_class.to_string()));
        }
        let mut hash_buf = [0u8; 4];
        let hash_str = hash_char.encode_utf8(&mut hash_buf);
        self.link_to_text_with_symbol(entity, hash_str, hashtag, &mut attrs, buf);
    }

    fn link_to_cashtag(&self, entity: &Entity, buf: &mut String) {
        let cashtag = entity.get_value();
        if !self.has_modifiers() {
            self.write_cashtag_link(cashtag, buf);
            return;
        }

        let mut attrs: Attributes = Vec::with_capacity(4);
        attrs.push((HREF.to_string(), self.cashtag_url_base.to_owned() + cashtag));
        attrs.push((TITLE.to_string(), "$".to_owned() + cashtag));
        attrs.push((CLASS.to_string(), String::from(self.cashtag_class)));

        self.link_to_text_with_symbol(entity, "$", cashtag, &mut attrs, buf);
    }

    fn link_to_mention_and_list(&self, entity: &Entity, at_char: char, buf: &mut String) {
        let value = entity.get_value();
        let list_slug = entity.get_list_slug();
        let is_list = entity.get_type() == entity::Type::MENTION && !list_slug.is_empty();

        if !self.has_modifiers() {
            self.write_mention_link(at_char, value, list_slug, is_list, buf);
            return;
        }

        let mut mention = String::from(value);
        let mut attrs: Attributes = Vec::with_capacity(4);

        if is_list {
            mention.push_str(list_slug);
            attrs.push((CLASS.to_string(), self.list_class.to_owned()));
            attrs.push((HREF.to_string(), self.list_url_base.to_owned() + &mention));
        } else {
            attrs.push((CLASS.to_string(), self.username_class.to_owned()));
            attrs.push((
                HREF.to_string(),
                self.username_url_base.to_owned() + &mention,
            ));
            if self.include_data_screen_name {
                attrs.push(("data-screen-name".to_string(), mention.clone()));
            }
        }

        let mut at_buf = [0u8; 4];
        let at_str = at_char.encode_utf8(&mut at_buf);
        self.link_to_text_with_symbol(entity, at_str, mention.as_str(), &mut attrs, buf);
    }

    fn write_url_display_text(&self, entity: &Entity, buf: &mut String) {
        let display_url = entity.get_display_url();
        let expanded_url = entity.get_expanded_url();
        if display_url.is_empty() || expanded_url.is_empty() {
            escape_html_into(entity.get_value(), buf);
            return;
        }

        let display_url_sans_ellipses = display_url.replace('…', "");
        if let Some(display_url_index_in_expanded_url) =
            expanded_url.find(&display_url_sans_ellipses)
        {
            let before_display_url = &expanded_url[..display_url_index_in_expanded_url];
            let after_display_url = &expanded_url
                [display_url_index_in_expanded_url + display_url_sans_ellipses.len()..];
            let preceding_ellipsis = if display_url.starts_with('…') {
                "…"
            } else {
                ""
            };
            let following_ellipsis = if display_url.ends_with('…') {
                "…"
            } else {
                ""
            };

            buf.push_str("<span class='tco-ellipsis'>");
            buf.push_str(preceding_ellipsis);
            buf.push_str("<span ");
            buf.push_str(self.invisible_tag_attrs);
            buf.push_str(">&nbsp;</span></span><span ");
            buf.push_str(self.invisible_tag_attrs);
            buf.push('>');
            escape_html_into(before_display_url, buf);
            buf.push_str("</span><span class='js-display-url'>");
            escape_html_into(&display_url_sans_ellipses, buf);
            buf.push_str("</span><span ");
            buf.push_str(self.invisible_tag_attrs);
            buf.push('>');
            escape_html_into(after_display_url, buf);
            buf.push_str("</span><span class='tco-ellipsis'><span ");
            buf.push_str(self.invisible_tag_attrs);
            buf.push_str(">&nbsp;</span>");
            buf.push_str(following_ellipsis);
            buf.push_str("</span>");
        } else {
            escape_html_into(display_url, buf);
        }
    }

    fn link_to_url(&self, entity: &Entity, buf: &mut String) {
        let url = entity.get_value();
        if !self.has_modifiers() {
            if entity.get_expanded_url().is_empty() {
                self.write_simple_url_link(url, buf);
                return;
            }
            buf.push_str("<a href=\"");
            escape_html_into(url, buf);
            buf.push_str("\" title=\"");
            escape_html_into(entity.get_expanded_url(), buf);
            if !self.url_class.is_empty() {
                buf.push_str("\" class=\"");
                escape_html_into(self.url_class, buf);
            }
            if !self.url_target.is_empty() {
                buf.push_str("\" target=\"");
                escape_html_into(self.url_target, buf);
            }
            if self.no_follow {
                buf.push_str("\" rel=\"nofollow\">");
            } else {
                buf.push_str("\">");
            }
            self.write_url_display_text(entity, buf);
            buf.push_str("</a>");
            return;
        }

        let link_text: Cow<'_, str> =
            if !entity.get_display_url().is_empty() && !entity.get_expanded_url().is_empty() {
                // Goal: If a user copies and pastes a tweet containing t.co'ed link, the resulting paste
                // should contain the full original URL (expanded_url), not the display URL.
                //
                // Method: Whenever possible, we actually emit HTML that contains expanded_url, and use
                // font-size:0 to hide those parts that should not be displayed
                // (because they are not part of display_url).
                // Elements with font-size:0 get copied even though they are not visible.
                // Note that display:none doesn't work here. Elements with display:none don't get copied.
                //
                // Additionally, we want to *display* ellipses, but we don't want them copied.
                // To make this happen we wrap the ellipses in a tco-ellipsis class and provide an onCopy
                // handler that sets display:none on everything with the tco-ellipsis class.
                let mut sb = String::with_capacity(entity.get_expanded_url().len() + 256);
                self.write_url_display_text(entity, &mut sb);
                Cow::Owned(sb)
            } else {
                escape_html(url)
            };

        let mut attrs: Attributes = Vec::with_capacity(5);
        attrs.push((HREF.to_string(), String::from(url)));
        if !entity.get_expanded_url().is_empty() {
            attrs.push((TITLE.to_string(), String::from(entity.get_expanded_url())));
        }
        if !self.url_class.is_empty() {
            attrs.push((CLASS.to_string(), String::from(self.url_class)));
        }
        if !self.url_target.is_empty() {
            attrs.push((TARGET.to_string(), String::from(self.url_target)));
        }
        self.link_to_text(entity, &link_text, &mut attrs, buf);
    }

    pub fn autolink_entities(&self, text: &str, entities: &Vec<Entity>) -> String {
        if entities.is_empty() {
            return text.to_string();
        }

        let mut buf = String::with_capacity(text.len() + entities.len() * 128);
        let is_ascii = text.is_ascii();
        let mut has_rtl: Option<bool> = if is_ascii { Some(false) } else { None };
        // Track position in both UTF-16 code units (for entity indices) and bytes (for slicing)
        let mut utf16_offset = 0i32;
        let mut byte_offset = 0usize;

        for entity in entities {
            let entity_start_utf16 = entity.get_start();
            if is_ascii {
                let target = (entity_start_utf16.max(0) as usize).min(text.len());
                if target > byte_offset {
                    buf.push_str(&text[byte_offset..target]);
                    byte_offset = target;
                    utf16_offset = target as i32;
                }
            } else {
                let chunk_start = byte_offset;
                while utf16_offset < entity_start_utf16 && byte_offset < text.len() {
                    let c = text[byte_offset..].chars().next().unwrap();
                    utf16_offset += c.len_utf16() as i32;
                    byte_offset += c.len_utf8();
                }
                if byte_offset > chunk_start {
                    buf.push_str(&text[chunk_start..byte_offset]);
                }
            }

            match entity.get_type() {
                entity::Type::URL => self.link_to_url(entity, &mut buf),
                entity::Type::HASHTAG => {
                    let hash_char = if utf16_offset == entity_start_utf16 {
                        text[byte_offset..].chars().next().unwrap_or('#')
                    } else {
                        char_at_utf16_offset(text, entity_start_utf16).unwrap_or('#')
                    };
                    let is_rtl = *has_rtl.get_or_insert_with(|| contains_rtl(text));
                    self.link_to_hashtag(entity, hash_char, is_rtl, &mut buf);
                }
                entity::Type::MENTION => {
                    let at_char = if utf16_offset == entity_start_utf16 {
                        text[byte_offset..].chars().next().unwrap_or('@')
                    } else {
                        char_at_utf16_offset(text, entity_start_utf16).unwrap_or('@')
                    };
                    self.link_to_mention_and_list(entity, at_char, &mut buf);
                }
                entity::Type::CASHTAG => self.link_to_cashtag(entity, &mut buf),
                entity::Type::FEDERATEDMENTION => {
                    // Federated mentions are not auto-linked by default
                    // Just output the text as-is
                    buf.push_str(entity.get_value());
                }
            }

            // Skip past the entity in the source text
            let entity_end_utf16 = entity.get_end();
            if is_ascii {
                let target = (entity_end_utf16.max(0) as usize).min(text.len());
                if target > byte_offset {
                    byte_offset = target;
                    utf16_offset = target as i32;
                }
            } else {
                while utf16_offset < entity_end_utf16 && byte_offset < text.len() {
                    let c = text[byte_offset..].chars().next().unwrap();
                    utf16_offset += c.len_utf16() as i32;
                    byte_offset += c.len_utf8();
                }
            }
        }

        // Append remaining text
        buf.push_str(&text[byte_offset..]);
        buf
    }

    /// Auto-link all entities.
    pub fn autolink(&self, original: &str) -> String {
        let text = escape_brackets(original);
        if self.extractor.get_parser_backend() == ParserBackend::Nom && !self.has_modifiers() {
            let s = text.as_ref();
            let mut buf: Option<String> = None;
            let mut byte_offset = 0usize;
            let mut has_rtl: Option<bool> = if s.is_ascii() { Some(false) } else { None };

            nom_parser::parse_tweet_with(s, |entity| match entity.entity_type {
                NomEntityType::Url => {
                    let Some(trim_bytes) = validate_url_nom(&entity, false) else {
                        return;
                    };
                    let url_end = entity.end - trim_bytes;
                    let url = &entity.value[..entity.value.len() - trim_bytes];
                    let out = buf.get_or_insert_with(|| String::with_capacity(s.len() + 256));
                    out.push_str(&s[byte_offset..entity.start]);
                    self.write_simple_url_link(url, out);
                    byte_offset = url_end;
                }
                NomEntityType::Hashtag => {
                    let hash_char = if entity.value.starts_with('#') {
                        '#'
                    } else {
                        '\u{FF03}'
                    };
                    let hashtag = &entity.value[hash_char.len_utf8()..];
                    let is_rtl = *has_rtl.get_or_insert_with(|| contains_rtl(s));
                    let out = buf.get_or_insert_with(|| String::with_capacity(s.len() + 256));
                    out.push_str(&s[byte_offset..entity.start]);
                    self.write_hashtag_link(hash_char, hashtag, is_rtl, out);
                    byte_offset = entity.end;
                }
                NomEntityType::Cashtag => {
                    let cashtag = &entity.value[1..];
                    let out = buf.get_or_insert_with(|| String::with_capacity(s.len() + 256));
                    out.push_str(&s[byte_offset..entity.start]);
                    self.write_cashtag_link(cashtag, out);
                    byte_offset = entity.end;
                }
                NomEntityType::Username => {
                    let at_char = if entity.value.starts_with('@') {
                        '@'
                    } else {
                        '\u{FF20}'
                    };
                    let value = &entity.value[at_char.len_utf8()..];
                    let out = buf.get_or_insert_with(|| String::with_capacity(s.len() + 256));
                    out.push_str(&s[byte_offset..entity.start]);
                    self.write_mention_link(at_char, value, "", false, out);
                    byte_offset = entity.end;
                }
                NomEntityType::List => {
                    let Some(slash_pos) = memchr::memchr(b'/', entity.value.as_bytes()) else {
                        return;
                    };
                    let at_char = if entity.value.starts_with('@') {
                        '@'
                    } else {
                        '\u{FF20}'
                    };
                    let value = &entity.value[at_char.len_utf8()..slash_pos];
                    let list_slug = &entity.value[slash_pos..];
                    let out = buf.get_or_insert_with(|| String::with_capacity(s.len() + 256));
                    out.push_str(&s[byte_offset..entity.start]);
                    self.write_mention_link(at_char, value, list_slug, true, out);
                    byte_offset = entity.end;
                }
                NomEntityType::UrlWithoutProtocol
                | NomEntityType::FederatedMention
                | NomEntityType::Emoji
                | NomEntityType::InvalidChar => {}
            });

            return match buf {
                Some(mut out) => {
                    out.push_str(&s[byte_offset..]);
                    out
                }
                None => text.into_owned(),
            };
        }

        let entities = self.extractor.extract_entities_with_indices(&text);
        self.autolink_entities(&text, &entities)
    }

    /// Auto-link the @username and @username/list references in the provided text.
    /// Links to @username references will have the username_class CSS classes added.
    /// Links to @username/list references will have the list_class CSS class added.
    ///
    pub fn autolink_usernames_and_lists(&self, text: &str) -> String {
        let entities = self.extractor.extract_mentions_or_lists_with_indices(text);
        self.autolink_entities(text, &entities)
    }

    /// Auto-link #hashtag references in the provided Tweet text. The #hashtag links will have the
    /// hashtag_class CSS class added.
    ///
    pub fn autolink_hashtags(&self, text: &str) -> String {
        let entities = self.extractor.extract_hashtags_with_indices(text);
        self.autolink_entities(text, &entities)
    }

    /// Auto-link URLs in the Tweet text provided.
    /// This only auto-links URLs with protocol.
    ///
    pub fn autolink_urls(&self, text: &str) -> String {
        let entities = self.extractor.extract_urls_with_indices(text);
        self.autolink_entities(text, &entities)
    }

    /// Auto-link $cashtag references in the provided Tweet text. The $cashtag links will have the
    /// cashtag_class CSS class added.
    ///
    pub fn autolink_cashtags(&self, text: &str) -> String {
        let entities = self.extractor.extract_cashtags_with_indices(text);
        self.autolink_entities(text, &entities)
    }
}

fn contains_rtl(s: &str) -> bool {
    for c in s.chars() {
        if ('\u{0600}'..='\u{06FF}').contains(&c)
            || ('\u{0750}'..='\u{077F}').contains(&c)
            || ('\u{0590}'..='\u{05FF}').contains(&c)
            || ('\u{FE70}'..='\u{FEFF}').contains(&c)
        {
            return true;
        }
    }

    false
}

#[inline]
fn needs_html_escape(bytes: &[u8]) -> bool {
    // All 5 HTML-special bytes ('"', '&', '\'', '<', '>') are <= b'>' (62).
    // Checking `b <= b'>'` first short-circuits ASCII letters and non-ASCII UTF-8 bytes
    // and enables LLVM auto-vectorization.
    bytes
        .iter()
        .any(|&b| b <= b'>' && matches!(b, b'<' | b'>' | b'&' | b'\'' | b'"'))
}

#[inline]
fn escape_html_into(s: &str, buf: &mut String) {
    if !needs_html_escape(s.as_bytes()) {
        buf.push_str(s);
        return;
    }
    escape_html_into_slow(s, buf);
}

#[cold]
fn escape_html_into_slow(s: &str, buf: &mut String) {
    let mut last = 0;
    for (i, ch) in s.bytes().enumerate() {
        let escaped = match ch {
            b'>' => "&gt;",
            b'<' => "&lt;",
            b'&' => "&amp;",
            b'\'' => "&#39;",
            b'"' => "&quot;",
            _ => continue,
        };
        if last < i {
            buf.push_str(&s[last..i]);
        }
        buf.push_str(escaped);
        last = i + 1;
    }

    if last < s.len() {
        buf.push_str(&s[last..]);
    }
}

/**
 * Adapted from <https://github.com/rust-lang/rust/blob/master/src/librustdoc/html/escape.rs>
 * Returns Cow::Borrowed if no escaping needed, avoiding allocation.
 */
fn escape_html(s: &str) -> Cow<'_, str> {
    if !needs_html_escape(s.as_bytes()) {
        return Cow::Borrowed(s);
    }

    let mut buf = String::with_capacity(s.len() + 32);
    escape_html_into_slow(s, &mut buf);
    Cow::Owned(buf)
}

fn escape_brackets(s: &str) -> Cow<'_, str> {
    let bytes = s.as_bytes();
    let Some(first) = memchr::memchr2(b'<', b'>', bytes) else {
        return Cow::Borrowed(s);
    };

    let mut buf = String::with_capacity(s.len() + 32);
    let mut last = 0;
    let mut pos = first;
    loop {
        buf.push_str(&s[last..pos]);
        buf.push_str(if bytes[pos] == b'<' { "&lt;" } else { "&gt;" });
        last = pos + 1;
        match memchr::memchr2(b'<', b'>', &bytes[last..]) {
            Some(offset) => pos = last + offset,
            None => break,
        }
    }

    if last < s.len() {
        buf.push_str(&s[last..]);
    }

    Cow::Owned(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{Entity, Type};

    #[test]
    fn test_escape_html() {
        let s = "foo <bar> baz & 'hmm' or \"hmm\"";
        assert_eq!(
            "foo &lt;bar&gt; baz &amp; &#39;hmm&#39; or &quot;hmm&quot;",
            escape_html(s)
        );
    }

    #[test]
    fn test_escape_brackets() {
        let s = "foo <bar> baz & 'hmm' or \"hmm\"";
        assert_eq!("foo &lt;bar&gt; baz & 'hmm' or \"hmm\"", escape_brackets(s));
    }

    // Test modifier that adds custom attributes
    struct TestAttributeModifier {
        add_for_hashtags: bool,
    }

    impl LinkAttributeModifier for TestAttributeModifier {
        fn modify(&self, entity: &Entity, attributes: &mut Vec<(String, String)>) {
            if self.add_for_hashtags && entity.t == entity::Type::HASHTAG {
                attributes.push(("data-test".to_string(), "hashtag-value".to_string()));
            }
        }
    }

    #[test]
    fn test_link_attribute_modifier_adds_attribute_to_hashtag() {
        let mut linker = Autolinker::new(false);
        linker.link_attribute_modifier = Some(Box::new(TestAttributeModifier {
            add_for_hashtags: true,
        }));

        let result = linker.autolink_hashtags("Check out #rust");

        // Should contain the custom attribute
        assert!(result.contains("data-test=\"hashtag-value\""));
        // Should still contain the standard hashtag link
        assert!(result.contains("href=\"https://twitter.com/search?q=%23rust\""));
    }

    #[test]
    fn test_link_attribute_modifier_not_applied_to_mentions() {
        let mut linker = Autolinker::new(false);
        linker.link_attribute_modifier = Some(Box::new(TestAttributeModifier {
            add_for_hashtags: true,
        }));

        let result = linker.autolink_usernames_and_lists("Hello @user");

        // Should NOT contain the custom attribute (it's only for hashtags)
        assert!(!result.contains("data-test"), "Result: {}", result);
        // Should still contain a link (the @ symbol is wrapped)
        assert!(result.contains("href="), "Result: {}", result);
        assert!(result.contains("user"), "Result: {}", result);
    }

    #[test]
    fn test_link_attribute_modifier_with_autolink() {
        let mut linker = Autolinker::new(true);
        linker.link_attribute_modifier = Some(Box::new(TestAttributeModifier {
            add_for_hashtags: true,
        }));

        let result = linker.autolink("#hashtag and @mention");

        // Hashtag should have the custom attribute
        assert!(
            result.contains("data-test=\"hashtag-value\""),
            "Result: {}",
            result
        );
        // Hashtag should have nofollow
        assert!(result.contains("rel=\"nofollow\""), "Result: {}", result);
        // The custom attribute should only appear once (only on hashtag, not mention)
        assert_eq!(result.matches("data-test").count(), 1, "Result: {}", result);
    }

    // Test modifier that modifies existing attributes
    struct OverrideModifier;

    impl LinkAttributeModifier for OverrideModifier {
        fn modify(&self, _entity: &Entity, attributes: &mut Vec<(String, String)>) {
            // Change the class attribute
            for (key, value) in attributes.iter_mut() {
                if key == "class" {
                    *value = "custom-class".to_string();
                }
            }
        }
    }

    #[test]
    fn test_link_attribute_modifier_can_override_class() {
        let mut linker = Autolinker::new(false);
        linker.link_attribute_modifier = Some(Box::new(OverrideModifier));

        let result = linker.autolink_hashtags("#test");

        // Should contain the overridden class
        assert!(result.contains("class=\"custom-class\""));
        // Should not contain the default class
        assert!(!result.contains("tweet-url hashtag"));
    }

    #[test]
    fn test_add_attribute_modifier_for_hashtags() {
        let mut linker = Autolinker::new(false);
        let modifier = AddAttributeModifier::new(
            vec![entity::Type::HASHTAG],
            "data-entity".to_string(),
            "hashtag".to_string(),
        );
        linker.link_attribute_modifier = Some(Box::new(modifier));

        let result = linker.autolink("#test @user");

        // Hashtag should have the custom attribute
        assert!(result.contains("data-entity=\"hashtag\""));
        // Should only appear once (not on the mention)
        assert_eq!(result.matches("data-entity").count(), 1);
    }

    #[test]
    fn test_add_attribute_modifier_for_multiple_types() {
        let mut linker = Autolinker::new(false);
        let modifier = AddAttributeModifier::new(
            vec![entity::Type::HASHTAG, entity::Type::MENTION],
            "data-tracked".to_string(),
            "true".to_string(),
        );
        linker.link_attribute_modifier = Some(Box::new(modifier));

        let result = linker.autolink("#test @user http://example.com");

        // Both hashtag and mention should have the attribute
        assert_eq!(result.matches("data-tracked=\"true\"").count(), 2);
    }

    #[test]
    fn test_replace_class_modifier() {
        let mut linker = Autolinker::new(false);
        let modifier = ReplaceClassModifier::new("my-custom-class".to_string());
        linker.link_attribute_modifier = Some(Box::new(modifier));

        let result = linker.autolink_hashtags("#test");

        // Should have the custom class
        assert!(result.contains("class=\"my-custom-class\""));
        // Should not have the default class
        assert!(!result.contains("tweet-url hashtag"));
    }

    #[test]
    fn test_autolink_entities_with_tco_url() {
        let linker = Autolinker::new(false);

        // Create an entity for a t.co URL with display and expanded URLs
        let entity = Entity {
            t: Type::URL,
            start: 0,
            end: 19,
            value: "http://t.co/0JG5Mcq",
            list_slug: "",
            display_url: "blog.twitter.com/2011/05/twitte…",
            expanded_url: "http://blog.twitter.com/2011/05/twitter-for-mac-update.html",
        };

        let entities = vec![entity];
        let text = "http://t.co/0JG5Mcq";
        let result = linker.autolink_entities(text, &entities);

        // Verify the result contains the special t.co URL structure
        assert!(result.contains("href=\"http://t.co/0JG5Mcq\""));
        assert!(result.contains("tco-ellipsis"));
        assert!(result.contains("js-display-url"));
        assert!(result.contains("blog.twitter.com/2011/05/twitte"));
        // Verify invisible spans for proper copy-paste behavior
        assert!(result.contains("style='position:absolute;left:-9999px;'"));
    }

    #[test]
    fn test_autolink_entities_mixed() {
        let linker = Autolinker::new(false);

        // Create entities for hashtag, mention, and URL
        let entities = vec![
            Entity {
                t: Type::HASHTAG,
                start: 0,
                end: 5,
                value: "test",
                list_slug: "",
                display_url: "",
                expanded_url: "",
            },
            Entity {
                t: Type::MENTION,
                start: 6,
                end: 11,
                value: "user",
                list_slug: "",
                display_url: "",
                expanded_url: "",
            },
            Entity {
                t: Type::URL,
                start: 12,
                end: 30,
                value: "http://example.com",
                list_slug: "",
                display_url: "",
                expanded_url: "",
            },
        ];

        let text = "#test @user http://example.com";
        let result = linker.autolink_entities(text, &entities);

        // Verify all entities are linked
        assert!(result.contains("href=\"https://twitter.com/search?q=%23test\""));
        assert!(result.contains("href=\"https://twitter.com/user\""));
        assert!(result.contains("href=\"http://example.com\""));
    }

    #[test]
    fn test_char_at_utf16_offset() {
        // ASCII text - UTF-16 offset equals char index
        assert_eq!(char_at_utf16_offset("hello", 0), Some('h'));
        assert_eq!(char_at_utf16_offset("hello", 4), Some('o'));
        assert_eq!(char_at_utf16_offset("hello", 99), None);

        // Emoji at start (🔥 is U+1F525, takes 2 UTF-16 code units)
        let text = "🔥hello";
        assert_eq!(char_at_utf16_offset(text, 0), Some('🔥'));
        assert_eq!(char_at_utf16_offset(text, 2), Some('h')); // After emoji (2 UTF-16 units)
        assert_eq!(char_at_utf16_offset(text, 3), Some('e'));

        // Multiple emoji
        let text = "🔥🔥🔥 @test";
        assert_eq!(char_at_utf16_offset(text, 0), Some('🔥'));
        assert_eq!(char_at_utf16_offset(text, 2), Some('🔥'));
        assert_eq!(char_at_utf16_offset(text, 4), Some('🔥'));
        assert_eq!(char_at_utf16_offset(text, 6), Some(' '));
        assert_eq!(char_at_utf16_offset(text, 7), Some('@'));
    }

    #[test]
    fn test_autolink_with_emoji_before_mention() {
        let linker = Autolinker::new(false);

        // 🔥 takes 2 UTF-16 code units, so @test starts at UTF-16 offset 2
        let result = linker.autolink("🔥@test");
        assert!(
            result.contains("🔥@<a"),
            "Emoji should be before the @ symbol: {}",
            result
        );
        assert!(
            result.contains("href=\"https://twitter.com/test\""),
            "Should link to correct user: {}",
            result
        );
    }

    #[test]
    fn test_autolink_with_multiple_emoji_before_entities() {
        let linker = Autolinker::new(false);

        // Three 🔥 emoji = 6 UTF-16 code units, then space, then @
        let result = linker.autolink("🔥🔥🔥 @elonmusk");
        assert!(
            result.contains("🔥🔥🔥 @<a"),
            "All emoji should be preserved before mention: {}",
            result
        );
        assert!(
            result.contains("href=\"https://twitter.com/elonmusk\""),
            "Should link to correct user: {}",
            result
        );
        // Ensure the username is correct (not corrupted by offset issues)
        assert!(
            result.contains(">elonmusk</a>"),
            "Username should be complete: {}",
            result
        );
    }

    #[test]
    fn test_autolink_with_emoji_before_hashtag() {
        let linker = Autolinker::new(false);

        let result = linker.autolink("🎉🚀✨ #excited");
        assert!(
            result.contains("🎉🚀✨ "),
            "All emoji should be preserved: {}",
            result
        );
        assert!(
            result.contains("href=\"https://twitter.com/search?q=%23excited\""),
            "Should link to correct hashtag: {}",
            result
        );
        assert!(
            result.contains(">excited</a>") || result.contains(">#excited</a>"),
            "Hashtag text should be complete: {}",
            result
        );
    }

    #[test]
    fn test_autolink_complex_emoji_text() {
        let linker = Autolinker::new(false);

        // This is the exact test case from the benchmark that was failing
        let text = "🔥🔥🔥 @elonmusk dropping 💣💣💣 news about #Tesla $TSLA 🚗⚡";
        let result = linker.autolink(text);

        // Check all entities are properly linked
        assert!(
            result.contains("href=\"https://twitter.com/elonmusk\""),
            "Should link mention: {}",
            result
        );
        assert!(
            result.contains("href=\"https://twitter.com/search?q=%23Tesla\""),
            "Should link hashtag: {}",
            result
        );
        assert!(
            result.contains("href=\"https://twitter.com/search?q=%24TSLA\""),
            "Should link cashtag: {}",
            result
        );

        // Verify text is not corrupted
        assert!(
            result.contains("🔥🔥🔥 @<a"),
            "Start emoji preserved: {}",
            result
        );
        assert!(
            result.contains(">elonmusk</a> dropping 💣💣💣"),
            "Middle text preserved: {}",
            result
        );
    }
}
