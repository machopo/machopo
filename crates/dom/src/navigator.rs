//! A window's `Navigator` (HTML's, Blink's `Navigator`), or a worker's
//! global's (HTML's `WorkerNavigator`, the same type), and its
//! `UserActivation` (HTML's `NavigatorUserActivation`): the same object
//! each time, each knowing its window; what they answer is the window's
//! (its last activation) or the host's. It keeps the objects of the specs
//! that hang off it as they are first asked for: `geolocation`
//! (`geolocation`), `wakeLock` (`wake_lock`), `scheduling` (Blink's
//! `Scheduling`, whose `isInputPending()` asks the host), `permissions`
//! (`permissions`), `storage` (`storage_manager`), `connection` (Network
//! Information's, an event target of its own, `EventTargetImpl`'s
//! `connection`) and `clipboard` (another, its `clipboard`).

use elise::{Gc, GcObject, JsEdge, Member};

use crate::{AcceptLanguages, Cx, EventTargetImpl, Window, WorkerGlobalScope, sites};

#[derive(GcObject)]
pub struct Navigator {
    /// Its window; none for a worker's global's (`worker`).
    window: Member<Window>,
    worker: Member<WorkerGlobalScope>,
    /// Its `userActivation`, `geolocation`, `wakeLock`, `permissions`,
    /// `storage`, `scheduling`, `connection`, `clipboard`, `plugins`, and
    /// `mimeTypes`, once asked for.
    user_activation: Member<UserActivation>,
    user_agent_data: Member<NavigatorUAData>,
    plugins: Member<PluginArray>,
    mime_types: Member<MimeTypeArray>,
    pub(crate) geolocation: Member<crate::Geolocation>,
    pub(crate) wake_lock: Member<crate::WakeLock>,
    pub(crate) permissions: Member<crate::Permissions>,
    pub(crate) storage: Member<crate::StorageManager>,
    scheduling: Member<Scheduling>,
    connection: Member<EventTargetImpl>,
    clipboard: Member<EventTargetImpl>,
    wrapper: JsEdge,
}

#[derive(GcObject)]
pub struct UserActivation {
    window: Member<Window>,
    wrapper: JsEdge,
}

#[derive(GcObject)]
pub struct Scheduling {
    window: Member<Window>,
    wrapper: JsEdge,
}

/// A navigator's `userAgentData` (WICG UA-CH, Blink's `NavigatorUAData`):
/// shared by `Window`'s `Navigator` and `WorkerNavigator`, lazily allocated
/// for `[SameObject]` identity.
#[derive(GcObject)]
pub struct NavigatorUAData {
    navigator: Member<Navigator>,
    wrapper: JsEdge,
}

/// HTML §8.9.1.5 `PluginArray` (Blink's `DOMPluginArray`): lazily allocated on
/// `Navigator` with five fixed PDF viewer `Plugin` slots so indexed, named,
/// and `MimeType.enabledPlugin` lookups all preserve `[SameObject]` identity.
#[derive(GcObject)]
pub struct PluginArray {
    navigator: Member<Navigator>,
    plugin_0: Member<Plugin>,
    plugin_1: Member<Plugin>,
    plugin_2: Member<Plugin>,
    plugin_3: Member<Plugin>,
    plugin_4: Member<Plugin>,
    wrapper: JsEdge,
}

/// HTML §8.9.1.5 `MimeTypeArray` (Blink's `DOMMimeTypeArray`): lazily
/// allocated on `Navigator` with two fixed PDF `MimeType` slots shared by
/// `navigator.mimeTypes` and every `Plugin` entry.
#[derive(GcObject)]
pub struct MimeTypeArray {
    navigator: Member<Navigator>,
    mime_0: Member<MimeType>,
    mime_1: Member<MimeType>,
    wrapper: JsEdge,
}

/// HTML §8.9.1.5 `Plugin` (Blink's `DOMPlugin`): one of the five PDF viewer
/// entries (`index` in `0..5`).
#[derive(GcObject)]
pub struct Plugin {
    navigator: Member<Navigator>,
    index: u8,
    wrapper: JsEdge,
}

/// HTML §8.9.1.5 `MimeType` (Blink's `DOMMimeType`): one of the two PDF MIME
/// type entries (`index` in `0..2`), whose `enabledPlugin` is `plugins[0]`.
#[derive(GcObject)]
pub struct MimeType {
    navigator: Member<Navigator>,
    index: u8,
    wrapper: JsEdge,
}

impl crate::Dom {
    /// The browser's user agent string (which its requests send as
    /// `User-Agent`), and whether automation controls it (WebDriver's
    /// webdriver-active flag): the host's, which every frame's
    /// `navigator` answers (Blink's `LocalFrameClient::UserAgent`,
    /// `--enable-automation`).
    pub fn set_agent(&mut self, user_agent: &str, webdriver: bool) {
        user_agent.clone_into(&mut self.changes.user_agent.borrow_mut());
        self.changes.webdriver.set(webdriver);
    }

    /// The languages pages are told the user reads, which its requests'
    /// `Accept-Language` says too: the host's, as the user agent is; English
    /// until told (Blink's `ChromeClient::AcceptLanguages`).
    pub fn set_accept_languages(&mut self, languages: AcceptLanguages) {
        self.changes.accept_languages.set(languages);
        *self.changes.ua_strings.borrow_mut() = None;
    }
}

impl<'gc> Cx<'_, 'gc> {
    /// The browser's user agent (`Dom::set_agent`); empty if none was set.
    pub fn user_agent(&self) -> String {
        self.changes.user_agent.borrow().clone()
    }

    /// The languages the user reads, for a page (`Dom::set_accept_languages`).
    pub fn accept_languages(&self) -> AcceptLanguages {
        self.changes.accept_languages.get()
    }

    /// What `text` gives of the browser's own words, for a page to show or
    /// read: `Submit` on a button (Blink's `Locale::QueryString`).
    pub(crate) fn ua_text(&self, text: impl FnOnce(&mut l10n::UiStrings) -> String) -> String {
        let mut strings = self.changes.ua_strings.borrow_mut();
        text(strings.get_or_insert_with(|| self.accept_languages().strings()))
    }

    /// Whether automation controls the browser (`Dom::set_agent`).
    pub fn webdriver(&self) -> bool {
        self.changes.webdriver.get()
    }

    /// `window`'s navigator, the same each time.
    pub fn window_navigator(&self, window: Gc<'gc, Window>) -> Gc<'gc, Navigator> {
        if let Some(navigator) = window.navigator.get(self.gc) {
            return navigator;
        }
        let navigator = self.gc.alloc_in(
            &sites::OTHER,
            NavigatorInit {
                window: Some(window),
                worker: None,
                user_activation: None,
                user_agent_data: None,
                plugins: None,
                mime_types: None,
                geolocation: None,
                wake_lock: None,
                permissions: None,
                storage: None,
                scheduling: None,
                connection: None,
                clipboard: None,
                wrapper: (),
            },
        );
        window.navigator.set(self.gc, Some(navigator));
        navigator
    }

    /// `global`'s `WorkerNavigator`, the same each time.
    pub fn worker_navigator(&self, global: Gc<'gc, WorkerGlobalScope>) -> Gc<'gc, Navigator> {
        if let Some(navigator) = global.navigator.get(self.gc) {
            return navigator;
        }
        let navigator = self.gc.alloc_in(
            &sites::OTHER,
            NavigatorInit {
                window: None,
                worker: Some(global),
                user_activation: None,
                user_agent_data: None,
                plugins: None,
                mime_types: None,
                geolocation: None,
                wake_lock: None,
                permissions: None,
                storage: None,
                scheduling: None,
                connection: None,
                clipboard: None,
                wrapper: (),
            },
        );
        global.navigator.set(self.gc, Some(navigator));
        navigator
    }

    /// The window whose navigator `navigator` is; none for a worker's.
    pub fn navigator_window(&self, navigator: Gc<'gc, Navigator>) -> Option<Gc<'gc, Window>> {
        navigator.window.get(self.gc)
    }

    /// The execution context of the realm `navigator` is of.
    pub(crate) fn navigator_context(
        &self,
        navigator: Gc<'gc, Navigator>,
    ) -> Gc<'gc, crate::ExecutionContext> {
        match (navigator.window.get(self.gc), navigator.worker.get(self.gc)) {
            (Some(window), _) => self.window_context(window),
            (None, Some(global)) => self.worker_global_context(global),
            (None, None) => unreachable!("a navigator is a window's or a worker's"),
        }
    }

    /// `navigator`'s `userActivation`, the same each time.
    pub fn navigator_user_activation(
        &self,
        navigator: Gc<'gc, Navigator>,
    ) -> Gc<'gc, UserActivation> {
        if let Some(activation) = navigator.user_activation.get(self.gc) {
            return activation;
        }
        let activation = self.gc.alloc_in(
            &sites::OTHER,
            UserActivationInit {
                window: navigator.window.get(self.gc),
                wrapper: (),
            },
        );
        navigator.user_activation.set(self.gc, Some(activation));
        activation
    }

    pub fn user_activation_window(&self, activation: Gc<'gc, UserActivation>) -> Gc<'gc, Window> {
        activation
            .window
            .get(self.gc)
            .expect("a user activation's window")
    }

    /// `navigator`'s `userAgentData`, the same each time.
    pub fn navigator_user_agent_data(
        &self,
        navigator: Gc<'gc, Navigator>,
    ) -> Gc<'gc, NavigatorUAData> {
        if let Some(data) = navigator.user_agent_data.get(self.gc) {
            return data;
        }
        let data = self.gc.alloc_in(
            &sites::OTHER,
            NavigatorUADataInit {
                navigator: Some(navigator),
                wrapper: (),
            },
        );
        navigator.user_agent_data.set(self.gc, Some(data));
        data
    }

    /// The window whose navigator owns `data`; none for a worker's.
    pub fn user_agent_data_window(
        &self,
        data: Gc<'gc, NavigatorUAData>,
    ) -> Option<Gc<'gc, Window>> {
        data.navigator
            .get(self.gc)
            .and_then(|navigator| navigator.window.get(self.gc))
    }

    /// `navigator`'s `plugins` (`PluginArray`), the same each time.
    pub fn navigator_plugins(&self, navigator: Gc<'gc, Navigator>) -> Gc<'gc, PluginArray> {
        if let Some(plugins) = navigator.plugins.get(self.gc) {
            return plugins;
        }
        let plugins = self.gc.alloc_in(
            &sites::OTHER,
            PluginArrayInit {
                navigator: Some(navigator),
                plugin_0: None,
                plugin_1: None,
                plugin_2: None,
                plugin_3: None,
                plugin_4: None,
                wrapper: (),
            },
        );
        navigator.plugins.set(self.gc, Some(plugins));
        plugins
    }

    /// `navigator`'s `mimeTypes` (`MimeTypeArray`), the same each time.
    pub fn navigator_mime_types(&self, navigator: Gc<'gc, Navigator>) -> Gc<'gc, MimeTypeArray> {
        if let Some(mime_types) = navigator.mime_types.get(self.gc) {
            return mime_types;
        }
        let mime_types = self.gc.alloc_in(
            &sites::OTHER,
            MimeTypeArrayInit {
                navigator: Some(navigator),
                mime_0: None,
                mime_1: None,
                wrapper: (),
            },
        );
        navigator.mime_types.set(self.gc, Some(mime_types));
        mime_types
    }

    /// The `index`-th `Plugin` in `array` (`0..5`), lazily allocated and cached
    /// for identity across indexed, named, and `enabledPlugin` reads.
    pub fn plugin_array_item(
        &self,
        array: Gc<'gc, PluginArray>,
        index: u8,
    ) -> Option<Gc<'gc, Plugin>> {
        let slot = match index {
            0 => &array.plugin_0,
            1 => &array.plugin_1,
            2 => &array.plugin_2,
            3 => &array.plugin_3,
            4 => &array.plugin_4,
            _ => return None,
        };
        if let Some(plugin) = slot.get(self.gc) {
            return Some(plugin);
        }
        let plugin = self.gc.alloc_in(
            &sites::OTHER,
            PluginInit {
                navigator: array.navigator.get(self.gc),
                index,
                wrapper: (),
            },
        );
        slot.set(self.gc, Some(plugin));
        Some(plugin)
    }

    /// The `index`-th `MimeType` in `array` (`0..2`), lazily allocated and
    /// cached for identity across `navigator.mimeTypes` and `Plugin` reads.
    pub fn mime_type_array_item(
        &self,
        array: Gc<'gc, MimeTypeArray>,
        index: u8,
    ) -> Option<Gc<'gc, MimeType>> {
        let slot = match index {
            0 => &array.mime_0,
            1 => &array.mime_1,
            _ => return None,
        };
        if let Some(mime_type) = slot.get(self.gc) {
            return Some(mime_type);
        }
        let mime_type = self.gc.alloc_in(
            &sites::OTHER,
            MimeTypeInit {
                navigator: array.navigator.get(self.gc),
                index,
                wrapper: (),
            },
        );
        slot.set(self.gc, Some(mime_type));
        Some(mime_type)
    }

    /// The 0-based index (`0..5`) of `plugin` in the HTML §8.9.1.5 PDF viewer
    /// plugin list.
    pub fn plugin_index(&self, plugin: Gc<'gc, Plugin>) -> u8 {
        plugin.index
    }

    /// The `index`-th `MimeType` (`0..2`) exposed by `plugin`, shared with its
    /// window's `navigator.mimeTypes` list per HTML §8.9.1.5.
    pub fn plugin_mime_type_item(
        &self,
        plugin: Gc<'gc, Plugin>,
        index: u8,
    ) -> Option<Gc<'gc, MimeType>> {
        let navigator = plugin.navigator.get(self.gc)?;
        let mime_types = self.navigator_mime_types(navigator);
        self.mime_type_array_item(mime_types, index)
    }

    /// The 0-based index (`0..2`) of `mime_type` in the HTML §8.9.1.5 PDF MIME
    /// type list.
    pub fn mime_type_index(&self, mime_type: Gc<'gc, MimeType>) -> u8 {
        mime_type.index
    }

    /// `mime_type`'s `enabledPlugin`: always `navigator.plugins[0]` per HTML
    /// §8.9.1.5.
    pub fn mime_type_enabled_plugin(&self, mime_type: Gc<'gc, MimeType>) -> Gc<'gc, Plugin> {
        let navigator = mime_type
            .navigator
            .get(self.gc)
            .expect("a MimeType's navigator");
        let plugins = self.navigator_plugins(navigator);
        self.plugin_array_item(plugins, 0)
            .expect("slot 0 exists in PluginArray")
    }

    /// The window whose navigator owns `array`; none if detached from a window.
    pub fn plugin_array_window(&self, array: Gc<'gc, PluginArray>) -> Option<Gc<'gc, Window>> {
        array
            .navigator
            .get(self.gc)
            .and_then(|navigator| navigator.window.get(self.gc))
    }

    /// The window whose navigator owns `array`; none if detached from a window.
    pub fn mime_type_array_window(&self, array: Gc<'gc, MimeTypeArray>) -> Option<Gc<'gc, Window>> {
        array
            .navigator
            .get(self.gc)
            .and_then(|navigator| navigator.window.get(self.gc))
    }

    /// The window whose navigator owns `plugin`; none if detached from a window.
    pub fn plugin_window(&self, plugin: Gc<'gc, Plugin>) -> Option<Gc<'gc, Window>> {
        plugin
            .navigator
            .get(self.gc)
            .and_then(|navigator| navigator.window.get(self.gc))
    }

    /// The window whose navigator owns `mime_type`; none if detached from a
    /// window.
    pub fn mime_type_window(&self, mime_type: Gc<'gc, MimeType>) -> Option<Gc<'gc, Window>> {
        mime_type
            .navigator
            .get(self.gc)
            .and_then(|navigator| navigator.window.get(self.gc))
    }

    /// `navigator`'s `scheduling`, the same each time.
    pub fn navigator_scheduling(&self, navigator: Gc<'gc, Navigator>) -> Gc<'gc, Scheduling> {
        if let Some(scheduling) = navigator.scheduling.get(self.gc) {
            return scheduling;
        }
        let scheduling = self.gc.alloc_in(
            &sites::OTHER,
            SchedulingInit {
                window: navigator.window.get(self.gc),
                wrapper: (),
            },
        );
        navigator.scheduling.set(self.gc, Some(scheduling));
        scheduling
    }

    pub fn scheduling_window(&self, scheduling: Gc<'gc, Scheduling>) -> Gc<'gc, Window> {
        scheduling
            .window
            .get(self.gc)
            .expect("a scheduling's window")
    }

    /// `navigator`'s `connection`, the same each time: an event target of
    /// its realm's.
    pub fn navigator_connection(&self, navigator: Gc<'gc, Navigator>) -> Gc<'gc, EventTargetImpl> {
        if let Some(connection) = navigator.connection.get(self.gc) {
            return connection;
        }
        let connection = self.create_event_target();
        self.set_event_target_context(connection, Some(self.navigator_context(navigator)));
        connection.connection.set(self.gc, Some(navigator));
        navigator.connection.set(self.gc, Some(connection));
        connection
    }

    pub fn is_network_information(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        target.connection.get(self.gc).is_some()
    }

    /// The window whose navigator's `connection` `target` is; none for
    /// another target, or a worker's.
    pub fn network_information_window(
        &self,
        target: Gc<'gc, EventTargetImpl>,
    ) -> Option<Gc<'gc, Window>> {
        target
            .connection
            .get(self.gc)
            .and_then(|navigator| navigator.window.get(self.gc))
    }

    /// `navigator`'s `clipboard`, the same each time: an event target of its
    /// realm's.
    pub fn navigator_clipboard(&self, navigator: Gc<'gc, Navigator>) -> Gc<'gc, EventTargetImpl> {
        if let Some(clipboard) = navigator.clipboard.get(self.gc) {
            return clipboard;
        }
        let clipboard = self.create_event_target();
        self.set_event_target_context(clipboard, Some(self.navigator_context(navigator)));
        clipboard.clipboard.set(self.gc, Some(navigator));
        navigator.clipboard.set(self.gc, Some(clipboard));
        clipboard
    }

    pub fn is_clipboard(&self, target: Gc<'gc, EventTargetImpl>) -> bool {
        target.clipboard.get(self.gc).is_some()
    }

    /// The window whose navigator's `clipboard` `clipboard` is.
    pub fn clipboard_window(&self, clipboard: Gc<'gc, EventTargetImpl>) -> Gc<'gc, Window> {
        clipboard
            .clipboard
            .get(self.gc)
            .and_then(|navigator| navigator.window.get(self.gc))
            .expect("a window's navigator's")
    }

    pub(crate) fn navigator_wrapper_edge(&self, navigator: Gc<'gc, Navigator>) -> &'gc JsEdge {
        &navigator.into_ref().wrapper
    }

    pub(crate) fn scheduling_wrapper_edge(&self, scheduling: Gc<'gc, Scheduling>) -> &'gc JsEdge {
        &scheduling.into_ref().wrapper
    }

    pub(crate) fn user_activation_wrapper_edge(
        &self,
        activation: Gc<'gc, UserActivation>,
    ) -> &'gc JsEdge {
        &activation.into_ref().wrapper
    }

    pub(crate) fn user_agent_data_wrapper_edge(
        &self,
        data: Gc<'gc, NavigatorUAData>,
    ) -> &'gc JsEdge {
        &data.into_ref().wrapper
    }

    pub(crate) fn plugin_array_wrapper_edge(&self, array: Gc<'gc, PluginArray>) -> &'gc JsEdge {
        &array.into_ref().wrapper
    }

    pub(crate) fn mime_type_array_wrapper_edge(
        &self,
        array: Gc<'gc, MimeTypeArray>,
    ) -> &'gc JsEdge {
        &array.into_ref().wrapper
    }

    pub(crate) fn plugin_wrapper_edge(&self, plugin: Gc<'gc, Plugin>) -> &'gc JsEdge {
        &plugin.into_ref().wrapper
    }

    pub(crate) fn mime_type_wrapper_edge(&self, mime_type: Gc<'gc, MimeType>) -> &'gc JsEdge {
        &mime_type.into_ref().wrapper
    }
}
