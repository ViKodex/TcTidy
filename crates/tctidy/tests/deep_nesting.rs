//! Deeply nested code: formatted up to the nesting limit, refused past it with
//! an ordinary error, and never a stack overflow, which would end the process.

use std::thread;

use tctidy::{format_st, FormatOptions, StSection};
use tctidy_syntax::{parse_declaration, parse_implementation, MAX_NESTING};

/// The name of a shape of nesting, its grammar, and its source nested `n` times.
type Shape = (&'static str, StSection, fn(usize) -> String);

/// The shapes of nesting.
/// Recursive shapes (blocks, parentheses, arguments, types) and chains
/// (operators and postfix suffixes, which nest in the tree) are both covered.
fn shapes() -> Vec<Shape> {
    use StSection::{Declaration, Implementation};
    vec![
        ("parentheses", Implementation, |n| {
            format!("x := {}1{};", "(".repeat(n), ")".repeat(n))
        }),
        ("calls", Implementation, |n| {
            format!("x := {}a{};", "F(".repeat(n), ")".repeat(n))
        }),
        ("named arguments", Implementation, |n| {
            format!("x := {}1{};", "F(p := ".repeat(n), ")".repeat(n))
        }),
        ("array initializers", Implementation, |n| {
            format!("x := {}1{};", "[".repeat(n), "]".repeat(n))
        }),
        ("indexes", Implementation, |n| {
            format!("x := {}1{};", "a[".repeat(n), "]".repeat(n))
        }),
        ("NOT", Implementation, |n| {
            format!("x := {}a;", "NOT ".repeat(n))
        }),
        ("power chain", Implementation, |n| {
            format!("x := a{};", " ** a".repeat(n))
        }),
        ("AND chain", Implementation, |n| {
            format!("x := a{};", " AND a".repeat(n))
        }),
        ("sum chain", Implementation, |n| {
            format!("x := a{};", " + a".repeat(n))
        }),
        ("condition chain", Implementation, |n| {
            format!("IF a{} THEN\nx := 1;\nEND_IF", " := a".repeat(n))
        }),
        ("right operands", Implementation, |n| {
            format!("x := {}1{};", "1 + (".repeat(n), ")".repeat(n))
        }),
        ("member chain", Implementation, |n| {
            format!("x := a{};", ".b".repeat(n))
        }),
        ("index chain", Implementation, |n| {
            format!("x := a{};", "[1]".repeat(n))
        }),
        ("dereference chain", Implementation, |n| {
            format!("x := a{};", "^".repeat(n))
        }),
        ("call chain", Implementation, |n| {
            format!("x := F{};", "()".repeat(n))
        }),
        // The links of each level add up with those of the levels inside it.
        ("chains around parentheses", Implementation, |n| {
            let chain = format!("){}", ".b".repeat(20));
            format!("x := {}a{};", "(".repeat(n), chain.repeat(n))
        }),
        ("IF blocks", Implementation, |n| {
            format!(
                "{}x := 1;\n{}",
                "IF a THEN\n".repeat(n),
                "END_IF\n".repeat(n)
            )
        }),
        ("CASE blocks", Implementation, |n| {
            format!(
                "{}x := 1;\n{}",
                "CASE a OF 1:\n".repeat(n),
                "END_CASE\n".repeat(n)
            )
        }),
        ("WHILE blocks", Implementation, |n| {
            format!(
                "{}x := 1;\n{}",
                "WHILE a DO\n".repeat(n),
                "END_WHILE\n".repeat(n)
            )
        }),
        ("ELSE blocks", Implementation, |n| {
            format!(
                "{}x := 1;\n{}",
                "IF a THEN\ny := 1;\nELSE\n".repeat(n),
                "END_IF\n".repeat(n)
            )
        }),
        ("FOR blocks", Implementation, |n| {
            format!(
                "{}x := 1;\n{}",
                "FOR i := 1 TO 2 DO\n".repeat(n),
                "END_FOR\n".repeat(n)
            )
        }),
        ("REPEAT blocks", Implementation, |n| {
            format!(
                "{}x := 1;\n{}",
                "REPEAT\n".repeat(n),
                "UNTIL a END_REPEAT\n".repeat(n)
            )
        }),
        ("exception blocks", Implementation, |n| {
            format!(
                "{}x := 1;\n{}",
                "__TRY\ny := 1;\n__CATCH(e)\n".repeat(n),
                "__ENDTRY\n".repeat(n)
            )
        }),
        ("POINTER TO", Declaration, |n| {
            format!("VAR\n    p : {}INT;\nEND_VAR", "POINTER TO ".repeat(n))
        }),
        ("ARRAY OF", Declaration, |n| {
            format!("VAR\n    a : {}INT;\nEND_VAR", "ARRAY[0..1] OF ".repeat(n))
        }),
        ("structure initializers", Declaration, |n| {
            format!(
                "VAR\n    s : T := {}1{};\nEND_VAR",
                "(a := ".repeat(n),
                ")".repeat(n)
            )
        }),
    ]
}

fn parses(src: &str, section: StSection) -> bool {
    match section {
        StSection::Declaration => parse_declaration(src).errors().is_empty(),
        _ => parse_implementation(src).errors().is_empty(),
    }
}

/// The deepest `n` at which `shape` parses.
fn deepest(shape: fn(usize) -> String, section: StSection) -> usize {
    let (mut clean, mut refused) = (1, 10 * MAX_NESTING);
    while refused - clean > 1 {
        let n = (clean + refused) / 2;
        if parses(&shape(n), section) {
            clean = n;
        } else {
            refused = n;
        }
    }
    clean
}

/// Every shape at `depth(deepest)` levels, with its name and grammar. The
/// sources are built and measured here, on the test thread.
fn cases(depth: impl Fn(usize) -> usize) -> Vec<(&'static str, StSection, String)> {
    shapes()
        .into_iter()
        .map(|(name, section, shape)| (name, section, shape(depth(deepest(shape, section)))))
        .collect()
}

/// Format every case on a thread with a small stack: formatting must not
/// depend on the caller's stack. Return each result.
fn format_on_small_stack(
    cases: Vec<(&'static str, StSection, String)>,
) -> Vec<(&'static str, String, tctidy::Result<String>)> {
    thread::Builder::new()
        .stack_size(256 << 10)
        .spawn(move || {
            let opts = FormatOptions::default();
            cases
                .into_iter()
                .map(|(name, section, src)| {
                    let result = format_st(&src, section, &opts).and_then(|once| {
                        let twice = format_st(&once, section, &opts)?;
                        assert_eq!(twice, once, "{name}: the second pass changed the output");
                        Ok(once)
                    });
                    (name, src, result)
                })
                .collect()
        })
        .expect("spawn a thread")
        .join()
        .expect("formatting panicked, see above")
}

#[test]
fn nesting_up_to_the_limit_formats() {
    for (name, _, result) in format_on_small_stack(cases(|n| n)) {
        if let Err(e) = result {
            panic!("{name}: {e}");
        }
    }
}

#[test]
fn nesting_past_the_limit_is_refused_with_its_reason() {
    for (name, _, result) in format_on_small_stack(cases(|n| n + 1)) {
        let err = result.expect_err(name).to_string();
        assert!(
            err.contains(": nested too deep, or too many operators"),
            "{name}: got `{err}`"
        );
    }
}

#[test]
fn very_deep_nesting_is_refused() {
    let cases = shapes()
        .into_iter()
        .map(|(name, section, shape)| (name, section, shape(10_000)))
        .collect();
    for (name, _, result) in format_on_small_stack(cases) {
        assert!(result.is_err(), "{name}");
    }
}

#[test]
fn the_reason_names_the_line_nested_too_deep() {
    let src = format!(
        "x := ;\n{}x := 1;\n{}",
        "IF a THEN\n".repeat(MAX_NESTING),
        "END_IF\n".repeat(MAX_NESTING)
    );
    let err = format_st(&src, StSection::Implementation, &FormatOptions::default())
        .expect_err("refused")
        .to_string();
    // Line 1 holds an unrelated error; the reason names only the deep line.
    let (lines, reason) = err.split_once(" (").expect("a reason");
    let deep = lines
        .strip_prefix("parse error in implementation: lines 1, ")
        .unwrap_or_else(|| panic!("got `{err}`"));
    assert!(
        reason.starts_with(&format!("line {deep}: nested too deep")),
        "got `{err}`"
    );
}
