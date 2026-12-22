//! Totality on pathological input: the `at_case_label` token-by-token
//! lookahead and deep nesting must not panic, must terminate quickly, and must
//! stay lossless.

use tctidy_syntax::{parse_declaration, parse_implementation, ErrorKind, SyntaxKind, MAX_NESTING};

#[test]
fn case_arm_with_a_thousand_labels() {
    let labels = (0..1000)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let src = format!("CASE n OF\n    {labels}:\n        x := 1;\nEND_CASE;");
    let p = parse_implementation(&src);
    assert!(p.debug_text_matches(&src), "round-trip failed");
    assert!(p.errors().is_empty(), "errors: {:?}", p.errors());
}

/// A label-shaped statement inside an arm body must not be swallowed by the
/// label lookahead: `1 + 2;` starts like a label list but never reaches a `:`.
#[test]
fn non_label_statement_in_case_body_is_not_misread() {
    let src = "CASE n OF\n1:\n    x := 1;\n    1 + 2;\n2:\n    y := 2;\nEND_CASE;";
    let p = parse_implementation(src);
    assert!(p.debug_text_matches(src), "round-trip failed");
    let labels = p
        .syntax_node()
        .descendants()
        .filter(|n| n.kind() == SyntaxKind::CASE_LABEL)
        .count();
    assert_eq!(labels, 2, "the lookahead misread the statement as a label");
}

/// The name of a shape of nesting, whether it is a declaration, and its source
/// nested `n` times.
type Shape = (&'static str, bool, fn(usize) -> String);

/// The shapes of nesting. Recursive shapes (blocks, parentheses, arguments, types) and
/// chains (operators and postfix suffixes, which the parser builds in a loop
/// but which nest in the tree) are both covered.
fn shapes() -> Vec<Shape> {
    vec![
        ("parentheses", false, |n| {
            format!("x := {}1{};", "(".repeat(n), ")".repeat(n))
        }),
        ("calls", false, |n| {
            format!("x := {}a{};", "F(".repeat(n), ")".repeat(n))
        }),
        ("named arguments", false, |n| {
            format!("x := {}1{};", "F(p := ".repeat(n), ")".repeat(n))
        }),
        ("indexes", false, |n| {
            format!("x := {}1{};", "a[".repeat(n), "]".repeat(n))
        }),
        ("NOT", false, |n| format!("x := {}a;", "NOT ".repeat(n))),
        ("power chain", false, |n| {
            format!("x := a{};", " ** a".repeat(n))
        }),
        ("AND chain", false, |n| {
            format!("x := a{};", " AND a".repeat(n))
        }),
        ("condition chain", false, |n| {
            format!("IF a{} THEN\nx := 1;\nEND_IF", " := a".repeat(n))
        }),
        ("right operands", false, |n| {
            format!("x := {}1{};", "1 + (".repeat(n), ")".repeat(n))
        }),
        ("member chain", false, |n| {
            format!("x := a{};", ".b".repeat(n))
        }),
        ("index chain", false, |n| {
            format!("x := a{};", "[1]".repeat(n))
        }),
        ("call chain", false, |n| {
            format!("x := F{};", "()".repeat(n))
        }),
        // The links of each level add up with those of the levels inside it.
        ("chains around parentheses", false, |n| {
            let chain = format!("){}", ".b".repeat(20));
            format!("x := {}a{};", "(".repeat(n), chain.repeat(n))
        }),
        ("IF blocks", false, |n| {
            format!(
                "{}x := 1;\n{}",
                "IF a THEN\n".repeat(n),
                "END_IF\n".repeat(n)
            )
        }),
        ("POINTER TO", true, |n| {
            format!("VAR\n    p : {}INT;\nEND_VAR", "POINTER TO ".repeat(n))
        }),
    ]
}

/// Parse `src` with its grammar; return whether it round-trips and the kinds
/// of its errors.
fn parse(src: &str, declaration: bool) -> (bool, Vec<ErrorKind>) {
    let (round_trips, errors) = if declaration {
        let p = parse_declaration(src);
        (p.debug_text_matches(src), p.errors().to_vec())
    } else {
        let p = parse_implementation(src);
        (p.debug_text_matches(src), p.errors().to_vec())
    };
    (round_trips, errors.iter().map(|e| e.kind).collect())
}

/// The deepest `n` at which `shape` parses cleanly.
fn deepest(shape: fn(usize) -> String, declaration: bool) -> usize {
    let (mut clean, mut refused) = (1, 10 * MAX_NESTING);
    while refused - clean > 1 {
        let n = (clean + refused) / 2;
        if parse(&shape(n), declaration).1.is_empty() {
            clean = n;
        } else {
            refused = n;
        }
    }
    clean
}

#[test]
fn nesting_past_the_limit_is_one_error() {
    for (name, declaration, shape) in shapes() {
        let n = deepest(shape, declaration);
        assert!(parse(&shape(n), declaration).0, "{name}: round-trip failed");
        let (round_trips, errors) = parse(&shape(n + 1), declaration);
        assert!(round_trips, "{name}: round-trip failed past the limit");
        assert_eq!(errors, [ErrorKind::TooDeep], "{name}");
    }
}

/// Far past the limit, the parser stops at it instead of overflowing the stack.
#[test]
fn very_deep_nesting_does_not_overflow_the_stack() {
    for (name, declaration, shape) in shapes() {
        let (round_trips, errors) = parse(&shape(10_000), declaration);
        assert!(round_trips, "{name}: round-trip failed");
        assert_eq!(errors, [ErrorKind::TooDeep], "{name}");
    }
}

/// A nested call or parenthesis costs one level, and a flat chain much less:
/// generated code can join over a thousand flags in one expression.
#[test]
fn the_limit_leaves_room_for_real_code() {
    for (name, declaration, shape) in shapes() {
        let expected = match name {
            "AND chain" | "condition chain" => 7 * MAX_NESTING,
            "power chain" | "member chain" | "index chain" | "call chain" => 3 * MAX_NESTING,
            "chains around parentheses" => MAX_NESTING / 8,
            _ => MAX_NESTING * 3 / 4,
        };
        let n = deepest(shape, declaration);
        assert!(n >= expected, "{name}: refused at only {} levels", n + 1);
    }
}
