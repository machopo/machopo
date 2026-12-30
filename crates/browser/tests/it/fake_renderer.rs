//! A renderer with nothing at its end (`RendererLauncher::Detached`),
//! which a test or a fuzzer speaks for: what it "sends" is handled as a
//! message off a renderer's channel is (the IO thread's object first,
//! then the tab), before the call returns, and what the browser sends it
//! is read back here, its IDs kept, for what it sends next to name
//! (Chromium's content tests stand a `TestRenderFrameHost` in for the
//! renderer the same way, and its security tests call the browser's side
//! with what a renderer taken over would send, `PwnMessageHelper`).
//!
//! Shared by the table of messages that break a check (`bad_messages`)
//! and the fuzzers (`renderer_message_fuzz`), whose targets include this
//! file: it names nothing of the integration tests' own.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base::AtomicSequenceNumber;
use browser::{
    BadMessageReason, ContentsEvent, ExternalProtocolDialog, ExternalProtocolPermission,
    JavaScriptDialog, RenderProcessHosts, RendererLauncher, Route, StoragePartition, WebContents,
};
use crossbeam_channel::{Receiver, unbounded};
use protocol::renderer::{RendererHostMsg, RendererMsg};
use protocol::viz::{VizMsg, VizSender};
use protocol::{LocalFrameToken, TabId};
use serde::ser::{self, Serialize, Serializer};

static TABS: AtomicSequenceNumber<u32> = AtomicSequenceNumber::<u32>::starting_at(1 << 20);

/// A tab whose renderer the caller is.
pub struct FakeRenderer {
    pub web_contents: WebContents,
    pub hosts: RenderProcessHosts,
    events: Receiver<ContentsEvent>,
    /// Viz's queue, when the tab has one of its own.
    _viz: Option<Receiver<VizMsg>>,
    /// What the browser found wrong with what it was sent, in order.
    pub refused: Vec<BadMessageReason>,
    /// The IDs in what the browser sent.
    pub given: Given,
    /// What the browser sent, in order.
    pub heard: Vec<RendererMsg>,
    /// `ContentsEvent::FullscreenChanged(active)` notifications emitted by the tab.
    pub fullscreen_events: Vec<bool>,
    /// What the tab asked of whoever has the clipboard, or no longer asks.
    pub clipboard_events: Vec<ContentsEvent>,
    /// The dialog an embedder has on the tab: the tab's as of the last
    /// `ContentsEvent::JavaScriptDialogChanged`.
    pub dialog: Option<JavaScriptDialog>,
    /// What it asks the user of another program, and what it says the user
    /// isn't asked: the tab's as of the last
    /// `ContentsEvent::ExternalProtocolStateChanged`.
    pub external_protocol_dialog: Option<ExternalProtocolDialog>,
    pub external_protocol_permissions: Vec<ExternalProtocolPermission>,
    /// How many times it heard which program opens a URL
    /// (`ContentsEvent::ExternalProtocolLookedUp`).
    pub external_protocols_looked_up: usize,
    /// The navigations that stopped with no document of theirs
    /// (`ContentsEvent::NavigationAborted`).
    pub aborted: Vec<u64>,
    /// How many times it heard that the tab was left empty
    /// (`ContentsEvent::LeftEmpty`).
    pub left_empty: usize,
}

/// A document the browser had the renderer commit, and the renderer did.
#[derive(Debug, Clone)]
pub struct Committed {
    pub frame: LocalFrameToken,
    pub url: String,
    pub loader: u64,
    pub navigation_id: u64,
}

impl FakeRenderer {
    /// A tab of `partition`, its renderer not yet told of anything.
    pub fn new(partition: StoragePartition) -> Self {
        let (viz, viz_rx) = unbounded();
        let mut renderer = Self::with_viz(partition, viz);
        renderer._viz = Some(viz_rx);
        renderer
    }

    /// A tab of `partition` whose way to Viz is `viz`.
    pub fn with_viz(partition: StoragePartition, viz: impl Into<VizSender>) -> Self {
        let (events, events_rx) = unbounded();
        let events = Arc::new(Mutex::new(events));
        let mut hosts = RenderProcessHosts::new();
        let web_contents = WebContents::new(
            TabId(TABS.get_next()),
            &mut hosts,
            browser::RendererFlags {
                test_fonts: true,
                web_tests: false,
                hide_scrollbars: false,
                autoplay_without_gesture: false,
                wait_for_all_pipeline_stages_before_draw: true,
                automation: false,
                user_agent: browser::user_agent(),
                accept_languages: Default::default(),
                system_colors: gfx::SystemColors::DEFAULT,
                num_raster_threads: None,
                num_style_threads: None,
                num_image_decode_threads: None,
                tile_memory_limit: None,
                caret_blink_interval: None,
                parser_budget: Default::default(),
                new_content_rendering_delay: browser::NEW_CONTENT_RENDERING_DELAY,
            },
            RendererLauncher::Detached,
            viz,
            partition,
            Box::new(move |_tab, event| {
                let _ = events.lock().unwrap_or_else(|e| e.into_inner()).send(event);
            }),
        )
        .expect("a tab with no renderer starts");
        let mut renderer = Self {
            web_contents,
            hosts,
            events: events_rx,
            _viz: None,
            refused: Vec::new(),
            given: Given::default(),
            heard: Vec::new(),
            fullscreen_events: Vec::new(),
            clipboard_events: Vec::new(),
            dialog: None,
            external_protocol_dialog: None,
            external_protocol_permissions: Vec::new(),
            external_protocols_looked_up: 0,
            aborted: Vec::new(),
            left_empty: 0,
        };
        renderer.settle();
        renderer
    }

    /// The renderer sends `msg`.
    pub fn send(&mut self, msg: RendererHostMsg) {
        self.web_contents
            .deliver_from_renderer(&mut self.hosts, msg);
        self.settle();
    }

    /// The browser navigates the tab to `url`.
    pub fn navigate(&mut self, url: impl Into<String>) {
        self.web_contents.navigate(&mut self.hosts, url);
        self.settle();
    }

    /// The browser goes back an entry in the tab's history: whether it
    /// had one to go to.
    pub fn go_back(&mut self) -> bool {
        let went = self.web_contents.go_back(&mut self.hosts);
        self.settle();
        went
    }

    /// The renderer goes, as one whose channel is over.
    pub fn gone(&mut self) {
        self.web_contents.deliver_renderer_gone(&mut self.hosts);
        self.settle();
    }

    /// Handles what comes from the browser's other threads within
    /// `timeout`: one event, and whatever follows at once. Whether one came.
    pub fn wait(&mut self, timeout: Duration) -> bool {
        let Ok(event) = self.events.recv_timeout(timeout) else {
            return false;
        };
        self.handle(event);
        self.settle();
        true
    }

    /// Waits up to `timeout` for `done` to hold, handling what comes.
    pub fn wait_for(&mut self, timeout: Duration, mut done: impl FnMut(&Self) -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while !done(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || !self.wait(left) {
                return done(self);
            }
        }
        true
    }

    /// The browser navigates the tab to `url` and the renderer commits
    /// what the browser has it commit, as a renderer does: what a test
    /// starts from to send what only a document's renderer has (its
    /// loader). `None` if the browser had nothing committed within
    /// `timeout`.
    pub fn commit(&mut self, url: &str, timeout: Duration) -> Option<Committed> {
        let from = self.heard.len();
        self.navigate(url);
        let main = self.web_contents.frame_tree().root_local_token();
        let mut committed = None;
        self.wait_for(timeout, |renderer| {
            committed = renderer.heard[from..].iter().find_map(|msg| match msg {
                RendererMsg::CommitNavigation {
                    frame,
                    loader,
                    navigation_id,
                    url,
                    ..
                } if *frame == main => Some(Committed {
                    frame: *frame,
                    url: url.as_str().to_owned(),
                    loader: *loader,
                    navigation_id: *navigation_id,
                }),
                _ => None,
            });
            committed.is_some()
        });
        let committed = committed?;
        self.send(RendererHostMsg::DidCommitNavigation {
            frame: committed.frame,
            navigation_id: committed.navigation_id,
            url: protocol::BoundedUrl::try_new(&committed.url).unwrap(),
        });
        Some(committed)
    }

    /// The tab is closed.
    pub fn shutdown(mut self) {
        self.web_contents.shutdown(&mut self.hosts);
    }

    /// Does with `event`, from elsewhere than the tab (what Viz told the
    /// browser of it), what an embedder does, then handles what follows.
    pub fn take(&mut self, event: ContentsEvent) {
        self.handle(event);
        self.settle();
    }

    /// Handles what has come, and reads what the browser sent.
    pub fn settle(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.handle(event);
        }
        for (_, msg) in self.web_contents.take_sent_to_renderer(&self.hosts) {
            self.given.hear(&msg);
            self.heard.push(msg);
        }
    }

    /// Does with an event what an embedder does.
    fn handle(&mut self, event: ContentsEvent) {
        let Self {
            web_contents,
            hosts,
            refused,
            fullscreen_events,
            clipboard_events,
            dialog,
            external_protocol_dialog,
            external_protocol_permissions,
            external_protocols_looked_up,
            aborted,
            left_empty,
            ..
        } = self;
        match event {
            ContentsEvent::Renderer {
                renderer,
                local_root,
                msg,
            } => match hosts.route(renderer, local_root, &msg) {
                Route::LocalRoot { .. } | Route::Renderer(_) | Route::EveryTab => {
                    if web_contents.has_renderer(renderer) {
                        let was_crashed = web_contents.is_crashed();
                        web_contents.on_renderer_message_from(hosts, renderer, &msg);
                        if !was_crashed
                            && let Some(reason) = web_contents
                                .crashed_info()
                                .and_then(|info| info.bad_message)
                        {
                            refused.push(reason);
                        }
                    }
                }
                Route::Bad(_, reason) => {
                    if web_contents.has_renderer(renderer) {
                        refused.push(reason);
                        web_contents.received_bad_message_from(hosts, renderer, reason);
                    }
                }
                Route::Retired | Route::Gone => {}
            },
            ContentsEvent::BadMessage { renderer, reason } => {
                if web_contents.has_renderer(renderer) {
                    refused.push(reason);
                    web_contents.received_bad_message_from(hosts, renderer, reason);
                }
            }
            ContentsEvent::FullscreenChanged(active) => {
                fullscreen_events.push(active);
            }
            event @ (ContentsEvent::WriteClipboardText { .. }
            | ContentsEvent::ReadClipboardText(_)
            | ContentsEvent::ClipboardReadDismissed) => clipboard_events.push(event),
            ContentsEvent::NavigationAborted { navigation_id, .. } => {
                aborted.push(navigation_id);
            }
            ContentsEvent::LeftEmpty => *left_empty += 1,
            ContentsEvent::NavigationStarted(_)
            | ContentsEvent::NavigationRefused { .. }
            | ContentsEvent::CspViolation { .. }
            | ContentsEvent::StorageAccessPrompt { .. }
            | ContentsEvent::StorageAccessPromptDismissed => {}
            event => {
                if matches!(event, ContentsEvent::JavaScriptDialogChanged) {
                    *dialog = web_contents.javascript_dialog().cloned();
                }
                if matches!(event, ContentsEvent::ExternalProtocolStateChanged) {
                    *external_protocol_dialog = web_contents.external_protocol_dialog().cloned();
                    *external_protocol_permissions = web_contents.external_protocol_permissions();
                }
                if matches!(event, ContentsEvent::ExternalProtocolLookedUp { .. }) {
                    *external_protocols_looked_up += 1;
                }
                web_contents.on_navigation_event(hosts, event);
            }
        }
    }
}

/// The IDs a browser sent a renderer, which the renderer may name back:
/// each 16-byte token by its type's name (`LocalFrameToken`, `PortId`),
/// each number by its field's name (`loader`, `navigation_id`) or, in a
/// newtype of its own, its type's (`PageToken`). Read from the messages'
/// `Serialize`, so a message or a field the protocol adds is read too.
#[derive(Debug, Default)]
pub struct Given {
    tokens: BTreeMap<&'static str, Vec<[u8; 16]>>,
    numbers: BTreeMap<&'static str, Vec<u64>>,
}

impl Given {
    /// The tokens of type `name` the browser sent, first sent first.
    pub fn tokens(&self, name: &str) -> &[[u8; 16]] {
        self.tokens.get(name).map_or(&[], Vec::as_slice)
    }

    /// The numbers named `name` the browser sent, first sent first.
    pub fn numbers(&self, name: &str) -> &[u64] {
        self.numbers.get(name).map_or(&[], Vec::as_slice)
    }

    /// The names of the numbers it has.
    pub fn number_names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.numbers.keys().copied()
    }

    /// Keeps the IDs in `msg`.
    pub fn hear<T: Serialize + ?Sized>(&mut self, msg: &T) {
        // What can't be read (a region or a pipe, which only a channel's
        // codec takes) ends the reading of that message: the IDs before
        // it are kept.
        let _ = msg.serialize(Collect {
            given: self,
            name: None,
        });
    }

    fn token(&mut self, name: &'static str, token: [u8; 16]) {
        let tokens = self.tokens.entry(name).or_default();
        if !tokens.contains(&token) {
            tokens.push(token);
        }
    }

    fn number(&mut self, name: &'static str, number: u64) {
        let numbers = self.numbers.entry(name).or_default();
        if !numbers.contains(&number) {
            numbers.push(number);
        }
    }
}

/// Why [`Collect`] stopped reading a message.
#[derive(Debug)]
pub struct Unread;

impl fmt::Display for Unread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a value only a channel's codec takes")
    }
}

impl std::error::Error for Unread {}

impl ser::Error for Unread {
    fn custom<T: fmt::Display>(_: T) -> Self {
        Unread
    }
}

/// A serializer that keeps a value's IDs in [`Given`] and writes nothing:
/// `name` is what a number or a token read now is kept as, the field's
/// or the newtype's it is in.
struct Collect<'a> {
    given: &'a mut Given,
    name: Option<&'static str>,
}

impl Collect<'_> {
    fn number(self, number: u64) -> Result<(), Unread> {
        if let Some(name) = self.name {
            self.given.number(name, number);
        }
        Ok(())
    }
}

/// A compound value being read: its parts, kept as [`Collect`] keeps
/// them, and its bytes while they may be a token's.
struct Parts<'a> {
    given: &'a mut Given,
    name: Option<&'static str>,
    bytes: Option<Vec<u8>>,
}

impl Parts<'_> {
    fn part<T: Serialize + ?Sized>(
        &mut self,
        name: Option<&'static str>,
        value: &T,
    ) -> Result<(), Unread> {
        if let Some(bytes) = &mut self.bytes {
            match value.serialize(Byte) {
                Ok(byte) if bytes.len() < 16 => bytes.push(byte),
                _ => self.bytes = None,
            }
        }
        value.serialize(Collect {
            given: self.given,
            name,
        })
    }

    fn end(self) -> Result<(), Unread> {
        if let (Some(name), Some(bytes)) = (self.name, self.bytes)
            && let Ok(token) = <[u8; 16]>::try_from(bytes)
        {
            self.given.token(name, token);
        }
        Ok(())
    }
}

impl<'a> Serializer for Collect<'a> {
    type Ok = ();
    type Error = Unread;
    type SerializeSeq = Parts<'a>;
    type SerializeTuple = Parts<'a>;
    type SerializeTupleStruct = Parts<'a>;
    type SerializeTupleVariant = Parts<'a>;
    type SerializeMap = Parts<'a>;
    type SerializeStruct = Parts<'a>;
    type SerializeStructVariant = Parts<'a>;

    fn serialize_bool(self, _: bool) -> Result<(), Unread> {
        Ok(())
    }
    fn serialize_i8(self, _: i8) -> Result<(), Unread> {
        Ok(())
    }
    fn serialize_i16(self, _: i16) -> Result<(), Unread> {
        Ok(())
    }
    fn serialize_i32(self, _: i32) -> Result<(), Unread> {
        Ok(())
    }
    fn serialize_i64(self, _: i64) -> Result<(), Unread> {
        Ok(())
    }
    fn serialize_u8(self, _: u8) -> Result<(), Unread> {
        Ok(())
    }
    fn serialize_u16(self, v: u16) -> Result<(), Unread> {
        self.number(v.into())
    }
    fn serialize_u32(self, v: u32) -> Result<(), Unread> {
        self.number(v.into())
    }
    fn serialize_u64(self, v: u64) -> Result<(), Unread> {
        self.number(v)
    }
    fn serialize_f32(self, _: f32) -> Result<(), Unread> {
        Ok(())
    }
    fn serialize_f64(self, _: f64) -> Result<(), Unread> {
        Ok(())
    }
    fn serialize_char(self, _: char) -> Result<(), Unread> {
        Ok(())
    }
    fn serialize_str(self, _: &str) -> Result<(), Unread> {
        Ok(())
    }
    fn serialize_bytes(self, _: &[u8]) -> Result<(), Unread> {
        Ok(())
    }
    fn serialize_none(self) -> Result<(), Unread> {
        Ok(())
    }
    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<(), Unread> {
        value.serialize(self)
    }
    fn serialize_unit(self) -> Result<(), Unread> {
        Ok(())
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<(), Unread> {
        Ok(())
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
    ) -> Result<(), Unread> {
        Ok(())
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<(), Unread> {
        value.serialize(Collect {
            given: self.given,
            name: Some(name),
        })
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        value: &T,
    ) -> Result<(), Unread> {
        value.serialize(self)
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<Parts<'a>, Unread> {
        Ok(self.parts(false))
    }
    fn serialize_tuple(self, len: usize) -> Result<Parts<'a>, Unread> {
        Ok(self.parts(len == 16))
    }
    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Parts<'a>, Unread> {
        Ok(self.parts(false))
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Parts<'a>, Unread> {
        Ok(self.parts(false))
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Parts<'a>, Unread> {
        Ok(self.parts(false))
    }
    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Parts<'a>, Unread> {
        Ok(self.parts(false))
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Parts<'a>, Unread> {
        Ok(self.parts(false))
    }
}

impl<'a> Collect<'a> {
    /// The parts of a compound value: a tuple of 16 may be a token, kept
    /// as the newtype it is in.
    fn parts(self, may_be_token: bool) -> Parts<'a> {
        Parts {
            given: self.given,
            name: self.name,
            bytes: may_be_token.then(Vec::new),
        }
    }
}

impl ser::SerializeSeq for Parts<'_> {
    type Ok = ();
    type Error = Unread;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Unread> {
        // Each of a sequence is named as the sequence is (`ids: Vec<u64>`).
        let name = self.name;
        self.part(name, value)
    }
    fn end(self) -> Result<(), Unread> {
        Parts::end(self)
    }
}

impl ser::SerializeTuple for Parts<'_> {
    type Ok = ();
    type Error = Unread;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Unread> {
        self.part(None, value)
    }
    fn end(self) -> Result<(), Unread> {
        Parts::end(self)
    }
}

impl ser::SerializeTupleStruct for Parts<'_> {
    type Ok = ();
    type Error = Unread;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Unread> {
        self.part(None, value)
    }
    fn end(self) -> Result<(), Unread> {
        Parts::end(self)
    }
}

impl ser::SerializeTupleVariant for Parts<'_> {
    type Ok = ();
    type Error = Unread;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Unread> {
        self.part(None, value)
    }
    fn end(self) -> Result<(), Unread> {
        Parts::end(self)
    }
}

impl ser::SerializeMap for Parts<'_> {
    type Ok = ();
    type Error = Unread;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Unread> {
        self.part(None, key)
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Unread> {
        self.part(None, value)
    }
    fn end(self) -> Result<(), Unread> {
        Parts::end(self)
    }
}

impl ser::SerializeStruct for Parts<'_> {
    type Ok = ();
    type Error = Unread;
    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Unread> {
        self.part(Some(key), value)
    }
    fn end(self) -> Result<(), Unread> {
        Parts::end(self)
    }
}

impl ser::SerializeStructVariant for Parts<'_> {
    type Ok = ();
    type Error = Unread;
    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Unread> {
        self.part(Some(key), value)
    }
    fn end(self) -> Result<(), Unread> {
        Parts::end(self)
    }
}

/// A serializer that reads a byte and nothing else: whether a tuple's
/// parts are a token's.
struct Byte;

impl Serializer for Byte {
    type Ok = u8;
    type Error = Unread;
    type SerializeSeq = ser::Impossible<u8, Unread>;
    type SerializeTuple = ser::Impossible<u8, Unread>;
    type SerializeTupleStruct = ser::Impossible<u8, Unread>;
    type SerializeTupleVariant = ser::Impossible<u8, Unread>;
    type SerializeMap = ser::Impossible<u8, Unread>;
    type SerializeStruct = ser::Impossible<u8, Unread>;
    type SerializeStructVariant = ser::Impossible<u8, Unread>;

    fn serialize_u8(self, v: u8) -> Result<u8, Unread> {
        Ok(v)
    }
    fn serialize_bool(self, _: bool) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_i8(self, _: i8) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_i16(self, _: i16) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_i32(self, _: i32) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_i64(self, _: i64) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_u16(self, _: u16) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_u32(self, _: u32) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_u64(self, _: u64) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_f32(self, _: f32) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_f64(self, _: f64) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_char(self, _: char) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_str(self, _: &str) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_bytes(self, _: &[u8]) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_none(self) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, _: &T) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_unit(self) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
    ) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: &T,
    ) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: &T,
    ) -> Result<u8, Unread> {
        Err(Unread)
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, Unread> {
        Err(Unread)
    }
    fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, Unread> {
        Err(Unread)
    }
    fn serialize_tuple_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleStruct, Unread> {
        Err(Unread)
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleVariant, Unread> {
        Err(Unread)
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, Unread> {
        Err(Unread)
    }
    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self::SerializeStruct, Unread> {
        Err(Unread)
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStructVariant, Unread> {
        Err(Unread)
    }
}

#[test]
fn what_the_browser_gives_is_kept_by_its_type_or_its_field() {
    use protocol::{FrameToken, PageToken, PortId, RemoteFrameToken, WorkerToken};
    #[derive(serde::Serialize)]
    struct Msg {
        frame: FrameToken,
        worker: Option<WorkerToken>,
        port: PortId,
        page: PageToken,
        loader: u64,
        ids: Vec<u64>,
        count: u8,
        name: String,
        nested: (RemoteFrameToken, u32),
    }
    let mut given = Given::default();
    given.hear(&Msg {
        frame: FrameToken::Local(LocalFrameToken([1; 16])),
        worker: Some(WorkerToken::Dedicated(protocol::DedicatedWorkerToken(
            [2; 16],
        ))),
        port: PortId([3; 16]),
        page: PageToken(4),
        loader: 5,
        ids: vec![6, 7, 6],
        count: 8,
        name: "nine".into(),
        nested: (RemoteFrameToken([10; 16]), 11),
    });
    // Heard again: kept once.
    given.hear(&LocalFrameToken([1; 16]));
    assert_eq!(given.tokens("LocalFrameToken"), [[1; 16]]);
    assert_eq!(given.tokens("DedicatedWorkerToken"), [[2; 16]]);
    assert_eq!(given.tokens("PortId"), [[3; 16]]);
    assert_eq!(given.tokens("RemoteFrameToken"), [[10; 16]]);
    assert_eq!(given.numbers("PageToken"), [4]);
    assert_eq!(given.numbers("loader"), [5]);
    assert_eq!(given.numbers("ids"), [6, 7]);
    // A number in no field of its own, a byte, a string: no ID.
    assert_eq!(given.numbers("count"), [0; 0]);
    assert_eq!(given.numbers("nested"), [0; 0]);
    assert_eq!(
        given.numbers.keys().copied().collect::<Vec<_>>(),
        ["PageToken", "ids", "loader"]
    );
    assert_eq!(
        given.tokens.keys().copied().collect::<Vec<_>>(),
        [
            "DedicatedWorkerToken",
            "LocalFrameToken",
            "PortId",
            "RemoteFrameToken"
        ]
    );
}

#[test]
fn a_fake_renderer_commits_what_the_browser_has_it_commit() {
    let server =
        crate::navigation::server(&[("/", net::test_server::Route::ok("text/html", "page"))]);
    let mut renderer = FakeRenderer::new(crate::navigation::in_memory());
    let url = server.url("/");
    let committed = renderer
        .commit(&url, crate::navigation::TIMEOUT)
        .expect("the browser has the document committed");
    assert_eq!(committed.url, url);
    assert_eq!(renderer.given.numbers("loader"), [committed.loader]);
    assert!(
        renderer
            .given
            .tokens("LocalFrameToken")
            .contains(&committed.frame.0)
    );
    assert_eq!(renderer.refused, []);
    // The renderer's commit is the browser's: the page is the tab's
    // (before, the tab only showed where it was going).
    assert_eq!(
        renderer.web_contents.last_committed_url(),
        Some(url.as_str())
    );
    assert!(!renderer.web_contents.is_crashed());
    renderer.shutdown();
}
