//! Messages made from a fuzzer's bytes as their types say they are made:
//! a serde `Deserializer` that reads no message but the bytes, so every
//! message of the protocol, and every one it adds, can be made, each a
//! value its type allows (Chromium's MojoLPM makes its messages from the
//! `.mojom` the same way).
//!
//! What a renderer taken over has to name back is what the browser gave
//! it: an ID it makes up is refused before anything past it is reached.
//! So a token is picked, most of the time, from the browser's of its type
//! (`LocalFrameToken`, `PortId`), and a number from the browser's of its
//! field's name (`loader`, `navigation_id`), as the renderer heard them
//! (`fake_renderer::Given`); now and then it is one the browser never
//! gave. A URL is the page's, another of its origin, another site's, a
//! `blob:` or `data:` one, or none at all (Firefox's `IPCFuzzController`
//! picks its ports and actors from what it saw the same way; MojoLPM picks
//! only the objects it holds, its tokens and URLs as raw as the rest).
//!
//! What only a channel's codec makes (a data pipe's end, a file, a getter)
//! is left out: the `Option` it is in is `None`, the sequence empty, or the
//! enum another of its variants.

use std::collections::BTreeMap;
use std::fmt;

use serde::de::{self, DeserializeOwned, DeserializeSeed, IntoDeserializer, Visitor};

use crate::fake_renderer::Given;

/// What a message is made from besides the bytes.
pub struct Context<'a> {
    /// What the browser gave the renderer.
    pub given: &'a Given,
    /// The URL of the page the renderer has, if any.
    pub page: Option<&'a str>,
}

/// A value of type `T` made from `bytes` (read as zeros past their end),
/// or `None` if none can be: one of what only a channel makes is needed
/// whatever is left out.
pub fn generate<T: DeserializeOwned>(bytes: &[u8], context: &Context) -> Option<T> {
    let mut left_out = BTreeMap::new();
    // Each try leaves out the choice the last failed in, an `Option` or a
    // sequence that need not be there, one not left out before, or an
    // enum's variant: as many tries as a value has of what only a channel
    // makes, at most.
    for _ in 0..64 {
        let mut generator = Generator {
            bytes,
            at: 0,
            context,
            name: None,
            token: None,
            depth: 0,
            choices: 0,
            open: Vec::new(),
            left_out: &left_out,
        };
        match T::deserialize(&mut generator) {
            Ok(value) => return Some(value),
            Err(Unmade) => {
                let innermost = generator.open.last().copied()?;
                *left_out.entry(innermost).or_insert(0) += 1;
            }
        }
    }
    None
}

/// A URL made from `bytes`, as a field named `url` is.
pub fn url(bytes: &[u8], context: &Context) -> String {
    let left_out = BTreeMap::new();
    let mut generator = Generator {
        bytes,
        at: 0,
        context,
        name: Some("url"),
        token: None,
        depth: 0,
        choices: 0,
        open: Vec::new(),
        left_out: &left_out,
    };
    generator.string()
}

/// How deep values nest before every `Option` is `None` and every
/// sequence empty: a type that holds itself ends.
const MAX_DEPTH: u32 = 12;

/// The most a sequence, a map or a string holds.
const MAX_LEN: usize = 6;

/// Why a value couldn't be made.
#[derive(Debug)]
pub struct Unmade;

impl fmt::Display for Unmade {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a value only a channel makes")
    }
}

impl std::error::Error for Unmade {}

impl de::Error for Unmade {
    fn custom<T: fmt::Display>(_: T) -> Self {
        Unmade
    }
}

struct Generator<'a> {
    bytes: &'a [u8],
    at: usize,
    context: &'a Context<'a>,
    /// What the value read now is named: its field's, or the newtype's
    /// it is in.
    name: Option<&'static str>,
    /// The token the newtype read now is, picked from the browser's.
    token: Option<[u8; 16]>,
    depth: u32,
    /// How many `Option`s and sequences have been decided, each a number.
    choices: usize,
    /// The choices made to hold something whose value isn't made yet,
    /// innermost last.
    open: Vec<usize>,
    /// The choices this try leaves out.
    /// The choices this try leaves out: an enum's, how many of its
    /// variants.
    left_out: &'a BTreeMap<usize, usize>,
}

impl Generator<'_> {
    fn byte(&mut self) -> u8 {
        let byte = self.bytes.get(self.at).copied().unwrap_or(0);
        self.at = self.at.saturating_add(1);
        byte
    }

    fn array<const N: usize>(&mut self) -> [u8; N] {
        std::array::from_fn(|_| self.byte())
    }

    /// A number below `n` (which is above 0).
    fn below(&mut self, n: usize) -> usize {
        if n <= 256 {
            usize::from(self.byte()) % n
        } else {
            usize::from(u16::from_le_bytes(self.array())) % n
        }
    }

    /// Whether to take what the browser gave, of which there are `n`.
    fn given(&mut self, n: usize) -> Option<usize> {
        (n > 0 && !self.byte().is_multiple_of(4)).then(|| self.below(n))
    }

    fn raw_u64(&mut self) -> u64 {
        match self.byte() % 4 {
            0 => self.byte().into(),
            1 => u16::from_le_bytes(self.array()).into(),
            2 => u64::from_le_bytes(self.array()),
            _ => [0, 1, u64::from(u32::MAX), u64::MAX][self.below(4)],
        }
    }

    /// A number named as the value read now is: the browser's, most of
    /// the time, if it gave any of that name.
    fn number(&mut self) -> u64 {
        let given = self
            .name
            .map_or(&[][..], |name| self.context.given.numbers(name));
        match self.given(given.len()) {
            Some(i) => given[i],
            None => self.raw_u64(),
        }
    }

    /// Whether the next `Option` holds a value, or how many the next
    /// sequence does (`None`: none); a choice that holds one is open till
    /// it is made.
    fn choose(&mut self, most: usize) -> Option<(usize, usize)> {
        let choice = self.choices;
        self.choices = self.choices.saturating_add(1);
        let n = self.below(most.saturating_add(1));
        (n > 0 && self.depth < MAX_DEPTH && !self.left_out.contains_key(&choice))
            .then_some((choice, n))
    }

    fn string(&mut self) -> String {
        let name = self.name.unwrap_or("");
        let page = self
            .context
            .page
            .and_then(|page| url::Url::parse(page).ok());
        let origin = page.as_ref().map_or_else(
            || "null".to_owned(),
            |page| page.origin().ascii_serialization(),
        );
        let word = self.word();
        if name.contains("url") || ["referrer", "href", "src"].contains(&name) {
            match self.byte() % 9 {
                0 => self.context.page.unwrap_or("about:blank").to_owned(),
                1 => format!("{origin}/{word}"),
                2 => format!("{origin}/#{word}"),
                3 => format!("http://another.test/{word}"),
                4 => format!("blob:{origin}/{word}"),
                5 => format!("blob:http://another.test/{word}"),
                6 => format!("data:text/html,{word}"),
                7 => "about:blank".to_owned(),
                _ => word,
            }
        } else if name.contains("origin") || name == "initiator" {
            match self.byte() % 4 {
                0 => origin,
                1 => "http://another.test".to_owned(),
                2 => "null".to_owned(),
                _ => word,
            }
        } else {
            word
        }
    }

    /// A few characters, mostly letters.
    fn word(&mut self) -> String {
        let len = self.below(MAX_LEN.saturating_add(1));
        (0..len)
            .map(|_| match self.byte() {
                byte @ 0..=0x7f => char::from(b'a'.saturating_add(byte % 26)),
                byte => char::from(byte),
            })
            .collect()
    }

    fn nested<T>(&mut self, name: Option<&'static str>, f: impl FnOnce(&mut Self) -> T) -> T {
        let (outer, depth) = (self.name, self.depth);
        self.name = name;
        self.depth = depth.saturating_add(1);
        let value = f(self);
        self.name = outer;
        self.depth = depth;
        value
    }
}

impl<'de> de::Deserializer<'de> for &mut Generator<'_> {
    type Error = Unmade;

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Unmade> {
        Err(Unmade)
    }
    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        visitor.visit_bool(self.byte() % 2 == 1)
    }
    fn deserialize_i8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        visitor.visit_i8(i8::from_le_bytes(self.array()))
    }
    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        visitor.visit_i16(i16::from_le_bytes(self.array()))
    }
    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        visitor.visit_i32(i32::from_le_bytes(self.array()))
    }
    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        visitor.visit_i64(i64::from_le_bytes(self.array()))
    }
    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        visitor.visit_u8(self.byte())
    }
    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        let number = self.number();
        visitor.visit_u16(u16::try_from(number).unwrap_or(u16::MAX))
    }
    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        let number = self.number();
        visitor.visit_u32(u32::try_from(number).unwrap_or(u32::MAX))
    }
    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        let number = self.number();
        visitor.visit_u64(number)
    }
    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        visitor.visit_f32(f32::from_le_bytes(self.array()))
    }
    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        visitor.visit_f64(f64::from_le_bytes(self.array()))
    }
    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        let code = u32::from_le_bytes(self.array());
        visitor.visit_char(char::from_u32(code).unwrap_or('a'))
    }
    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        visitor.visit_string(self.string())
    }
    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        visitor.visit_string(self.string())
    }
    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        self.deserialize_byte_buf(visitor)
    }
    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        let len = self.below(64);
        let bytes = (0..len).map(|_| self.byte()).collect();
        visitor.visit_byte_buf(bytes)
    }
    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        match self.choose(1) {
            None => visitor.visit_none(),
            Some((choice, _)) => {
                self.open.push(choice);
                let value = visitor.visit_some(&mut *self)?;
                self.open.pop();
                Ok(value)
            }
        }
    }
    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        visitor.visit_unit()
    }
    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, Unmade> {
        visitor.visit_unit()
    }
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Unmade> {
        let given = self.context.given.tokens(name);
        let token = self.given(given.len()).map(|i| given[i]);
        let outer = std::mem::replace(&mut self.token, token);
        let value = self.nested(Some(name), |generator| {
            visitor.visit_newtype_struct(generator)
        });
        self.token = outer;
        value
    }
    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        match self.choose(MAX_LEN) {
            None => visitor.visit_seq(Parts::new(self, 0, None)),
            Some((choice, len)) => {
                self.open.push(choice);
                // Each of a sequence is named as the sequence is.
                let name = self.name;
                let value = self.nested(name, |generator| {
                    visitor.visit_seq(Parts::new(generator, len, None))
                })?;
                self.open.pop();
                Ok(value)
            }
        }
    }
    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Unmade> {
        if len == 16
            && let Some(token) = self.token.take()
        {
            return visitor.visit_seq(de::value::SeqDeserializer::new(token.into_iter()));
        }
        self.nested(None, |generator| {
            visitor.visit_seq(Parts::new(generator, len, None))
        })
    }
    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Unmade> {
        self.deserialize_tuple(len, visitor)
    }
    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        match self.choose(MAX_LEN) {
            None => visitor.visit_map(Parts::new(self, 0, None)),
            Some((choice, len)) => {
                self.open.push(choice);
                let value = self.nested(None, |generator| {
                    visitor.visit_map(Parts::new(generator, len, None))
                })?;
                self.open.pop();
                Ok(value)
            }
        }
    }
    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Unmade> {
        self.nested(None, |generator| {
            visitor.visit_seq(Parts::new(generator, fields.len(), Some(fields)))
        })
    }
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Unmade> {
        let Some(len) = std::num::NonZeroUsize::new(variants.len()) else {
            return Err(Unmade);
        };
        let choice = self.choices;
        self.choices = self.choices.saturating_add(1);
        let picked = self.below(len.get());
        // The variants left out are the ones after the one picked: once
        // they all are, it is the choice it is in that is.
        let skipped = self.left_out.get(&choice).copied().unwrap_or(0);
        if skipped >= len.get() {
            return Err(Unmade);
        }
        let variant = u32::try_from((picked + skipped) % len).map_err(|_| Unmade)?;
        self.open.push(choice);
        let value = visitor.visit_enum(Variant {
            generator: self,
            variant,
        })?;
        self.open.pop();
        Ok(value)
    }
    fn deserialize_identifier<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Unmade> {
        Err(Unmade)
    }
    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Unmade> {
        visitor.visit_unit()
    }
    fn is_human_readable(&self) -> bool {
        false
    }
}

/// The parts of a value made: a sequence's, a tuple's, a struct's (each
/// named as its field), or a map's entries.
struct Parts<'g, 'a> {
    generator: &'g mut Generator<'a>,
    left: usize,
    fields: Option<&'static [&'static str]>,
    at: usize,
}

impl<'g, 'a> Parts<'g, 'a> {
    fn new(
        generator: &'g mut Generator<'a>,
        len: usize,
        fields: Option<&'static [&'static str]>,
    ) -> Self {
        Self {
            generator,
            left: len,
            fields,
            at: 0,
        }
    }

    fn next<'de, T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<T::Value, Unmade> {
        let name = match self.fields {
            Some(fields) => fields.get(self.at).copied(),
            None => self.generator.name,
        };
        self.at = self.at.saturating_add(1);
        self.left = self.left.saturating_sub(1);
        self.generator
            .nested(name, |generator| seed.deserialize(generator))
    }
}

impl<'de> de::SeqAccess<'de> for Parts<'_, '_> {
    type Error = Unmade;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Unmade> {
        if self.left == 0 {
            return Ok(None);
        }
        self.next(seed).map(Some)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.left)
    }
}

impl<'de> de::MapAccess<'de> for Parts<'_, '_> {
    type Error = Unmade;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Unmade> {
        if self.left == 0 {
            return Ok(None);
        }
        // A key and its value are one entry.
        self.left = self.left.saturating_add(1);
        self.next(seed).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Unmade> {
        self.next(seed)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.left)
    }
}

/// An enum's value made: its variant picked, then what the variant holds.
struct Variant<'g, 'a> {
    generator: &'g mut Generator<'a>,
    variant: u32,
}

impl<'de, 'g, 'a> de::EnumAccess<'de> for Variant<'g, 'a> {
    type Error = Unmade;
    type Variant = Self;

    fn variant_seed<V: DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Self), Unmade> {
        let variant: de::value::U32Deserializer<Unmade> = self.variant.into_deserializer();
        Ok((seed.deserialize(variant)?, self))
    }
}

impl<'de> de::VariantAccess<'de> for Variant<'_, '_> {
    type Error = Unmade;

    fn unit_variant(self) -> Result<(), Unmade> {
        Ok(())
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, Unmade> {
        let name = self.generator.name;
        self.generator
            .nested(name, |generator| seed.deserialize(generator))
    }

    fn tuple_variant<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value, Unmade> {
        self.generator.nested(None, |generator| {
            visitor.visit_seq(Parts::new(generator, len, None))
        })
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Unmade> {
        self.generator.nested(None, |generator| {
            visitor.visit_seq(Parts::new(generator, fields.len(), Some(fields)))
        })
    }
}

/// The variants of enum `T`, as its `Deserialize` names them.
#[cfg(test)]
pub fn variants<T: DeserializeOwned>() -> &'static [&'static str] {
    struct Names(Option<&'static [&'static str]>);
    impl<'de> de::Deserializer<'de> for &mut Names {
        type Error = Unmade;
        fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Unmade> {
            Err(Unmade)
        }
        fn deserialize_enum<V: Visitor<'de>>(
            self,
            _: &'static str,
            variants: &'static [&'static str],
            _: V,
        ) -> Result<V::Value, Unmade> {
            self.0 = Some(variants);
            Err(Unmade)
        }
        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes
            byte_buf option unit unit_struct newtype_struct seq tuple
            tuple_struct map struct identifier ignored_any
        }
    }
    let mut names = Names(None);
    let _ = T::deserialize(&mut names);
    names.0.expect("an enum")
}

/// Bytes that vary, the same each run.
#[cfg(test)]
pub fn bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(1);
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_le_bytes()[0]
        })
        .collect()
}

#[test]
fn what_the_browser_gave_is_named_back_most_of_the_time() {
    use protocol::LocalFrameToken;
    #[derive(serde::Serialize)]
    struct Heard {
        loader: u64,
        frame: LocalFrameToken,
        ids: Vec<u64>,
    }
    #[derive(serde::Deserialize)]
    struct Made {
        loader: u64,
        frame: LocalFrameToken,
        ids: Vec<u64>,
        url: String,
        initiator: String,
        pipe: Option<ipc::data_pipe::Consumer>,
        files: Vec<Option<ipc::file::ReadOnlyFile>>,
        nested: Option<Box<Made>>,
    }
    let mut given = Given::default();
    given.hear(&Heard {
        loader: 77,
        frame: LocalFrameToken([7; 16]),
        ids: vec![55],
    });
    let page = "http://page.test:8000/";
    let context = Context {
        given: &given,
        page: Some(page),
    };
    let made: Vec<Made> = (0..400)
        .map(|seed| generate(&bytes(seed, 256), &context).expect("made"))
        .collect();
    let share = |f: &dyn Fn(&Made) -> bool| made.iter().filter(|made| f(made)).count();
    // The browser's, most of the time; one it never gave now and then.
    let loaders = share(&|made| made.loader == 77);
    assert!((200..400).contains(&loaders), "{loaders}");
    let frames = share(&|made| made.frame == LocalFrameToken([7; 16]));
    assert!((200..400).contains(&frames), "{frames}");
    // A sequence's numbers are named as it is: the browser's too, most
    // of the time.
    let ids: Vec<u64> = made
        .iter()
        .flat_map(|made| made.ids.iter().copied())
        .collect();
    let given_ids = ids.iter().filter(|id| **id == 55).count();
    assert!(given_ids * 2 > ids.len(), "{given_ids} of {}", ids.len());
    // URLs of each kind, origins of the page and not.
    for kind in [
        page,
        "http://page.test:8000/x",
        "blob:http://page.test:8000/",
        "blob:http://another.test/",
        "data:",
    ] {
        assert!(made.iter().any(|made| made.url.starts_with(kind)), "{kind}");
    }
    for origin in ["http://page.test:8000", "http://another.test", "null"] {
        assert!(made.iter().any(|made| made.initiator == origin), "{origin}");
    }
    // What only a channel makes is left out, whatever the bytes; values
    // that hold themselves end.
    assert!(made.iter().all(|made| made.pipe.is_none()));
    assert!(
        made.iter()
            .all(|made| made.files.iter().all(Option::is_none))
    );
    assert!(made.iter().any(|made| made.nested.is_some()));
    // Bytes past the end are zeros: a value is made of none at all.
    assert!(generate::<Made>(&[], &context).is_some());
}

#[test]
fn every_message_a_renderer_sends_can_be_made() {
    use protocol::message_name::message_name;
    use protocol::renderer::RendererHostMsg;
    let given = Given::default();
    let context = Context {
        given: &given,
        page: Some("http://page.test/"),
    };
    let variants = variants::<RendererHostMsg>();
    let mut made = std::collections::BTreeSet::new();
    for variant in 0..variants.len() {
        for seed in 0..4 {
            let mut input = bytes(seed, 512);
            input[0] = u8::try_from(variant).expect("fewer than 256 variants");
            if let Some(msg) = generate::<RendererHostMsg>(&input, &context) {
                made.extend(message_name(&msg).map(|name| name.variant));
            }
        }
    }
    let missing: Vec<_> = variants.iter().filter(|v| !made.contains(*v)).collect();
    assert!(missing.is_empty(), "never made: {missing:?}");
}

#[test]
fn the_numbers_a_renderer_names_back_are_named_as_the_browser_gave_them() {
    // A number the browser gives is picked for a field of the same name:
    // these are named alike in what the browser sends a renderer and in
    // what a renderer sends back, or a fuzzer would stop finding them.
    use protocol::renderer::{RendererHostMsg, RendererMsg};
    fn names<T: DeserializeOwned + serde::Serialize>() -> std::collections::BTreeSet<&'static str> {
        let given = Given::default();
        let context = Context {
            given: &given,
            page: None,
        };
        let mut heard = Given::default();
        for variant in 0..variants::<T>().len() {
            for seed in 0..8 {
                let mut input = bytes(seed, 512);
                input[0] = u8::try_from(variant).expect("fewer than 256 variants");
                if let Some(msg) = generate::<T>(&input, &context) {
                    heard.hear(&msg);
                }
            }
        }
        heard.number_names().collect()
    }
    let (sent, sent_back) = (names::<RendererMsg>(), names::<RendererHostMsg>());
    for name in ["loader", "navigation_id", "area"] {
        assert!(sent.contains(name), "the browser sends no {name}");
        assert!(sent_back.contains(name), "a renderer sends no {name}");
    }
}

#[test]
fn a_value_that_holds_itself_ends() {
    // However many bytes say it goes on, it nests no deeper than the
    // limit: a stack the fuzzer can't overflow.
    #[derive(serde::Deserialize)]
    struct Nested(Option<Box<Nested>>);
    let given = Given::default();
    let context = Context {
        given: &given,
        page: None,
    };
    let mut nested: Nested = generate(&[1; 1 << 16], &context).expect("made");
    let mut depth = 0;
    while let Some(inner) = nested.0 {
        nested = *inner;
        depth += 1;
    }
    assert!((1..=MAX_DEPTH).contains(&depth), "{depth}");
}
