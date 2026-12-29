//! `Notification` where none is ever shown: its permission always refused,
//! what it is made with read back, `error` fired at it in a task.

use crate::history::Page;
use crate::worker;

fn run_tasks(page: &mut Page) {
    while page.engine.run_due_tasks() {}
}

#[test]
fn the_permission_is_refused() {
    let mut page = Page::new("https://a.test/");
    assert_eq!(
        page.eval(
            "const d = Object.getOwnPropertyDescriptor(Notification, 'permission'); \
             [Notification.permission, Notification.maxActions, Notification.length, Notification.requestPermission.length, \
              !!d.get, d.set, d.enumerable, d.configurable].join()"
        ),
        "denied,2,1,0,true,,true,true"
    );
    page.eval(
        "globalThis.log = []; Notification.requestPermission((...given) => { log.push('called ' + given); \
             Promise.resolve().then(() => log.push('micro')); }) \
             .then(state => log.push('then ' + state)); \
         Promise.resolve().then(() => log.push('sync')); 0",
    );
    assert_eq!(page.eval("log.join()"), "sync", "in a task");
    run_tasks(&mut page);
    assert_eq!(
        page.eval("log.join()"),
        "sync,called denied,micro,then denied"
    );
}

#[test]
fn what_request_permission_is_called_with() {
    let mut page = Page::new("https://a.test/");
    page.eval(
        "globalThis.log = []; onerror = message => { log.push(message); return true; }; \
         for (const [what, ...given] of [['none'], ['null', null], ['undefined', undefined], ['object', {}], \
             ['throws', () => { throw new Error('boo'); }]]) \
             Notification.requestPermission(...given).then(s => log.push(what + ' ' + s), e => log.push(what + ' ' + e)); 0",
    );
    run_tasks(&mut page);
    assert_eq!(
        page.eval("log.join(' ; ')"),
        "object TypeError: parameter 1 is not of type 'NotificationPermissionCallback'. ; \
         none denied ; null denied ; undefined denied ; Uncaught Error: boo ; throws denied"
    );
}

#[test]
fn its_members_are_what_it_was_made_with() {
    let mut page = Page::new("https://a.test/dir/");
    page.eval(
        "globalThis.show = (...given) => { const n = new Notification(...given); \
             return ['title', 'dir', 'lang', 'body', 'tag', 'image', 'icon', 'badge', 'vibrate', 'renotify', 'silent', \
                 'requireInteraction', 'data', 'actions'].map(k => k + '=' + JSON.stringify(n[k])).join(' '); }; 0",
    );
    let defaults = "title=\"a\" dir=\"auto\" lang=\"\" body=\"\" tag=\"\" image=\"\" icon=\"\" badge=\"\" \
                    vibrate=[] renotify=false silent=null requireInteraction=false data=null actions=[]";
    assert_eq!(page.eval("show('a')"), defaults);
    assert_eq!(page.eval("show('a', null)"), defaults);
    assert_eq!(page.eval("show('a', { actions: [] })"), defaults);
    assert_eq!(
        page.eval(
            "show('a', { dir: 'rtl', lang: 'aa', body: 'b', tag: 't', image: 'i.png', icon: 'http://:', \
                 badge: 'http://q.test/b', vibrate: [100, 50, 20000, 1], renotify: true, silent: false, \
                 requireInteraction: true, data: { a: [1] } })"
        ),
        "title=\"a\" dir=\"rtl\" lang=\"aa\" body=\"b\" tag=\"t\" image=\"https://a.test/dir/i.png\" icon=\"\" \
         badge=\"http://q.test/b\" vibrate=[100,50,10000] renotify=true silent=false requireInteraction=true \
         data={\"a\":[1]} actions=[]"
    );
    assert_eq!(
        page.eval(
            "[7, 'x', new Array(150).fill(1)].map(vibrate => new Notification('a', { vibrate }).vibrate) \
                 .map(v => v.length > 9 ? v.length : JSON.stringify(v)).join()"
        ),
        "[7],[0],99"
    );
    // No URL, not the page's own.
    assert_eq!(
        page.eval("JSON.stringify(new Notification('a', { icon: '' }).icon)"),
        "\"\""
    );
    assert_eq!(
        page.eval("new Notification('a', { silent: true }).silent"),
        "true"
    );
    // A number of milliseconds: now, unless told. (V8's clock is its own,
    // and may be a little ahead.)
    assert_eq!(
        page.eval(
            "const t = new Notification('a').timestamp; \
             [Math.abs(t - Date.now()) < 10000, Number.isInteger(t), new Notification('a', { timestamp: 5.7 }).timestamp].join()"
        ),
        "true,true,5"
    );
}

#[test]
fn its_objects_are_the_same_each_time_and_its_data_its_own() {
    let mut page = Page::new("https://a.test/");
    assert_eq!(
        page.eval(
            "const data = { a: 1 }, n = new Notification('a', { data, vibrate: [1] }); data.a = 2; \
             [n.data === n.data, n.data !== data, n.data.a, n.vibrate === n.vibrate, Object.isFrozen(n.vibrate), \
              n.actions === n.actions, Object.isFrozen(n.actions), Object.getPrototypeOf(n.data) === Object.prototype].join()"
        ),
        "true,true,1,true,true,true,true,true"
    );
    assert_eq!(
        page.eval("new Notification('a', { data: undefined }).data"),
        "null"
    );
}

#[test]
fn what_it_can_t_be_made_with() {
    let mut page = Page::new("https://a.test/");
    page.eval("globalThis.refused = (...given) => { try { new Notification(...given); } catch (e) { return e.name + ': ' + e.message; } }; 0");
    const FAILED: &str = "Failed to construct 'Notification': ";
    const OF_OPTIONS: &str = "Failed to read the 'dir' property from 'NotificationOptions': ";
    for (given, error) in [
        (
            "",
            format!("TypeError: {FAILED}1 argument required, but only 0 present."),
        ),
        (
            "'a', 1",
            "TypeError: The provided value is not of type 'NotificationOptions'.".to_owned(),
        ),
        (
            "'a', { silent: true, vibrate: 1 }",
            format!("TypeError: {FAILED}Silent notifications must not specify vibration patterns."),
        ),
        (
            "'a', { renotify: true }",
            format!(
                "TypeError: {FAILED}Notifications which set the renotify flag must specify a non-empty tag."
            ),
        ),
        (
            "'a', { dir: 'x' }",
            format!(
                "TypeError: {FAILED}{OF_OPTIONS}The provided value 'x' is not a valid enum value of type NotificationDirection."
            ),
        ),
        (
            "'a', { actions: [{ action: 'x', title: 'y' }] }",
            format!(
                "TypeError: {FAILED}Actions are only supported for persistent notifications shown using ServiceWorkerRegistration.showNotification()."
            ),
        ),
        (
            "'a', { data: () => {} }",
            "DataCloneError: () => {} could not be cloned.".to_owned(),
        ),
    ] {
        assert_eq!(page.eval(&format!("refused({given})")), error, "{given}");
    }
    assert_eq!(
        page.eval("refused('a', { renotify: true, tag: 't' })"),
        "undefined"
    );
}

#[test]
fn an_error_comes_in_a_task_and_nothing_else() {
    let mut page = Page::new("https://a.test/");
    page.eval(
        "globalThis.log = []; const n = new Notification('a'); \
         for (const type of ['click', 'show', 'error', 'close']) \
             n['on' + type] = e => log.push([e.type, e.target === n, e.isTrusted, e.bubbles, e.cancelable, e.constructor.name].join(' ')); \
         log.push('close ' + n.close()); Promise.resolve().then(() => log.push('micro')); 0",
    );
    assert_eq!(page.eval("log.join()"), "close undefined,micro");
    run_tasks(&mut page);
    assert_eq!(
        page.eval("log.join()"),
        "close undefined,micro,error true true false false Event"
    );
}

/// One made and dropped still hears of its error.
#[test]
fn it_lives_till_its_error() {
    let mut page = Page::new("https://a.test/");
    page.eval(
        "globalThis.log = []; new Notification('a').onerror = e => log.push(e.target.title); 0",
    );
    page.eval("gc(); 0");
    run_tasks(&mut page);
    assert_eq!(page.eval("log.join()"), "a");
}

#[test]
fn a_removed_iframe_makes_none() {
    let mut page = Page::new("https://a.test/");
    page.eval(
        "const f = document.body.appendChild(document.createElement('iframe')); \
         globalThis.N = f.contentWindow.Notification; f.remove(); 0",
    );
    assert_eq!(
        page.eval("let e; try { new N('a'); } catch (x) { e = x; } [N.permission, e.name, e.message].join()"),
        "denied,TypeError,Failed to construct 'Notification': Illegal invocation."
    );
}

#[test]
fn a_worker_s_notifications() {
    let (mut engine, _) = worker::worker_of("https://example.test/w.js", std::time::Instant::now());
    assert_eq!(
        worker::result(
            &mut engine,
            "[Notification.permission, Notification.maxActions, 'requestPermission' in Notification].join()"
        ),
        "denied,2,false"
    );
    worker::run(
        &mut engine,
        "var log = []; new Notification('a', { data: [1], icon: 'i' }).onerror = \
             e => log.push([e.type, e.target.title, e.target.data.length, e.target.icon].join(' '));",
    );
    assert_eq!(worker::result(&mut engine, "log.join()"), "");
    worker::run_tasks_till_idle(&mut engine);
    assert_eq!(
        worker::result(&mut engine, "log.join()"),
        "error a 1 https://example.test/i"
    );
}
