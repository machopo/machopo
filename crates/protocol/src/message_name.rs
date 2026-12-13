//! A message's name in the trace: its enum's and its variant's
//! (`RendererHostMsg::FetchResource`), as Chromium's trace names a mojo
//! message by its interface and method (`Send blink.mojom.Widget.X` on
//! the sending thread, the method on the receiving one). Read from the
//! message's `Serialize`, which names its variant before anything else:
//! nothing else of the message is looked at, so it costs no more than a
//! call, and only a trace asks for it.

use std::fmt;

use serde::ser::{self, Impossible, Serialize, Serializer};

/// A message's enum and variant, shown as `Enum::Variant`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageName {
    pub enum_name: &'static str,
    pub variant: &'static str,
}

impl fmt::Display for MessageName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}::{}", self.enum_name, self.variant)
    }
}

/// A message, shown as its name (`?` for a value that has none): for a
/// trace's span, which shows it only when the trace takes the span
/// (`trace_event!("Send", message = %Named(&msg))`).
pub struct Named<'a, T: ?Sized>(pub &'a T);

impl<T: Serialize + ?Sized> fmt::Display for Named<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match message_name(self.0) {
            Some(name) => name.fmt(f),
            None => f.write_str("?"),
        }
    }
}

/// The name of `message`, an enum's value (or a newtype around one);
/// `None` for anything else.
pub fn message_name<T: Serialize + ?Sized>(message: &T) -> Option<MessageName> {
    match message.serialize(NameOnly) {
        Err(Stop::Named(name)) => Some(name),
        Ok(never) => match never {},
        Err(Stop::NotAnEnum) => None,
    }
}

/// How [`NameOnly`] stops: at the variant, with its name, or at anything
/// that isn't one. Stopping by the error is what keeps the variant's
/// fields unread: `Serialize` gives up at the first error.
#[derive(Debug)]
enum Stop {
    Named(MessageName),
    NotAnEnum,
}

impl fmt::Display for Stop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a message's name, read")
    }
}

impl std::error::Error for Stop {}

impl ser::Error for Stop {
    fn custom<T: fmt::Display>(_: T) -> Self {
        Stop::NotAnEnum
    }
}

/// Never made: [`NameOnly`] never ends well.
enum Never {}

/// A serializer that reads a value's variant and nothing else.
struct NameOnly;

fn named(enum_name: &'static str, variant: &'static str) -> Stop {
    Stop::Named(MessageName { enum_name, variant })
}

/// Every method that isn't a variant's: not a message.
macro_rules! not_an_enum {
    ($($method:ident($($arg:ty),*)),* $(,)?) => {
        $(
            fn $method(self, $(_: $arg),*) -> Result<Never, Stop> {
                Err(Stop::NotAnEnum)
            }
        )*
    };
}

impl Serializer for NameOnly {
    type Ok = Never;
    type Error = Stop;
    type SerializeSeq = Impossible<Never, Stop>;
    type SerializeTuple = Impossible<Never, Stop>;
    type SerializeTupleStruct = Impossible<Never, Stop>;
    type SerializeTupleVariant = Impossible<Never, Stop>;
    type SerializeMap = Impossible<Never, Stop>;
    type SerializeStruct = Impossible<Never, Stop>;
    type SerializeStructVariant = Impossible<Never, Stop>;

    fn serialize_unit_variant(
        self,
        name: &'static str,
        _: u32,
        variant: &'static str,
    ) -> Result<Never, Stop> {
        Err(named(name, variant))
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        _: u32,
        variant: &'static str,
        _: &T,
    ) -> Result<Never, Stop> {
        Err(named(name, variant))
    }

    fn serialize_tuple_variant(
        self,
        name: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleVariant, Stop> {
        Err(named(name, variant))
    }

    fn serialize_struct_variant(
        self,
        name: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStructVariant, Stop> {
        Err(named(name, variant))
    }

    // A newtype around a message is the message.
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<Never, Stop> {
        value.serialize(self)
    }

    not_an_enum! {
        serialize_bool(bool),
        serialize_i8(i8),
        serialize_i16(i16),
        serialize_i32(i32),
        serialize_i64(i64),
        serialize_i128(i128),
        serialize_u8(u8),
        serialize_u16(u16),
        serialize_u32(u32),
        serialize_u64(u64),
        serialize_u128(u128),
        serialize_f32(f32),
        serialize_f64(f64),
        serialize_char(char),
        serialize_str(&str),
        serialize_bytes(&[u8]),
        serialize_none(),
        serialize_unit(),
        serialize_unit_struct(&'static str),
    }

    fn serialize_some<T: Serialize + ?Sized>(self, _: &T) -> Result<Never, Stop> {
        Err(Stop::NotAnEnum)
    }

    fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, Stop> {
        Err(Stop::NotAnEnum)
    }

    fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, Stop> {
        Err(Stop::NotAnEnum)
    }

    fn serialize_tuple_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleStruct, Stop> {
        Err(Stop::NotAnEnum)
    }

    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, Stop> {
        Err(Stop::NotAnEnum)
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self::SerializeStruct, Stop> {
        Err(Stop::NotAnEnum)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use serde::Serialize;

    use super::*;

    /// A field that says whether it was serialized.
    struct Watched<'a>(&'a Cell<bool>);

    impl Serialize for Watched<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            self.0.set(true);
            serializer.serialize_unit()
        }
    }

    #[derive(Serialize)]
    enum Msg<'a> {
        Unit,
        Newtype(Watched<'a>),
        Tuple(Watched<'a>, u8),
        Struct { field: Watched<'a> },
    }

    #[derive(Serialize)]
    struct Wrapped<'a>(Msg<'a>);

    #[derive(Serialize)]
    struct NotAMessage {
        field: u8,
    }

    /// Each kind of variant is named, and none of its fields is read;
    /// a newtype around one is it; anything else has no name.
    #[test]
    fn a_messages_name_is_its_enums_and_variants() {
        let read = Cell::new(false);
        let name = |msg: &Msg<'_>| message_name(msg).map(|name| name.to_string());
        assert_eq!(name(&Msg::Unit).as_deref(), Some("Msg::Unit"));
        assert_eq!(
            name(&Msg::Newtype(Watched(&read))).as_deref(),
            Some("Msg::Newtype")
        );
        assert_eq!(
            name(&Msg::Tuple(Watched(&read), 1)).as_deref(),
            Some("Msg::Tuple")
        );
        assert_eq!(
            name(&Msg::Struct {
                field: Watched(&read)
            })
            .as_deref(),
            Some("Msg::Struct")
        );
        assert!(!read.get(), "a field was serialized");
        assert_eq!(
            message_name(&Wrapped(Msg::Unit)),
            Some(MessageName {
                enum_name: "Msg",
                variant: "Unit"
            })
        );
        assert_eq!(message_name(&NotAMessage { field: 1 }), None);
        assert_eq!(message_name(&3u8), None);
        assert_eq!(Named(&Msg::Unit).to_string(), "Msg::Unit");
        assert_eq!(Named(&3u8).to_string(), "?");
    }

    /// The protocol's own messages, as they are named in the trace.
    #[test]
    fn the_protocols_messages_are_named() {
        use crate::renderer::{CompositorMsg, RendererHostMsg, RendererMsg};
        assert_eq!(
            message_name(&RendererHostMsg::ForgetStorageAreas)
                .unwrap()
                .to_string(),
            "RendererHostMsg::ForgetStorageAreas"
        );
        assert_eq!(
            message_name(&RendererMsg::Shutdown).unwrap().to_string(),
            "RendererMsg::Shutdown"
        );
        assert_eq!(
            message_name(&CompositorMsg::ContextLost)
                .unwrap()
                .to_string(),
            "CompositorMsg::ContextLost"
        );
    }
}
