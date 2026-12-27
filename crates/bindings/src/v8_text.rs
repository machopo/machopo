//! A V8 string's text, copied out of V8's heap once and read from the copy
//! ([`StringText`]). V8's heap is not trusted: whoever broke V8 may write
//! all of its sandbox, from another thread (a worker's) too, so what is
//! checked of a string's characters holds only of a copy of ours. Blink
//! reads a string's characters in place, as its strings have no invalid
//! ones; a `&str` does.

use std::cell::{Cell, OnceCell, UnsafeCell};
use std::mem::MaybeUninit;

/// The bytes of a text kept with the argument itself, in words: names, and
/// most values. A longer one is on the heap.
const INLINE_WORDS: usize = 8;
const WORD: usize = size_of::<u64>();
const INLINE: usize = INLINE_WORDS * WORD;

/// `StringText::len`'s value of a text not in `inline`.
const NOT_INLINE: usize = usize::MAX;

/// Any byte of a word that isn't ASCII.
const NOT_ASCII: u64 = 0x8080_8080_8080_8080;

/// A V8 string and its text as UTF-8: a flat one-byte string's copied as it
/// is first read (nothing of V8's is called: no GC), another's given with
/// it, as V8 flattens a string to read it, which allocates.
pub struct StringText<'s> {
    string: v8::Local<'s, v8::String>,
    /// The bytes of the text in `inline`, once copied there. Copied where
    /// the argument stays, as it is first read, not as it is made: what was
    /// just written in words and is then moved whole is a read the CPU
    /// can't forward (some 15 cycles).
    len: Cell<usize>,
    inline: UnsafeCell<[MaybeUninit<u64>; INLINE_WORDS]>,
    /// A text not in `inline`: too long, or not ASCII.
    heap: OnceCell<String>,
}

impl<'s> StringText<'s> {
    /// `string`, its text copied as it is first read, if it is a flat
    /// one-byte string: what `text` reads with no allocation of V8's.
    #[inline(always)]
    pub fn flat(string: v8::Local<'s, v8::String>, isolate: &v8::Isolate) -> Option<Self> {
        // SAFETY: the string is `isolate`'s (a callback's own argument),
        // rooted by its handle; its characters aren't read.
        let flat = unsafe { v8::machopo::one_byte_chars(isolate, &string) }.is_some();
        flat.then_some(Self {
            string,
            len: Cell::new(NOT_INLINE),
            inline: UnsafeCell::new([MaybeUninit::uninit(); INLINE_WORDS]),
            heap: OnceCell::new(),
        })
    }

    /// `string` of the text `text`, read already.
    pub fn with_text(string: v8::Local<'s, v8::String>, text: String) -> Self {
        Self {
            string,
            len: Cell::new(NOT_INLINE),
            inline: UnsafeCell::new([MaybeUninit::uninit(); INLINE_WORDS]),
            heap: OnceCell::from(text),
        }
    }

    pub fn string(&self) -> v8::Local<'s, v8::String> {
        self.string
    }

    /// Its text.
    #[inline]
    pub fn text(&self, isolate: &v8::Isolate) -> &str {
        if self.len.get() == NOT_INLINE && !self.copy_inline(isolate) {
            return self.heap.get_or_init(|| copy_long(isolate, &self.string));
        }
        // SAFETY: `len` bytes were copied to `inline` and found ASCII in it,
        // which is UTF-8 (`copy_inline`), and it is never written again:
        // only while `len` says none are there.
        unsafe {
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(
                self.inline.get().cast::<u8>(),
                self.len.get(),
            ))
        }
    }

    /// Copies the text to `inline`, if it fits it and is ASCII.
    #[inline]
    fn copy_inline(&self, isolate: &v8::Isolate) -> bool {
        if self.heap.get().is_some() {
            return false;
        }
        // SAFETY: the string is `isolate`'s (a callback's own argument),
        // rooted by its handle for `'s`.
        let Some(chars) = (unsafe { v8::machopo::one_byte_chars(isolate, &self.string) }) else {
            return false;
        };
        let len = chars.len();
        if len > INLINE {
            return false;
        }
        // SAFETY: `len` characters at `chars`, which no GC moves meanwhile
        // (nothing of V8's is called); `inline` holds as many in whole
        // words, and nothing borrows it: `text` lends it only once `len` is
        // set, below.
        let ascii = unsafe { copy_words(chars.cast(), len, self.inline.get().cast()) };
        if ascii {
            self.len.set(len);
        }
        ascii
    }
}

/// `string`'s text, on the heap: too long for `StringText::inline`, or
/// Latin-1 characters, which are converted.
#[cold]
#[inline(never)]
fn copy_long(isolate: &v8::Isolate, string: &v8::String) -> String {
    // SAFETY: as in `copy_inline`.
    let Some(chars) = (unsafe { v8::machopo::one_byte_chars(isolate, string) }) else {
        // `StringText::flat` found it one, and a flat string stays flat:
        // V8's heap is broken. Any text will do.
        return String::new();
    };
    let len = chars.len();
    let mut bytes: Vec<u64> = Vec::with_capacity(len.div_ceil(WORD));
    // SAFETY: as in `copy_inline`; the vector has as many whole words.
    let ascii = unsafe { copy_words(chars.cast(), len, bytes.as_mut_ptr()) };
    // SAFETY: `len` bytes of it were written.
    let copy = unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast::<u8>(), len) };
    if ascii {
        // SAFETY: the copy was found ASCII, which is UTF-8.
        return unsafe { std::str::from_utf8_unchecked(copy) }.to_owned();
    }
    let mut utf8 = vec![0; len.saturating_mul(2)];
    // SAFETY: the output has twice the input's length, simdutf's bound for
    // Latin-1 (a character is one or two bytes of UTF-8).
    let written = unsafe { v8::simdutf::convert_latin1_to_utf8(copy, &mut utf8) };
    utf8.truncate(written);
    // SAFETY: simdutf wrote `written` bytes of valid UTF-8 (any Latin-1
    // input converts, and the copy is ours: none changes meanwhile).
    unsafe { String::from_utf8_unchecked(utf8) }
}

/// Copies `len` bytes from `from` to `to` in words, the last one filled up
/// with zeros, and says whether the copy is ASCII. Each word is read once
/// (volatile: the compiler reads none of `from` again in place of the copy).
///
/// # Safety
///
/// `len` bytes at `from`, and `len` rounded up to words at `to`, which
/// nothing else reads or writes meanwhile; `from`'s may be written.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "every offset is below `len`, and the shifts are of 1 to 7 bytes (`rest`, not 0)"
)]
#[inline(always)]
unsafe fn copy_words(from: *const u8, len: usize, to: *mut u64) -> bool {
    /// A `T` read at any address.
    #[repr(C, packed)]
    struct Unaligned<T>(T);
    /// # Safety
    ///
    /// A `T`'s bytes at `from`.
    #[inline(always)]
    unsafe fn read<T: Copy>(from: *const u8) -> T {
        // SAFETY: as the caller promises; aligned to one byte.
        unsafe { from.cast::<Unaligned<T>>().read_volatile() }.0
    }
    let whole = len / WORD;
    let rest = len % WORD;
    let mut seen = 0;
    for index in 0..whole {
        // SAFETY: the word lies in the first `len` bytes.
        let word = unsafe { read::<u64>(from.add(index * WORD)) };
        seen |= word;
        // SAFETY: as many words at `to`.
        unsafe { to.add(index).write(word) };
    }
    if rest != 0 {
        let start = whole * WORD;
        // SAFETY: every read lies in the first `len` bytes.
        let word = unsafe {
            if whole != 0 {
                // The last word's worth of bytes, those copied shifted out.
                read::<u64>(from.add(len - WORD)) >> (8 * (WORD - rest))
            } else if rest >= 4 {
                let low = u64::from(read::<u32>(from.add(start)));
                let high = u64::from(read::<u32>(from.add(len - 4)));
                low | high << (8 * (rest - 4))
            } else {
                // One to three: the first, the middle and the last (one of
                // them twice, of fewer).
                let first = u64::from(read::<u8>(from.add(start)));
                let middle = u64::from(read::<u8>(from.add(start + rest / 2)));
                let last = u64::from(read::<u8>(from.add(len - 1)));
                first | middle << (8 * (rest / 2)) | last << (8 * (rest - 1))
            }
        };
        seen |= word;
        // SAFETY: the last, partial word.
        unsafe { to.add(whole).write(word) };
    }
    seen & NOT_ASCII == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_characters_are_read_and_each_is() {
        for len in 1..=40 {
            // What is around them isn't ASCII: read, it would tell.
            let mut chars = vec![0xff; len + 2 * WORD];
            let text: Vec<u8> = (0..len).map(|i| b'a' + (i % 26) as u8).collect();
            chars[WORD..WORD + len].copy_from_slice(&text);
            let copy = |chars: &[u8]| {
                let mut to = vec![u64::MAX; len.div_ceil(WORD)];
                // SAFETY: `len` bytes from the first word on, and as many
                // words as they take.
                let ascii = unsafe { copy_words(chars[WORD..].as_ptr(), len, to.as_mut_ptr()) };
                let bytes: Vec<u8> = to.iter().flat_map(|word| word.to_ne_bytes()).collect();
                (ascii, bytes)
            };
            let (ascii, bytes) = copy(&chars);
            assert!(ascii, "{len}");
            assert_eq!(bytes[..len], text);
            assert!(bytes[len..].iter().all(|&byte| byte == 0), "{len}");
            for at in 0..len {
                chars[WORD + at] = 0xe9;
                let (ascii, bytes) = copy(&chars);
                assert!(!ascii && bytes[at] == 0xe9, "{at} of {len}");
                chars[WORD + at] = text[at];
            }
        }
    }
}
