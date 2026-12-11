use super::*;
use alloc::vec;

fn kinds(source: &str) -> Vec<TokenKind> {
    tokenize(source)
        .unwrap()
        .into_iter()
        .map(|t| t.kind)
        .collect()
}

#[test]
fn keywords_identifiers_and_punctuators() {
    assert_eq!(
        kinds("let x = a?.b ?? 1;"),
        vec![
            TokenKind::Keyword("let"),
            TokenKind::Identifier("x".into()),
            TokenKind::Punctuator("="),
            TokenKind::Identifier("a".into()),
            TokenKind::Punctuator("?."),
            TokenKind::Identifier("b".into()),
            TokenKind::Punctuator("??"),
            TokenKind::Number(1.0),
            TokenKind::Punctuator(";"),
            TokenKind::Eof,
        ]
    );
}

#[test]
fn numbers() {
    assert_eq!(
        kinds("0x1F 0b101 0o17 1_000")[..4],
        [
            TokenKind::Number(31.0),
            TokenKind::Number(5.0),
            TokenKind::Number(15.0),
            TokenKind::Number(1000.0),
        ]
    );
    assert_eq!(
        kinds("1.5 .5 2e3")[..3],
        [
            TokenKind::Number(1.5),
            TokenKind::Number(0.5),
            TokenKind::Number(2000.0),
        ]
    );
}

#[test]
fn decimal_literals_are_correctly_rounded() {
    assert_eq!(
        kinds("0.3 0.1 1e22 2.5e-5")[..4],
        [
            TokenKind::Number(0.3),
            TokenKind::Number(0.1),
            TokenKind::Number(1e22),
            TokenKind::Number(2.5e-5),
        ]
    );
}

#[test]
fn strings_and_escapes() {
    assert_eq!(
        kinds(r#"'a\n' "\u0041\x42\u{43}""#)[..2],
        [
            TokenKind::String("a\n".into()),
            TokenKind::String("ABC".into())
        ]
    );
}

#[test]
fn comments_and_newlines() {
    let tokens = tokenize("a // c\n/* x\ny */ b").unwrap();
    assert!(!tokens[0].newline_before);
    assert!(tokens[1].newline_before);
    assert_eq!((tokens[1].line, tokens[1].column), (3, 6));
}

#[test]
fn errors() {
    assert!(tokenize("'abc").is_err());
    assert!(tokenize("/* open").is_err());
    assert!(tokenize("3abc").is_err());
    assert!(tokenize("@").is_err());
}
