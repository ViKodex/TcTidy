//! Operators written right after a typed literal, and `REF=`, `S=`, `R=` next to
//! variables of the same name: the output is what the spaced source gives, and it
//! can be formatted again, whatever the spacing around operators.

use tctidy::{format_st, FormatOptions, StSection};

fn options(space_around_binary_op: bool) -> FormatOptions {
    let mut options = FormatOptions::default();
    options.style.space_around_binary_op = space_around_binary_op;
    options
}

fn format(source: &str, section: StSection, options: &FormatOptions) -> String {
    let output = format_st(source, section, options)
        .unwrap_or_else(|error| panic!("{source}\nis refused: {error}"));
    let again = format_st(&output, section, options)
        .unwrap_or_else(|error| panic!("{source}\ngives\n{output}\nthen refused: {error}"));
    assert_eq!(again, output, "{source}");
    output
}

#[test]
fn glued_and_spaced_sources_format_alike() {
    for (glued, spaced) in [
        ("t:=T#2S+tExtra;", "t := T#2S + tExtra;"),
        ("t:=T#3S-T#1S;", "t := T#3S - T#1S;"),
        ("w:=WORD#16#1E+5;", "w := WORD#16#1E + 5;"),
        (
            "t:=DT#2026-1-2-3:04:05-T#1S;",
            "t := DT#2026-1-2-3:04:05 - T#1S;",
        ),
        (
            "IF t<>T#1sTHEN\nx:=1;\nEND_IF",
            "IF t <> T#1s THEN\n    x := 1;\nEND_IF",
        ),
        (
            "CASE n OF\nINT#1..INT#5:x:=1;\nINT#16#A:y();\nEND_CASE",
            "CASE n OF\n    INT#1 .. INT#5 :\n        x := 1;\n    INT#16#A :\n        y();\nEND_CASE",
        ),
        (
            "IF REF=1 AND S=2 OR st.R=3 THEN\nx:=1;\nEND_IF",
            "IF REF = 1 AND S = 2 OR st.R = 3 THEN\n    x := 1;\nEND_IF",
        ),
        (
            "IF ref=1 AND s=2 OR st.r=3 THEN\nx:=1;\nEND_IF",
            "IF ref = 1 AND s = 2 OR st.r = 3 THEN\n    x := 1;\nEND_IF",
        ),
        ("fb(S=>x);", "fb(S => x);"),
    ] {
        for spaces in [true, false] {
            let options = options(spaces);
            assert_eq!(
                format(glued, StSection::Implementation, &options),
                format(spaced, StSection::Implementation, &options),
            );
        }
    }
    let bounds = "VAR\n    a : ARRAY[INT#1..INT#5] OF INT(INT#0..INT#9);\nEND_VAR";
    assert_eq!(
        format(
            &bounds.replace("..", " .. "),
            StSection::Declaration,
            &options(true)
        ),
        bounds
    );
}

#[test]
fn a_line_break_after_an_operator_glued_to_a_literal_is_stable() {
    let mut options = options(false);
    options.style.wrap_before_operator = false;
    options.style.line_width = 30;
    let output = format(
        "Timer(PT := T#2S + ToTime(nCount * 10));",
        StSection::Implementation,
        &options,
    );
    assert!(
        output.lines().any(|line| line.ends_with("T#2S+")),
        "{output}"
    );
}

#[test]
fn reference_set_and_reset_assignments_in_any_case() {
    for source in [
        "refA REF= valueB;",
        "refA ref= valueB;",
        "bA S= b;\nbA R= c;",
        "bA s= b;\nbA r= c;",
        "arr[1].x^ s= NOT b;",
        "port.0 r= TRUE;",
        "bA S= bB R= F(x := y);",
        "bA s= S = 1;",
    ] {
        assert_eq!(
            format(source, StSection::Implementation, &options(true)),
            source
        );
    }
}
