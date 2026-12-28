// Copyright 2025 Robert Sayre
// Licensed under the Apache License, Version 2.0
// http://www.apache.org/licenses/LICENSE-2.0

//! Nom-based parser for twitter-text.
//!
//! This module provides a high-performance parser using nom combinators
//! instead of Pest's VM-based interpreter. It translates the permissive
//! grammar from twitter_text.pest, with TLD and emoji validation done
//! externally via phf and the emojis crate.

pub mod cashtag;
pub mod common;
pub mod emoji;
pub mod entity;
pub mod hashtag;
pub mod mention;
pub mod url;

pub use entity::{NomEntity, NomEntityType};

/// Get the last character of a string slice efficiently.
/// For ASCII-only strings this is O(1), otherwise O(n) in the worst case.
#[inline]
fn last_char(s: &str) -> Option<char> {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let last_byte = bytes[bytes.len() - 1];
    if last_byte < 128 {
        // ASCII - O(1)
        Some(last_byte as char)
    } else {
        // Non-ASCII - need to find char boundary
        s.chars().last()
    }
}

/// Parse a tweet and return all entities found.
///
/// This is the main entry point for the nom parser. It scans through
/// the input text and extracts all entities (URLs, mentions, hashtags,
/// cashtags, emoji, and invalid characters).
///
/// # Arguments
/// * `input` - The tweet text to parse
///
/// # Returns
/// A vector of `NomEntity` structs, sorted by start position.
pub fn parse_tweet(input: &str) -> Vec<NomEntity<'_>> {
    let mut entities = Vec::with_capacity(8);
    parse_tweet_with(input, |entity| entities.push(entity));
    entities
}

/// 128-byte ASCII classification table for `parse_tweet_with`:
/// 0 = special trigger (@, #, $, *, +, control chars)
/// 1 = plain skip ASCII punctuation/whitespace (cannot start an entity)
/// 2 = plain skip AND safe terminator for fast ASCII word skip
/// 3 = ASCII alphanumeric (word char / potential URL start / keycap digit)
const ASCII_TWEET_CLASS: [u8; 128] = {
    let mut t = [0u8; 128];
    let mut i = 0;
    while i < 128 {
        let b = i as u8;
        if b.is_ascii_alphanumeric() {
            t[i] = 3;
        } else if matches!(
            b,
            b' ' | b','
                | b'!'
                | b'?'
                | b'\''
                | b'"'
                | b')'
                | b']'
                | b'}'
                | b';'
                | b'\n'
                | b'\r'
                | b'\t'
        ) {
            t[i] = 2;
        } else if matches!(
            b,
            b'.' | b'-'
                | b'_'
                | b'('
                | b'['
                | b'{'
                | b':'
                | b'<'
                | b'>'
                | b'/'
                | b'\\'
                | b'|'
                | b'`'
                | b'~'
                | b'='
                | b'&'
                | b'^'
                | b'%'
        ) {
            t[i] = 1;
        }
        i += 1;
    }
    t
};

/// Streaming variant of [`parse_tweet`] that invokes `emit` for each entity
/// in document order without allocating an intermediate `Vec<NomEntity>`.
pub fn parse_tweet_with<'a, F: FnMut(NomEntity<'a>)>(input: &'a str, mut emit: F) {
    let mut pos = 0;
    let bytes = input.as_bytes();
    let len = bytes.len();

    while pos < len {
        let b = bytes[pos];

        if b < 128 {
            let class = ASCII_TWEET_CLASS[b as usize];

            // Fast path: plain ASCII punctuation/whitespace that cannot start any entity
            if class == 1 || class == 2 {
                pos += 1;
                while pos < len {
                    let nb = bytes[pos];
                    if nb < 128 && matches!(ASCII_TWEET_CLASS[nb as usize], 1 | 2) {
                        pos += 1;
                    } else {
                        break;
                    }
                }
                continue;
            }

            // Fast ASCII word skip: an ASCII alphanumeric run followed by EOF, a safe
            // word-terminating ASCII char (class 2), or a sentence-ending period cannot
            // contain any URL, mention, hashtag, cashtag, RT prefix, or keycap emoji.
            if class == 3 {
                let mut j = pos + 1;
                while j < len {
                    let nb = bytes[j];
                    if nb < 128 && ASCII_TWEET_CLASS[nb as usize] == 3 {
                        j += 1;
                    } else {
                        break;
                    }
                }
                if j == len {
                    break;
                }
                let end_b = bytes[j];
                if end_b < 128 {
                    if ASCII_TWEET_CLASS[end_b as usize] == 2 {
                        pos = j + 1;
                        continue;
                    }
                    if end_b == b'.'
                        && matches!(bytes.get(j + 1), None | Some(b' ' | b'\n' | b'\r' | b'\t'))
                    {
                        pos = j + 1;
                        continue;
                    }
                }
            }

            let remaining = &input[pos..];
            let prev_char = if pos > 0 {
                last_char(&input[..pos])
            } else {
                None
            };

            // Try to match an entity at this position
            if let Some((entity, consumed)) = try_parse_entity(input, remaining, pos, prev_char) {
                emit(entity);
                pos += consumed;
            } else if b == b'$' {
                // $ followed by URL-like content should be skipped
                let skip = skip_invalid_cashtag_url(&remaining[1..]);
                pos += 1 + skip;
            } else if b == b'@' {
                // @ followed by URL-like content (email) should skip
                let skip = skip_email_domain(&remaining[1..]);
                pos += 1 + skip;
            } else if matches!(b, b'#' | b'*' | b'+' | b'0'..=b'9') {
                // These ASCII chars can start keycap emoji sequences (e.g., 1⃣)
                if let Some((matched, consumed)) = emoji::try_parse_emoji(remaining) {
                    emit(NomEntity::new(
                        NomEntityType::Emoji,
                        matched,
                        pos,
                        pos + consumed,
                    ));
                    pos += consumed;
                } else {
                    pos += 1;
                }
            } else {
                pos += 1;
            }
        } else {
            // Zero-decode UTF-8 lead-byte fast skip for non-ASCII scripts that can NEVER
            // start any entity (URL/mention/hashtag/emoji/invalid_char):
            // - 0xD0..=0xDF: 2-byte UTF-8 (Cyrillic, Hebrew, Arabic, Syriac, Thaana: U+0400..U+07FF)
            // - 0xE4..=0xEE: 3-byte UTF-8 (CJK Unified Ideographs, Hangul Syllables, etc.: U+4000..U+EFFF)
            // - 0xE3 + 0x81..=0x83: 3-byte UTF-8 (Hiragana & Katakana: U+3040..U+30FF)
            if (0xE4..=0xEE).contains(&b) {
                pos += 3;
                while pos < len && (0xE4..=0xEE).contains(&bytes[pos]) {
                    pos += 3;
                }
                continue;
            }
            if (0xD0..=0xDF).contains(&b) {
                pos += 2;
                while pos < len && (0xD0..=0xDF).contains(&bytes[pos]) {
                    pos += 2;
                }
                continue;
            }
            if b == 0xE3 && pos + 2 < len && (0x81..=0x83).contains(&bytes[pos + 1]) {
                pos += 3;
                continue;
            }

            // Remaining non-ASCII lead bytes: decode UTF-8
            let remaining = &input[pos..];
            let c = remaining.chars().next().unwrap();
            let char_len = c.len_utf8();

            if matches!(c, '\u{ff20}' | '\u{ff03}') || url::is_latin_accent(c) {
                let prev_char = if pos > 0 {
                    last_char(&input[..pos])
                } else {
                    None
                };
                if let Some((entity, consumed)) = try_parse_entity(input, remaining, pos, prev_char)
                {
                    emit(entity);
                    pos += consumed;
                    continue;
                }
                if c == '\u{ff20}' {
                    // Fullwidth @ - check for email domain
                    let skip = skip_email_domain(&remaining[char_len..]);
                    pos += char_len + skip;
                    continue;
                }
            } else if common::is_invalid_char(c) {
                emit(NomEntity::new(
                    NomEntityType::InvalidChar,
                    &remaining[..char_len],
                    pos,
                    pos + char_len,
                ));
                pos += char_len;
                continue;
            } else if emoji::is_emoji_start(c) {
                // Try to parse a potential emoji sequence
                if let Some((matched, consumed)) = emoji::try_parse_emoji(remaining) {
                    emit(NomEntity::new(
                        NomEntityType::Emoji,
                        matched,
                        pos,
                        pos + consumed,
                    ));
                    pos += consumed;
                    continue;
                }
            }

            pos += char_len;
        }
    }
}

/// Parse a tweet and return only mention entities (usernames and lists).
/// This is optimized for the case where only mentions are needed.
/// Uses memchr to skip directly to @ characters, avoiding all URL/hashtag parsing.
pub fn parse_mentions_only(input: &str) -> Vec<NomEntity<'_>> {
    let mut entities = Vec::with_capacity(8);
    parse_mentions_only_with(input, |e| entities.push(e));
    entities
}

/// Streaming variant of [`parse_mentions_only`] using single-pass `memchr2`.
pub fn parse_mentions_only_with<'a, F: FnMut(NomEntity<'a>)>(input: &'a str, mut emit: F) {
    let bytes = input.as_bytes();
    let mut pos = 0;

    while pos < bytes.len() {
        // Single-pass SIMD scan for ASCII '@' or UTF-8 lead byte 0xEF of fullwidth '＠' (EF BC A0)
        let Some(offset) = memchr::memchr2(b'@', 0xEF, &bytes[pos..]) else {
            break;
        };
        pos += offset;

        let prefix_len = if bytes[pos] == b'@' {
            1
        } else if bytes.get(pos + 1..pos + 3) == Some(&[0xBC, 0xA0]) {
            3
        } else {
            pos += 1;
            continue;
        };

        // Check predecessor - mentions shouldn't be preceded by certain characters
        // Exception: RT@ pattern
        if pos > 0 {
            let prev_byte = bytes[pos - 1];
            if prev_byte < 128 {
                // Check for invalid ASCII prefix characters
                let is_invalid_prefix = prev_byte.is_ascii_alphanumeric()
                    || prev_byte == b'_'
                    || prev_byte == b'@'
                    || prev_byte == b'!'
                    || prev_byte == b'#'
                    || prev_byte == b'$'
                    || prev_byte == b'%'
                    || prev_byte == b'&'
                    || prev_byte == b'*'
                    || prev_byte == b'='
                    || prev_byte == b'/';

                if is_invalid_prefix {
                    // Check for RT exception
                    if !is_rt_prefix_before(input, pos) {
                        pos += prefix_len;
                        continue;
                    }
                } else if !matches!(prev_byte, b' ' | b'\t' | b'\n' | b'\r')
                    && is_inside_url_at(input, pos)
                {
                    pos += prefix_len;
                    continue;
                }
            } else {
                // Non-ASCII predecessor: reject fullwidth @ (U+FF20)
                if pos >= 3
                    && bytes[pos - 3] == 0xEF
                    && bytes[pos - 2] == 0xBC
                    && bytes[pos - 1] == 0xA0
                {
                    pos += prefix_len;
                    continue;
                }
                if is_inside_url_at(input, pos) {
                    pos += prefix_len;
                    continue;
                }
            }
        }

        let remaining = &input[pos..];

        // Try to parse a mention (username, list, or federated)
        if let Ok((after, (matched, mention_type))) = mention::parse_any_mention(remaining) {
            let consumed = matched.len();
            match mention_type {
                mention::MentionType::Federated => {
                    // Federated mentions follow Mastodon rules and don't use Twitter's invalid suffix check
                    let prev_char = if pos > 0 {
                        last_char(&input[..pos])
                    } else {
                        None
                    };
                    if !prev_char.is_some_and(mention::invalid_federated_predecessor) {
                        emit(NomEntity::new(
                            NomEntityType::FederatedMention,
                            matched,
                            pos,
                            pos + consumed,
                        ));
                    }
                    pos += consumed;
                    continue;
                }
                mention::MentionType::List(slug_start) => {
                    let has_invalid_suffix = if let Some(next_char) = after.chars().next() {
                        next_char == '@'
                            || next_char == '\u{ff20}'
                            || next_char == '-'
                            || url::is_latin_accent(next_char)
                            || after.starts_with("://")
                    } else {
                        false
                    };
                    if !has_invalid_suffix {
                        emit(NomEntity::new_list(
                            matched,
                            pos,
                            pos + consumed,
                            pos + slug_start,
                        ));
                        pos += consumed;
                        continue;
                    }
                }
                mention::MentionType::Username => {
                    let has_invalid_suffix = if let Some(next_char) = after.chars().next() {
                        next_char == '@'
                            || next_char == '\u{ff20}'
                            || next_char == '-'
                            || url::is_latin_accent(next_char)
                            || after.starts_with("://")
                    } else {
                        false
                    };
                    if !has_invalid_suffix {
                        emit(NomEntity::new(
                            NomEntityType::Username,
                            matched,
                            pos,
                            pos + consumed,
                        ));
                        pos += consumed;
                        continue;
                    }
                }
            }
        }

        // Failed to parse - skip this @ and continue
        pos += prefix_len;
    }
}

/// Parse a tweet and return only cashtag entities.
/// This is optimized for the case where only cashtags are needed.
/// Uses memchr to skip directly to $ characters, avoiding all URL/mention/hashtag parsing.
pub fn parse_cashtags_only(input: &str) -> Vec<NomEntity<'_>> {
    let mut entities = Vec::with_capacity(4);
    parse_cashtags_only_with(input, |e| entities.push(e));
    entities
}

/// Streaming variant of [`parse_cashtags_only`].
pub fn parse_cashtags_only_with<'a, F: FnMut(NomEntity<'a>)>(input: &'a str, mut emit: F) {
    let bytes = input.as_bytes();
    let mut pos = 0;

    while pos < bytes.len() {
        // Use memchr to find the next $ character (SIMD-accelerated)
        let remaining_bytes = &bytes[pos..];

        let dollar_offset = match memchr::memchr(b'$', remaining_bytes) {
            Some(offset) => offset,
            None => break, // No more $ in the text
        };

        pos += dollar_offset;

        // Check predecessor - cashtags must be preceded by whitespace (ASCII or Unicode) or start of input
        if pos > 0 {
            let prev_byte = bytes[pos - 1];
            let is_space = if prev_byte < 128 {
                matches!(prev_byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
            } else {
                input[..pos].chars().last().is_some_and(common::is_space)
            };
            if !is_space {
                pos += 1;
                continue;
            }
        }

        let remaining = &input[pos..];

        // Try to parse a cashtag
        if let Ok((_, matched)) = cashtag::parse_cashtag(remaining) {
            let consumed = matched.len();
            emit(NomEntity::new(
                NomEntityType::Cashtag,
                matched,
                pos,
                pos + consumed,
            ));
            pos += consumed;
            continue;
        }

        // Failed to parse - skip this $ and continue
        pos += 1;
    }
}

/// Parse a tweet and return only hashtag entities.
/// This is optimized for the case where only hashtags are needed.
/// Uses memchr to skip directly to # characters, avoiding all URL/mention/cashtag parsing.
pub fn parse_hashtags_only(input: &str) -> Vec<NomEntity<'_>> {
    let mut entities = Vec::with_capacity(8);
    parse_hashtags_only_with(input, |e| entities.push(e));
    entities
}

/// Streaming variant of [`parse_hashtags_only`] using single-pass `memchr2`.
pub fn parse_hashtags_only_with<'a, F: FnMut(NomEntity<'a>)>(input: &'a str, mut emit: F) {
    let bytes = input.as_bytes();
    let mut pos = 0;

    while pos < bytes.len() {
        // Single-pass SIMD scan for ASCII '#' or UTF-8 lead byte 0xEF of fullwidth '＃' (EF BC 83)
        let Some(offset) = memchr::memchr2(b'#', 0xEF, &bytes[pos..]) else {
            break;
        };
        pos += offset;

        let prefix_len = if bytes[pos] == b'#' {
            1
        } else if bytes.get(pos + 1..pos + 3) == Some(&[0xBC, 0x83]) {
            3
        } else {
            pos += 1;
            continue;
        };

        // Check predecessor - hashtags shouldn't be preceded by & or letter/mark
        if pos > 0 {
            let prev_byte = bytes[pos - 1];
            if prev_byte < 128 {
                if !matches!(prev_byte, b' ' | b'\t' | b'\n' | b'\r')
                    && (!hashtag::valid_hashtag_predecessor(prev_byte as char)
                        || is_inside_url_at(input, pos))
                {
                    pos += prefix_len;
                    continue;
                }
            } else {
                let before = &input[..pos];
                if let Some(prev_char) = last_char(before)
                    && !hashtag::valid_hashtag_predecessor(prev_char)
                {
                    pos += prefix_len;
                    continue;
                }

                // Check if this # is part of a URL (e.g., http://example.com/#hash or example.com/page1#hash)
                if is_inside_url_at(input, pos) {
                    pos += prefix_len;
                    continue;
                }
            }
        }

        let remaining = &input[pos..];

        // Check for invalid hashtag: # followed by URL protocol (case-insensitive)
        let after_hash = &remaining[prefix_len..];
        let after_bytes = after_hash.as_bytes();
        if after_bytes
            .get(..7)
            .is_some_and(|b| b.eq_ignore_ascii_case(b"http://"))
            || after_bytes
                .get(..8)
                .is_some_and(|b| b.eq_ignore_ascii_case(b"https://"))
        {
            pos += prefix_len;
            continue;
        }

        // Try to parse a hashtag
        if let Ok((_, matched)) = hashtag::parse_hashtag(remaining) {
            let consumed = matched.len();
            emit(NomEntity::new(
                NomEntityType::Hashtag,
                matched,
                pos,
                pos + consumed,
            ));
            pos += consumed;
            continue;
        }

        // Failed to parse - skip this # and continue
        pos += prefix_len;
    }
}

/// Lookup table for ASCII characters that cannot precede a URL without protocol (UWP).
const ASCII_INVALID_UWP_PRED: [bool; 128] = {
    let mut t = [false; 128];
    let mut b = 0usize;
    while b < 128 {
        let ch = b as u8;
        if ch.is_ascii_alphanumeric()
            || ch == b'@'
            || ch == b'#'
            || ch == b'$'
            || ch == b'_'
            || ch == b'-'
            || ch == b'.'
        {
            t[b] = true;
        }
        b += 1;
    }
    t
};

/// Check if a character is an invalid predecessor for a URL without protocol (UWP).
#[inline(always)]
fn is_invalid_uwp_predecessor(c: char) -> bool {
    let cp = c as u32;
    if cp < 128 {
        ASCII_INVALID_UWP_PRED[cp as usize]
    } else {
        c == '\u{ff20}' || c == '\u{ff03}' || url::is_latin_accent(c)
    }
}

/// Check if `offset` sits inside a failed protocol URL token (i.e. "://" appears
/// before `offset` without an intervening space or CJK URL delimiter).
#[inline]
fn is_after_protocol_in_token(full_input: &str, offset: usize) -> bool {
    if offset < 3 {
        return false;
    }
    let before = &full_input[..offset];
    let before_bytes = before.as_bytes();

    let mut last_delim = 0;
    for (i, &b) in before_bytes.iter().enumerate().rev() {
        if b == b' ' || b == b'\n' || b == b'\r' || b == b'\t' {
            last_delim = i + 1;
            break;
        }
        if b >= 128 {
            let mut start = i;
            while start > 0 && (before_bytes[start] & 0xC0) == 0x80 {
                start -= 1;
            }
            let suffix = &before[start..];
            if let Some((j, c)) = suffix
                .char_indices()
                .rev()
                .find(|(_, c)| common::is_space(*c) || is_url_delimiter(*c))
            {
                last_delim = start + j + c.len_utf8();
            }
            break;
        }
    }

    let since_bytes = &before_bytes[last_delim..];
    if let Some(colon_pos) = memchr::memchr(b':', since_bytes)
        && since_bytes.get(colon_pos + 1..colon_pos + 3) == Some(b"//")
    {
        return true;
    }
    false
}

/// Check if there is a dot before the next space/EOF.
#[inline]
fn has_dot_before_space(input: &str) -> bool {
    let bytes = input.as_bytes();
    for &b in bytes {
        if b == b'.' {
            return true;
        }
        if b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' {
            return false;
        }
        if b >= 128 {
            for c in input.chars() {
                if c == '.' {
                    return true;
                }
                if common::is_space(c) {
                    return false;
                }
            }
            return false;
        }
    }
    false
}

/// Skip `#http://domain` or `@http://domain` invalid prefix+protocol+domain sequences.
fn skip_prefix_protocol_domain(after_prefix: &str) -> usize {
    let b = after_prefix.as_bytes();
    let proto_len = if b
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"https://"))
    {
        8
    } else if b
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"http://"))
    {
        7
    } else {
        return 0;
    };
    let rest = &after_prefix[proto_len..];
    let domain_len = rest
        .bytes()
        .take_while(|&c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c == b'.')
        .count();
    proto_len + domain_len
}

/// Parse a tweet and return only URL entities (with and without protocol).
/// This is optimized for the case where only URLs are needed.
pub fn parse_urls_only(input: &str, include_without_protocol: bool) -> Vec<NomEntity<'_>> {
    let mut entities = Vec::with_capacity(4);
    parse_urls_only_with(input, include_without_protocol, |e| entities.push(e));
    entities
}

/// Streaming variant of [`parse_urls_only`] that uses SIMD `memchr`/`memchr2` to skip
/// plain prose without dots or colons, invoking `emit` for each URL found.
pub fn parse_urls_only_with<'a, F: FnMut(NomEntity<'a>)>(
    input: &'a str,
    include_without_protocol: bool,
    mut emit: F,
) {
    let bytes = input.as_bytes();
    let mut pos = 0;

    while pos < bytes.len() {
        // Jump directly to the next '.' or ':' (or only ':' when protocol is required)
        let rel = if include_without_protocol {
            memchr::memchr2(b'.', b':', &bytes[pos..])
        } else {
            memchr::memchr(b':', &bytes[pos..])
        };

        let hit = match rel {
            Some(off) => pos + off,
            None => break,
        };

        // Fast-reject non-URL punctuation:
        // - ':' only matters if followed by "//"
        // - '.' only matters if surrounded by potential domain characters (alnum or non-ASCII)
        if bytes[hit] == b':' {
            if bytes.get(hit + 1..hit + 3) != Some(b"//") {
                pos = hit + 1;
                continue;
            }
        } else {
            let prev_ok =
                hit > pos && (bytes[hit - 1].is_ascii_alphanumeric() || bytes[hit - 1] >= 128);
            let next_ok = bytes
                .get(hit + 1)
                .is_some_and(|&nb| nb.is_ascii_alphanumeric() || nb >= 128);
            if !prev_ok || !next_ok {
                pos = hit + 1;
                continue;
            }
        }

        // Scan backwards from `hit` to the start of the current whitespace-delimited token
        // (never moving before `pos`).
        let mut token_start = pos;
        let mut i = hit;
        while i > pos {
            i -= 1;
            let b = bytes[i];
            if b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' {
                token_start = i + 1;
                break;
            }
        }

        // Scan this token from `token_start` until ASCII whitespace or EOF.
        let mut cur = token_start;
        let mut prev_char = if cur > 0 {
            last_char(&input[..cur])
        } else {
            None
        };

        while cur < bytes.len() {
            let b = bytes[cur];

            if b < 128 {
                if b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' {
                    cur += 1;
                    break;
                }

                if b == b'@' {
                    let remaining = &input[cur..];
                    let proto_skip = skip_prefix_protocol_domain(&remaining[1..]);
                    if proto_skip > 0 {
                        let total = 1 + proto_skip;
                        prev_char = last_char(&remaining[..total]);
                        cur += total;
                        continue;
                    }
                    if let Ok((_, (matched, _))) = mention::parse_any_mention(remaining) {
                        let consumed = matched.len();
                        prev_char = last_char(matched);
                        cur += consumed;
                        continue;
                    }
                    let skip = skip_email_domain(&remaining[1..]);
                    let total = 1 + skip;
                    prev_char = last_char(&remaining[..total]);
                    cur += total;
                    continue;
                }

                if b == b'#' {
                    let remaining = &input[cur..];
                    let proto_skip = skip_prefix_protocol_domain(&remaining[1..]);
                    if proto_skip > 0 {
                        let total = 1 + proto_skip;
                        prev_char = last_char(&remaining[..total]);
                        cur += total;
                        continue;
                    }
                    if prev_char.is_none_or(hashtag::valid_hashtag_predecessor)
                        && let Ok((_, matched)) = hashtag::parse_hashtag(remaining)
                    {
                        let consumed = matched.len();
                        prev_char = last_char(matched);
                        cur += consumed;
                        continue;
                    }
                    prev_char = Some('#');
                    cur += 1;
                    continue;
                }

                if b == b'$' {
                    let remaining = &input[cur..];
                    if prev_char.is_none_or(common::is_space)
                        && let Ok((_, matched)) = cashtag::parse_cashtag(remaining)
                    {
                        let consumed = matched.len();
                        prev_char = last_char(matched);
                        cur += consumed;
                        continue;
                    }
                    let skip = skip_invalid_cashtag_url(&remaining[1..]);
                    let total = 1 + skip;
                    prev_char = last_char(&remaining[..total]);
                    cur += total;
                    continue;
                }

                if !b.is_ascii_alphanumeric() {
                    prev_char = Some(b as char);
                    cur += 1;
                    continue;
                }

                let remaining = &input[cur..];

                // Try protocol URL (http:// or https://)
                if (b == b'h' || b == b'H')
                    && !matches!(prev_char, Some('@' | '#' | '$' | '\u{ff20}' | '\u{ff03}'))
                    && let Ok((_, (matched, host_start, host_end))) = url::parse_url(remaining)
                {
                    let consumed = matched.len();
                    emit(NomEntity::new_url(
                        NomEntityType::Url,
                        matched,
                        cur,
                        cur + consumed,
                        cur + host_start,
                        cur + host_end,
                    ));
                    prev_char = last_char(matched);
                    cur += consumed;
                    continue;
                }

                // Try URL without protocol if enabled
                if include_without_protocol
                    && !prev_char.is_some_and(is_invalid_uwp_predecessor)
                    && !is_after_protocol_in_token(input, cur)
                    && has_dot_before_space(remaining)
                    && let Ok((after, (matched, host_start, host_end))) =
                        url::parse_url_without_protocol(remaining)
                    && !after.starts_with('@')
                    && !after.starts_with('\u{ff20}')
                    && !looks_like_email_continuation(after)
                {
                    let consumed = matched.len();
                    emit(NomEntity::new_url(
                        NomEntityType::UrlWithoutProtocol,
                        matched,
                        cur,
                        cur + consumed,
                        cur + host_start,
                        cur + host_end,
                    ));
                    prev_char = last_char(matched);
                    cur += consumed;
                    continue;
                }

                prev_char = Some(b as char);
                cur += 1;
            } else {
                // Non-ASCII character
                let remaining = &input[cur..];
                let c = remaining.chars().next().unwrap();
                let char_len = c.len_utf8();

                if c == '\u{ff20}' {
                    let proto_skip = skip_prefix_protocol_domain(&remaining[char_len..]);
                    if proto_skip > 0 {
                        let total = char_len + proto_skip;
                        prev_char = last_char(&remaining[..total]);
                        cur += total;
                        continue;
                    }
                    if let Ok((_, (matched, _))) = mention::parse_any_mention(remaining) {
                        let consumed = matched.len();
                        prev_char = last_char(matched);
                        cur += consumed;
                        continue;
                    }
                    let skip = skip_email_domain(&remaining[char_len..]);
                    let total = char_len + skip;
                    prev_char = last_char(&remaining[..total]);
                    cur += total;
                    continue;
                }

                if c == '\u{ff03}' {
                    let proto_skip = skip_prefix_protocol_domain(&remaining[char_len..]);
                    if proto_skip > 0 {
                        let total = char_len + proto_skip;
                        prev_char = last_char(&remaining[..total]);
                        cur += total;
                        continue;
                    }
                    if prev_char.is_none_or(hashtag::valid_hashtag_predecessor)
                        && let Ok((_, matched)) = hashtag::parse_hashtag(remaining)
                    {
                        let consumed = matched.len();
                        prev_char = last_char(matched);
                        cur += consumed;
                        continue;
                    }
                    prev_char = Some(c);
                    cur += char_len;
                    continue;
                }

                // Try non-ASCII Latin-accent UWP start (e.g. "Über.com", "École.fr")
                if include_without_protocol
                    && url::is_latin_accent(c)
                    && !prev_char.is_some_and(is_invalid_uwp_predecessor)
                    && !is_after_protocol_in_token(input, cur)
                    && has_dot_before_space(remaining)
                    && let Ok((after, (matched, host_start, host_end))) =
                        url::parse_url_without_protocol(remaining)
                    && !after.starts_with('@')
                    && !after.starts_with('\u{ff20}')
                    && !looks_like_email_continuation(after)
                {
                    let consumed = matched.len();
                    emit(NomEntity::new_url(
                        NomEntityType::UrlWithoutProtocol,
                        matched,
                        cur,
                        cur + consumed,
                        cur + host_start,
                        cur + host_end,
                    ));
                    prev_char = last_char(matched);
                    cur += consumed;
                    continue;
                }

                prev_char = Some(c);
                cur += char_len;
            }
        }

        pos = cur.max(hit + 1);
    }
}

/// Check if byte position `pos` in `input` falls inside a URL starting earlier
/// in the same non-whitespace token (e.g. `http://example.com/#tag`,
/// `example.com/page1#tag`, `http://example.com/foo,@user`).
#[inline]
fn is_inside_url_at(input: &str, pos: usize) -> bool {
    let before = &input[..pos];
    let bytes = before.as_bytes();

    // Find start of current token (back to ASCII/Unicode whitespace or CJK delimiter)
    let mut token_start = 0;
    for (i, &b) in bytes.iter().enumerate().rev() {
        if b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' {
            token_start = i + 1;
            break;
        }
        if b >= 128 {
            let mut start = i;
            while start > 0 && (bytes[start] & 0xC0) == 0x80 {
                start -= 1;
            }
            let suffix = &before[start..];
            if let Some((j, c)) = suffix
                .char_indices()
                .rev()
                .find(|(_, c)| common::is_space(*c) || is_url_delimiter(*c))
            {
                token_start = start + j + c.len_utf8();
                break;
            }
        }
    }

    let prefix = &before[token_start..];
    // Quick exit: a URL covering `pos` must have either "://" or a "." before `pos`
    if !prefix.contains("://") && !prefix.contains('.') {
        return false;
    }

    // Try matching a protocol URL starting at any "http://" or "https://" in the token
    let token_from_start = &input[token_start..];
    if let Some(proto_rel) = find_protocol_in(prefix) {
        let url_start = token_start + proto_rel;
        if let Ok((_, (matched, host_start, host_end))) = url::parse_url(&input[url_start..])
            && url_start + matched.len() > pos
        {
            let host = &matched[host_start..host_end];
            if host_has_valid_tld_or_ip(host) {
                return true;
            }
        }
    }

    // Try matching a UWP URL starting at token_start (or after leading open punctuation like '(')
    let trimmed_start = token_from_start
        .bytes()
        .take_while(|&b| matches!(b, b'(' | b'[' | b'{' | b'"' | b'\'' | b'<'))
        .count();
    let uwp_start = token_start + trimmed_start;
    if uwp_start < pos
        && let Ok((_, (matched, host_start, host_end))) =
            url::parse_url_without_protocol(&input[uwp_start..])
        && uwp_start + matched.len() > pos
    {
        let host = &matched[host_start..host_end];
        if host_has_valid_tld_or_ip(host) {
            return true;
        }
    }

    false
}

/// Find the byte offset of "http://" or "https://" (case-insensitive) within `s`.
fn find_protocol_in(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i + 7 <= bytes.len() {
        if (bytes[i] == b'h' || bytes[i] == b'H')
            && (bytes[i..i + 7].eq_ignore_ascii_case(b"http://")
                || (i + 8 <= bytes.len() && bytes[i..i + 8].eq_ignore_ascii_case(b"https://")))
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Quick check whether a parsed URL host has a valid TLD, is `t.co`, or is an IP literal.
fn host_has_valid_tld_or_ip(host: &str) -> bool {
    if host.eq_ignore_ascii_case("t.co")
        || host.starts_with('[')
        || host.parse::<std::net::Ipv4Addr>().is_ok()
    {
        return true;
    }
    if let Some(dot) = host.rfind('.') {
        crate::tlds::is_valid_tld_case_insensitive(&host[dot + 1..])
    } else {
        false
    }
}

/// When we see a $ that doesn't start a valid cashtag, check if what follows
/// looks like a URL and return how many bytes to skip (not including the $).
/// This prevents extracting partial URLs from things like "$twitter.com" or "$http://t.co".
fn skip_invalid_cashtag_url(input: &str) -> usize {
    // Check for protocol URL: $http://... or $https://...
    if let Ok((_, (matched, _, _))) = url::parse_url(input) {
        return matched.len();
    }

    // Check for URL without protocol: $twitter.com
    if let Ok((_, (matched, _, _))) = url::parse_url_without_protocol(input) {
        return matched.len();
    }

    0
}

/// When we see an @ that's not a valid mention (e.g., in an email address),
/// check if what follows looks like a domain and skip it.
/// This prevents extracting partial URLs like "ail.com" from "user@mail.com".
fn skip_email_domain(input: &str) -> usize {
    // Check for URL without protocol pattern (the domain part of email)
    if let Ok((_, (matched, _, _))) = url::parse_url_without_protocol(input) {
        return matched.len();
    }

    0
}

/// Check if the text after a potential URL looks like it's part of an email address.
/// This handles cases like "name.al-lastname@foo.com" where "name.al" would otherwise
/// be extracted as a URL. We check if the pattern is `-something@` or `+something@`.
fn looks_like_email_continuation(after: &str) -> bool {
    let bytes = after.as_bytes();
    if bytes.is_empty() {
        return false;
    }

    // Check for - or + followed by alphanumeric characters and then @
    if bytes[0] == b'-' || bytes[0] == b'+' {
        // Scan for @ within a reasonable distance (email local part limit is 64 chars)
        for &b in bytes.iter().skip(1).take(64) {
            if b == b'@' || b == 0xff {
                // Found @ - this looks like an email
                return true;
            }
            if b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' {
                // Whitespace - not an email continuation
                return false;
            }
        }
    }

    false
}

/// Try to parse an entity at the current position.
/// Returns Some((entity, bytes_consumed)) on success, None otherwise.
///
/// # Arguments
/// * `full_input` - The complete tweet text (for checking preceding characters)
/// * `input` - The remaining text starting at the current position
/// * `offset` - The byte offset into full_input where input starts
/// * `prev_char` - The character immediately before this position (if any)
fn try_parse_entity<'a>(
    full_input: &'a str,
    input: &'a str,
    offset: usize,
    prev_char: Option<char>,
) -> Option<(NomEntity<'a>, usize)> {
    // Try each entity type in priority order
    // URLs should come first to avoid hashtag/mention ambiguity in URLs

    let bytes = input.as_bytes();
    let first_byte = *bytes.first()?;

    // Fast path for ASCII first character
    let first_char = if first_byte < 128 {
        first_byte as char
    } else {
        input.chars().next()?
    };

    // Check based on first character to avoid unnecessary parsing attempts
    match first_char {
        // @ or fullwidth @
        '@' | '\u{ff20}' => {
            // Single-pass parse for federated mention, list, or username
            if let Ok((remaining, (matched, mention_type))) = mention::parse_any_mention(input) {
                match mention_type {
                    mention::MentionType::Federated => {
                        // Federated mentions follow Mastodon's MENTION_RE rather than the Twitter
                        // mention rules below: any predecessor is fine except a Unicode word
                        // character, '=', or '/', and there is no RT exception. When the text has
                        // federated-mention shape but that lookbehind fails, nothing is extracted
                        // here, as in Mastodon.
                        if prev_char.is_some_and(mention::invalid_federated_predecessor) {
                            return None;
                        }
                        let consumed = matched.len();
                        let entity = NomEntity::new(
                            NomEntityType::FederatedMention,
                            matched,
                            offset,
                            offset + consumed,
                        );
                        return Some((entity, consumed));
                    }
                    mention::MentionType::List(slug_start) => {
                        if let Some(pc) = prev_char {
                            let is_invalid_prefix = match pc {
                                '_' | '@' | '!' | '#' | '$' | '%' | '&' | '*' | '=' | '/'
                                | '\u{ff20}' => true,
                                c if c.is_ascii_alphanumeric() => true,
                                _ => false,
                            };
                            if is_invalid_prefix && !is_rt_prefix_before(full_input, offset) {
                                return None;
                            }
                        }
                        if let Some(next_char) = remaining.chars().next()
                            && (next_char == '@'
                                || next_char == '\u{ff20}'
                                || next_char == '-'
                                || url::is_latin_accent(next_char)
                                || remaining.starts_with("://"))
                        {
                            return None;
                        }
                        let consumed = matched.len();
                        let entity = NomEntity::new_list(
                            matched,
                            offset,
                            offset + consumed,
                            offset + slug_start,
                        );
                        return Some((entity, consumed));
                    }
                    mention::MentionType::Username => {
                        if let Some(pc) = prev_char {
                            let is_invalid_prefix = match pc {
                                '_' | '@' | '!' | '#' | '$' | '%' | '&' | '*' | '=' | '/'
                                | '\u{ff20}' => true,
                                c if c.is_ascii_alphanumeric() => true,
                                _ => false,
                            };
                            if is_invalid_prefix && !is_rt_prefix_before(full_input, offset) {
                                return None;
                            }
                        }
                        if let Some(next_char) = remaining.chars().next()
                            && (next_char == '@'
                                || next_char == '\u{ff20}'
                                || next_char == '-'
                                || url::is_latin_accent(next_char)
                                || remaining.starts_with("://"))
                        {
                            return None;
                        }
                        let consumed = matched.len();
                        let entity = NomEntity::new(
                            NomEntityType::Username,
                            matched,
                            offset,
                            offset + consumed,
                        );
                        return Some((entity, consumed));
                    }
                }
            }
        }

        // # or fullwidth #
        '#' | '\u{ff03}' => {
            // Check for invalid predecessor - hashtags shouldn't be preceded by & or letter/mark
            if let Some(pc) = prev_char
                && !hashtag::valid_hashtag_predecessor(pc)
            {
                return None;
            }

            // Check for invalid hashtag: # followed by URL protocol
            let after_hash = &input[first_char.len_utf8()..];
            if after_hash.starts_with("http://")
                || after_hash.starts_with("https://")
                || after_hash.starts_with("HTTP://")
                || after_hash.starts_with("HTTPS://")
            {
                return None;
            }

            if let Ok((_, matched)) = hashtag::parse_hashtag(input) {
                let consumed = matched.len();
                let entity =
                    NomEntity::new(NomEntityType::Hashtag, matched, offset, offset + consumed);
                return Some((entity, consumed));
            }
        }

        // $
        '$' => {
            // Cashtags must be preceded by space or start of input
            if let Some(pc) = prev_char
                && !common::is_space(pc)
            {
                return None;
            }

            if let Ok((_, matched)) = cashtag::parse_cashtag(input) {
                let consumed = matched.len();
                let entity =
                    NomEntity::new(NomEntityType::Cashtag, matched, offset, offset + consumed);
                return Some((entity, consumed));
            }
            // If cashtag parse failed but what follows looks like a URL, we need to
            // consume it as an "invalid cashtag" to prevent extracting partial URLs.
            // This handles cases like "$http://twitter.com" or "$twitter.com"
            // The grammar does: invalid_cashtag_start = cashtag_prefix ~ protocol ~ subdomain_char*
            // We return None but the caller (parse_tweet) needs to know to skip more than 1 char.
            // For now, we handle this by returning a dummy entity that gets filtered out.
        }

        // URL with protocol (http:// or https://) OR URL without protocol (starts with alphanumeric / latin accent)
        // NOTE: 'h'/'H' must try protocol URL first AND fall through to UWP (e.g. "hello.com", "help.twitter.com").
        c if c.is_ascii_alphanumeric() || url::is_latin_accent(c) => {
            if (c == 'h' || c == 'H')
                && !matches!(prev_char, Some('@' | '#' | '$' | '\u{ff20}' | '\u{ff03}'))
                && let Ok((_, (matched, host_start, host_end))) = url::parse_url(input)
            {
                let consumed = matched.len();
                let entity = NomEntity::new_url(
                    NomEntityType::Url,
                    matched,
                    offset,
                    offset + consumed,
                    offset + host_start,
                    offset + host_end,
                );
                return Some((entity, consumed));
            }

            // URLs without protocol must NOT be preceded by @, #, $, _, -, ., alphanumeric, or latin accent
            if prev_char.is_some_and(is_invalid_uwp_predecessor) {
                return None;
            }

            // Don't extract UWP if we're inside a failed protocol URL context
            if is_after_protocol_in_token(full_input, offset) {
                return None;
            }

            // Check if there's a dot before the next space (early rejection)
            if has_dot_before_space(input)
                && let Ok((remaining, (matched, host_start, host_end))) =
                    url::parse_url_without_protocol(input)
            {
                // Don't extract UWP if followed by @ (it's an email address)
                // Also don't extract if followed by -something@ or +something@ (email with hyphen/plus in local part)
                if remaining.starts_with('@')
                    || remaining.starts_with('\u{ff20}')
                    || looks_like_email_continuation(remaining)
                {
                    return None;
                }
                let consumed = matched.len();
                let entity = NomEntity::new_url(
                    NomEntityType::UrlWithoutProtocol,
                    matched,
                    offset,
                    offset + consumed,
                    offset + host_start,
                    offset + host_end,
                );
                return Some((entity, consumed));
            }
        }

        _ => {}
    }

    None
}

/// Check if a character acts as a URL delimiter (breaks URL context).
/// This includes CJK characters, certain punctuation, etc.
fn is_url_delimiter(c: char) -> bool {
    // CJK Unified Ideographs and related blocks
    matches!(c,
        '\u{3000}'..='\u{303F}' |  // CJK Symbols and Punctuation
        '\u{3040}'..='\u{309F}' |  // Hiragana
        '\u{30A0}'..='\u{30FF}' |  // Katakana
        '\u{4E00}'..='\u{9FFF}' |  // CJK Unified Ideographs
        '\u{AC00}'..='\u{D7AF}' |  // Hangul Syllables
        '\u{FF00}'..='\u{FFEF}'    // Halfwidth and Fullwidth Forms
    )
}

/// Check if the position is preceded by "RT" or "RT:" (case insensitive)
/// where the RT itself is at start of input or preceded by whitespace.
/// This handles legacy retweet syntax like "RT@username" or "RT:@mention".
fn is_rt_prefix_before(full_input: &str, offset: usize) -> bool {
    // We need at least 2 chars before offset for "RT@" or 3 for "RT:@"
    if offset < 2 {
        return false;
    }

    let before = &full_input[..offset];

    // Check for "RT:" immediately before
    // Compare bytes rather than slicing `before`: the bytes before the '@' may be
    // part of a multibyte char, and an ASCII "RT" match guarantees char boundaries.
    let bytes = before.as_bytes();
    if before.ends_with(':') && before.len() >= 3 {
        let rt_check = &bytes[bytes.len() - 3..bytes.len() - 1];
        if rt_check.eq_ignore_ascii_case(b"RT") {
            // Check if RT is at start or preceded by space
            if before.len() == 3 {
                return true; // "RT:" at start
            }
            let before_rt = before[..before.len() - 3].chars().last();
            if before_rt.map(|c| c.is_whitespace()).unwrap_or(true) {
                return true;
            }
        }
    }

    // Check for "RT" immediately before (no colon)
    let rt_check = &bytes[bytes.len() - 2..];
    if rt_check.eq_ignore_ascii_case(b"RT") {
        // Check if RT is at start or preceded by space
        if before.len() == 2 {
            return true; // "RT" at start
        }
        let before_rt = before[..before.len() - 2].chars().last();
        if before_rt.map(|c| c.is_whitespace()).unwrap_or(true) {
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_empty() {
        let entities = parse_tweet("");
        assert!(entities.is_empty());
    }

    #[test]
    fn test_parse_no_entities() {
        let entities = parse_tweet("Hello world");
        assert!(entities.is_empty());
    }

    #[test]
    fn test_mention_after_fullwidth_at_does_not_panic() {
        // A fullwidth @ is an invalid mention prefix, so the RT-exception check runs
        // with a multibyte char just before the '@'. It used to slice inside that
        // char and panic.
        for text in ["\u{ff20}@user", "x\u{ff20}@user", "RT\u{ff20}@user"] {
            let entities = parse_tweet(text);
            assert!(entities.is_empty(), "{:?} -> {:?}", text, entities);
        }
    }

    #[test]
    fn test_invalid_char() {
        let entities = parse_tweet("Hello\u{fffe}world");
        assert_eq!(entities.len(), 1);
        assert_eq!(entities[0].entity_type, NomEntityType::InvalidChar);
    }

    #[test]
    fn test_url_with_trailing_period() {
        let entities = parse_tweet("text http://example.com.");
        eprintln!("Entities: {:?}", entities);
        for e in &entities {
            eprintln!("  Type: {:?}, Value: {:?}", e.entity_type, e.value);
        }
        assert_eq!(entities.len(), 1);
        assert_eq!(entities[0].entity_type, NomEntityType::Url);
        assert_eq!(entities[0].value, "http://example.com");
    }
}
