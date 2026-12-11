use super::*;
use alloc::format;

/// Matches and renders the groups, `-` for unset ones, `none` for no match.
fn m(pattern: &str, flags: &str, input: &str) -> String {
    let p: Vec<u16> = pattern.encode_utf16().collect();
    let re = match compile(&p, flags) {
        Ok(re) => re,
        Err(e) => return format!("error: {e}"),
    };
    let text: Vec<u16> = input.encode_utf16().collect();
    match re.exec(&text, 0) {
        Err(_) => "too complex".into(),
        Ok(None) => "none".into(),
        Ok(Some(caps)) => caps
            .chunks(2)
            .map(|c| {
                if c[0] == UNSET {
                    "-".into()
                } else {
                    String::from_utf16_lossy(&text[c[0]..c[1]])
                }
            })
            .collect::<Vec<_>>()
            .join("|"),
    }
}

#[test]
fn literals_and_classes() {
    assert_eq!(m("abc", "", "xxabcxx"), "abc");
    assert_eq!(m("a.c", "", "abc"), "abc");
    assert_eq!(m("a.c", "", "a\nc"), "none");
    assert_eq!(m("a.c", "s", "a\nc"), "a\nc");
    assert_eq!(m("[a-c]+", "", "xxabcabxx"), "abcab");
    assert_eq!(m("[^a-c]+", "", "abcxyzabc"), "xyz");
    assert_eq!(m("\\d+", "", "ab123cd"), "123");
    assert_eq!(m("\\w+\\s\\w+", "", "  hello world "), "hello world");
    assert_eq!(m("[\\d-]+", "", "x12-34y"), "12-34");
    assert_eq!(m("[a-]+", "", "a-a"), "a-a");
    assert_eq!(m("\\x41\\u0042\\t", "", "AB\t"), "AB\t");
}

#[test]
fn quantifiers() {
    assert_eq!(m("a*", "", "aaa"), "aaa");
    assert_eq!(m("a*?", "", "aaa"), "");
    assert_eq!(m("a+?", "", "aaa"), "a");
    assert_eq!(m("a{2}", "", "aaaa"), "aa");
    assert_eq!(m("a{2,}", "", "aaaa"), "aaaa");
    assert_eq!(m("a{1,3}", "", "aaaa"), "aaa");
    assert_eq!(m("a{1,3}?", "", "aaaa"), "a");
    assert_eq!(m("colou?r", "", "color"), "color");
    assert_eq!(m("a{,2}", "", "a{,2}"), "a{,2}");
    assert_eq!(m("(a*)*b", "", "aaab"), "aaab|aaa");
    assert_eq!(m("(a*)*", "", "b"), "|-");
    assert_eq!(m("(?:a|b)*c", "", "abbac"), "abbac");
}

#[test]
fn groups_and_alternation() {
    assert_eq!(m("(a)(b)?", "", "ac"), "a|a|-");
    assert_eq!(m("(\\d+)-(\\d+)", "", "tel 12-34"), "12-34|12|34");
    assert_eq!(m("cat|dog", "", "hotdog"), "dog");
    assert_eq!(
        m("(?<y>\\d{4})-(?<m>\\d\\d)", "", "2024-05"),
        "2024-05|2024|05"
    );
    assert_eq!(m("(a)\\1", "", "aa"), "aa|a");
    assert_eq!(m("(?<c>.)\\k<c>", "", "xaab"), "aa|a");
    assert_eq!(m("(a|ab)(c|bcd)(d*)", "", "abcd"), "abcd|a|bcd|");
}

#[test]
fn anchors_and_lookaround() {
    assert_eq!(m("^abc$", "", "abc"), "abc");
    assert_eq!(m("^b", "", "a\nb"), "none");
    assert_eq!(m("^b", "m", "a\nb"), "b");
    assert_eq!(m("\\bfoo\\b", "", "a foo b"), "foo");
    assert_eq!(m("\\Boo", "", "foo"), "oo");
    assert_eq!(m("a(?=b)", "", "acab"), "a");
    assert_eq!(m("a(?!b)", "", "abac"), "a");
    assert_eq!(m("(?<=\\$)\\d+", "", "cost $42"), "42");
    assert_eq!(m("(?<!\\$)\\b\\d+", "", "$42 17"), "17");
    assert_eq!(m("(?=(a+))a*b\\1", "", "baaabac"), "aba|a");
}

#[test]
fn case_and_unicode() {
    assert_eq!(m("hello", "i", "HeLLo"), "HeLLo");
    assert_eq!(m("[a-z]+", "i", "ABC"), "ABC");
    assert_eq!(m("\\u{1F600}", "u", "x\u{1F600}"), "\u{1F600}");
    assert_eq!(m("^.$", "u", "\u{1F600}"), "\u{1F600}");
    assert_eq!(m("^.$", "", "\u{1F600}"), "none");
    assert_eq!(m("\\p{Lu}+", "u", "abCDe"), "CD");
    assert_eq!(m("\u{e9}", "i", "\u{c9}"), "\u{c9}");
}

#[test]
fn errors_and_limits() {
    assert!(m("(", "", "").starts_with("error"));
    assert!(m("a)", "", "").starts_with("error"));
    assert!(m("[a", "", "").starts_with("error"));
    assert!(m("*a", "", "").starts_with("error"));
    assert!(m("a{3,2}", "", "").starts_with("error"));
    assert!(m("\\1(a)", "", "a").starts_with("a"));
    assert!(m("a", "gg", "").starts_with("error"));
    assert!(m("(?<n>a)(?<n>b)", "", "").starts_with("error"));
    assert!(m("a{100000}{100000}", "", "").starts_with("error"));
    // Catastrophic backtracking ends with an error instead of hanging.
    assert_eq!(
        m("(a+)+$", "", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab"),
        "too complex"
    );
    let deep = "(".repeat(500) + &")".repeat(500);
    assert!(m(&deep, "", "").starts_with("error"));
}
