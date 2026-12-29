//! `navigator.permissions` and `PermissionStatus`: what `query()` takes and
//! refuses, in Blink's words; the states a document and a worker find; the
//! ones the browser is asked for, answered when it answers and changed when
//! it says so.

use std::cell::RefCell;
use std::rc::Rc;

use dom_api::{FrameClient, LocalFrameToken, ScriptEngine};
use site::permissions_policy::{PermissionsPolicy, parse_header_value};
use site::{PermissionName, PermissionState};

use crate::history::Page;
use crate::worker;

type Asked = Rc<RefCell<Vec<(u64, LocalFrameToken, PermissionName)>>>;

/// A frame client that keeps what is asked of the browser.
struct Client(Asked);

impl FrameClient for Client {
    fn child_frame_created(&mut self, _: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {}
    fn child_document_created(&mut self, _: dom_api::DevToolsFrameToken, _: dom::NodeId) {}
    fn frame_detached(&mut self, _: dom_api::FrameToken) {}
    fn navigate(&mut self, _: &dom_api::NavigationAsked<'_>, _: &dom::Dom) -> Option<u64> {
        None
    }
    fn navigate_child(
        &mut self,
        _: &dom_api::ChildNavigationAsked<'_>,
        _: &dom::Dom,
    ) -> Option<u64> {
        None
    }

    fn query_permission(
        &mut self,
        request_id: u64,
        frame: LocalFrameToken,
        name: PermissionName,
    ) -> bool {
        self.0.borrow_mut().push((request_id, frame, name));
        true
    }
}

fn asking_page(url: &str) -> (Page, Asked) {
    let mut page = Page::new(url);
    let asked = Asked::default();
    page.engine
        .set_frame_client(Box::new(Client(asked.clone())));
    (page, asked)
}

fn run_tasks(page: &mut Page) {
    while page.engine.run_due_tasks() {}
}

/// `log` and `query`, which logs what a query comes to.
const HELPERS: &str = "globalThis.log = []; \
    globalThis.query = (what, descriptor, from = navigator) => from.permissions.query(descriptor).then( \
        s => log.push(what + ' ' + s.state), e => log.push(what + ' ' + e.name + ': ' + e.message)); 0";

#[test]
fn query_refuses_in_blink_s_words() {
    let mut page = Page::new("https://a.test/");
    page.eval(HELPERS);
    page.eval(
        "for (const [what, d] of [['null', null], ['undefined', undefined], ['string', 'x'], ['number', 1], \
             ['empty', {}], ['name undefined', { name: undefined }], ['name null', { name: null }], \
             ['unknown', { name: 'x' }], ['flagged', { name: 'nfc' }], \
             ['push', { name: 'push' }], ['push visible', { name: 'push', userVisibleOnly: true }], \
             ['fullscreen', { name: 'fullscreen' }], ['fullscreen freely', { name: 'fullscreen', allowWithoutGesture: true }]]) \
             query(what, d); \
         0",
    );
    const FAILED: &str = "Failed to execute 'query' on 'Permissions': ";
    let expected = [
        ("null", "TypeError", "parameter 1 is not of type 'object'."),
        ("undefined", "TypeError", "parameter 1 is not of type 'object'."),
        ("string", "TypeError", "parameter 1 is not of type 'object'."),
        ("number", "TypeError", "parameter 1 is not of type 'object'."),
        ("empty", "TypeError", "Failed to read the 'name' property from 'PermissionDescriptor': Required member is undefined."),
        ("name undefined", "TypeError", "Failed to read the 'name' property from 'PermissionDescriptor': Required member is undefined."),
        ("name null", "TypeError", "Failed to read the 'name' property from 'PermissionDescriptor': The provided value 'null' is not a valid enum value of type PermissionName."),
        ("unknown", "TypeError", "Failed to read the 'name' property from 'PermissionDescriptor': The provided value 'x' is not a valid enum value of type PermissionName."),
        ("flagged", "TypeError", "Web NFC is not enabled."),
        ("push", "NotSupportedError", "Push Permission without userVisibleOnly:true isn't supported yet."),
        ("fullscreen", "TypeError", "Fullscreen Permission only supports allowWithoutGesture:true."),
    ]
    .map(|(what, name, message)| format!("{what} {name}: {FAILED}{message}"));
    let log = page.eval("log.join('\\n')");
    let (mut answered, refused): (Vec<_>, Vec<_>) =
        log.lines().partition(|line| line.ends_with(" denied"));
    assert_eq!(refused, expected);
    answered.sort_unstable();
    assert_eq!(
        answered,
        ["fullscreen freely denied", "push visible denied"]
    );
    page.eval("log.length = 0; navigator.permissions.query().catch(e => log.push(e.name)); 0");
    assert_eq!(page.eval("log.join()"), "TypeError");
}

#[test]
fn query_reads_the_name_then_the_members_of_its_own_descriptor() {
    let mut page = Page::new("https://a.test/");
    page.eval(HELPERS);
    page.eval(
        "globalThis.reads = name => { const read = []; \
             query(name, new Proxy({}, { get(_, key) { read.push(key); return key === 'name' ? name : true; } })); \
             return read.join(); }; 0",
    );
    for (name, reads) in [
        ("geolocation", "name"),
        ("push", "name,name,userVisibleOnly"),
        ("midi", "name,name,sysex"),
        ("camera", "name,name,panTiltZoom"),
        ("fullscreen", "name,name,allowWithoutGesture"),
        (
            "clipboard-read",
            "name,name,allowWithoutGesture,allowWithoutSanitization",
        ),
    ] {
        assert_eq!(page.eval(&format!("reads('{name}')")), reads, "{name}");
    }
    // The name its own descriptor has is to be one still.
    page.eval(
        "log.length = 0; for (const then of ['midi', 'geolocation', 'x', undefined]) { let read = 0; \
             query(String(then), { get name() { return read++ ? then : 'midi'; } }); } 0",
    );
    assert_eq!(
        page.eval("log.sort().map(said => said.split(':')[0]).join()"),
        "geolocation denied,midi denied,undefined TypeError,x TypeError"
    );
    // What a getter throws is the promise's.
    page.eval(
        "log.length = 0; query('getter', { get name() { throw new RangeError('boo'); } }); 0",
    );
    assert_eq!(page.eval("log.join()"), "getter RangeError: boo");
    page.eval(
        "log.length = 0; query('getter', { name: 'midi', get sysex() { throw new RangeError('boo'); } }); 0",
    );
    assert_eq!(page.eval("log.join()"), "getter RangeError: boo");
}

/// With no browser to ask: what is so of itself.
#[test]
fn the_states_a_document_finds() {
    const STATES: &str = "log.length = 0; for (const name of ['geolocation', 'notifications', 'camera', \
        'persistent-storage', 'storage-access', 'screen-wake-lock', 'clipboard-read', 'clipboard-write']) query(name, { name }); 0";
    let refused = "geolocation denied,notifications denied,camera denied,persistent-storage denied";
    let mut page = Page::new("https://a.test/");
    page.eval(HELPERS);
    page.eval(STATES);
    assert_eq!(
        page.eval("log.join()"),
        format!(
            "{refused},storage-access granted,screen-wake-lock granted,\
             clipboard-read prompt,clipboard-write granted"
        )
    );
    // An iframe's document has no access of its own.
    page.eval(
        "document.body.appendChild(document.createElement('iframe')); log.length = 0; \
         query('iframe', { name: 'storage-access' }, frames[0].navigator); 0",
    );
    assert_eq!(page.eval("log.join()"), "iframe prompt");
    let mut insecure = Page::new("http://a.test/");
    insecure.eval(HELPERS);
    insecure.eval(STATES);
    assert_eq!(
        insecure.eval("log.join()"),
        format!(
            "{refused},storage-access prompt,screen-wake-lock denied,\
             clipboard-read denied,clipboard-write denied"
        )
    );
}

/// What machopo's clipboard never does isn't granted by granting the rest.
#[test]
fn a_clipboard_write_without_the_user_is_refused_unasked() {
    let (mut page, asked) = asking_page("https://a.test/");
    page.eval(HELPERS);
    page.eval(
        "for (const name of ['clipboard-write', 'clipboard-read']) \
             for (const more of ['allowWithoutGesture', 'allowWithoutSanitization']) \
                 for (const value of [true, false]) \
                     query([name, more, value].join(' '), { name, [more]: value }); 0",
    );
    assert_eq!(
        page.eval("log.join()"),
        "clipboard-write allowWithoutGesture true denied,\
         clipboard-write allowWithoutSanitization true denied"
    );
    let asked = asked.borrow();
    let names: Vec<_> = asked.iter().map(|&(_, _, name)| name).collect();
    assert_eq!(
        names,
        [
            PermissionName::ClipboardWrite,
            PermissionName::ClipboardWrite,
            PermissionName::ClipboardRead,
            PermissionName::ClipboardRead,
            PermissionName::ClipboardRead,
            PermissionName::ClipboardRead,
        ]
    );
}

#[test]
fn a_document_s_policy_refuses_unasked() {
    let (mut page, asked) = asking_page("https://a.test/");
    let origin = url::Url::parse("https://a.test/").unwrap().origin();
    let policy = PermissionsPolicy::create_from_parent(
        None,
        &[],
        parse_header_value(
            "screen-wake-lock=(), clipboard-read=(), clipboard-write=()",
            &origin,
        ),
        origin,
    );
    let document = page.engine.documents_in_tree_order()[0];
    page.engine.dom_mut().mutate(|cx| {
        let document = cx.node_by_id(document).expect("top document");
        cx.set_document_permissions_policy(document, policy);
    });
    page.eval(HELPERS);
    page.eval(
        "navigator.permissions.query({ name: 'screen-wake-lock' }).then(s => { globalThis.s = s; \
             s.onchange = () => log.push('changed'); log.push(s.state); }); \
         for (const name of ['clipboard-read', 'clipboard-write']) query(name, { name }); 0",
    );
    assert_eq!(
        page.eval("log.splice(0).join()"),
        "denied,clipboard-read denied,clipboard-write denied"
    );
    assert_eq!(asked.borrow().len(), 0);
    // Nor is what the browser says of it this document's.
    page.eval("query('storage', { name: 'storage-access' }); 0");
    let (_, frame, _) = asked.borrow()[0];
    page.engine.handle_permission_changed(
        frame,
        PermissionName::ScreenWakeLock,
        PermissionState::Granted,
    );
    assert_eq!(page.eval("log.join() + s.state"), "denied");
}

#[test]
fn a_status_is_an_event_target_of_its_own() {
    let mut page = Page::new("https://a.test/");
    page.eval(
        "globalThis.p = navigator.permissions; p.query({ name: 'camera' }).then(s => globalThis.a = s); \
         p.query({ name: 'camera' }).then(s => globalThis.b = s); 0",
    );
    assert_eq!(
        page.eval(
            "[p === navigator.permissions, a !== b, a.name, a.state, a.onchange, a instanceof EventTarget, \
              Object.prototype.toString.call(a), Object.prototype.toString.call(p), \
              Object.getOwnPropertyNames(PermissionStatus.prototype), Object.getOwnPropertyNames(Permissions.prototype)].join()"
        ),
        "true,true,camera,denied,,true,[object PermissionStatus],[object Permissions],\
         name,state,onchange,constructor,query,constructor"
    );
    assert_eq!(
        page.eval(
            "[Permissions, PermissionStatus].map(I => { try { new I } catch (e) { return e.message } }).join()"
        ),
        "Illegal constructor,Illegal constructor"
    );
}

#[test]
fn a_removed_iframe_s_document_asks_nothing() {
    let (mut page, asked) = asking_page("https://a.test/");
    page.eval(HELPERS);
    page.eval(
        "const f = document.body.appendChild(document.createElement('iframe')); \
         const from = f.contentWindow.navigator; from.permissions; f.remove(); \
         query('known', { name: 'storage-access' }, from); \
         query('unread', { get name() { log.push('read'); } }, from); \
         from.permissions.query().catch(e => log.push(e.name)); 0",
    );
    let message =
        "InvalidStateError: Failed to execute 'query' on 'Permissions': The document is not active";
    assert_eq!(
        page.eval("log.join(' ; ')"),
        format!("known {message} ; unread {message} ; TypeError")
    );
    assert_eq!(asked.borrow().len(), 0);
}

#[test]
fn the_browser_s_answers_and_changes() {
    let (mut page, asked) = asking_page("https://a.test/");
    let root = page.engine.top_frame();
    page.eval(HELPERS);
    page.eval(
        "globalThis.ask = (what, name) => navigator.permissions.query({ name }).then(s => { globalThis[what] = s; \
             log.push(what + ' ' + s.state); \
             s.onchange = e => { log.push([what, e.type, s.state, e.isTrusted, e.bubbles, e.cancelable, e.constructor.name].join(' ')); \
                 Promise.resolve().then(() => log.push(what + ' micro')); }; }); \
         ask('one', 'storage-access'); ask('two', 'storage-access'); ask('lock', 'screen-wake-lock'); 0",
    );
    assert_eq!(page.eval("log.join()"), "", "the browser's to answer");
    let queries = asked.borrow().clone();
    let names: Vec<_> = queries.iter().map(|&(_, _, name)| name).collect();
    assert_eq!(
        names,
        [
            PermissionName::StorageAccess,
            PermissionName::StorageAccess,
            PermissionName::ScreenWakeLock
        ]
    );
    let frame = queries[0].1;
    let answer = |page: &mut Page, index: usize, state| {
        page.engine
            .handle_permission_status(root, queries[index].0, frame, state);
    };
    answer(&mut page, 1, PermissionState::Prompt);
    assert_eq!(page.eval("log.join()"), "two prompt");
    // Answered once.
    answer(&mut page, 1, PermissionState::Granted);
    answer(&mut page, 0, PermissionState::Prompt);
    answer(&mut page, 2, PermissionState::Granted);
    assert_eq!(
        page.eval("log.join() + ' ' + [one.name, lock.name]"),
        "two prompt,one prompt,lock granted storage-access,screen-wake-lock"
    );

    page.eval("log.length = 0");
    let changed = |page: &mut Page, name, state| {
        page.engine.handle_permission_changed(frame, name, state);
        page.eval("const all = log.join(); log.length = 0; all")
    };
    // The one it was already: nothing.
    assert_eq!(
        changed(
            &mut page,
            PermissionName::StorageAccess,
            PermissionState::Prompt
        ),
        ""
    );
    assert_eq!(
        changed(
            &mut page,
            PermissionName::StorageAccess,
            PermissionState::Granted
        ),
        "two change granted true false false Event,two micro,\
         one change granted true false false Event,one micro"
    );
    assert_eq!(page.eval("lock.state"), "granted");
    assert_eq!(
        changed(
            &mut page,
            PermissionName::ScreenWakeLock,
            PermissionState::Denied
        ),
        "lock change denied true false false Event,lock micro"
    );
    assert_eq!(page.eval("one.state + lock.state"), "granteddenied");
}

/// A status nobody holds but whose `change` somebody hears lives on; one
/// nobody hears goes.
#[test]
fn a_status_with_a_listener_is_kept() {
    let (mut page, asked) = asking_page("https://a.test/");
    let root = page.engine.top_frame();
    page.eval(
        "globalThis.log = []; \
         navigator.permissions.query({ name: 'storage-access' }).then(s => \
             s.addEventListener('change', e => log.push('kept ' + e.target.state))); \
         globalThis.refs = []; \
         navigator.permissions.query({ name: 'storage-access' }).then(s => refs.push(new WeakRef(s))); \
         navigator.permissions.query({ name: 'storage-access' }).then(s => { refs.push(new WeakRef(s)); \
             const heard = () => log.push('left'); \
             s.addEventListener('change', heard); s.removeEventListener('change', heard); }); 0",
    );
    let queries = asked.borrow().clone();
    let frame = queries[0].1;
    for &(id, frame, _) in &queries {
        page.engine
            .handle_permission_status(root, id, frame, PermissionState::Prompt);
    }
    // `WeakRef`s hold what they are of till their task is over.
    run_tasks(&mut page);
    page.eval("gc(); 0");
    page.engine.handle_permission_changed(
        frame,
        PermissionName::StorageAccess,
        PermissionState::Granted,
    );
    assert_eq!(
        page.eval("log.join() + ' ' + refs.map(ref => String(ref.deref()))"),
        "kept granted undefined,undefined"
    );
}

/// An answer to a document that went, its frame with it or not, is
/// nobody's: its promise stays as it is, as Chrome's does.
#[test]
fn an_answer_after_the_document_went_is_nobody_s() {
    let (mut page, asked) = asking_page("https://a.test/");
    let root = page.engine.top_frame();
    page.eval(HELPERS);
    page.eval(
        "const f = document.body.appendChild(document.createElement('iframe')); \
         query('gone', { name: 'storage-access' }, f.contentWindow.navigator); \
         query('here', { name: 'storage-access' }); f.remove(); 0",
    );
    let queries = asked.borrow().clone();
    assert_eq!(queries.len(), 2);
    assert_ne!(queries[0].1, queries[1].1);
    for (id, frame, _) in queries {
        page.engine
            .handle_permission_status(root, id, frame, PermissionState::Granted);
        page.engine.handle_permission_changed(
            frame,
            PermissionName::StorageAccess,
            PermissionState::Prompt,
        );
    }
    assert_eq!(page.eval("log.join()"), "here granted");

    page.eval(
        "log.length = 0; const g = document.body.appendChild(document.createElement('iframe')); \
         query('navigated', { name: 'storage-access' }, g.contentWindow.navigator); 0",
    );
    let (id, frame, _) = asked.borrow()[2];
    let child = crate::child_frames(&mut page.engine)[0];
    page.engine
        .create_window(child, "https://b.test/", std::time::Instant::now());
    page.engine
        .handle_permission_status(root, id, frame, PermissionState::Granted);
    assert_eq!(page.eval("log.join()"), "");
}

#[test]
fn a_wake_lock_waits_for_the_browser_s_answer() {
    let (mut page, asked) = asking_page("https://a.test/");
    let root = page.engine.top_frame();
    page.eval(
        "globalThis.log = []; globalThis.request = () => navigator.wakeLock.request().then( \
             s => log.push(s.type), e => log.push(e.name + ': ' + e.message)); request(); 0",
    );
    assert_eq!(asked.borrow().len(), 0, "in a task");
    let answer = |page: &mut Page, state, hidden: bool| {
        run_tasks(page);
        let (id, frame, name) = asked.borrow_mut().pop().expect("asked");
        assert_eq!(name, PermissionName::ScreenWakeLock);
        assert_eq!(page.eval("log.join()"), "");
        page.engine.set_page_visible(!hidden);
        page.engine.handle_permission_status(root, id, frame, state);
        page.eval("const all = log.join(); log.length = 0; all")
    };
    assert_eq!(answer(&mut page, PermissionState::Granted, false), "screen");
    page.eval("request(); 0");
    assert_eq!(
        answer(&mut page, PermissionState::Denied, false),
        "NotAllowedError: Wake Lock permission request denied"
    );
    // One to be asked for: nobody is there to be asked.
    page.eval("request(); 0");
    assert_eq!(
        answer(&mut page, PermissionState::Prompt, false),
        "NotAllowedError: Wake Lock permission request denied"
    );
    page.eval("request(); 0");
    assert_eq!(
        answer(&mut page, PermissionState::Granted, true),
        "NotAllowedError: The requesting page is not visible"
    );
}

#[test]
fn a_worker_s_permissions() {
    for (url, wake_lock) in [
        ("https://example.test/w.js", "granted"),
        ("http://example.test/w.js", "denied"),
    ] {
        let (mut engine, _) = worker::worker_of(url, std::time::Instant::now());
        worker::run(
            &mut engine,
            "var log = []; for (const name of ['geolocation', 'storage-access', 'screen-wake-lock']) \
                 navigator.permissions.query({ name }).then(s => log.push(s.name + ' ' + s.state)); \
             navigator.permissions.query({ name: 'x' }).catch(e => log.push(e.name));",
        );
        let mut log: Vec<_> = worker::result(&mut engine, "log.join()")
            .split(',')
            .map(str::to_owned)
            .collect();
        log.sort_unstable();
        assert_eq!(
            log,
            [
                "TypeError".to_owned(),
                "geolocation denied".to_owned(),
                format!("screen-wake-lock {wake_lock}"),
                "storage-access prompt".to_owned(),
            ],
            "{url}"
        );
    }
}
