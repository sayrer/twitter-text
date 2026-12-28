// Regression tests for bugs found and fixed across Extractor, ValidatingExtractor,
// Validator, Autolinker, HitHighlighter, TLD lookup, and Nom/Pest backends.

use twitter_text::ParserBackend;
use twitter_text::autolinker::Autolinker;
use twitter_text::entity::{Entity, Type};
use twitter_text::extractor::{Extract, Extractor, ValidatingExtractor};
use twitter_text::hit_highlighter::HitHighlighter;
use twitter_text::tlds::is_valid_tld_case_insensitive;
use twitter_text::validator::Validator;
use twitter_text_config::{Configuration, config_v3};

const ALL_BACKENDS: [ParserBackend; 3] = [
    ParserBackend::Nom,
    ParserBackend::External,
    ParserBackend::Pest,
];

#[test]
fn test_uwp_starting_with_h_extracted_in_all_paths() {
    for backend in ALL_BACKENDS {
        let extractor = Extractor::with_parser_backend(backend);
        for (text, expected) in [
            ("Check hello.com today", "hello.com"),
            ("Visit Help.twitter.com now", "Help.twitter.com"),
            ("See huggingface.co/models", "huggingface.co/models"),
        ] {
            let urls = extractor.extract_urls(text);
            assert_eq!(urls, vec![expected], "{backend:?} extract_urls({text:?})");

            let with_indices = extractor.extract_urls_with_indices(text);
            let vals: Vec<&str> = with_indices.iter().map(|e| e.value).collect();
            assert_eq!(
                vals,
                vec![expected],
                "{backend:?} extract_urls_with_indices({text:?})"
            );
        }

        // Also check parse() counts the URL as transformed_url_length (23) rather than literal length
        let res = twitter_text::parse_with_parser_backend(
            "hello.com/a/very/long/path/that/exceeds/twenty/three/chars",
            config_v3(),
            true,
            backend,
        );
        assert_eq!(
            res.weighted_length, 23,
            "{backend:?} should shorten h-prefixed UWP URL"
        );
    }
}

#[test]
fn test_adjacent_flags_and_emoji_plus_flag_weighting() {
    let config = config_v3();
    for (text, expected_weight) in [
        ("🇺🇸🇬🇧", 4),
        ("🇺🇸🇬🇧🇯🇵", 6),
        ("😀🇺🇸", 4),
        ("あ🇺🇸", 4),
        ("にほん🇯🇵", 8), // 3 kana * 2 + 1 flag * 2 = 8
    ] {
        for backend in ALL_BACKENDS {
            let res = twitter_text::parse_with_parser_backend(text, config, false, backend);
            assert_eq!(
                res.weighted_length, expected_weight,
                "{backend:?} weighted_length mismatch for {text:?}"
            );
        }
    }
}

#[test]
fn test_uwp_trailing_period_extracted() {
    for backend in ALL_BACKENDS {
        let extractor = Extractor::with_parser_backend(backend);
        for text in ["Visit example.com.", "Visit example.com. Next sentence."] {
            assert_eq!(
                extractor.extract_urls(text),
                vec!["example.com"],
                "{backend:?} extract_urls({text:?})"
            );
            let vals: Vec<&str> = extractor
                .extract_urls_with_indices(text)
                .into_iter()
                .map(|e| e.value)
                .collect();
            assert_eq!(
                vals,
                vec!["example.com"],
                "{backend:?} extract_urls_with_indices({text:?})"
            );
        }
    }
}

#[test]
fn test_tco_prefix_domains_and_uppercase_tco() {
    for backend in ALL_BACKENDS {
        let extractor = Extractor::with_parser_backend(backend);
        for (text, expected) in [
            ("http://t.com", vec!["http://t.com"]),
            ("http://t.co.uk", vec!["http://t.co.uk"]),
            ("http://t.co-test.com", vec!["http://t.co-test.com"]),
            ("https://T.CO/abc123", vec!["https://T.CO/abc123"]),
            ("See http://t.co.", vec!["http://t.co"]),
            (
                "http://t.co/abcdefghijklmnopqrstuvwxyz012345678901234",
                vec![],
            ),
        ] {
            assert_eq!(
                extractor.extract_urls(text),
                expected,
                "{backend:?} extract_urls({text:?})"
            );
            let vals: Vec<&str> = extractor
                .extract_urls_with_indices(text)
                .into_iter()
                .map(|e| e.value)
                .collect();
            assert_eq!(
                vals, expected,
                "{backend:?} extract_urls_with_indices({text:?})"
            );
        }
    }
}

#[test]
fn test_url_fragment_trims_trailing_punctuation() {
    for backend in ALL_BACKENDS {
        let extractor = Extractor::with_parser_backend(backend);
        for (text, expected) in [
            (
                "Check https://example.com/#section.",
                vec!["https://example.com/#section"],
            ),
            (
                "(https://example.com/#section)",
                vec!["https://example.com/#section"],
            ),
            (
                "See https://example.com/#a.b!",
                vec!["https://example.com/#a.b"],
            ),
        ] {
            assert_eq!(
                extractor.extract_urls(text),
                expected,
                "{backend:?} extract_urls({text:?})"
            );
            let vals: Vec<&str> = extractor
                .extract_urls_with_indices(text)
                .into_iter()
                .map(|e| e.value)
                .collect();
            assert_eq!(
                vals, expected,
                "{backend:?} extract_urls_with_indices({text:?})"
            );
        }
    }
}

#[test]
fn test_ipv4_prefix_domain_and_ipv6_validation() {
    for backend in ALL_BACKENDS {
        let extractor = Extractor::with_parser_backend(backend);
        assert_eq!(
            extractor.extract_urls("http://1.2.3.4a.com"),
            vec!["http://1.2.3.4a.com"],
            "{backend:?} should extract domain starting with 4 numeric labels"
        );

        let validator = Validator::with_parser_backend(backend);
        assert!(validator.is_valid_url("http://[::1]/"));
        assert!(
            validator.is_valid_url("http://[3ffe:1900:4545:3:200:f8ff:fe21:67cf]:80/index.html")
        );
        assert!(!validator.is_valid_url("http://[...]/"));
        assert!(!validator.is_valid_url("http://[:::]/"));
        assert!(!validator.is_valid_url("http://[deadbeef]/"));
    }
}

#[test]
fn test_uppercase_non_ascii_tlds() {
    assert!(is_valid_tld_case_insensitive("РФ"));
    assert!(is_valid_tld_case_insensitive("рф"));
    assert!(is_valid_tld_case_insensitive("ΕΛ"));
    assert!(is_valid_tld_case_insensitive("vermÖgensberatung"));

    for backend in [ParserBackend::Nom, ParserBackend::External] {
        let extractor = Extractor::with_parser_backend(backend);
        assert_eq!(
            extractor.extract_urls("https://example.РФ"),
            vec!["https://example.РФ"],
            "{backend:?} should accept uppercase Cyrillic TLD"
        );
    }
}

#[test]
fn test_trimmed_domain_validates_punycode_and_dns_length() {
    // 64-char label is invalid DNS length; trailing CJK triggers domain trimming
    let overlong_label = format!("http://{}.comだよね", "a".repeat(64));
    let invalid_punycode = "http://xn--invalid---.comだよね";

    for backend in [ParserBackend::Nom, ParserBackend::External] {
        let extractor = Extractor::with_parser_backend(backend);
        assert!(
            extractor.extract_urls(&overlong_label).is_empty(),
            "{backend:?} should reject overlong DNS label even when trimmed"
        );
        assert!(
            extractor.extract_urls(invalid_punycode).is_empty(),
            "{backend:?} should reject invalid punycode even when trimmed"
        );
    }
}

#[test]
fn test_hashtag_non_letter_kana_symbols_and_predecessors() {
    for backend in ALL_BACKENDS {
        let extractor = Extractor::with_parser_backend(backend);
        for invalid in ["#・", "#゛", "#゜", "#゠", "#123・"] {
            assert!(
                extractor.extract_hashtags(invalid).is_empty(),
                "{backend:?} should reject symbol-only hashtag {invalid:?}"
            );
        }
        // Hashtags preceded by hashtag_special chars (digits, _, ・, etc.) must be rejected,
        // matching standard Twitter JS/Java/Ruby HASHTAG_LETTERS_NUMERALS.
        for invalid_prefixed in ["・#tag", "1#tag", "_#tag", "゛#tag", "゠#tag"] {
            assert!(
                extractor.extract_hashtags(invalid_prefixed).is_empty(),
                "{backend:?} should reject hashtag preceded by special char: {invalid_prefixed:?}"
            );
        }
    }
}

#[test]
fn test_nom_fast_path_parity_with_full_parsers() {
    let url_cases = [
        ("Über.com", vec!["Über.com"]),
        ("(@user)http://example.com", vec!["http://example.com"]),
        ("#tag、http://example.com", vec!["http://example.com"]),
        (
            "https://a.com see:example.com",
            vec!["https://a.com", "example.com"],
        ),
        ("_example.com -example.com .example.com", vec![]),
    ];

    for (text, expected) in url_cases {
        for backend in ALL_BACKENDS {
            let extractor = Extractor::with_parser_backend(backend);
            assert_eq!(
                extractor.extract_urls(text),
                expected,
                "{backend:?} extract_urls({text:?})"
            );
            let vals: Vec<&str> = extractor
                .extract_urls_with_indices(text)
                .into_iter()
                .map(|e| e.value)
                .collect();
            assert_eq!(
                vals, expected,
                "{backend:?} extract_urls_with_indices({text:?})"
            );
        }
    }

    // Unicode whitespace before cashtags
    for text in ["\u{00A0}$AAPL", "\u{3000}$AAPL", "\u{000B}$AAPL"] {
        for backend in ALL_BACKENDS {
            let extractor = Extractor::with_parser_backend(backend);
            assert_eq!(
                extractor.extract_cashtags(text),
                vec!["AAPL"],
                "{backend:?} extract_cashtags({text:?})"
            );
        }
    }

    // Hashtags inside UWP URLs should not be extracted
    for text in [
        "example.com/page1#tag",
        "example.com/?a=1#tag",
        "日本語\u{3000}example.com/#tag",
    ] {
        for backend in ALL_BACKENDS {
            let extractor = Extractor::with_parser_backend(backend);
            assert!(
                extractor.extract_hashtags(text).is_empty(),
                "{backend:?} extract_hashtags({text:?}) should be empty"
            );
        }
    }

    // Mentions inside URLs should not be extracted
    for text in ["http://example.com/foo,@user", "http://example.com/(@user)"] {
        for backend in ALL_BACKENDS {
            let extractor = Extractor::with_parser_backend(backend);
            assert!(
                extractor.extract_mentioned_screennames(text).is_empty(),
                "{backend:?} extract_mentioned_screennames({text:?}) should be empty"
            );
        }
    }
}

#[test]
fn test_validating_extractor_always_computes_parse_results() {
    let config = config_v3();
    let text = "Hello world";
    let extractor = ValidatingExtractor::new_with_nfc_input(config, text);

    let cases = [
        ("hashtags", extractor.extract_hashtags_with_indices(text)),
        ("cashtags", extractor.extract_cashtags_with_indices(text)),
        (
            "mentions",
            extractor.extract_mentioned_screennames_with_indices(text),
        ),
        (
            "mentions_or_lists",
            extractor.extract_mentions_or_lists_with_indices(text),
        ),
        (
            "federated",
            extractor.extract_federated_mentions_with_indices(text),
        ),
    ];

    for (name, res) in cases {
        assert!(res.parse_results.is_valid, "{name} should be valid");
        assert_eq!(
            res.parse_results.weighted_length, 11,
            "{name} weighted_length"
        );
        assert!(res.entities.is_empty(), "{name} entities should be empty");
    }

    let reply = extractor.extract_reply_username(text);
    assert!(reply.mention.is_none());
    assert!(reply.parse_results.is_valid);
    assert_eq!(reply.parse_results.weighted_length, 11);

    // Zero-divisor custom config should not panic
    let bad_config = Configuration {
        scale: 0,
        max_weighted_tweet_length: 0,
        ..Configuration::default()
    };
    let bad_extractor = ValidatingExtractor::new_with_nfc_input(&bad_config, text);
    let _ = bad_extractor.extract_entities_with_indices(text);
}

#[test]
fn test_validator_edge_cases_all_backends() {
    for backend in ALL_BACKENDS {
        let validator = Validator::with_parser_backend(backend);
        assert!(
            !validator.is_valid_list("@@user/list"),
            "{backend:?} should reject @@user/list"
        );
        assert!(
            !validator.is_valid_url_without_protocol("example.com garbage"),
            "{backend:?} should reject trailing garbage in UWP URL"
        );
        assert!(
            validator.is_valid_url_without_protocol("example.com"),
            "{backend:?} should accept example.com"
        );
        assert!(
            !validator.is_valid_url_without_protocol("example.com."),
            "{backend:?} should reject trailing period in UWP URL"
        );
    }
}

#[test]
fn test_autolinker_unicode_expanded_url_and_escaped_display_url_fallback() {
    let linker = Autolinker::new(false);

    // Non-ASCII characters in expanded_url/display_url must not corrupt UTF-8 slicing
    let entity = Entity {
        t: Type::URL,
        start: 0,
        end: 19,
        value: "http://t.co/abc1234",
        list_slug: "",
        display_url: "example.com/日本語/…",
        expanded_url: "https://example.com/日本語/extra/path",
    };
    let html = linker.autolink_entities("http://t.co/abc1234", &vec![entity]);
    assert!(
        html.contains(">https://</span><span class='js-display-url'>example.com/日本語/</span>"),
        "Unexpected HTML: {html}"
    );
    assert!(
        html.contains(">extra/path</span>"),
        "Unexpected after_display_url in HTML: {html}"
    );

    // Fallback when display_url is not a substring of expanded_url must still HTML-escape
    let fallback_entity = Entity {
        t: Type::URL,
        start: 0,
        end: 19,
        value: "http://t.co/abc1234",
        list_slug: "",
        display_url: "pic.twitter.com/<b>&x",
        expanded_url: "https://twitter.com/user/status/1/photo/1",
    };
    let html = linker.autolink_entities("http://t.co/abc1234", &vec![fallback_entity]);
    assert!(
        html.contains("pic.twitter.com/&lt;b&gt;&amp;x</a>"),
        "display_url fallback must be HTML-escaped: {html}"
    );
}

#[test]
fn test_hit_highlighter_tag_boundaries_empty_hits_and_fallback() {
    let hl = HitHighlighter::new();

    // Hit starting before <a> and ending at end of <a> followed by more text
    assert_eq!(
        hl.highlight(
            "something via @<a href=\"http://twitter.com/twitter\">twitter</a>!",
            vec![(14, 22)]
        ),
        "something via <em>@<a href=\"http://twitter.com/twitter\">twitter</a></em>!"
    );

    // Hit starting before <a> and ending inside <a> closes cleanly after </a>
    assert_eq!(
        hl.highlight("@<a href=\"x\">foo</a> bar", vec![(0, 2)]),
        "<em>@<a href=\"x\">foo</a></em> bar"
    );

    // Empty hit must not leave unclosed <em>
    assert_eq!(hl.highlight("hello", vec![(2, 2)]), "hello");

    // Bare '<' fallback must not return empty string
    assert_eq!(hl.highlight("a < b", vec![(0, 1)]), "<em>a</em> < b");
}
