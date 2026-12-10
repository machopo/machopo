//! `Parser::write`, what `document.write()` gives the parser while it
//! waits at a script: tokenized at once, before the input it hasn't read;
//! stopping at a script's end tag with the rest kept; what is left over
//! read first as the parser goes on; and its lines not the document's.
//! `Parser::close`, what `document.close()` ends a parser of script's
//! with: the end of the input, with the DOM alone lent.

use html::parser::{ParserState, Written};

use crate::harness::DocumentParser;

/// A parser stopped at the first script of `input`.
fn stopped_at_script(input: &str) -> DocumentParser {
    let mut parser = DocumentParser::new();
    parser.push(input);
    assert!(
        matches!(parser.resume(), ParserState::Script { .. }),
        "no stop at the script"
    );
    parser
}

/// Where each of `texts` starts in `tree`, which has them in that order.
fn assert_in_order(tree: &str, texts: &[&str]) {
    let mut from = 0;
    for text in texts {
        let quoted = format!("\"{text}\"");
        let at = tree[from..]
            .find(&quoted)
            .unwrap_or_else(|| panic!("{text} missing or out of order:\n{tree}"));
        from += at + quoted.len();
    }
}

/// What is written is in the tree as the call returns, before the input
/// the parser was given and hasn't read.
#[test]
fn written_text_goes_before_the_input_not_yet_read() {
    let mut parser = stopped_at_script("<p>a</p><script>s</script><p>b</p>");
    let written = Written::new("<i>w</i>");
    assert!(matches!(parser.write(&written), ParserState::NeedsInput));
    let so_far = parser.dump();
    assert_in_order(&so_far, &["a", "w"]);
    assert!(!so_far.contains("\"b\""), "read past the script:\n{so_far}");
    assert!(matches!(parser.resume(), ParserState::NeedsInput));
    parser.finish();
    assert_in_order(&parser.dump(), &["a", "w", "b"]);
}

/// It stops at a script's end tag in what is written, the rest still in
/// the `Written`: written again, it goes on from there.
#[test]
fn it_stops_at_a_written_script_and_keeps_the_rest() {
    let mut parser = stopped_at_script("<script>s</script><p>b</p>");
    let written = Written::new("<i>1</i><script>inner</script><i>2</i>");
    let ParserState::Script { element, .. } = parser.write(&written) else {
        panic!("no stop at the written script");
    };
    assert_eq!(parser.script_text(&element), "inner");
    let so_far = parser.dump();
    assert!(so_far.contains("\"1\""), "{so_far}");
    assert!(!so_far.contains("\"2\""), "read past the script:\n{so_far}");
    assert!(matches!(parser.write(&written), ParserState::NeedsInput));
    assert!(parser.scripts().is_empty());
    parser.finish();
    assert_in_order(&parser.dump(), &["1", "2", "b"]);
}

/// What a call leaves is read as the parser goes on, in the order it was
/// left, before the document's own input; a script in it stops the parser
/// as any does.
#[test]
fn what_is_left_is_read_first_as_the_parser_goes_on() {
    let mut parser = stopped_at_script("<script>s</script><p>b</p>");
    let written = Written::new("<script>blocks</script><i>1</i>");
    assert!(matches!(parser.write(&written), ParserState::Script { .. }));
    parser.write_later(written);
    parser.write_later(Written::new("<i>2</i><script>later</script><i>3</i>"));
    assert!(
        !parser.dump().contains("\"1\""),
        "what was left is read only as the parser goes on"
    );
    let ParserState::Script { element, .. } = parser.resume() else {
        panic!("no stop at the script left to read");
    };
    assert_eq!(parser.script_text(&element), "later");
    let so_far = parser.dump();
    assert_in_order(&so_far, &["1", "2"]);
    assert!(!so_far.contains("\"3\""), "{so_far}");
    assert!(matches!(parser.resume(), ParserState::NeedsInput));
    parser.finish();
    assert_in_order(&parser.dump(), &["1", "2", "3", "b"]);
}

/// The insertion point is the tokenizer's: a tag cut between two calls,
/// or between what is written and the document's input, is one tag.
#[test]
fn a_token_may_be_cut_between_calls_and_the_input() {
    let mut parser = stopped_at_script("<script>s</script> title=net>x</b>");
    assert!(matches!(
        parser.write(&Written::new("<i cla")),
        ParserState::NeedsInput
    ));
    assert!(matches!(
        parser.write(&Written::new("ss=two>y</i><b id=w")),
        ParserState::NeedsInput
    ));
    assert!(matches!(parser.resume(), ParserState::NeedsInput));
    parser.finish();
    let tree = parser.dump();
    assert!(tree.contains("class=\"two\""), "{tree}");
    let b = tree.find("<b>").expect("the tag cut by the input");
    assert!(
        tree[b..].contains("id=\"w\"") && tree[b..].contains("title=\"net\""),
        "{tree}"
    );
}

/// An empty call writes nothing, and stops nowhere.
#[test]
fn nothing_written_is_nothing() {
    let mut parser = stopped_at_script("<script>s</script>");
    let before = parser.dump();
    assert!(matches!(
        parser.write(&Written::new("")),
        ParserState::NeedsInput
    ));
    assert_eq!(parser.dump(), before);
}

/// The lines of what is written aren't the document's: a script after it
/// in the document starts on its line of the source, and a written one on
/// the line the parser was stopped at.
#[test]
fn written_lines_are_not_the_documents() {
    let mut parser = DocumentParser::new();
    parser.push("<p>a\n<script>s</script>\n<script>t</script>\n\n<script>u</script>");
    assert!(matches!(
        parser.resume(),
        ParserState::Script { line: 2, .. }
    ));
    let written = Written::new("\n\n\n<script>w</script>\n\n<p\n>");
    let ParserState::Script { line, .. } = parser.write(&written) else {
        panic!("no stop at the written script");
    };
    assert_eq!(line, 2, "a written script is on the line of its write");
    // The rest of it left for the parser to read as it goes on: still
    // none of the document's lines.
    parser.write_later(written);
    let mut lines = Vec::new();
    while let ParserState::Script { line, .. } = parser.resume() {
        lines.push(line);
    }
    parser.finish();
    assert_eq!(lines, [3, 5]);
}

/// With no engine lent, a custom element in what is written is made by
/// the parser itself (to be upgraded by the caller), and what its
/// insertion left isn't run from in there.
#[test]
fn the_engine_constructs_nothing_in_what_is_written() {
    let mut parser = stopped_at_script("<body><script>s</script>");
    assert!(matches!(
        parser.write(&Written::new("<x-written a=1>in</x-written>")),
        ParserState::NeedsInput
    ));
    assert!(
        parser.constructed().is_empty(),
        "{:?}",
        parser.constructed()
    );
    let tree = parser.dump();
    assert!(
        tree.contains("<x-written>") && tree.contains("a=\"1\""),
        "{tree}"
    );
}

/// A parser given only what is written, as one `document.open()` makes:
/// each piece is in the tree as it is written, and `close` is the end of
/// its input (what the tokenizer held for more is in the tree, and the
/// elements the end implies).
#[test]
fn close_ends_a_parser_that_reads_what_is_written() {
    let mut parser = DocumentParser::new();
    assert!(matches!(
        parser.write(&Written::new("<title>t</title><!--held")),
        ParserState::NeedsInput
    ));
    let so_far = parser.dump();
    assert_in_order(&so_far, &["t"]);
    assert!(
        !so_far.contains("held"),
        "the comment isn't ended:\n{so_far}"
    );
    assert!(!so_far.contains("<body>"), "no body yet:\n{so_far}");
    parser.close();
    let ended = parser.dump();
    assert!(ended.contains("<!-- held -->"), "{ended}");
    assert!(ended.contains("<body>"), "{ended}");
}
