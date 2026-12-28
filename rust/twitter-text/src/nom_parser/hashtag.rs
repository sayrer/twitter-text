// Copyright 2025 Robert Sayre
// Licensed under the Apache License, Version 2.0
// http://www.apache.org/licenses/LICENSE-2.0

//! Hashtag parsing for the nom parser.
//!
//! Hashtags consist of:
//! - A prefix (# or ＃)
//! - One or more hashtag_text characters (letters, marks, digits, underscore, special chars)
//!
//! Hashtags must contain at least one letter/mark character.

use nom::IResult;

/// Check if a character is a hashtag letter or mark.
/// Corresponds to hashtag_letter_or_mark in the Pest grammar.
#[inline]
pub fn is_hashtag_letter_or_mark(c: char) -> bool {
    let cp = c as u32;

    // Fast path for ASCII (most common case)
    if cp < 128 {
        // Only ASCII letters are valid
        return c.is_ascii_alphabetic();
    }

    // Fast path for CJK/Kana/Hangul letter-only subranges (avoiding non-letter
    // symbols/punctuation like U+309B ゛, U+309C ゜, U+30A0 ゠, U+30FB ・ and
    // unassigned code points, which must fall through to pest::unicode).
    if cp >= 0x3041 {
        if cp <= 0x3096 || (0x30A1..=0x30FA).contains(&cp) {
            // Hiragana letters (3041-3096) and Katakana letters (30A1-30FA)
            return true;
        }
        if (0x4E00..=0x9FEF).contains(&cp) || (0xAC00..=0xD7A3).contains(&cp) {
            // CJK Unified Ideographs (assigned base block) and Hangul Syllables (AC00-D7A3)
            return true;
        }
    }

    // Fall back to full Unicode category check for other ranges, using pest's
    // tables so this matches the Pest grammar's hashtag_letter_or_mark.
    pest::unicode::LETTER(c) || pest::unicode::MARK(c)
}

/// Check if a character is a hashtag special character.
/// These are allowed in hashtags but don't count as "letters".
#[inline]
fn is_hashtag_special(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_digit() || c == '_';
    }
    pest::unicode::DECIMAL_NUMBER(c)
        || matches!(
            c,
            '\u{200c}' // ZWNJ
            | '\u{200d}' // ZWJ
            | '\u{a67e}' // Cyrillic Kavyka
            | '\u{05be}' // Hebrew Maqaf
            | '\u{05f3}' // Hebrew Geresh
            | '\u{05f4}' // Hebrew Gershayim
            | '\u{ff5e}' // Fullwidth Tilde
            | '\u{301c}' // Wave Dash
            | '\u{309b}' // Katakana-Hiragana Voiced Sound Mark
            | '\u{309c}' // Katakana-Hiragana Semi-Voiced Sound Mark
            | '\u{30a0}' // Katakana-Hiragana Double Hyphen
            | '\u{30fb}' // Katakana Middle Dot
            | '\u{3003}' // Ditto Mark
            | '\u{0f0b}' // Tibetan Mark Intersyllabic Tsheg
            | '\u{0f0c}' // Tibetan Mark Delimiter Tsheg Bstar
            | '\u{00b7}' // Middle Dot
        )
}

/// Parse a hashtag, returning the matched string slice.
/// Returns the full hashtag including the # prefix.
pub fn parse_hashtag(input: &str) -> IResult<&str, &str> {
    let bytes = input.as_bytes();

    // Check for hashtag prefix (# or fullwidth ＃ = EF BC 83)
    let prefix_len = if bytes.first() == Some(&b'#') {
        1
    } else if bytes.len() >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBC && bytes[2] == 0x83 {
        3
    } else {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Tag,
        )));
    };

    if prefix_len >= bytes.len() {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Satisfy,
        )));
    }

    // Check we don't start with variation selector (U+FE0F = EF B8 8F) or enclosing keycap (U+20E3 = E2 83 A3)
    let first_after = bytes[prefix_len];
    if first_after >= 128 {
        let after_prefix = &input[prefix_len..];
        if after_prefix.starts_with('\u{fe0f}') || after_prefix.starts_with('\u{20e3}') {
            return Err(nom::Err::Error(nom::error::Error::new(
                input,
                nom::error::ErrorKind::Not,
            )));
        }
    }

    // Fast ASCII byte loop; falls back to full Unicode char loop only on non-ASCII bytes
    let mut end_pos = prefix_len;
    let mut has_letter = false;

    while end_pos < bytes.len() {
        let b = bytes[end_pos];
        if b < 128 {
            if b.is_ascii_alphabetic() {
                has_letter = true;
                end_pos += 1;
            } else if b.is_ascii_digit() || b == b'_' {
                end_pos += 1;
            } else {
                break;
            }
        } else {
            for c in input[end_pos..].chars() {
                if is_hashtag_letter_or_mark(c) {
                    has_letter = true;
                    end_pos += c.len_utf8();
                } else if is_hashtag_special(c) {
                    end_pos += c.len_utf8();
                } else {
                    break;
                }
            }
            break;
        }
    }

    // Must have at least one letter/mark
    if !has_letter {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Satisfy,
        )));
    }

    Ok((&input[end_pos..], &input[..end_pos]))
}

/// Check if the character before a potential hashtag is valid.
/// Hashtags should not be preceded by &, a letter/mark, or a hashtag special char
/// (digits, underscore, Katakana middle dot, etc. — matching Twitter's HASHTAG_LETTERS_NUMERALS).
/// Exception: variation selectors (FE0E, FE0F) are allowed.
pub fn valid_hashtag_predecessor(c: char) -> bool {
    // Variation selectors are allowed before hashtags
    if c == '\u{fe0e}' || c == '\u{fe0f}' {
        return true;
    }
    c != '&' && !is_hashtag_letter_or_mark(c) && !is_hashtag_special(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_simple_hashtag() {
        let result = parse_hashtag("#hello");
        assert!(result.is_ok());
        let (remaining, matched) = result.unwrap();
        assert_eq!(matched, "#hello");
        assert_eq!(remaining, "");
    }

    #[test]
    fn test_hashtag_with_numbers() {
        let result = parse_hashtag("#hello123");
        assert!(result.is_ok());
        let (remaining, matched) = result.unwrap();
        assert_eq!(matched, "#hello123");
        assert_eq!(remaining, "");
    }

    #[test]
    fn test_hashtag_with_underscore() {
        let result = parse_hashtag("#hello_world");
        assert!(result.is_ok());
        let (remaining, matched) = result.unwrap();
        assert_eq!(matched, "#hello_world");
        assert_eq!(remaining, "");
    }

    #[test]
    fn test_fullwidth_hashtag() {
        let result = parse_hashtag("\u{ff03}hello");
        assert!(result.is_ok());
        let (remaining, matched) = result.unwrap();
        assert_eq!(matched, "\u{ff03}hello");
        assert_eq!(remaining, "");
    }

    #[test]
    fn test_hashtag_unicode() {
        let result = parse_hashtag("#日本語");
        assert!(result.is_ok());
        let (remaining, matched) = result.unwrap();
        assert_eq!(matched, "#日本語");
        assert_eq!(remaining, "");
    }

    #[test]
    fn test_hashtag_only_numbers_fails() {
        // Hashtags must contain at least one letter
        let result = parse_hashtag("#123");
        assert!(result.is_err());
    }

    #[test]
    fn test_hashtag_stops_at_space() {
        let result = parse_hashtag("#hello world");
        assert!(result.is_ok());
        let (remaining, matched) = result.unwrap();
        assert_eq!(matched, "#hello");
        assert_eq!(remaining, " world");
    }

    #[test]
    fn test_is_hashtag_letter_or_mark_matches_pest_unicode_for_all_chars() {
        for c in '\0'..=char::MAX {
            let expected = pest::unicode::LETTER(c) || pest::unicode::MARK(c);
            assert_eq!(
                is_hashtag_letter_or_mark(c),
                expected,
                "Mismatch for U+{:04X} ({:?})",
                c as u32,
                c
            );
        }
    }
}
