use std::fmt::Write as _;

use super::*;

/// `expression` written out with every operator before its operands, to see
/// what is inside what.
fn written(expression: &Expression) -> String {
    let mut out = String::new();
    write_expr(expression, expression.root(), &mut out);
    out
}

fn write_all(expression: &Expression, name: &str, ids: &[ExprId], out: &mut String) {
    write!(out, "({name}").unwrap();
    for &id in ids {
        out.push(' ');
        write_expr(expression, id, out);
    }
    out.push(')');
}

fn write_expr(expression: &Expression, id: ExprId, out: &mut String) {
    match expression.get(id) {
        Expr::Or(ids) => write_all(expression, "or", ids, out),
        Expr::And(ids) => write_all(expression, "and", ids, out),
        Expr::Union(ids) => write_all(expression, "|", ids, out),
        Expr::Compare(first, rest) => {
            out.push('(');
            write_expr(expression, *first, out);
            for (comparison, id) in rest {
                write!(out, " {comparison:?} ").unwrap();
                write_expr(expression, *id, out);
            }
            out.push(')');
        }
        Expr::Arithmetic(first, rest) => {
            out.push('(');
            write_expr(expression, *first, out);
            for (arithmetic, id) in rest {
                write!(out, " {arithmetic:?} ").unwrap();
                write_expr(expression, *id, out);
            }
            out.push(')');
        }
        Expr::Negate { operand, twice } => {
            let name = if *twice { "--" } else { "-" };
            write_all(expression, name, &[*operand], out);
        }
        Expr::Number(number) => write!(out, "{number}").unwrap(),
        Expr::Literal(text) => write!(out, "'{text}'").unwrap(),
        Expr::Call(function, ids) => write_all(expression, &format!("{function:?}"), ids, out),
        Expr::Filter {
            primary,
            predicates,
        } => {
            write_expr(expression, *primary, out);
            write_predicates(expression, predicates, 0, out);
        }
        Expr::Path { start, steps } => {
            match start {
                Start::Context => out.push('.'),
                Start::Root => {}
                Start::Nodes(id) => write_expr(expression, *id, out),
            }
            if steps.is_empty() {
                out.push('/');
            }
            for step in steps {
                write!(out, "/{:?}::", step.axis).unwrap();
                match &step.test {
                    NodeTest::Name(place) => {
                        let name = &expression.names()[*place];
                        if let Some(prefix) = &name.prefix {
                            write!(out, "{prefix}:").unwrap();
                        }
                        out.push_str(name.local.as_deref().unwrap_or("*"));
                    }
                    test => write!(out, "{test:?}").unwrap(),
                }
                write_predicates(expression, &step.predicates, step.while_walking, out);
            }
        }
    }
}

/// Those that aren't asked while walking have a `!`.
fn write_predicates(
    expression: &Expression,
    predicates: &[Predicate],
    while_walking: usize,
    out: &mut String,
) {
    for (at, predicate) in predicates.iter().enumerate() {
        out.push('[');
        if at >= while_walking {
            out.push('!');
        }
        write_expr(expression, predicate.expr, out);
        out.push(']');
    }
}

#[track_caller]
fn check(source: &str, expected: &str) {
    match Expression::parse(source) {
        Ok(expression) => assert_eq!(written(&expression), expected, "{source}"),
        Err(SyntaxError) => panic!("{source} isn't an expression"),
    }
}

#[test]
fn operators_bind_by_precedence() {
    check("1 or 2 and 3", "(or 1 (and 2 3))");
    check("1 and 2 or 3", "(or (and 1 2) 3)");
    check("1 or 2 or 3", "(or 1 2 3)");
    check("1 and 2 = 3", "(and 1 (2 Equal 3))");
    check("1 = 2 < 3", "(1 Equal (2 Less 3))");
    check("1 < 2 = 3", "(1 Less 2 Equal 3)");
    check("1 != 2 = 3", "(1 NotEqual 2 Equal 3)");
    check("1 <= 2 + 3", "(1 LessOrEqual (2 Add 3))");
    check("1 >= 2 > 3", "(1 GreaterOrEqual 2 Greater 3)");
    check("1 + 2 * 3", "(1 Add (2 Multiply 3))");
    check("1 * 2 + 3 - 4", "(1 Multiply 2 Add 3 Subtract 4)");
    check("1 - (2 - 3)", "(1 Subtract (2 Subtract 3))");
    check("1 div 2 mod 3", "(1 Divide 2 Remainder 3)");
    check("1 * -2 + 3", "(1 Multiply (- 2) Add 3)");
    check("-1 - -2", "((- 1) Subtract (- 2))");
    check("--1", "(-- 1)");
    check("- - -1", "(- 1)");
    check("-a|b", "(- (| ./Child::a ./Child::b))");
    check("a|b|c", "(| ./Child::a ./Child::b ./Child::c)");
    check(
        "1 or 2 and 3 = 4 < 5 + 6 * -7 | 8",
        "(or 1 (and 2 (3 Equal (4 Less (5 Add (6 Multiply (- (| 7 8))))))))",
    );
    check(
        "-1 | 2 * 3 + 4 < 5 = 6 and 7 or 8",
        "(or (and (((- (| 1 2)) Multiply 3 Add 4) Less 5 Equal 6) 7) 8)",
    );
}

#[test]
fn a_name_or_an_operator_by_what_is_before_it() {
    check("* * *", "(./Child::Principal Multiply ./Child::Principal)");
    check("div div div", "(./Child::div Divide ./Child::div)");
    check("mod mod mod", "(./Child::mod Remainder ./Child::mod)");
    check("and and and", "(and ./Child::and ./Child::and)");
    check("or or or", "(or ./Child::or ./Child::or)");
    check("@* * 2", "(./Attribute::Principal Multiply 2)");
    check("child::* * 2", "(./Child::Principal Multiply 2)");
    check("/*", "/Child::Principal");
    check("//*", "/Descendant::Principal");
    check(
        "(*)*(*)",
        "(./Child::Principal Multiply ./Child::Principal)",
    );
    check(". * ..", "(./SelfAxis::Any Multiply ./Parent::Any)");
    check("'a' and \"b\"", "(and 'a' 'b')");
    check("$x div 2", "('' Divide 2)");
    check("a[b]*2", "(./Child::a[./Child::b] Multiply 2)");
    check("true() and node()", "(and (True) ./Child::Any)");
    check("concat(*, and)", "(Concat ./Child::Principal ./Child::and)");
    check("2 - div", "(2 Subtract ./Child::div)");
    check("* | mod", "(| ./Child::Principal ./Child::mod)");
    check("a = or", "(./Child::a Equal ./Child::or)");
    // One name, and three tokens.
    check("a-b", "./Child::a-b");
    check("a -b", "(./Child::a Subtract ./Child::b)");
    check("a.1", "./Child::a.1");
    check("div:mod", "./Child::div:mod");
}

#[test]
fn numbers_and_strings() {
    check("5.", "5");
    check(".5", "0.5");
    check("0012.50", "12.5");
    check("1+.5", "(1 Add 0.5)");
    check("' \"a\" '", "' \"a\" '");
    check("\"it's\"", "'it's'");
    check("''", "''");
    check("'é中😀'", "'é中😀'");
}

#[test]
fn paths() {
    check("/", "/");
    check("/a/b", "/Child::a/Child::b");
    check("a//b", "./Child::a/Descendant::b");
    check("./a", "./SelfAxis::Any/Child::a");
    check(".//a", "./SelfAxis::Any/Descendant::a");
    check("../@b", "./Parent::Any/Attribute::b");
    check("//@b", "/DescendantOrSelf::Any/Attribute::b");
    check("a:b/c:*/d", "./Child::a:b/Child::c:*/Child::d");
    check("a : b", "./Child::a:b");
    check("child :: a", "./Child::a");
    check("@node()", "./Attribute::Any");
    check("text()", "./Child::Text");
    check("comment ( )", "./Child::Comment");
    check(
        "processing-instruction()",
        "./Child::ProcessingInstruction(None)",
    );
    check(
        "processing-instruction(' x ')",
        "./Child::ProcessingInstruction(Some(\"x\"))",
    );
    check(
        "processing-instruction('')",
        "./Child::ProcessingInstruction(None)",
    );
    check("id('a')/b", "(Id 'a')/Child::b");
    check("id('a')//b", "(Id 'a')/Descendant::b");
    check("(a)[1]/b", "./Child::a[!1]/Child::b");
    check("(a)[1][2]", "./Child::a[!1][!2]");
    check("text", "./Child::text");
    check("self", "./Child::self");
    for (axis, name) in [
        ("ancestor", "Ancestor"),
        ("ancestor-or-self", "AncestorOrSelf"),
        ("attribute", "Attribute"),
        ("child", "Child"),
        ("descendant", "Descendant"),
        ("descendant-or-self", "DescendantOrSelf"),
        ("following", "Following"),
        ("following-sibling", "FollowingSibling"),
        ("namespace", "Namespace"),
        ("parent", "Parent"),
        ("preceding", "Preceding"),
        ("preceding-sibling", "PrecedingSibling"),
        ("self", "SelfAxis"),
    ] {
        check(&format!("{axis}::a"), &format!("./{name}::a"));
    }
}

#[test]
fn double_slashes_and_predicates_are_simplified() {
    // Each parent's first, not the document's.
    check("//a[1]", "/DescendantOrSelf::Any/Child::a[1]");
    check(
        "//a[@b][position() < 3]",
        "/DescendantOrSelf::Any/Child::a[./Attribute::b][((Position) Less 3)]",
    );
    check("//a[last()]", "/DescendantOrSelf::Any/Child::a[!(Last)]");
    // On either side of an operator.
    check(
        "//a[2 = position()]",
        "/DescendantOrSelf::Any/Child::a[(2 Equal (Position))]",
    );
    check(
        "//a[last() = 2]",
        "/DescendantOrSelf::Any/Child::a[!((Last) Equal 2)]",
    );
    check(
        "//a[string-length(b) = 1]",
        "/Descendant::a[((StringLength ./Child::b) Equal 1)]",
    );
    // A number, whatever it is of.
    check(
        "//a[count(b)]",
        "/DescendantOrSelf::Any/Child::a[(Count ./Child::b)]",
    );
    // The positions inside another predicate are its own.
    check("//a[b[1]]", "/Descendant::a[./Child::b[1]]");
    check("//a[(b)[last()]]", "/Descendant::a[./Child::b[!(Last)]]");
    // Those after one that needs the size wait too.
    check(
        "a[@b][last()][@c]",
        "./Child::a[./Attribute::b][!(Last)][!./Attribute::c]",
    );
    check(
        "a[1][2][. = last()]",
        "./Child::a[1][2][!(./SelfAxis::Any Equal (Last))]",
    );
    // Only `//`'s own step, and only with a child after it.
    check("descendant-or-self::node()/a", "./Descendant::a");
    check(
        "descendant-or-self::node()[b]/a",
        "./DescendantOrSelf::Any[./Child::b]/Child::a",
    );
    check(
        "descendant-or-self::*/a",
        "./DescendantOrSelf::Principal/Child::a",
    );
    check("//self::a", "/DescendantOrSelf::Any/SelfAxis::a");
    check("//a//b", "/Descendant::a/Descendant::b");

    let plain = Expression::parse_unsimplified("//a[@b][1]").unwrap();
    assert_eq!(
        written(&plain),
        "/DescendantOrSelf::Any/Child::a[!./Attribute::b][!1]"
    );
    assert!(!plain.is_simplified());
}

#[test]
fn what_is_known_of_an_expression() {
    for (source, ty) in [
        ("a", Type::Nodes),
        ("a|b", Type::Nodes),
        ("id(1)", Type::Nodes),
        ("(a)[1]", Type::Nodes),
        ("1", Type::Number),
        ("-a", Type::Number),
        ("a+b", Type::Number),
        ("position()", Type::Number),
        ("'a'", Type::String),
        ("$a", Type::String),
        ("name()", Type::String),
        ("a=b", Type::Boolean),
        ("a or b", Type::Boolean),
        ("a and b", Type::Boolean),
        ("not(a)", Type::Boolean),
    ] {
        let expression = Expression::parse(source).unwrap();
        assert_eq!(expression.type_of(expression.root()), ty, "{source}");
        assert!(!expression.may_fail(), "{source}");
    }
    for source in [
        "count(1)",
        "1|a",
        "a|1",
        "a|b|1",
        "(1)[1]",
        "'a'/b",
        "$x//b",
        "a[b[count('c')]]",
    ] {
        assert!(Expression::parse(source).unwrap().may_fail(), "{source}");
    }
    let expression = Expression::parse("//a:b[c:*]/d[e:f = '*']/*/text()").unwrap();
    let names: Vec<_> = expression
        .names()
        .iter()
        .map(|name| (name.prefix.as_deref(), name.local.as_deref()))
        .collect();
    assert_eq!(
        names,
        [
            (Some("a"), Some("b")),
            (Some("c"), None),
            (None, Some("d")),
            (Some("e"), Some("f")),
        ]
    );
}

#[test]
fn functions_take_so_many_arguments() {
    for (name, least, most) in [
        ("boolean", 1, 1),
        ("ceiling", 1, 1),
        ("concat", 2, 9),
        ("contains", 2, 2),
        ("count", 1, 1),
        ("false", 0, 0),
        ("floor", 1, 1),
        ("id", 1, 1),
        ("lang", 1, 1),
        ("last", 0, 0),
        ("local-name", 0, 1),
        ("name", 0, 1),
        ("namespace-uri", 0, 1),
        ("normalize-space", 0, 1),
        ("not", 1, 1),
        ("number", 0, 1),
        ("position", 0, 0),
        ("round", 1, 1),
        ("starts-with", 2, 2),
        ("string", 0, 1),
        ("string-length", 0, 1),
        ("substring", 2, 3),
        ("substring-after", 2, 2),
        ("substring-before", 2, 2),
        ("sum", 1, 1),
        ("translate", 3, 3),
        ("true", 0, 0),
    ] {
        for arguments in 0..=9 {
            let source = format!("{name}({})", vec!["."; arguments].join(","));
            assert_eq!(
                Expression::parse(&source).is_ok(),
                (least..=most).contains(&arguments),
                "{source}"
            );
        }
    }
}

#[test]
fn what_is_not_an_expression() {
    for source in [
        "",
        " ",
        "//",
        "/a/",
        "a//",
        "a b",
        "a[",
        "a[]",
        "a]",
        "a[1",
        "(a",
        "a)",
        "()",
        "1 2",
        "1.2.3",
        "3mod2",
        "3 mod2",
        ".[1]",
        "..[1]",
        ".a",
        "...",
        "@",
        "@.",
        "a/1",
        "a/'b'",
        "a/(b)",
        "//li/string()",
        "a | -b",
        "a | ",
        "-",
        "a -",
        "1 +",
        "= 1",
        "a or",
        "!",
        "a ! b",
        "a & b",
        "a == b",
        "'a",
        "'a\"",
        "$",
        "$1",
        "$ a",
        "$a:b",
        "a:",
        ":a",
        "a::b",
        "a:b:c",
        "child::",
        "child:::a",
        "child: :a",
        "Child::a",
        "a:child::b",
        "a:b()",
        "a:text()",
        "foo()",
        "true(1)",
        "concat('a')",
        "count()",
        "name(,)",
        "concat(1,,2)",
        "concat(1,2,)",
        "text(1)",
        "comment('a')",
        "processing-instruction(a)",
        "processing-instruction('a', 'b')",
        "text()()",
        "1()",
        "-a:*:b",
        "a#b",
        "#",
        "{a}",
        "\u{2019}a\u{2019}",
        "\u{b} .",
        "\u{e} .",
        "\u{3000} .",
        "\u{2029} .",
        "\u{a0}a",
        "\0",
        "1a",
        "-a(",
        "\u{300}a",
    ] {
        assert!(Expression::parse(source).is_err(), "{source:?}");
    }
    check(" \t\r\n.\r\n\t ", "./SelfAxis::Any");
}

#[test]
fn names_beyond_ascii() {
    for name in [
        "nonÄscii",
        "中文",
        "ªµº",
        "a\u{b7}b",
        "a\u{300}",
        "_a",
        "a\u{203f}",
        "a😀",
    ] {
        check(name, &format!("./Child::{name}"));
    }
    for name in ["a×b", "a÷", "a\u{2028}", "\u{b7}a", "-a-\u{37e}"] {
        assert!(Expression::parse(name).is_err(), "{name:?}");
    }
}

/// `levels` of the text before, the text in the middle, and as many of the
/// one after.
fn nested(levels: usize, before: &str, middle: &str, after: &str) -> String {
    before.repeat(levels) + middle + &after.repeat(levels)
}

#[test]
fn brackets_nest_a_thousand_deep() {
    for (before, middle, after) in [
        ("(", "1", ")"),
        ("a[", "1", "]"),
        ("not(", "1", ")"),
        ("concat('', ", "1", ")"),
        ("1 or 1 and 1 = 1 < 1 + 1 * -(", "1", ")"),
        ("(a[(", "1", ")])"),
    ] {
        let each = before.matches(['(', '[']).count();
        let most = MAX_DEPTH / each;
        let deepest = Expression::parse(&nested(most, before, middle, after));
        assert!(deepest.is_ok(), "{before}");
        assert!(
            Expression::parse(&nested(most + 1, before, middle, after)).is_err(),
            "{before}"
        );
    }
    // Not deep, however long: each closes before the next opens.
    let long = 100_000;
    for source in [
        "1".to_owned() + &"+(1)".repeat(long),
        "a".to_owned() + &"[1]".repeat(long),
        "a".to_owned() + &"/a[1]".repeat(long),
        "a".to_owned() + &"|a".repeat(long),
        "1".to_owned() + &" or 1".repeat(long),
        "1".to_owned() + &" = 1".repeat(long),
        "-".repeat(long) + "1",
    ] {
        assert!(Expression::parse(&source).is_ok());
    }
    // And one that never closes stops at the limit.
    assert!(Expression::parse(&"(".repeat(long)).is_err());
}

/// A pseudorandom number below `below` (SplitMix64: the same each run).
fn random(state: &mut u64, below: usize) -> usize {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((z ^ (z >> 31)) % below as u64) as usize
}

#[test]
fn any_string_is_parsed_or_refused() {
    let pieces = [
        "a",
        "b:c",
        "*",
        "@",
        "/",
        "//",
        ".",
        "..",
        "(",
        ")",
        "[",
        "]",
        ",",
        "|",
        "+",
        "-",
        "=",
        "!=",
        "<",
        "<=",
        ">",
        ">=",
        " and ",
        " or ",
        " div ",
        " mod ",
        "'x'",
        "\"",
        "'",
        "1",
        "2.5",
        ".5",
        "$v",
        "::",
        ":",
        "child::",
        "ancestor::",
        "text()",
        "node()",
        "position()",
        "last()",
        "count(",
        "not(",
        "concat(",
        " ",
        "\n",
        "é",
        "😀",
        "\u{0}",
        "#",
        "!",
    ];
    let mut state = 42;
    let mut parsed = 0;
    for _ in 0..200_000 {
        let length = 1 + random(&mut state, 9);
        let source: String = (0..length)
            .map(|_| pieces[random(&mut state, pieces.len())])
            .collect();
        let simplified = Expression::parse(&source);
        let plain = Expression::parse_unsimplified(&source);
        assert_eq!(simplified.is_ok(), plain.is_ok(), "{source:?}");
        if let (Ok(simplified), Ok(plain)) = (simplified, plain) {
            parsed += 1;
            assert_eq!(simplified.names(), plain.names(), "{source:?}");
            assert_eq!(simplified.may_fail(), plain.may_fail(), "{source:?}");
            assert_eq!(
                simplified.type_of(simplified.root()),
                plain.type_of(plain.root()),
                "{source:?}"
            );
        }
    }
    // So that both ways are taken often.
    assert!(parsed > 10_000, "{parsed}");
}
