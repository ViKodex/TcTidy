//! [`FormatContext`], carries the style and comment state through lowering, and
//! exposes helpers for the spacing and casing settings the rules share.

use std::cell::RefCell;

use tctidy_pretty::prelude::*;
use tctidy_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

use crate::keyword::apply_keyword_case;
use crate::style::{StyleConfig, TrailingSeparator};
use crate::trivia::{
    first_sig_token, leading_doc, prev_sig_token, token_after_newline, trailing_doc,
    trailing_in_place, Comments,
};
use crate::verbatim::verbatim;

/// Mutable context threaded through the lowering of a single tree.
pub struct FormatContext<'a> {
    pub style: &'a StyleConfig,
    pub comments: &'a Comments,
    group_ids: RefCell<GroupIdBuilder>,
}

impl<'a> FormatContext<'a> {
    pub fn new(style: &'a StyleConfig, comments: &'a Comments) -> Self {
        FormatContext {
            style,
            comments,
            group_ids: RefCell::new(GroupIdBuilder::default()),
        }
    }

    /// Allocate an id for a layout group that another document can reference.
    pub(crate) fn fresh_group_id(&self) -> GroupId {
        self.group_ids.borrow_mut().fresh()
    }

    /// What separates `next` from the token before it: `default`, unless the
    /// source has comments or pragmas there. Those keep their place, inline
    /// (`a (* c *) b`) or with the source line break when there is one.
    ///
    /// A rule prints its tokens through this unless it handles the comments
    /// before them itself: a comment that nothing prints makes the formatter
    /// refuse the file.
    pub(crate) fn gap(&self, next: &SyntaxToken, default: &str) -> Doc {
        let Some(previous) = prev_sig_token(next).filter(|_| self.is_commented(next)) else {
            return text(default);
        };
        let trailing = self.comments.trailing(&previous);
        let leading = self.comments.leading(next);
        let min = self.style.trailing_comment_min_spaces as usize;
        if token_after_newline(next) {
            return concat([
                trailing_doc(trailing, min),
                hard_line(),
                leading_doc(leading, self.style.blank_lines_max),
            ]);
        }
        // After an opening delimiter, the comment hugs it: `[(* c *) a`.
        if matches!(
            previous.kind(),
            SyntaxKind::L_PAREN | SyntaxKind::L_BRACK | SyntaxKind::DOT | SyntaxKind::DOTDOT
        ) {
            let after = if matches!(next.kind(), SyntaxKind::R_PAREN | SyntaxKind::R_BRACK) {
                default
            } else {
                " "
            };
            let pieces = trailing.iter().map(|piece| verbatim(&piece.text));
            return concat([text(default), join(text(" "), pieces), text(after)]);
        }
        concat([trailing_in_place(trailing, min), text(default)])
    }

    /// Whether a comment or a pragma separates `tok` from the token before it.
    pub(crate) fn is_commented(&self, tok: &SyntaxToken) -> bool {
        !self.comments.leading(tok).is_empty()
            || prev_sig_token(tok)
                .is_some_and(|previous| !self.comments.trailing(&previous).is_empty())
    }

    /// [`Self::gap`] before the first token of `node`.
    pub(crate) fn gap_before(&self, node: &SyntaxNode, default: &str) -> Doc {
        first_sig_token(node).map_or_else(|| text(default), |token| self.gap(&token, default))
    }

    /// A language keyword, cased per [`StyleConfig::keyword_case`].
    pub fn kw(&self, raw: &str) -> Doc {
        text(apply_keyword_case(raw, self.style.keyword_case))
    }

    /// A type keyword, cased per [`StyleConfig::type_keyword_case`].
    pub fn type_kw(&self, raw: &str) -> Doc {
        text(apply_keyword_case(raw, self.style.type_keyword_case))
    }

    /// The break-or-space between binary operands.
    pub fn op_space(&self) -> Doc {
        if self.style.space_around_binary_op {
            line()
        } else {
            soft_line()
        }
    }

    /// Binary-operator spacing, retaining mandatory spaces around word operators.
    pub(crate) fn binary_op_space(&self, required: bool) -> Doc {
        if required {
            line()
        } else {
            self.op_space()
        }
    }

    /// A comma separator with the configured trailing spacing.
    pub fn comma(&self) -> Doc {
        let sep = if self.style.space_after_comma {
            line()
        } else {
            soft_line()
        };
        concat([text(","), sep])
    }

    /// A `:` with the configured surrounding spacing.
    pub fn colon(&self) -> Doc {
        concat([
            self.colon_token(true),
            text(self.space_after_colon().to_string()),
        ])
    }

    /// A `:` without trailing spacing. `inline` controls whether configured
    /// pre-colon spacing applies; a colon starting a continuation line has none.
    pub fn colon_token(&self, inline: bool) -> Doc {
        text(if inline && self.style.space_before_colon {
            " :"
        } else {
            ":"
        })
    }

    /// Configured inline spacing between `:` and the following type.
    pub fn space_after_colon(&self) -> &'static str {
        if self.style.space_after_colon {
            " "
        } else {
            ""
        }
    }

    /// The `:=` assignment operator with the configured surrounding spacing.
    pub fn assign_op(&self) -> Doc {
        concat([
            self.assign_op_token(true),
            text(self.space_after_assign().to_string()),
        ])
    }

    /// A `:=` without trailing spacing. `inline` controls whether configured
    /// pre-operator spacing applies.
    pub fn assign_op_token(&self, inline: bool) -> Doc {
        text(if inline && self.style.space_around_assign {
            " :="
        } else {
            ":="
        })
    }

    /// Configured inline spacing between `:=` and its value.
    pub fn space_after_assign(&self) -> &'static str {
        if self.style.space_around_assign {
            " "
        } else {
            ""
        }
    }

    /// The padding just inside a pair of parentheses kept on one line, per
    /// [`StyleConfig::space_inside_parens`]. A broken pair never gets one.
    pub(crate) fn paren_pad(&self) -> &'static str {
        if self.style.space_inside_parens {
            " "
        } else {
            ""
        }
    }

    /// The break just inside a pair of parentheses in a vertical layout: a
    /// space when flat if [`StyleConfig::space_inside_parens`], else nothing.
    pub(crate) fn paren_soft_line(&self) -> Doc {
        if self.style.space_inside_parens {
            line()
        } else {
            soft_line()
        }
    }

    /// Whether a *broken* (multi-line) collection emits a trailing separator
    /// after its last item, per `policy`. Callers use this only in a broken
    /// branch, a flat single-line list never gets one.
    pub fn emit_trailing_sep(&self, policy: TrailingSeparator) -> bool {
        matches!(policy, TrailingSeparator::WhenBroken)
    }
}
