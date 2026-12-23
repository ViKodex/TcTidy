//! The hand-written recursive-descent parser.
//!
//! Direct-build: the parser walks the
//! significant (non-trivia) tokens and drives a `GreenNodeBuilder` directly,
//! using `checkpoint`/`start_node_at` for left-associative constructs. Trivia
//! (whitespace, newlines, comments, pragmas) is emitted verbatim around the
//! significant tokens it precedes, so the tree is lossless by construction:
//! every raw token is emitted exactly once with its original text, hence
//! `tree.to_string() == src`.
//!
//! Resilience: there is no recursion-free guarantee needed because every loop
//! advances by at least one token (callers use `err_and_bump` on no progress),
//! and lookahead past EOF yields `EOF`, so parsing always terminates and never
//! panics. Unmodelled input becomes `ERROR` nodes; the caller (the formatter)
//! refuses to format when any error is present, leaving the file untouched.
//!
//! Depth: every recursive rule goes down through [`Parser::nested`], and every
//! link of a chain through [`Parser::link`]. Together they bound the depth of the
//! tree, not only the recursion of the parser, because the formatter recurses
//! over the tree.

use rowan::{Checkpoint, GreenNode, GreenNodeBuilder};
use text_size::{TextRange, TextSize};

use crate::error::{ErrorKind, SyntaxError};
use crate::kind::SyntaxKind::{self, ASSIGN, EOF, EQ, ERROR, IDENT};
use crate::kind::SyntaxKind::{REF_ASSIGN, RESET_ASSIGN, SET_ASSIGN};
use crate::lexer::LexToken;

/// How many levels of blocks, parentheses, calls, indexes and types may nest,
/// counted together. Operators and suffixes also deepen the tree and count for a
/// fraction of a level, so the limit is lower with operators between the levels,
/// and a flat chain can be much longer. Deeper input is refused with an
/// [`ErrorKind::TooDeep`] error.
///
/// This bounds the depth of the tree. Parsing at that depth fits the default
/// stack of a thread; formatting needs a larger one, which the `tctidy` facade
/// provides.
pub const MAX_NESTING: usize = 256;

// What each construct adds to the depth, weighted by the stack it takes.

/// One level of [`MAX_NESTING`].
pub(crate) const LEVEL: usize = 16;
/// A `.`, `[ ]`, `^` or call suffix.
pub(crate) const SUFFIX: usize = 4;
/// The right operand of a binary operator.
pub(crate) const OPERAND: usize = 4;
/// A binary operator. Generated code can join over a thousand operands.
pub(crate) const OPERATOR: usize = 2;

const MAX_DEPTH: usize = MAX_NESTING * LEVEL;

pub(crate) struct Parser<'a> {
    text: &'a str,
    tokens: &'a [LexToken],
    /// Indices into `tokens` of the significant (non-trivia) tokens.
    sig: Vec<usize>,
    /// Cursor into `sig`.
    pos: usize,
    /// Next raw token index to emit.
    raw_pos: usize,
    /// Byte offset of `tokens[raw_pos]`.
    byte_pos: usize,
    builder: GreenNodeBuilder<'static>,
    errors: Vec<SyntaxError>,
    /// Depth of the current rule in the tree, see [`MAX_DEPTH`].
    depth: usize,
    /// The deepest the tree gets under the current rule so far.
    deepest: usize,
    /// Set once the input nested too deep: the rest was skipped, so later
    /// errors are only its consequences and are not recorded.
    too_deep: bool,
}

impl<'a> Parser<'a> {
    pub(crate) fn new(text: &'a str, tokens: &'a [LexToken]) -> Self {
        let sig = tokens
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.kind.is_trivia())
            .map(|(i, _)| i)
            .collect();
        Parser {
            text,
            tokens,
            sig,
            pos: 0,
            raw_pos: 0,
            byte_pos: 0,
            builder: GreenNodeBuilder::new(),
            errors: Vec::new(),
            depth: 0,
            deepest: 0,
            too_deep: false,
        }
    }

    // --- lookahead over significant tokens ---

    pub(crate) fn nth(&self, n: usize) -> SyntaxKind {
        match self.sig.get(self.pos + n) {
            Some(&i) => self.tokens[i].kind,
            None => EOF,
        }
    }
    pub(crate) fn current(&self) -> SyntaxKind {
        self.nth(0)
    }
    pub(crate) fn at(&self, kind: SyntaxKind) -> bool {
        self.current() == kind
    }
    pub(crate) fn at_any(&self, set: &[SyntaxKind]) -> bool {
        set.contains(&self.current())
    }
    pub(crate) fn at_eof(&self) -> bool {
        self.pos >= self.sig.len()
    }
    /// Cursor position over significant tokens, for loop progress checks.
    pub(crate) fn at_pos(&self) -> usize {
        self.pos
    }

    /// The assignment operator at the cursor, if any. `REF=`, `S=` and `R=` are
    /// lexed as a name and `=`, because only the grammar can tell `a S= b` from
    /// a comparison with a variable, `IF S=1`: call this after a whole operand,
    /// where a name cannot start another one.
    pub(crate) fn assign_op(&self) -> Option<SyntaxKind> {
        if self.at(ASSIGN) {
            return Some(ASSIGN);
        }
        let name = *self.sig.get(self.pos)?;
        if self.tokens[name].kind != IDENT || self.tokens.get(name + 1)?.kind != EQ {
            return None;
        }
        let start: usize = self.tokens[self.raw_pos..name]
            .iter()
            .fold(self.byte_pos, |at, t| at + usize::from(t.len));
        let text = &self.text[start..start + usize::from(self.tokens[name].len)];
        match text.to_ascii_uppercase().as_str() {
            "REF" => Some(REF_ASSIGN),
            "S" => Some(SET_ASSIGN),
            "R" => Some(RESET_ASSIGN),
            _ => None,
        }
    }

    // --- low-level token emission ---

    fn emit_raw(&mut self) {
        let t = self.tokens[self.raw_pos];
        let len = u32::from(t.len) as usize;
        let text = &self.text[self.byte_pos..self.byte_pos + len];
        self.builder.token(t.kind.into_raw(), text);
        self.byte_pos += len;
        self.raw_pos += 1;
    }

    /// Emit trivia tokens up to (not including) the next significant token.
    fn emit_leading_trivia(&mut self) {
        let target = self.sig.get(self.pos).copied().unwrap_or(self.tokens.len());
        while self.raw_pos < target {
            self.emit_raw();
        }
    }

    // --- consumption ---

    /// Consume the current significant token (with any preceding trivia).
    pub(crate) fn bump(&mut self) {
        self.emit_leading_trivia();
        if self.pos < self.sig.len() {
            debug_assert_eq!(self.raw_pos, self.sig[self.pos]);
            self.emit_raw();
            self.pos += 1;
        }
    }

    /// Consume the operator found by [`Parser::assign_op`] as one token.
    pub(crate) fn bump_assign_op(&mut self, op: SyntaxKind) {
        if op == ASSIGN {
            return self.bump();
        }
        self.emit_leading_trivia();
        let len = usize::from(self.tokens[self.raw_pos].len) + 1; // name and `=`
        let text = &self.text[self.byte_pos..self.byte_pos + len];
        self.builder.token(op.into_raw(), text);
        self.byte_pos += len;
        self.raw_pos += 2;
        self.pos += 2;
    }

    pub(crate) fn eat(&mut self, kind: SyntaxKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }
    pub(crate) fn expect(&mut self, kind: SyntaxKind) -> bool {
        if self.eat(kind) {
            true
        } else {
            self.error(ErrorKind::Expected, format!("expected {kind:?}"));
            false
        }
    }

    // --- nodes ---

    pub(crate) fn start(&mut self, kind: SyntaxKind) {
        self.builder.start_node(kind.into_raw());
    }
    pub(crate) fn finish_node(&mut self) {
        self.builder.finish_node();
    }
    pub(crate) fn checkpoint(&self) -> Checkpoint {
        self.builder.checkpoint()
    }
    pub(crate) fn start_at(&mut self, cp: Checkpoint, kind: SyntaxKind) {
        self.builder.start_node_at(cp, kind.into_raw());
    }

    // --- errors / recovery ---

    pub(crate) fn error(&mut self, kind: ErrorKind, msg: impl Into<String>) {
        if self.too_deep {
            return;
        }
        let at = TextSize::from(self.byte_pos as u32);
        self.errors
            .push(SyntaxError::new(kind, msg, TextRange::empty(at)));
    }

    /// Wrap the current significant token in an `ERROR` node and advance. A no-op
    /// at EOF (callers must check progress / EOF to terminate).
    pub(crate) fn err_and_bump(&mut self, msg: impl Into<String>) {
        if self.at_eof() {
            self.error(ErrorKind::Unexpected, msg);
            return;
        }
        self.start(ERROR);
        self.error(ErrorKind::Unexpected, msg);
        self.bump();
        self.finish_node();
    }

    /// Run the rule `f`, `cost` deeper in the tree.
    pub(crate) fn nested(&mut self, cost: usize, f: impl FnOnce(&mut Self)) {
        let (depth, deepest) = (self.depth, self.deepest);
        if self.fits(depth + cost) {
            self.depth = depth + cost;
            self.deepest = self.depth;
            f(self);
        }
        self.depth = depth;
        self.deepest = self.deepest.max(deepest);
    }

    /// Add a link to the chain the current rule parses, before wrapping it with
    /// [`Parser::start_at`]: all the rule parsed so far gets `cost` deeper,
    /// however deep its first operand already was. Returns `false` when that is
    /// too deep. The chain must be all its [`Parser::nested`] rule has parsed.
    pub(crate) fn link(&mut self, cost: usize) -> bool {
        let fits = self.fits(self.deepest + cost);
        if fits {
            self.deepest += cost;
        }
        fits
    }

    /// Whether the tree may reach `depth`. Past [`MAX_DEPTH`], record a
    /// [`ErrorKind::TooDeep`] error and wrap the rest of the input in an `ERROR`
    /// node: every enclosing rule then meets EOF and returns.
    fn fits(&mut self, depth: usize) -> bool {
        if depth <= MAX_DEPTH {
            return true;
        }
        self.error(ErrorKind::TooDeep, "nested too deep");
        self.too_deep = true;
        if !self.at_eof() {
            self.start(ERROR);
            while !self.at_eof() {
                self.bump();
            }
            self.finish_node();
        }
        false
    }

    // --- finishing ---

    /// Emit any trailing trivia (after the last significant token).
    pub(crate) fn emit_remaining(&mut self) {
        while self.raw_pos < self.tokens.len() {
            self.emit_raw();
        }
    }
    pub(crate) fn into_green(self) -> (GreenNode, Vec<SyntaxError>) {
        (self.builder.finish(), self.errors)
    }
}
