//! A V8 string's text copied out of V8's heap (`StringText`): once, as it
//! is first read, and only the copy looked at, as whoever broke V8 may
//! write its heap at any time.

#![allow(unsafe_code, reason = "writes a V8 string's characters in place")]

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use bindings::{StringText, V8PerIsolateData};

/// `source`'s value, run in a new context of `scope`'s isolate.
fn eval<'s>(scope: &mut v8::PinScope<'s, '_>, source: &str) -> v8::Local<'s, v8::String> {
    let source = v8::String::new(scope, source).unwrap();
    let value = v8::Script::compile(scope, source, None)
        .unwrap()
        .run(scope)
        .unwrap();
    value.to_string(scope).unwrap()
}

/// `f` in a new context of an isolate of machopo's.
fn with_scope<R>(f: impl FnOnce(&mut v8::PinScope<'_, '_>) -> R) -> R {
    let mut data = V8PerIsolateData::new();
    let isolate = data.isolate();
    v8::scope!(let scope, isolate);
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    f(scope)
}

/// `string`'s characters in V8's heap, as whoever broke V8 has them.
fn chars_of<'s>(scope: &v8::PinScope<'s, '_>, string: v8::Local<'s, v8::String>) -> &'s [AtomicU8] {
    // SAFETY: the string is the scope's isolate's, and flat; the callers
    // run nothing that collects while they have the slice.
    unsafe {
        let chars = v8::machopo::one_byte_chars(scope, &string).unwrap();
        std::slice::from_raw_parts(chars.cast(), chars.len())
    }
}

/// Strings of every length about the words and the buffer they are copied
/// in, and long ones: ASCII, and with one Latin-1 character anywhere.
#[test]
fn a_flat_one_byte_strings_text_is_its_characters() {
    with_scope(|scope| {
        for len in (0..=80).chain([127, 128, 1000, 100_003]) {
            let ascii: String = ('a'..='z').cycle().take(len).collect();
            let string = v8::String::new(scope, &ascii).unwrap();
            let text = StringText::flat(string, scope).expect("flat");
            assert_eq!(text.text(scope), ascii, "{len}");
            assert_eq!(text.text(scope), ascii, "{len}, again");
            assert!(text.string() == string);
            for at in (0..len.min(80)).chain(len.checked_sub(1)) {
                let mut latin1: Vec<char> = ascii.chars().collect();
                latin1[at] = 'é';
                let latin1: String = latin1.into_iter().collect();
                let string = v8::String::new(scope, &latin1).unwrap();
                let text = StringText::flat(string, scope).expect("flat");
                assert_eq!(text.text(scope), latin1, "{len}, {at}");
                assert_eq!(text.text(scope), latin1, "{len}, {at}, again");
            }
        }
    });
}

/// A string made at run time, and a property key made of parts (a cons
/// string, made a forward to the internalized one once it is a key).
#[test]
fn strings_made_by_script_are_flat() {
    with_scope(|scope| {
        for (source, expected) in [
            ("'class-name'", "class-name"),
            ("String.fromCharCode(105, 100)", "id"),
            (
                "var key = 'thin-key-' + 'abc'.repeat(3); ({})[key] = 1; key",
                "thin-key-abcabcabc",
            ),
        ] {
            let string = eval(scope, source);
            let text = StringText::flat(string, scope).expect(source);
            assert_eq!(text.text(scope), expected);
        }
    });
}

/// What isn't flat or one-byte is read by V8, before: the text given stays.
#[test]
fn another_string_has_the_text_given() {
    with_scope(|scope| {
        for source in [
            "'文字'",
            "'cons-string-' + String.fromCharCode(97).repeat(20)",
        ] {
            let string = eval(scope, source);
            assert!(StringText::flat(string, scope).is_none(), "{source}");
            let text = StringText::with_text(string, "given".to_owned());
            assert_eq!(text.text(scope), "given");
            assert!(text.string() == string);
        }
        // Of a flat one too: it isn't read again.
        let text = StringText::with_text(eval(scope, "'flat'"), "given".to_owned());
        assert_eq!(text.text(scope), "given");
    });
}

/// Characters written after the text was read change nothing of it: what
/// was checked is what is lent.
#[test]
fn a_text_read_is_a_copy() {
    with_scope(|scope| {
        for len in [3, 12, 64, 65, 300] {
            let source = format!("String.fromCharCode(...Array({len}).fill(97))");
            let string = eval(scope, &source);
            let text = StringText::flat(string, scope).expect("flat");
            assert_eq!(text.text(scope), "a".repeat(len));
            for char in chars_of(scope, string) {
                char.store(0xff, Ordering::Relaxed);
            }
            assert_eq!(text.text(scope), "a".repeat(len), "{len}");
        }
    });
}

/// Sets its flag as it drops: a writer ends if the reader panics too.
struct Done<'a>(&'a AtomicBool);

impl Drop for Done<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Characters another thread writes as they are read: whichever were read,
/// the text is UTF-8.
#[test]
fn a_text_written_while_read_is_still_utf_8() {
    with_scope(|scope| {
        for len in [12, 64, 300] {
            let source = format!("String.fromCharCode(...Array({len}).fill(97))");
            let string = eval(scope, &source);
            let chars = chars_of(scope, string);
            let done = AtomicBool::new(false);
            let (mut ascii, mut latin1) = (0, 0);
            std::thread::scope(|threads| {
                threads.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        for value in [0xe9, 0x61] {
                            for char in chars {
                                char.store(value, Ordering::Relaxed);
                            }
                        }
                    }
                });
                let _done = Done(&done);
                let mut rounds = 0;
                // Until both were seen, for the writer to have run.
                while rounds < 20_000 || ((ascii == 0 || latin1 == 0) && rounds < 20_000_000) {
                    rounds += 1;
                    let text = StringText::flat(string, scope).expect("flat");
                    let text = text.text(scope);
                    let read = std::str::from_utf8(text.as_bytes()).expect("UTF-8");
                    assert!(read.chars().all(|char| char == 'a' || char == 'é'));
                    assert_eq!(read.chars().count(), len);
                    if text.len() == len {
                        ascii += 1;
                    } else {
                        latin1 += 1;
                    }
                }
            });
            assert!(ascii > 0 && latin1 > 0, "{len}: {ascii}, {latin1}");
        }
    });
}
