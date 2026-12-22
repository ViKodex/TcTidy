//! Expression lowering: width-sensitive binary chains, structured parenthesized
//! expressions, operator spacing from style, and lossless comment handling.
//! Parentheses are reproduced exactly from `PAREN_EXPR` nodes, never added or
//! removed. Expressions carrying comments use a source-preserving fallback so
//! layout normalization cannot reorder comment attachments.

use tctidy_pretty::prelude::*;
use tctidy_syntax::ast::{AstNode, BinExpr, Expr, NamedArg};
use tctidy_syntax::{SyntaxKind, SyntaxToken};

use crate::context::FormatContext;
use crate::rules::decl_section::dangling_inner;
use crate::style::{
    CallArgumentLayout, CollectionBreak, LogicalExpressionLayout, ParenthesizedExpressionLayout,
    TrailingSeparator,
};
use crate::trivia::{
    first_sig_token, gap_doc, last_sig_token, leading_doc, next_comma, prev_sig_token,
    token_after_newline, token_of, trailing_doc, trailing_in_place, Piece,
};
use crate::verbatim::verbatim;

/// Lower any expression to a `Doc`, starting a fresh continuation context (a
/// multi-line operator chain inside indents one level from here).
pub(crate) fn format_expr(expr: &Expr, f: &FormatContext) -> Doc {
    render_expr(expr, f, false)
}

#[derive(Clone, Copy, Default)]
struct ExprLayout {
    force_break: ForceBreak,
    break_parenthesized_with: Option<GroupId>,
}

/// When an expression must break regardless of its width.
#[derive(Clone, Copy, Default)]
enum ForceBreak {
    #[default]
    Never,
    Always,
    /// Exactly when the given group breaks. The expression is rendered once and
    /// breaks with that group, instead of being rendered once per layout.
    WithGroup(GroupId),
}

impl ForceBreak {
    /// The document that forces the enclosing group to break under this
    /// condition. Behind an `IfBreak`, the forced break does not propagate when
    /// the document is built: the fitting check meets it once the referenced
    /// group has broken, so the enclosing group breaks then and only then.
    fn doc(self) -> Doc {
        match self {
            ForceBreak::Never => nil(),
            ForceBreak::Always => break_parent(),
            ForceBreak::WithGroup(group_id) => if_break_group(group_id, break_parent(), nil()),
        }
    }
}

/// Render `expr`. `indented` is true when an enclosing operator chain has already
/// added the one-level continuation indent, so nested chains never compound it.
fn render_expr(expr: &Expr, f: &FormatContext, indented: bool) -> Doc {
    render_expr_with_layout(expr, f, indented, ExprLayout::default())
}

fn render_expr_with_layout(
    expr: &Expr,
    f: &FormatContext,
    indented: bool,
    layout: ExprLayout,
) -> Doc {
    match expr {
        Expr::Literal(_) | Expr::Name(_) => atom(expr, f),
        Expr::Paren(p) => format_paren(p.syntax(), f, indented, layout),
        Expr::Bin(b) => {
            if !requires_source_layout(b.syntax(), f) {
                return format_bin_chain(b, f, layout.force_break);
            }
            format_bin_source_layout(b, f, indented)
        }
        Expr::Unary(u) => {
            let operand = u.operand();
            let operand_doc = operand
                .as_ref()
                .map(|e| render_expr(e, f, indented))
                .unwrap_or_else(nil);
            match (u.op_token(), operand.as_ref()) {
                (Some(op), Some(value)) => {
                    let default = if op.kind() == SyntaxKind::NOT_KW {
                        " "
                    } else {
                        ""
                    };
                    let op_doc = op_text(&op, f);
                    let gap = first_sig_token(value.syntax())
                        .map(|next| {
                            gap_doc(
                                &op,
                                &next,
                                f.comments,
                                f.style.trailing_comment_min_spaces as usize,
                                f.style.blank_lines_max,
                                default,
                            )
                            .0
                        })
                        .unwrap_or_else(|| text(default));
                    concat([op_doc, gap, operand_doc])
                }
                (Some(op), None) => op_text(&op, f),
                (None, _) => operand_doc,
            }
        }
        Expr::Qualified(q) => {
            let base_expr = q.base();
            let base = base_expr
                .as_ref()
                .map(|e| render_expr(e, f, indented))
                .unwrap_or_else(nil);
            let seg = q
                .segment()
                .map(|n| concat([f.gap_before(n.syntax(), ""), atom(&Expr::Name(n), f)]))
                .unwrap_or_else(nil);
            // A comment before the `.` of a method chain (`a.B() // note` then
            // `.C()` on the next line) keeps its place and the source line break;
            // the continuation is indented one level. Chains without comments
            // keep their usual layout.
            let dot = q
                .syntax()
                .children_with_tokens()
                .filter_map(|element| element.into_token())
                .find(|token| token.kind() == SyntaxKind::DOT);
            let previous = base_expr.as_ref().and_then(|e| last_sig_token(e.syntax()));
            if let (Some(previous), Some(dot)) = (previous, dot) {
                if !f.comments.trailing(&previous).is_empty()
                    || !f.comments.leading(&dot).is_empty()
                {
                    let (gap, breaks) = gap_doc(
                        &previous,
                        &dot,
                        f.comments,
                        f.style.trailing_comment_min_spaces as usize,
                        f.style.blank_lines_max,
                        " ",
                    );
                    let rest = concat([gap, text("."), seg]);
                    return concat([base, if breaks { indent(rest) } else { rest }]);
                }
            }
            concat([base, text("."), seg])
        }
        Expr::Index(i) => {
            let base = i
                .base()
                .map(|e| render_expr(&e, f, indented))
                .unwrap_or_else(nil);
            let indices: Vec<_> = i.indices().map(|e| e.syntax().clone()).collect();
            let open =
                token_of(i.syntax(), SyntaxKind::L_BRACK).map_or_else(nil, |open| f.gap(&open, ""));
            let close = token_of(i.syntax(), SyntaxKind::R_BRACK);
            let list = flat_list(&indices, close, "", f, |index| item_doc(index, 0, f));
            concat([base, open, text("["), list, text("]")])
        }
        Expr::Deref(d) => {
            let base = d
                .base()
                .map(|e| render_expr(&e, f, indented))
                .unwrap_or_else(nil);
            let gap =
                token_of(d.syntax(), SyntaxKind::CARET).map_or_else(nil, |caret| f.gap(&caret, ""));
            concat([base, gap, text("^")])
        }
        Expr::Call(c) => {
            let callee = c
                .callee()
                .map(|e| render_expr(&e, f, indented))
                .unwrap_or_else(nil);
            match c.arg_list() {
                Some(al) => format_call_args(callee, al.syntax(), f),
                None => concat([callee, text("("), text(")")]),
            }
        }
    }
}

/// Render a binary expression with width-sensitive breaks. Operators at the
/// same precedence form one group; higher-precedence children keep independent
/// groups so an `OR` chain can break without needlessly exploding every `AND`.
fn format_bin_chain(b: &BinExpr, f: &FormatContext, force_break: ForceBreak) -> Doc {
    let Some(level) = b.op_token().and_then(|token| binary_level(token.kind())) else {
        return format_bin_source_layout(b, f, false);
    };
    let group_id = f.fresh_group_id();
    let mut parts = Vec::new();
    flatten_bin_level(b, level, group_id, f, &mut parts);
    let content = align_current(concat(parts));
    let max_inline = usize::from(f.style.logical_chain_max_inline);
    let too_many_operands =
        level <= 3 && max_inline > 0 && bin_level_operand_count(b, level) > max_inline;
    let force_break = if too_many_operands {
        ForceBreak::Always
    } else {
        force_break
    };
    group_with_id(group_id, concat([force_break.doc(), content]))
}

/// Operands of the chain at `level` that `b` heads: `a OR b AND c OR d` has
/// three at the OR level (`b AND c` is one operand).
fn bin_level_operand_count(b: &BinExpr, level: u8) -> usize {
    let lhs = match b.lhs() {
        Some(Expr::Bin(inner))
            if inner
                .op_token()
                .and_then(|token| binary_level(token.kind()))
                == Some(level) =>
        {
            bin_level_operand_count(&inner, level)
        }
        _ => 1,
    };
    lhs + 1
}

fn flatten_bin_level(
    b: &BinExpr,
    level: u8,
    group_id: GroupId,
    f: &FormatContext,
    parts: &mut Vec<Doc>,
) {
    match b.lhs() {
        Some(Expr::Bin(inner))
            if inner
                .op_token()
                .and_then(|token| binary_level(token.kind()))
                == Some(level) =>
        {
            flatten_bin_level(&inner, level, group_id, f, parts);
        }
        Some(value) => parts.push(render_bin_operand(&value, level, group_id, f)),
        None => {}
    }

    let op_token = b.op_token();
    let required_spacing = op_token
        .as_ref()
        .is_some_and(|token| token.kind().is_keyword());
    let operator = op_token
        .as_ref()
        .map(|token| op_text(token, f))
        .unwrap_or_else(nil);
    let spacing = if required_spacing || f.style.space_around_binary_op {
        " "
    } else {
        ""
    };
    if f.style.wrap_before_operator {
        parts.push(f.binary_op_space(required_spacing));
        parts.push(operator);
        parts.push(text(spacing));
    } else {
        parts.push(text(spacing));
        parts.push(operator);
        parts.push(f.binary_op_space(required_spacing));
    }

    if let Some(value) = b.rhs() {
        parts.push(render_bin_operand(&value, level, group_id, f));
    }
}

fn render_bin_operand(expr: &Expr, level: u8, group_id: GroupId, f: &FormatContext) -> Doc {
    let break_parenthesized_with = (f.style.logical_expression_layout
        == LogicalExpressionLayout::ExpandedBranches
        && matches!(level, 1 | 2))
    .then_some(group_id);
    render_expr_with_layout(
        expr,
        f,
        false,
        ExprLayout {
            force_break: ForceBreak::Never,
            break_parenthesized_with,
        },
    )
}

fn binary_level(kind: SyntaxKind) -> Option<u8> {
    Some(match kind {
        SyntaxKind::OR_KW | SyntaxKind::OR_ELSE_KW => 1,
        SyntaxKind::XOR_KW => 2,
        SyntaxKind::AND_KW | SyntaxKind::AND_THEN_KW | SyntaxKind::AMP => 3,
        SyntaxKind::EQ | SyntaxKind::NEQ => 4,
        SyntaxKind::LT | SyntaxKind::GT | SyntaxKind::LTE | SyntaxKind::GTE => 5,
        SyntaxKind::PLUS | SyntaxKind::MINUS => 6,
        SyntaxKind::STAR | SyntaxKind::SLASH | SyntaxKind::MOD_KW => 7,
        SyntaxKind::POW => 8,
        _ => return None,
    })
}

/// Whether `node` has to follow its source lines: it has comments, or line breaks
/// that the style preserves.
fn requires_source_layout(node: &tctidy_syntax::SyntaxNode, f: &FormatContext) -> bool {
    let mut has_line_break = false;
    for token in node
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
    {
        match token.kind() {
            SyntaxKind::LINE_COMMENT
            | SyntaxKind::BLOCK_COMMENT
            | SyntaxKind::C_BLOCK_COMMENT
            | SyntaxKind::PRAGMA => return true,
            SyntaxKind::NEWLINE => has_line_break = true,
            _ => {}
        }
    }
    f.style.preserve_line_breaks && has_line_break || receives_comment(node, f)
}

/// Whether the output puts a comment just before `node`: a `//` comment between the
/// previous item and its comma moves after the comma. The second pass sees it
/// there, so the first one must already choose the same layout.
fn receives_comment(node: &tctidy_syntax::SyntaxNode, f: &FormatContext) -> bool {
    first_sig_token(node)
        .and_then(|first| prev_sig_token(&first))
        .filter(|previous| previous.kind() == SyntaxKind::COMMA)
        .and_then(|comma| prev_sig_token(&comma))
        .is_some_and(|item_end| {
            f.comments
                .trailing(&item_end)
                .iter()
                .any(Piece::is_line_comment)
        })
}

fn format_bin_source_layout(b: &BinExpr, f: &FormatContext, indented: bool) -> Doc {
    // The operand chain breaks before any operator the source put on a new
    // line (operator-leads-continuation). The continuation is indented one
    // level, but only once for the whole expression, so nested broken
    // chains (e.g. inside parentheses) never compound the indent.
    let breaks = bin_chain_breaks(b);
    let child_indented = indented || breaks;
    let mut parts = Vec::new();
    flatten_bin(b, f, &mut parts, child_indented);
    if breaks && !indented {
        indent(concat(parts))
    } else {
        concat(parts)
    }
}

/// A leaf expression (literal or name): the token text, with boolean-literal
/// tokens cased as keywords, everything else verbatim (identifier case is
/// preserved).
fn atom(expr: &Expr, f: &FormatContext) -> Doc {
    let node = expr.syntax();
    let tok = node
        .children_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| !t.kind().is_trivia());
    match tok {
        Some(t) if matches!(t.kind(), SyntaxKind::TRUE_KW | SyntaxKind::FALSE_KW) => f.kw(t.text()),
        Some(t) => text(t.text().to_string()),
        None => nil(),
    }
}

/// Whether any operator in this left-associative chain sits on a new line.
fn bin_chain_breaks(b: &BinExpr) -> bool {
    let lhs_breaks = matches!(b.lhs(), Some(Expr::Bin(_)))
        && match b.lhs() {
            Some(Expr::Bin(inner)) => bin_chain_breaks(&inner),
            _ => false,
        };
    let op_breaks = b.op_token().is_some_and(|t| token_after_newline(&t));
    let rhs_breaks = b
        .rhs()
        .and_then(|rhs| first_sig_token(rhs.syntax()))
        .is_some_and(|token| token_after_newline(&token));
    lhs_breaks || op_breaks || rhs_breaks
}

/// Flatten a binary chain into `parts`, breaking before any operator the source
/// wrote on a new line (the operator then leads its continuation line). Operands
/// render with the chain's `indented` state so nested chains don't re-indent.
fn flatten_bin(b: &BinExpr, f: &FormatContext, parts: &mut Vec<Doc>, indented: bool) {
    match b.lhs() {
        Some(Expr::Bin(inner)) => flatten_bin(&inner, f, parts, indented),
        Some(e) => parts.push(render_expr(&e, f, indented)),
        None => {}
    }
    let op_token = b.op_token();
    let op = op_token.as_ref().map(|t| op_text(t, f)).unwrap_or_else(nil);
    let lhs_last = b.lhs().and_then(|e| last_sig_token(e.syntax()));
    let op_breaks = op_token.as_ref().is_some_and(token_after_newline);
    if op_breaks {
        // The operator leads its continuation line. A trailing comment on the
        // left operand sits on the line about to break, emit it before
        // the break so it is never dropped (non-destruction of comments).
        if let Some(tok) = &lhs_last {
            let min = f.style.trailing_comment_min_spaces as usize;
            parts.push(trailing_doc(f.comments.trailing(tok), min));
        }
        parts.push(hard_line());
        // A comment on its own line before the operator (leading of the operator
        // token) is preserved on its own line, just above the operator.
        if let Some(opt) = &op_token {
            let lead = f.comments.leading(opt);
            if !lead.is_empty() {
                parts.push(leading_doc(lead, f.style.blank_lines_max));
            }
        }
        parts.push(op);
    } else {
        parts.push(text(" "));
        // An inline block comment trailing the left operand (`a (*c*) AND b`)
        // stays in place, it cannot be a line comment here (the operator is on
        // the same line), so it is safe to emit verbatim inline.
        if let Some(tok) = &lhs_last {
            for p in f.comments.trailing(tok) {
                parts.push(verbatim(&p.text));
                parts.push(text(" "));
            }
        }
        parts.push(op);
    }
    if let Some(e) = b.rhs() {
        let gap = match (&op_token, first_sig_token(e.syntax())) {
            (Some(previous), Some(next)) => {
                gap_doc(
                    previous,
                    &next,
                    f.comments,
                    f.style.trailing_comment_min_spaces as usize,
                    f.style.blank_lines_max,
                    " ",
                )
                .0
            }
            _ => text(" "),
        };
        parts.push(gap);
        parts.push(render_expr(&e, f, indented));
    }
}

/// A binary/unary operator token: keyword operators (`AND`, `OR`, `MOD`, …) cased
/// like keywords; symbolic operators verbatim.
fn op_text(tok: &SyntaxToken, f: &FormatContext) -> Doc {
    if tok.kind().is_keyword() {
        f.kw(tok.text())
    } else {
        text(tok.text().to_string())
    }
}

/// A `PAREN_EXPR`: a parenthesized expression or an initializer list. The
/// delimiter is taken from the actual tokens (`( )` or `[ ]`) so it is preserved.
/// An initializer the source wrote across several lines is reproduced one item
/// per line, with named-field `:=` aligned. A trailing separator after the last
/// item follows `StyleConfig::trailing_comma_collection` (house style: none, so a
/// redundant `,)` is dropped).
fn format_paren(
    node: &tctidy_syntax::SyntaxNode,
    f: &FormatContext,
    indented: bool,
    layout: ExprLayout,
) -> Doc {
    let open = node
        .children_with_tokens()
        .filter_map(|element| element.into_token())
        .find(|token| matches!(token.kind(), SyntaxKind::L_PAREN | SyntaxKind::L_BRACK));
    let items: Vec<_> = node.children().collect();

    if open
        .as_ref()
        .is_some_and(|token| token.kind() == SyntaxKind::L_PAREN)
        && items.len() == 1
        && !requires_source_layout(node, f)
    {
        if let Some(expression) = Expr::cast(items[0].clone()) {
            // A binary branch of an expanded logical chain breaks with the
            // chain. It is rendered once with a break conditional on the chain,
            // not once per layout, which would double the work at each
            // nesting level.
            let force_break = match layout.break_parenthesized_with {
                Some(group_id) if matches!(expression, Expr::Bin(_)) => {
                    ForceBreak::WithGroup(group_id)
                }
                _ => ForceBreak::Never,
            };
            return expression_paren(&expression, f, force_break);
        }
    }

    format_paren_source_layout(node, f, indented)
}

fn expression_paren(expression: &Expr, f: &FormatContext, force_break: ForceBreak) -> Doc {
    match f.style.parenthesized_expression_layout {
        ParenthesizedExpressionLayout::Hanging => {
            hanging_expression_paren(expression, f, force_break)
        }
        ParenthesizedExpressionLayout::Vertical => {
            vertical_expression_paren(expression, f, force_break)
        }
    }
}

fn hanging_expression_paren(expression: &Expr, f: &FormatContext, force_break: ForceBreak) -> Doc {
    let group_id = f.fresh_group_id();
    group_with_id(
        group_id,
        concat([
            text("("),
            force_break.doc(),
            if_break_group(group_id, nil(), text(f.paren_pad())),
            align_current(concat([
                render_expr_with_layout(
                    expression,
                    f,
                    false,
                    ExprLayout {
                        force_break,
                        break_parenthesized_with: None,
                    },
                ),
                if_break_group(group_id, line(), text(f.paren_pad())),
                text(")"),
            ])),
        ]),
    )
}

fn vertical_expression_paren(expression: &Expr, f: &FormatContext, force_break: ForceBreak) -> Doc {
    group(concat([
        force_break.doc(),
        text("("),
        indent(concat([
            f.paren_soft_line(),
            render_expr_with_layout(
                expression,
                f,
                false,
                ExprLayout {
                    force_break,
                    break_parenthesized_with: None,
                },
            ),
        ])),
        f.paren_soft_line(),
        text(")"),
    ]))
}

fn format_paren_source_layout(
    node: &tctidy_syntax::SyntaxNode,
    f: &FormatContext,
    indented: bool,
) -> Doc {
    let open = node
        .children_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| matches!(t.kind(), SyntaxKind::L_PAREN | SyntaxKind::L_BRACK));
    let (lhs, rhs) = match open.as_ref().map(|t| t.kind()) {
        Some(SyntaxKind::L_BRACK) => ("[", "]"),
        _ => ("(", ")"),
    };
    let close = node
        .children_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| matches!(t.kind(), SyntaxKind::R_PAREN | SyntaxKind::R_BRACK));
    let items: Vec<_> = node.children().collect();

    let is_named_initializer = is_named_initializer(&items);
    let too_many_items = exceeds_inline_limit(node, f);
    if too_many_items {
        // A comment after `(` or before the first field needs its source line.
        // Comments on later fields can follow the hanging layout.
        let first_field_can_hang = open.as_ref().is_some_and(|token| {
            f.comments.trailing(token).is_empty()
                && items
                    .first()
                    .is_some_and(|first| f.comments.leading_of(first).is_empty())
        });
        let close_has_leading_comment = close
            .as_ref()
            .is_some_and(|token| !f.comments.leading(token).is_empty())
            || items
                .last()
                .is_some_and(|last| !f.comments.after_last_item(last).1.is_empty());
        let preserve_open_break = f.style.preserve_line_breaks && paren_is_multiline(node);
        if first_field_can_hang && !close_has_leading_comment && !preserve_open_break {
            let name_col = items
                .iter()
                .filter_map(|item| NamedArg::cast(item.clone()))
                .filter_map(|arg| arg.name())
                .map(|name| name.text().chars().count())
                .max()
                .unwrap_or(0);
            return hanging_named_initializer(lhs, rhs, &items, name_col, f);
        }
    }

    if !paren_is_multiline(node) && !too_many_items {
        // Brackets (`[ … ]` array initializers) are not parentheses.
        let pad = if lhs == "(" && !items.is_empty() {
            f.paren_pad()
        } else {
            ""
        };
        // A parenthesized expression shares the enclosing continuation indent;
        // an initializer item starts fresh.
        let list = flat_list(&items, close, pad, f, |item| {
            match Expr::cast(item.clone()) {
                Some(expr) => render_expr(&expr, f, indented),
                None => item_doc(item, 0, f),
            }
        });
        return concat([text(lhs), list, text(rhs)]);
    }

    // The `:=` column aligns the named fields by their widest name.
    let name_col = items
        .iter()
        .filter_map(|n| NamedArg::cast(n.clone()))
        .filter_map(|na| na.name())
        .map(|t| t.text().chars().count())
        .max()
        .unwrap_or(0);

    if is_named_initializer && !requires_source_layout(node, f) {
        return hanging_named_initializer(lhs, rhs, &items, name_col, f);
    }

    let (open_gap, open_breaks) = match (&open, items.first()) {
        (Some(open), Some(first)) => gap_to_node(open, first, f, ""),
        _ => (nil(), false),
    };
    // The first item goes to its own line: a comment beside the `(` stays there.
    let open_gap = match &open {
        Some(open) if !open_breaks => trailing_doc(
            f.comments.trailing(open),
            f.style.trailing_comment_min_spaces as usize,
        ),
        _ => open_gap,
    };
    let mut body = Vec::new();
    for (i, n) in items.iter().enumerate() {
        if i > 0 || !open_breaks {
            body.push(hard_line());
        }
        // Comments on their own line above the item.
        let lead = f.comments.leading_of(n);
        if !(lead.is_empty() || i == 0 && open_breaks) {
            body.push(leading_doc(lead, f.style.blank_lines_max));
        }
        body.push(item_doc(n, name_col, f));
        let is_last = i + 1 == items.len();
        body.push(item_end(n, is_last, f.style.trailing_comma_collection, f));
    }
    // Comments on their own line before the closing delimiter.
    if let Some(close) = close.filter(|token| !f.comments.leading(token).is_empty()) {
        body.push(dangling_inner(node, close.kind(), f));
    }
    group_break(concat([
        text(lhs),
        indent(concat([open_gap, concat(body)])),
        hard_line(),
        text(rhs),
    ]))
}

fn is_named_initializer(items: &[tctidy_syntax::SyntaxNode]) -> bool {
    !items.is_empty()
        && items
            .iter()
            .all(|item| NamedArg::cast(item.clone()).is_some())
}

/// Whether an initializer has more items than its style limit, so that it takes
/// one line per item however the source wrote it.
fn exceeds_inline_limit(node: &tctidy_syntax::SyntaxNode, f: &FormatContext) -> bool {
    let items: Vec<_> = node.children().collect();
    if is_named_initializer(&items) {
        return items.len() > usize::from(f.style.struct_initializer_max_inline);
    }
    let max_inline = usize::from(f.style.array_initializer_max_inline);
    max_inline > 0 && items.len() > max_inline && token_of(node, SyntaxKind::L_BRACK).is_some()
}

/// Whether an initializer is printed on several lines, because the source wrote
/// it so or because it exceeds its limit.
pub(crate) fn initializer_breaks(node: &tctidy_syntax::SyntaxNode, f: &FormatContext) -> bool {
    paren_is_multiline(node) || exceeds_inline_limit(node, f)
}

/// A multiline structure or array initializer with its first item beside the
/// opening delimiter. Following items align below the first one, while the
/// closing delimiter aligns below the opening delimiter.
fn hanging_named_initializer(
    lhs: &str,
    rhs: &str,
    items: &[tctidy_syntax::SyntaxNode],
    name_col: usize,
    f: &FormatContext,
) -> Doc {
    let mut body = Vec::new();
    let min = f.style.trailing_comment_min_spaces as usize;
    let mut previous_comment_moved = false;
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            body.push(hard_line());
            if !previous_comment_moved {
                let leading = f.comments.leading_of(item);
                let blanks_before = leading
                    .first()
                    .map_or(f.comments.blanks_before_of(item), |comment| {
                        comment.blank_before
                    });
                for _ in 0..blanks_before.min(f.style.blank_lines_max) {
                    body.push(hard_line());
                }
                body.push(leading_doc(leading, f.style.blank_lines_max));
                if !leading.is_empty() {
                    for _ in 0..f
                        .comments
                        .blanks_before_of(item)
                        .min(f.style.blank_lines_max)
                    {
                        body.push(hard_line());
                    }
                }
            }
        }
        body.push(item_doc(item, name_col, f));
        let is_last = index + 1 == items.len();
        body.push(item_end(
            item,
            is_last,
            f.style.trailing_comma_collection,
            f,
        ));
        previous_comment_moved = false;
        let commented = !f.comments.trailing_of(item).is_empty()
            || next_comma(item).is_some_and(|comma| !f.comments.trailing(&comma).is_empty());
        if let Some(next) = items.get(index + 1).filter(|_| !commented) {
            let leading = f.comments.leading_of(next);
            // An isolated comment immediately after a field comma annotates that
            // field. Blank lines or stacked comments keep their source placement
            // above the next field.
            if leading.len() == 1
                && leading[0].blank_before == 0
                && leading[0].piece.is_line_comment()
                && f.comments.blanks_before_of(next) == 0
            {
                body.push(trailing_doc(std::slice::from_ref(&leading[0].piece), min));
                previous_comment_moved = true;
            }
        }
    }

    group_break(align_current(concat([
        text(lhs.to_string()),
        align(IndentSpec::Spaces(1), concat(body)),
        hard_line(),
        text(rhs.to_string()),
    ])))
}

/// Whether the list is *internally* broken, i.e. a newline sits strictly
/// between the opening and closing delimiter.
///
/// Only newlines inside the delimiters count. A leading newline attached to the
/// node as trivia (e.g. the `:=`-on-the-next-line break of the enclosing
/// assignment, parsed as a leading child of the `PAREN_EXPR`) belongs to the
/// enclosing construct, not to the paren's own layout. Counting it would break
/// the paren on the first pass and then break one more nested paren on every
/// subsequent pass, a non-idempotence bug.
fn paren_is_multiline(node: &tctidy_syntax::SyntaxNode) -> bool {
    let mut inside = false;
    for tok in node.children_with_tokens().filter_map(|e| e.into_token()) {
        match tok.kind() {
            SyntaxKind::L_PAREN | SyntaxKind::L_BRACK => inside = true,
            SyntaxKind::R_PAREN | SyntaxKind::R_BRACK => inside = false,
            SyntaxKind::NEWLINE if inside => return true,
            _ => {}
        }
    }
    false
}

/// One initializer-list item: a named field (`name := value`, optionally aligned
/// to `name_col`) or a bare expression.
fn item_doc(node: &tctidy_syntax::SyntaxNode, name_col: usize, f: &FormatContext) -> Doc {
    if let Some(na) = NamedArg::cast(node.clone()) {
        named_arg_doc(&na, NamePad::Column(name_col), f)
    } else if let Some(e) = Expr::cast(node.clone()) {
        format_expr(&e, f)
    } else {
        nil()
    }
}

/// A call expression: the callee followed by its argument list.
fn format_call_args(callee: Doc, al: &tctidy_syntax::SyntaxNode, f: &FormatContext) -> Doc {
    concat([callee, format_arg_list(al, f)])
}

/// A parenthesized argument list `( … )` (a call's args, or a function-block
/// instance's default arguments). The complete list makes one width-sensitive
/// layout decision, while lists with at least two named arguments, or with more
/// arguments than `collection_max_inline` (when not 0), always break, and so do
/// lists the source wrote across lines unless `arg_break` is `Fit`.
/// An argument expression can never break while the list itself remains flat.
/// Broken lists use one argument per line and align named argument operators.
/// Lists carrying comments or explicitly preserved source breaks use the lossless
/// source-layout path below.
pub(crate) fn format_arg_list(al: &tctidy_syntax::SyntaxNode, f: &FormatContext) -> Doc {
    if requires_source_layout(al, f) {
        return concat([f.gap_before(al, ""), format_arg_list_source_layout(al, f)]);
    }

    let args: Vec<_> = al.children().collect();
    if args.is_empty() {
        return text("()");
    }

    let named_arg_count = args
        .iter()
        .filter(|node| NamedArg::cast((*node).clone()).is_some())
        .count();
    let name_col = args
        .iter()
        .filter_map(|node| NamedArg::cast(node.clone()))
        .filter_map(|arg| arg.name())
        .map(|token| token.text().chars().count())
        .max()
        .unwrap_or(0);
    let group_id = f.fresh_group_id();
    let mut items = Vec::new();
    for (index, arg) in args.iter().enumerate() {
        // Only the padding before `:=` depends on the list breaking: rendering
        // the argument once per layout would double the work at each level of
        // nested calls.
        items.push(call_arg(arg, NamePad::WhenBroken(group_id, name_col), f));
        if index + 1 < args.len() {
            items.push(f.comma());
        } else if f.emit_trailing_sep(f.style.trailing_comma_collection) {
            items.push(if_break_group(group_id, text(","), nil()));
        }
    }

    // Under `AlwaysWhenMultiline`, keep an explicitly multiline list multiline,
    // but normalize its shape; the same group also gives a single-line source a
    // canonical first-pass wrap. Under `Fit`, only the width decides.
    let force_source_break = f.style.arg_break == CollectionBreak::AlwaysWhenMultiline
        && al.text().to_string().contains('\n');
    let force_named_break = named_arg_count >= 2;
    let max_inline = usize::from(f.style.collection_max_inline);
    let too_many_args = max_inline > 0 && args.len() > max_inline;
    let force_break = force_source_break || force_named_break || too_many_args;
    match f.style.call_argument_layout {
        CallArgumentLayout::Hanging => {
            hanging_arg_list(group_id, items, force_break, force_named_break, f)
        }
        CallArgumentLayout::Vertical => vertical_arg_list(group_id, items, force_break, f),
    }
}

fn hanging_arg_list(
    group_id: GroupId,
    items: Vec<Doc>,
    force_break: bool,
    close_after_last_arg: bool,
    f: &FormatContext,
) -> Doc {
    group_with_id(
        group_id,
        concat([
            text("("),
            if force_break { break_parent() } else { nil() },
            if_break_group(group_id, nil(), text(f.paren_pad())),
            align_current(concat([
                concat(items),
                if close_after_last_arg {
                    if_break_group(group_id, nil(), text(f.paren_pad()))
                } else {
                    if_break_group(group_id, line(), text(f.paren_pad()))
                },
                text(")"),
            ])),
        ]),
    )
}

fn vertical_arg_list(
    group_id: GroupId,
    items: Vec<Doc>,
    force_break: bool,
    f: &FormatContext,
) -> Doc {
    group_with_id(
        group_id,
        concat([
            text("("),
            if force_break { break_parent() } else { nil() },
            indent(concat([f.paren_soft_line(), concat(items)])),
            f.paren_soft_line(),
            text(")"),
        ]),
    )
}

/// Lossless argument-list layout for comments, pragmas, or explicit source-break
/// preservation. This keeps the prior source-sensitive behavior because comment
/// attachment takes precedence over canonical wrapping.
fn format_arg_list_source_layout(al: &tctidy_syntax::SyntaxNode, f: &FormatContext) -> Doc {
    let args: Vec<_> = al.children().collect();
    let open = al
        .children_with_tokens()
        .filter_map(|e| e.into_token())
        .find(|t| matches!(t.kind(), SyntaxKind::L_PAREN | SyntaxKind::L_BRACK));
    let close = token_of(al, SyntaxKind::R_PAREN);
    if !list_is_multiline(al, &args, close.as_ref(), f) {
        // A single-line list stays flat, its inline comments kept in place. An
        // argument that breaks aligns inside the parenthesis.
        let list = flat_list(&args, close, f.paren_pad(), f, |arg| {
            call_arg(arg, NamePad::Column(0), f)
        });
        return concat([text("("), align_current(list), text(")")]);
    }
    let name_col = args
        .iter()
        .filter_map(|n| NamedArg::cast(n.clone()))
        .filter_map(|na| na.name())
        .map(|t| t.text().chars().count())
        .max()
        .unwrap_or(0);
    let (open_gap, open_breaks) = match (&open, args.first()) {
        (Some(open), Some(first)) => gap_to_node(open, first, f, ""),
        _ => (nil(), false),
    };
    let mut inner = Vec::new();
    for (i, a) in args.iter().enumerate() {
        // Comments on their own line above the argument. For the first argument
        // this also pushes it off the `(` line, so a re-parse keeps the comment
        // leading (idempotence).
        let lead = f.comments.leading_of(a);
        if !(lead.is_empty() || i == 0 && open_breaks) {
            if i == 0 {
                inner.push(hard_line());
            }
            inner.push(leading_doc(lead, f.style.blank_lines_max));
        }
        inner.push(call_arg(a, NamePad::Column(name_col), f));
        if i + 1 < args.len() {
            inner.push(item_end(a, false, f.style.trailing_comma_collection, f));
            inner.push(hard_line());
            continue;
        }
        let trailing_comma = f.emit_trailing_sep(f.style.trailing_comma_collection);
        inner.push(list_end(a, close.as_ref(), trailing_comma, "", f));
    }
    if args.is_empty() {
        if let Some(close) = &close {
            inner.push(f.gap(close, ""));
        }
    }
    concat([
        text("("),
        align_current(concat([open_gap, concat(inner)])),
        text(")"),
    ])
}

/// Whether the source writes the argument list on several lines, as seen from what
/// the output keeps, so that the second pass makes the same choice:
/// - a `//` comment anywhere;
/// - an operator chain that follows its source lines;
/// - with several arguments, a line that starts at one of them, at a comma or at
///   the closing delimiter;
/// - with one argument, a line that the comments around it keep.
///
/// A nested call on several lines does not count: the first pass may have broken it.
fn list_is_multiline(
    list: &tctidy_syntax::SyntaxNode,
    args: &[tctidy_syntax::SyntaxNode],
    close: Option<&SyntaxToken>,
    f: &FormatContext,
) -> bool {
    let chain_breaks = |arg: &tctidy_syntax::SyntaxNode| {
        let value = match NamedArg::cast(arg.clone()) {
            Some(named) => named.value(),
            None => arg.children().find_map(Expr::cast),
        };
        matches!(value, Some(Expr::Bin(chain))
            if requires_source_layout(chain.syntax(), f) && bin_chain_breaks(&chain))
    };
    if args.iter().any(chain_breaks)
        || list
            .descendants_with_tokens()
            .any(|element| element.kind() == SyntaxKind::LINE_COMMENT)
    {
        return true;
    }
    let mut starts = args.iter().filter_map(first_sig_token);
    if let [arg] = args {
        let (same_line, own_line) = f.comments.after_last_item(arg);
        return starts.any(|first| token_after_newline(&first) && f.is_commented(&first))
            || !own_line.is_empty()
            || close.is_some_and(|close| {
                !f.comments.leading(close).is_empty()
                    || token_after_newline(close)
                        && !same_line.is_empty()
                        && f.emit_trailing_sep(f.style.trailing_comma_collection)
            });
    }
    starts
        .chain(args.iter().filter_map(next_comma))
        .chain(close.cloned())
        .any(|token| token_after_newline(&token))
}

/// What ends an item of a list printed one item per line: its comments and its
/// comma. A comment between the item and the comma stays there, except a `//`
/// comment, which ends the line after the comma. The last item takes a comma
/// only under the `trailing_sep` policy.
pub(crate) fn item_end(
    item: &tctidy_syntax::SyntaxNode,
    is_last: bool,
    trailing_sep: TrailingSeparator,
    f: &FormatContext,
) -> Doc {
    let min = f.style.trailing_comment_min_spaces as usize;
    if is_last {
        let comma = if f.emit_trailing_sep(trailing_sep) {
            text(",")
        } else {
            nil()
        };
        let (same_line, own_line) = f.comments.after_last_item(item);
        let own_line = own_line
            .iter()
            .map(|lp| concat([hard_line(), verbatim(&lp.piece.text)]));
        return concat([comma, trailing_doc(&same_line, min), concat(own_line)]);
    }
    let Some(comma) = next_comma(item) else {
        return text(",");
    };
    let before = f.comments.trailing_of(item);
    let after = f.comments.trailing(&comma);
    // Two `//` comments cannot share the end of the line.
    let collides = before.iter().any(Piece::is_line_comment) && !after.is_empty();
    let gap = if collides || !f.comments.leading(&comma).is_empty() {
        f.gap(&comma, "")
    } else {
        trailing_in_place(before, min)
    };
    concat([gap, text(","), trailing_doc(after, min)])
}

/// Items on one line, separated by commas, with the comments around each comma.
pub(crate) fn comma_list(
    items: &[tctidy_syntax::SyntaxNode],
    f: &FormatContext,
    render: impl Fn(&tctidy_syntax::SyntaxNode) -> Doc,
) -> Doc {
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            if let Some(comma) = next_comma(&items[i - 1]) {
                out.push(f.gap(&comma, ""));
            }
            out.push(text(","));
            out.push(f.gap_before(item, " "));
        }
        out.push(render(item));
    }
    concat(out)
}

/// [`comma_list`] with the comments and the `pad` just inside its delimiters.
fn flat_list(
    items: &[tctidy_syntax::SyntaxNode],
    close: Option<SyntaxToken>,
    pad: &str,
    f: &FormatContext,
    render: impl Fn(&tctidy_syntax::SyntaxNode) -> Doc,
) -> Doc {
    let (Some(first), Some(last)) = (items.first(), items.last()) else {
        return close.map_or_else(nil, |close| f.gap(&close, ""));
    };
    concat([
        f.gap_before(first, pad),
        comma_list(items, f, render),
        list_end(last, close.as_ref(), false, pad, f),
    ])
}

/// What stands between the last item of a list and its closing delimiter: the
/// trailing comma if the style wants one, the comments, else the `pad`.
///
/// A `//` comment keeps the delimiter on the next line, and so does any comment
/// after an emitted comma: next to it, the comment would be flushed past the
/// delimiter, and the next pass would lay the list out without it.
fn list_end(
    last: &tctidy_syntax::SyntaxNode,
    close: Option<&SyntaxToken>,
    trailing_comma: bool,
    pad: &str,
    f: &FormatContext,
) -> Doc {
    let min = f.style.trailing_comment_min_spaces as usize;
    let (same_line, mut own_line) = f.comments.after_last_item(last);
    if let Some(close) = close {
        own_line.extend_from_slice(f.comments.leading(close));
    }
    let comments = if trailing_comma {
        concat([text(","), trailing_doc(&same_line, min)])
    } else {
        trailing_in_place(&same_line, min)
    };
    let close_on_next_line = !own_line.is_empty()
        || same_line.iter().any(Piece::is_line_comment)
        || trailing_comma && !same_line.is_empty();
    let end = if close_on_next_line {
        concat([hard_line(), leading_doc(&own_line, f.style.blank_lines_max)])
    } else {
        text(pad)
    };
    concat([comments, end])
}

fn gap_to_node(
    previous: &SyntaxToken,
    next: &tctidy_syntax::SyntaxNode,
    f: &FormatContext,
    inline_prefix: &str,
) -> (Doc, bool) {
    first_sig_token(next).map_or_else(
        || (text(inline_prefix.to_string()), false),
        |token| {
            if f.comments.trailing(previous).is_empty() && f.comments.leading(&token).is_empty() {
                return (text(inline_prefix.to_string()), false);
            }
            gap_doc(
                previous,
                &token,
                f.comments,
                f.style.trailing_comment_min_spaces as usize,
                f.style.blank_lines_max,
                inline_prefix,
            )
        },
    )
}

/// How far the name of a named argument is padded before its `:=` or `=>`.
#[derive(Clone, Copy)]
enum NamePad {
    /// Always to this column.
    Column(usize),
    /// To this column when the group breaks (one argument per line, operators
    /// aligned), not at all when it stays flat.
    WhenBroken(GroupId, usize),
}

/// One call argument: positional or `name := value` / `name => value` (the name
/// padded for alignment; the value may be empty for `=>`).
fn call_arg(node: &tctidy_syntax::SyntaxNode, pad: NamePad, f: &FormatContext) -> Doc {
    if let Some(na) = NamedArg::cast(node.clone()) {
        named_arg_doc(&na, pad, f)
    } else if let Some(e) = node.children().find_map(Expr::cast) {
        format_expr(&e, f)
    } else {
        nil()
    }
}

fn named_arg_doc(arg: &NamedArg, pad: NamePad, f: &FormatContext) -> Doc {
    let name = arg.name().map(|t| t.text().to_string()).unwrap_or_default();
    let width = name.chars().count();
    let pad = match pad {
        NamePad::Column(name_col) => text(" ".repeat(name_col.saturating_sub(width))),
        NamePad::WhenBroken(group_id, name_col) => if_break_group(
            group_id,
            text(" ".repeat(name_col.saturating_sub(width))),
            nil(),
        ),
    };
    let assign = arg.assign_token();
    let value = arg.value();
    // A comment can put the operator on its own line: nothing to align then.
    let operator_leads_line = assign
        .as_ref()
        .is_some_and(|token| f.is_commented(token) && token_after_newline(token));
    let pad = if operator_leads_line { nil() } else { pad };
    let operator = match assign.as_ref() {
        Some(token) if token.kind() == SyntaxKind::ARROW => "=>",
        _ => ":=",
    };
    let operator_gap = assign
        .as_ref()
        .map_or_else(|| text(" "), |token| f.gap(token, " "));

    let mut parts = vec![text(name), pad, operator_gap, text(operator)];
    if let Some(value) = value {
        let gap = match (assign.as_ref(), first_sig_token(value.syntax())) {
            (Some(previous), Some(next)) => {
                gap_doc(
                    previous,
                    &next,
                    f.comments,
                    f.style.trailing_comment_min_spaces as usize,
                    f.style.blank_lines_max,
                    " ",
                )
                .0
            }
            _ => text(" "),
        };
        parts.push(gap);
        parts.push(format_expr(&value, f));
    }
    concat(parts)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use tctidy_pretty::LineEnding;
    use tctidy_syntax::parse_implementation;

    use super::*;
    use crate::style::StyleConfig;
    use crate::trivia::Comments;

    /// Statements nested `depth` levels deep, one per shape that used to
    /// double its formatting cost at each level.
    fn nested_statements(depth: usize) -> Vec<String> {
        let mut call = "a".to_string();
        let mut concat_call = "'a'".to_string();
        let mut arithmetic = "a".to_string();
        let mut logical = "a AND q".to_string();
        let mut named = "a".to_string();
        for _ in 0..depth {
            call = format!("F({call})");
            concat_call = format!("CONCAT({concat_call}, 'b')");
            arithmetic = format!("({arithmetic} + 1) * 2");
            logical = format!("p OR ({logical})");
            named = format!("Limit(nValue := {named}, nMax := 9)");
        }
        [call, concat_call, arithmetic, format!("({logical})"), named]
            .into_iter()
            .map(|expression| format!("x := {expression};"))
            .collect()
    }

    /// Both logical layouts, with hanging and with vertical parentheses and
    /// argument lists, each with a short name for the failure messages.
    fn styles() -> Vec<(String, StyleConfig)> {
        let mut styles = Vec::new();
        for logical in [
            LogicalExpressionLayout::ExpandedBranches,
            LogicalExpressionLayout::Compact,
        ] {
            for vertical in [false, true] {
                let mut style = StyleConfig {
                    logical_expression_layout: logical,
                    ..StyleConfig::default()
                };
                if vertical {
                    style.parenthesized_expression_layout = ParenthesizedExpressionLayout::Vertical;
                    style.call_argument_layout = CallArgumentLayout::Vertical;
                }
                let lists = if vertical { "vertical" } else { "hanging" };
                styles.push((format!("{logical:?}, {lists} lists"), style));
            }
        }
        styles
    }

    fn doc_size(doc: &Doc) -> usize {
        1 + match doc {
            Doc::Text(..) | Doc::Line(_) | Doc::LineSuffixBoundary | Doc::BreakParent => 0,
            Doc::Concat(parts) | Doc::Fill(parts) => parts.iter().map(doc_size).sum(),
            Doc::Group {
                content,
                expanded_states,
                ..
            } => {
                doc_size(content)
                    + expanded_states
                        .iter()
                        .flatten()
                        .map(doc_size)
                        .sum::<usize>()
            }
            Doc::Indent(content)
            | Doc::Align { content, .. }
            | Doc::AlignCurrent(content)
            | Doc::IndentIfBreak { content, .. }
            | Doc::LineSuffix(content)
            | Doc::Label(_, content) => doc_size(content),
            Doc::IfBreak { broke, flat, .. } => doc_size(broke) + doc_size(flat),
        }
    }

    fn doc_size_of(source: &str, style: &StyleConfig) -> usize {
        let parse = parse_implementation(source);
        assert!(parse.errors().is_empty(), "{:?}", parse.errors());
        // The same steps as `format_root`, stopping before the printer.
        let mut comments = Comments::attach(&parse.syntax_node());
        comments.normalize_line_comments(style.space_after_line_comment);
        let mut context = FormatContext::new(style, &comments);
        let doc = crate::entry::format_node(&parse.syntax_node(), &mut context)
            .expect("implementation lowers to a document");
        doc_size(&doc)
    }

    /// Each sub-expression is rendered once, so the document grows linearly
    /// with the nesting depth. Rendering one copy per layout doubled it at each
    /// level: formatting took seconds at 18 levels and ran out of memory at 30.
    ///
    /// The document sizes are compared at small depths first, where even that
    /// doubling stays cheap, so a regression fails here before the 30-level run
    /// below is reached. That run then catches a cost that explodes elsewhere,
    /// such as in the printer, under a deadline.
    #[test]
    fn nested_expressions_do_not_double_per_level() {
        for (name, style) in styles() {
            let shallow = nested_statements(8);
            let deep = nested_statements(16);
            for (shallow, deep) in shallow.iter().zip(&deep) {
                let (shallow_size, deep_size) =
                    (doc_size_of(shallow, &style), doc_size_of(deep, &style));
                assert!(
                    deep_size <= 3 * shallow_size,
                    "document size grows faster than the nesting depth: \
                     {shallow_size} nodes at 8 levels, {deep_size} at 16, for `{deep}` \
                     ({name})"
                );
            }
        }

        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            for (name, style) in styles() {
                for source in nested_statements(30) {
                    let once = crate::format_implementation(
                        &parse_implementation(&source),
                        &style,
                        LineEnding::Lf,
                    )
                    .expect("nested statement formats");
                    let twice = crate::format_implementation(
                        &parse_implementation(&once),
                        &style,
                        LineEnding::Lf,
                    )
                    .expect("formatted statement formats again");
                    assert_eq!(twice, once, "second pass changed `{source}` ({name})");
                }
            }
            sender.send(()).expect("test is waiting");
        });
        match receiver.recv_timeout(Duration::from_secs(10)) {
            Ok(()) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                panic!("formatting 30 nested levels took more than 10 s")
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                panic!("formatting 30 nested levels failed, see the panic above")
            }
        }
    }
}
