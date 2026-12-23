//! The raw `logos` token machine.
//!
//! `logos` recognizes token *shapes*; [`super::remap`] assigns the final
//! [`crate::kind::SyntaxKind`]. The variable-length, context-sensitive shapes,
//! nested `(* *)` / `/* */` comments, brace-matched multi-line pragmas, and
//! `$`-escaped strings, are matched by the hand-written scanners in
//! [`super::callbacks`], invoked here as `logos` callbacks that extend the match
//! via `lex.bump(..)`.
//!
//! The `logos` derive expands to `unsafe` code; this is the only place it is
//! permitted in the crate.
#![allow(unsafe_code)]

use logos::{Lexer, Logos};

use super::callbacks::{scan_c_block_comment, scan_paren_block_comment, scan_pragma, scan_string};
use crate::kind::keywords::keyword_kind;

fn paren_comment(lex: &mut Lexer<LogosTok>) {
    let n = scan_paren_block_comment(lex.remainder());
    lex.bump(n);
}
fn c_block_comment(lex: &mut Lexer<LogosTok>) {
    let n = scan_c_block_comment(lex.remainder());
    lex.bump(n);
}
fn pragma(lex: &mut Lexer<LogosTok>) {
    let n = scan_pragma(lex.remainder());
    lex.bump(n);
}
fn sq_string(lex: &mut Lexer<LogosTok>) {
    let n = scan_string(lex.remainder(), b'\'');
    lex.bump(n);
}
fn dq_string(lex: &mut Lexer<LogosTok>) {
    let n = scan_string(lex.remainder(), b'"');
    lex.bump(n);
}
fn typed_unicode_string(lex: &mut Lexer<LogosTok>) {
    let n = scan_string(lex.remainder(), b'\'');
    lex.bump(n);
}

/// A literal ends at the first character that cannot continue its value. Only a
/// keyword may follow without a space (`T#1sTHEN`): any other word glued to it
/// means a malformed value (`T#1h30`), refused as a whole rather than cut in two.
fn hash_literal(lex: &mut Lexer<LogosTok>) -> bool {
    let rest = lex.remainder();
    let end = rest
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(rest.len());
    if end == 0 || keyword_kind(&rest[..end]).is_some() {
        return true;
    }
    lex.bump(end);
    false
}

#[derive(Logos, Debug, Clone, Copy, PartialEq, Eq)]
// The patterns of one token repeat its callback.
#[allow(clippy::duplicated_attributes)]
#[logos(subpattern word = r"[A-Za-z_][A-Za-z0-9_]*")]
#[logos(subpattern num = r"[0-9][0-9_]*")]
#[logos(subpattern hex = r"[0-9A-Fa-f][0-9A-Fa-f_]*")]
#[logos(subpattern date = r"[0-9]+-[0-9]+-[0-9]+")]
#[logos(subpattern clock = r"[0-9]+:[0-9]+(:[0-9]+(\.[0-9]+)?)?")]
pub(crate) enum LogosTok {
    // --- trivia (kept, never skipped) ---
    #[regex(r"[ \t]+")]
    Whitespace,
    #[regex(r"\r\n|\n|\r")]
    Newline,
    // The repetition stops at the end of the line, not at the end of the input.
    #[regex(r"//[^\n\r]*", allow_greedy = true)]
    LineComment,
    #[token("(*", paren_comment)]
    BlockComment,
    #[token("/*", c_block_comment)]
    CBlockComment,
    #[token("{", pragma)]
    Pragma,

    // --- strings ($-escaped; callbacks find the closing quote) ---
    #[regex(r"([Uu][Tt][Ff]8|[Uu][Cc][Hh][Aa][Rr])#'", typed_unicode_string)]
    TypedUnicodeString,
    #[token("'", sq_string)]
    SqString,
    #[token("\"", dq_string)]
    DqString,

    // --- numbers & literals (longest match wins over DecInt / Ident) ---
    #[regex(r"[0-9][0-9_]*#[0-9A-Fa-f][0-9A-Fa-f_]*")]
    BasedInt,
    #[regex(r"[0-9][0-9_]*\.[0-9][0-9_]*([eE][+-]?[0-9]+)?")]
    Real,
    #[regex(r"[0-9][0-9_]*[eE][+-]?[0-9]+")]
    RealExp,
    #[regex(r"[0-9][0-9_]*")]
    DecInt,
    // `<word>#<value>` literals, one pattern per family of values.
    // Number: INT#-5, REAL#1.5E-3.
    #[regex(r"(?&word)#[+-]?(?&num)(\.(?&num))?([eE][+-]?[0-9]+)?", hash_literal)]
    // Based number or name: WORD#16#FF, BOOL#TRUE.
    #[regex(r"(?&word)#([+-]?(?&num)#(?&hex)|(?&word))", hash_literal)]
    // Duration: T#1d2h, LTIME#3us.
    #[regex(
        r"(?i:L?T|L?TIME)#[+-]?((?&num)(\.(?&num))?(?i:d|h|m|s|ms|us|ns)_?)+",
        hash_literal
    )]
    #[regex(r"(?i:L?D|L?DATE)#(?&date)", hash_literal)]
    #[regex(r"(?i:L?DT|L?DATE_AND_TIME)#(?&date)(-(?&clock))?", hash_literal)]
    #[regex(r"(?i:L?TOD|L?TIME_OF_DAY)#(?&clock)", hash_literal)]
    // No value: refused.
    #[regex(r"(?&word)#")]
    HashLit,
    // located variable address: %IX0.0, %QW10, %MD100, %I*, %Q*.
    #[regex(r"%[IQM][XBWDL]?[0-9.]*\*?")]
    DirectAddress,

    // --- identifier shape (ASCII) ---
    #[regex(r"[A-Za-z_][A-Za-z0-9_]*")]
    Ident,

    // --- multi-char operators before single-char (longest match) ---
    #[token(":=")]
    Assign,
    #[token("=>")]
    Arrow,
    #[token("<>")]
    Neq,
    #[token("<=")]
    Lte,
    #[token(">=")]
    Gte,
    #[token("**")]
    Pow,
    #[token("..")]
    DotDot,

    // --- single-char punctuation / operators ---
    #[token(";")]
    Semi,
    #[token(":")]
    Colon,
    #[token(",")]
    Comma,
    #[token(".")]
    Dot,
    #[token("(")]
    LParen,
    #[token(")")]
    RParen,
    #[token("[")]
    LBrack,
    #[token("]")]
    RBrack,
    #[token("=")]
    Eq,
    #[token("<")]
    Lt,
    #[token(">")]
    Gt,
    #[token("+")]
    Plus,
    #[token("-")]
    Minus,
    #[token("*")]
    Star,
    #[token("/")]
    Slash,
    #[token("&")]
    Amp,
    #[token("^")]
    Caret,
}
