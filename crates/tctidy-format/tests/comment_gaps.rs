//! A comment can be written between any two tokens. This inserts one in every
//! gap of a set of sources that covers the grammar, so a rule that forgets to
//! print the comments around one of its tokens fails here rather than refusing a
//! user's file. A new construct only needs a line in the lists below.

use tctidy_format::options::{style_options, OptionKind, OptionValue};
use tctidy_format::{format_declaration, format_implementation, StyleConfig};
use tctidy_pretty::LineEnding;
use tctidy_syntax::{parse_declaration, parse_implementation, SyntaxKind, SyntaxNode};

const IMPLEMENTATIONS: &[&str] = &[
    "x := (a);",
    "x := (a OR b) AND c;",
    "x := a := b;",
    "x := -a + NOT b;",
    "x REF= a;",
    "x S= a;",
    "x := a.b^.c[1, 2].d;",
    "F();",
    "x := F(a, b);",
    "x := F(a, b,);",
    "x := F(G(a), (b));",
    "x := F(a,\n       b);",
    "Motor(Enable := a, Speed := b, Done => c);",
    "Motor(Enable := a,\n      Speed := b\n);",
    "Motor(Enable := a AND b, Speed := c, Done => d);",
    "F(\n    a\n);",
    "F(\n    p := NOT a,\n);",
    "F(a + b\n);",
    "F(a +\n  b, c);",
    "x := F(a, b OR c OR d OR e);",
    "x := F(a,\n       b OR c OR d OR e\n);",
    "x := F(a, G(p := b, q := c), d);",
    "x := F((a OR b OR c OR d), NOT e);",
    "x := a[b OR c OR d OR e, f];",
    "x := [a, b OR c OR d OR e];",
    "x := [\n    F(a, b),\n    b OR c OR d OR e\n];",
    "x := [1, 2];",
    "x := [\n    1,\n    2\n];",
    "x := (a := 1, b := 2);",
    "x := (\n    a := 1,\n    b := 2,\n);",
    "IF a THEN\n    x := 1;\nELSIF b THEN\n    x := 2;\nELSE\n    x := 3;\nEND_IF;",
    "IF a THEN\n    x := 1;\nEND_IF",
    "WHILE a DO\n    x := 1;\nEND_WHILE;",
    "REPEAT\n    x := 1;\nUNTIL a\nEND_REPEAT;",
    "FOR i := 1 TO 5 BY 2 DO\n    x := 1;\nEND_FOR;",
    "CASE n OF\n    1, 2:\n        x := 1;\n    3..5:\n        x := 2;\nELSE\n    x := 3;\nEND_CASE;",
    "RETURN;",
    "JMP lbl;",
    "lbl:\nx := 1;",
    "__TRY\n    x := 1;\n__CATCH(exc)\n    x := 2;\n__FINALLY\n    x := 3;\n__ENDTRY",
];

const DECLARATIONS: &[&str] = &[
    "VAR\n    a : INT;\n    b : INT\n    ;\nEND_VAR",
    "VAR CONSTANT\n    a : INT := 1;\n    bc : DINT := 2;\nEND_VAR;",
    "VAR\n    a, b : INT := 1;\nEND_VAR",
    "VAR\n    a AT %I* : BOOL;\n    bc : INT;\nEND_VAR",
    "VAR\n    a, b AT %I* : BOOL := TRUE;\nEND_VAR",
    "VAR\n    a : FB_A(x := 1, y := 2);\nEND_VAR",
    "VAR\n    a : ARRAY[0..1, 2..3] OF INT := [1, 2];\nEND_VAR",
    "VAR_IN_OUT\n    a : ARRAY[*] OF INT;\nEND_VAR",
    "VAR\n    a : ST_A := (x := 1, y := 2);\nEND_VAR",
    "VAR\n    a : ST_A := (x := 1), (x := 2);\nEND_VAR",
    "VAR\n    a : STRING(80) := 'x';\nEND_VAR",
    "VAR\n    a : POINTER TO INT;\n    b : REFERENCE TO INT;\n    c : INT (0..10);\n    d : LIB.T;\nEND_VAR",
    "VAR\n    a : FB_A<10>;\nEND_VAR",
    "TYPE T : STRUCT\n    a : INT;\nEND_STRUCT\nEND_TYPE",
    "TYPE INTERNAL T EXTENDS LIB.U : STRUCT\n    a : INT;\nEND_STRUCT\nEND_TYPE;",
    "TYPE T : UNION\n    a : INT;\nEND_UNION\nEND_TYPE",
    "TYPE T : (\n    A := 1,\n    B\n) INT := A;\nEND_TYPE",
    "TYPE T : (\n    A\n        := 1\n    ,\n    B,\n);\nEND_TYPE",
    "TYPE T : INT := 1;\nEND_TYPE",
    "TYPE T : (0..10);\nEND_TYPE",
    "FUNCTION_BLOCK PUBLIC F EXTENDS A.B IMPLEMENTS I, J\nVAR\n    a : INT;\nEND_VAR",
    "FUNCTION_BLOCK F\nVAR_GENERIC CONSTANT\n    n : INT := 1;\nEND_VAR\nEXTENDS A\nIMPLEMENTS I",
    "TYPE T EXTENDS\nLIB.U :\nSTRUCT\n    a : INT;\nEND_STRUCT\nEND_TYPE",
    "FUNCTION_BLOCK F EXTENDS\nA IMPLEMENTS I,\nJ",
    "FUNCTION F : INT;\nVAR_INPUT\n    a : INT;\nEND_VAR",
];

/// The default style, then every setting at its first and at its last other value.
fn styles() -> Vec<(&'static str, StyleConfig)> {
    let profile = |pick: fn(&[OptionValue]) -> Option<&OptionValue>| {
        let mut style = StyleConfig::default();
        for option in style_options() {
            let mut values: Vec<OptionValue> = match option.kind {
                OptionKind::Bool => vec![OptionValue::Bool(false), OptionValue::Bool(true)],
                OptionKind::Integer { min, max } => vec![
                    OptionValue::Integer(min.into()),
                    OptionValue::Integer(max.into()),
                ],
                OptionKind::Choice(names) => names
                    .iter()
                    .map(|name| OptionValue::Choice((*name).to_owned()))
                    .collect(),
            };
            values.retain(|value| *value != option.default_value());
            if let Some(value) = pick(&values) {
                option.set(&mut style, value).expect("a valid value");
            }
        }
        style
    };
    vec![
        ("default", StyleConfig::default()),
        ("low", profile(|values| values.first())),
        ("high", profile(|values| values.last())),
    ]
}

/// How a source is parsed and formatted.
#[derive(Clone, Copy)]
enum Section {
    Declaration,
    Implementation,
}

impl Section {
    fn parse(self, source: &str) -> Result<SyntaxNode, String> {
        let (node, errors) = match self {
            Section::Declaration => {
                let parse = parse_declaration(source);
                (parse.syntax_node(), format!("{:?}", parse.errors()))
            }
            Section::Implementation => {
                let parse = parse_implementation(source);
                (parse.syntax_node(), format!("{:?}", parse.errors()))
            }
        };
        if errors == "[]" {
            Ok(node)
        } else {
            Err(errors)
        }
    }

    fn format(self, source: &str, style: &StyleConfig) -> Result<String, String> {
        match self {
            Section::Declaration => {
                format_declaration(&parse_declaration(source), style, LineEnding::Lf)
            }
            Section::Implementation => {
                format_implementation(&parse_implementation(source), style, LineEnding::Lf)
            }
        }
        .map_err(|error| error.to_string())
    }
}

/// The tokens and comments of a tree in source order. Keyword case and commas are
/// left out: the style decides the case and the trailing commas, and a `//`
/// comment before a comma moves after it.
fn tokens(node: &SyntaxNode) -> Vec<String> {
    node.descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| {
            !matches!(
                token.kind(),
                SyntaxKind::WHITESPACE | SyntaxKind::NEWLINE | SyntaxKind::COMMA
            )
        })
        .map(|token| {
            if token.kind().is_keyword() {
                token.text().to_ascii_uppercase()
            } else {
                token.text().split_whitespace().collect()
            }
        })
        .collect()
}

/// Formatting keeps every token and comment in order, leaves no space at the end
/// of a line, and is stable.
fn check(section: Section, source: &str, style: &StyleConfig) -> Result<(), String> {
    let before = section.parse(source)?;
    let output = section.format(source, style)?;
    let after = section
        .parse(&output)
        .map_err(|errors| format!("the output does not parse: {errors}\n{output}"))?;
    if tokens(&after) != tokens(&before) {
        return Err(format!("a token or a comment moved:\n{output}"));
    }
    if output.lines().any(|line| line.ends_with(' ')) {
        return Err(format!("a line ends with a space:\n{output}"));
    }
    match section.format(&output, style) {
        Ok(second) if second == output => Ok(()),
        second => Err(format!("not stable:\n{output}\n-- then --\n{second:?}")),
    }
}

/// The offsets between two tokens of `source`.
fn gaps(section: Section, source: &str) -> Vec<usize> {
    let node = section.parse(source).expect("a valid source");
    let mut ends: Vec<usize> = node
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| !token.kind().is_trivia())
        .map(|token| usize::from(token.text_range().end()))
        .collect();
    ends.pop();
    ends
}

/// `source` with each comment inserted at its offset, in increasing order.
fn insert(source: &str, comments: &[(usize, String)]) -> String {
    let mut out = String::new();
    let mut done = 0;
    for (offset, comment) in comments {
        out.push_str(&source[done..*offset]);
        out.push_str(comment);
        done = *offset;
    }
    out + &source[done..]
}

#[test]
fn a_comment_is_kept_in_every_token_gap() {
    let forms = [
        " (* c *) ",
        " // c\n",
        "\n(* c *)\n",
        " (* c *) // d\n",
        " /* c */ ",
        " (* c\n d *) ",
        " {warning 'c'} ",
        "\n{warning 'c'}\n",
    ];
    let mut failures = Vec::new();
    let mut checked = 0;
    for (section, sources) in [
        (Section::Implementation, IMPLEMENTATIONS),
        (Section::Declaration, DECLARATIONS),
    ] {
        for source in sources {
            let gaps = gaps(section, source);
            let mut inputs = Vec::new();
            for form in forms {
                for &gap in &gaps {
                    inputs.push(insert(source, &[(gap, form.to_string())]));
                }
            }
            // Two `//` comments around the same token must not share a line.
            for pair in gaps.windows(2) {
                let comments = [(pair[0], " // c\n".into()), (pair[1], " // d\n".into())];
                inputs.push(insert(source, &comments));
            }
            // A comment in every gap at once: none is lost, doubled or reordered.
            for (open, close) in [(" (* ", " *) "), (" // ", "\n"), ("\n(* ", " *)\n")] {
                let comments: Vec<_> = gaps
                    .iter()
                    .enumerate()
                    .map(|(i, &gap)| (gap, format!("{open}{i}{close}")))
                    .collect();
                inputs.push(insert(source, &comments));
            }
            for (name, style) in &styles() {
                for input in &inputs {
                    checked += 1;
                    if let Err(error) = check(section, input, style) {
                        failures.push(format!("{name} style, input:\n{input}\n{error}"));
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {checked} inputs fail:\n\n{}",
        failures.len(),
        failures.join("\n=======\n")
    );
}
