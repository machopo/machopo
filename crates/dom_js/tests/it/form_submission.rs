//! `SubmitEvent`, `HTMLFormElement.prototype.submit()` / `requestSubmit()`,
//! HTML `GET` form submission, planned navigation, button click activation
//! (including `<input type=image>` click coordinates), and Enter-key implicit
//! form submission.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use dom::{FrameNavigation, NodeId};
use dom_api::{
    ClassicScript, DevToolsFrameToken, DocumentReadiness, EngineSettings, FrameClient, FrameLayout,
    KeyInput, LocalFrameToken, NavigationAsked, NewWindow, NewWindowAsked, RemoteFrameToken,
    ScriptEngine,
};
use gfx::{ElementBox, PointF, RectF, SizeF, Viewport};
use protocol::network::ReferrerPolicy;
use protocol::sandbox::SandboxFlags;

use crate::history::Page;

/// A form's navigation of its document's frame to `url`: the browser asks
/// it of `form-action`.
fn form_to(url: &str, replace: bool) -> FrameNavigation {
    FrameNavigation::To {
        url: url.to_owned(),
        replace,
        form_submission: true,
    }
}

#[derive(Debug, Clone, PartialEq)]
struct RecordedNav {
    frame: Option<LocalFrameToken>,
    navigation: FrameNavigation,
    referrer_policy: ReferrerPolicy,
    noreferrer: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordedOpen {
    url: String,
    name: String,
    noopener: bool,
    noreferrer: bool,
    referrer_policy: ReferrerPolicy,
    post_data: Option<(String, Vec<u8>)>,
    form_submission: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordedRemoteNav {
    target: RemoteFrameToken,
    url: String,
    replace: bool,
    referrer_policy: ReferrerPolicy,
    post_data: Option<(String, Vec<u8>)>,
    /// A form's (`navigate_remote_form`), which the browser asks of
    /// `form-action`.
    form_submission: bool,
}

#[derive(Clone, Default)]
struct RecordingClient {
    navs: Rc<RefCell<Vec<RecordedNav>>>,
    opens: Rc<RefCell<Vec<RecordedOpen>>>,
    remote_navs: Rc<RefCell<Vec<RecordedRemoteNav>>>,
}

impl RecordingClient {
    fn take_navs(&self) -> Vec<RecordedNav> {
        std::mem::take(&mut *self.navs.borrow_mut())
    }

    fn take_opens(&self) -> Vec<RecordedOpen> {
        std::mem::take(&mut *self.opens.borrow_mut())
    }

    fn take_remote_navs(&self) -> Vec<RecordedRemoteNav> {
        std::mem::take(&mut *self.remote_navs.borrow_mut())
    }
}

impl FrameClient for RecordingClient {
    fn child_frame_created(&mut self, _: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {}
    fn child_document_created(&mut self, _: DevToolsFrameToken, _: NodeId) {}
    fn frame_detached(&mut self, _: dom_api::FrameToken) {}

    fn navigate(&mut self, asked: &NavigationAsked<'_>, _: &dom::Dom) -> Option<u64> {
        self.navs.borrow_mut().push(RecordedNav {
            frame: asked.frame,
            navigation: asked.navigation.clone(),
            referrer_policy: asked.referrer_policy,
            noreferrer: asked.noreferrer,
        });
        None
    }

    fn navigate_child(
        &mut self,
        _: &dom_api::ChildNavigationAsked<'_>,
        _: &dom::Dom,
    ) -> Option<u64> {
        None
    }

    fn create_new_window(&mut self, asked: &NewWindowAsked<'_>) -> NewWindow {
        self.opens.borrow_mut().push(RecordedOpen {
            url: asked.url.to_owned(),
            name: asked.name.to_owned(),
            noopener: asked.noopener,
            noreferrer: asked.noreferrer,
            referrer_policy: asked.referrer_policy,
            post_data: asked
                .post_data
                .map(|(ct, body)| (ct.to_owned(), body.as_bytes().unwrap_or(&[]).to_vec())),
            form_submission: asked.form_submission,
        });
        NewWindow::Ignored
    }

    fn navigate_remote(
        &mut self,
        target: RemoteFrameToken,
        _: LocalFrameToken,
        url: &str,
        replace: bool,
        _: bool,
        referrer_policy: ReferrerPolicy,
    ) {
        self.remote_navs.borrow_mut().push(RecordedRemoteNav {
            target,
            url: url.to_owned(),
            replace,
            referrer_policy,
            post_data: None,
            form_submission: false,
        });
    }

    fn navigate_remote_form(
        &mut self,
        target: RemoteFrameToken,
        _: LocalFrameToken,
        url: &str,
        replace: bool,
        _: bool,
        referrer_policy: ReferrerPolicy,
        post: Option<(&str, &dom::BodyData)>,
    ) {
        self.remote_navs.borrow_mut().push(RecordedRemoteNav {
            target,
            url: url.to_owned(),
            replace,
            referrer_policy,
            post_data: post.map(|(content_type, body)| {
                (
                    content_type.to_owned(),
                    body.as_bytes().unwrap_or(&[]).to_vec(),
                )
            }),
            form_submission: true,
        });
    }
}

struct SingleBoxLayout {
    document: NodeId,
    target: NodeId,
    rect: RectF,
}

impl FrameLayout for SingleBoxLayout {
    fn shows(&mut self, document: NodeId) -> bool {
        document == self.document
    }
    fn update_style_and_layout(&mut self, _: &dom::Cx<'_, '_>) {}
    fn element_box(&self, node: NodeId) -> Option<ElementBox> {
        (node == self.target).then_some(ElementBox {
            border_box: self.rect,
            start: PointF::new(self.rect.x, self.rect.y),
            block: None,
        })
    }
    fn client_rects(&self, node: NodeId) -> Vec<RectF> {
        if node == self.target {
            vec![self.rect]
        } else {
            Vec::new()
        }
    }
    fn viewport(&self) -> Viewport {
        Viewport {
            size: SizeF::new(800.0, 600.0),
            device_scale_factor: 1.0,
            scroll: PointF::new(0.0, 0.0),
            content_size: SizeF::new(800.0, 600.0),
        }
    }
    fn window_screen_rect(&self) -> Option<RectF> {
        None
    }
    fn computed_style<'gc>(
        &self,
        _: &dom::Cx<'_, 'gc>,
        _: dom::NodeRef<'gc>,
    ) -> Option<std::sync::Arc<computed_style::ComputedStyle>> {
        None
    }
    fn element_at(&mut self, _: PointF) -> Option<NodeId> {
        None
    }
    fn elements_at(&mut self, _: PointF) -> Vec<NodeId> {
        Vec::new()
    }
    fn scroll_to(&mut self, _: NodeId, _: NodeId, _: PointF) {}
    fn scroll_into_view<'gc>(
        &mut self,
        _: &dom::Cx<'_, 'gc>,
        _: dom::NodeRef<'gc>,
        _: gfx::ScrollIntoViewParams,
    ) {
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn eval_on(engine: &mut crate::TestEngine, source: &str) -> String {
    let wrapped = format!(
        "testRunner.reportHarnessResults((() => {{ try {{ return String((0, eval)({source:?})); }} \
         catch (e) {{ return '!' + e.name; }} }})())"
    );
    engine.run_classic_script(
        engine.top_frame(),
        &ClassicScript {
            source: &wrapped,
            url: "https://example.test/",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
            nonce: "",
            parser_inserted: false,
        },
    );
    engine.perform_microtask_checkpoint();
    engine.take_harness_results().expect("reported")
}

fn enter_key() -> KeyInput {
    KeyInput {
        down: true,
        key: "Enter".to_owned(),
        code: "Enter".to_owned(),
        key_code: 13,
        text: "\r".to_owned(),
        location: 0,
        repeat: false,
        modifiers: 0,
        clipboard_token: None,
        mac: cfg!(target_os = "macos"),
    }
}

#[test]
fn submit_event_constructor_and_gc() {
    let mut page = Page::new("https://example.test/");
    assert_eq!(
        page.eval(
            "var err = fn => { try { fn(); return 'ok'; } catch (e) { return e.name; } };
             var btn = document.createElement('button');
             btn.tag = 'kept';
             var txt = document.createTextNode('t');
             var svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
             var getter = Object.getOwnPropertyDescriptor(SubmitEvent.prototype, 'submitter').get;
             var e1 = new SubmitEvent('submit');
             var e2 = new SubmitEvent('submit', null);
             var e3 = new SubmitEvent('submit', undefined);
             var e4 = new SubmitEvent('submit', {});
             var e5 = new SubmitEvent('submit', { submitter: null });
             var e6 = new SubmitEvent('submit', { submitter: undefined });
             var e7 = new SubmitEvent('submit', { submitter: btn, bubbles: true, cancelable: true, composed: true });
             var errs = [
               err(() => SubmitEvent('submit')),
               err(() => new SubmitEvent()),
               err(() => new SubmitEvent('submit', { submitter: 'bar' })),
               err(() => new SubmitEvent('submit', { submitter: txt })),
               err(() => new SubmitEvent('submit', { submitter: svg })),
               err(() => getter.call(new Event('submit'))),
             ];
             var same = e7.submitter === btn;
             btn = null;
             gc();
             [
               SubmitEvent.length,
               e1 instanceof SubmitEvent,
               e1 instanceof Event,
               [e1, e2, e3, e4, e5, e6].every(e => e.submitter === null),
               same,
               e7.submitter.tag,
               e7.bubbles, e7.cancelable, e7.composed, e7.isTrusted,
               errs.every(x => x === 'TypeError'),
             ].join(',')"
        ),
        "1,true,true,true,true,kept,true,true,true,false,true"
    );
}

#[test]
fn request_submit_validation_events_and_overrides() {
    let mut page = Page::new("https://example.test/dir/page.html");
    page.load();
    assert_eq!(
        page.eval(
            "var err = fn => { try { fn(); return 'ok'; } catch (e) { return e.name; } };
             // Submitter validation runs before the disconnected/cannot-navigate check.
             var detached = document.createElement('form');
             var detachedBtn = document.createElement('button');
             detachedBtn.type = 'button';
             var otherForm = document.createElement('form');
             var otherSub = document.createElement('button');
             otherForm.appendChild(otherSub);
             var detachedValid = document.createElement('button');
             detached.appendChild(detachedValid);
             var detachedFired = false;
             detached.addEventListener('submit', () => { detachedFired = true; });
             var pre = [
               err(() => detached.requestSubmit(detachedBtn)),
               err(() => detached.requestSubmit(otherSub)),
               err(() => detached.requestSubmit(detachedValid)),
               detachedFired,
             ];

             document.body.innerHTML =
               '<form id=f action=/search?old=1#frag>' +
                 '<input name=q value=hi>' +
                 '<button id=b1 name=b value=1>1</button>' +
                 '<button id=b2 type=submit name=b value=2>2</button>' +
                 '<input id=i1 type=submit name=i value=3>' +
                 '<input id=i2 type=image name=im>' +
                 '<button id=dis disabled name=d value=4 formaction=/override#h>4</button>' +
                 '<button id=plain type=button>p</button>' +
               '</form>';
             var f = document.getElementById('f');
             var log = [];
             var cancel = false;
             f.addEventListener('submit', e => {
               log.push(['submit', e instanceof SubmitEvent, e.isTrusted, e.bubbles, e.cancelable, e.composed, e.submitter ? e.submitter.id : 'null'].join(':'));
               if (cancel) e.preventDefault();
             });
             f.addEventListener('formdata', () => { log.push('formdata'); });

             cancel = true;
             f.requestSubmit();
             f.requestSubmit(document.getElementById('b1'));
             f.requestSubmit(document.getElementById('b2'));
             f.requestSubmit(document.getElementById('i1'));
             f.requestSubmit(document.getElementById('i2'));
             var bad = err(() => f.requestSubmit(document.getElementById('plain')));

             cancel = false;
             // Disabled submitter passed to `requestSubmit()` still fires `submit` and applies `formaction`,
             // while being omitted from the entry list.
             f.requestSubmit(document.getElementById('dis'));
             pre.join(',') + '|' + bad + '|' + log.join(';')"
        ),
        "TypeError,NotFoundError,ok,false|TypeError|submit:true:true:true:true:true:null;submit:true:true:true:true:true:b1;submit:true:true:true:true:true:b2;submit:true:true:true:true:true:i1;submit:true:true:true:true:true:i2;submit:true:true:true:true:true:dis;formdata"
    );
    // Planned navigation runs asynchronously in a DOM task.
    assert_eq!(page.navigations(), []);
    page.engine.run_all_due_tasks();
    assert_eq!(
        page.navigations(),
        [form_to("https://example.test/override?q=hi#h", false)]
    );
}

#[test]
fn submit_method_encoding_empty_query_and_reentrancy() {
    let mut page = Page::new("https://example.test/base/index.html?orig=1#top");
    page.load();
    assert_eq!(
        page.eval(
            "document.body.innerHTML =
               '<form id=f action=\"/go?old=9#sec\" accept-charset=\"bogus iso-2022-jp\">' +
                 '<input name=k value=\"\\u3042\">' +
                 '<input type=hidden name=_charset_ value=ignored>' +
               '</form>' +
               '<form id=empty action=\"/empty?stale=1#h\"></form>';
             var f = document.getElementById('f');
             var events = [];
             f.addEventListener('submit', () => events.push('submit'));
             f.addEventListener('formdata', e => { events.push('formdata:' + e.formData.get('_charset_')); });
             f.submit();
             document.getElementById('empty').submit();
             events.join(',')"
        ),
        "formdata:ISO-2022-JP"
    );
    assert_eq!(page.navigations(), []);
    page.engine.run_all_due_tasks();
    assert_eq!(
        page.navigations(),
        [
            form_to(
                "https://example.test/go?k=%1B%24B%24%22%1B%28B&_charset_=ISO-2022-JP#sec",
                false
            ),
            form_to("https://example.test/empty?#h", false),
        ]
    );

    // UTF-16 in `accept-charset` maps to UTF-8 via `output_encoding`;
    // `iso-8859-1` maps to `windows-1252`.
    page.eval(
        "var f = document.getElementById('f');
         f.setAttribute('accept-charset', 'UTF-16');
         f.submit(); 0",
    );
    page.engine.run_all_due_tasks();
    assert_eq!(
        page.navigations(),
        [form_to(
            "https://example.test/go?k=%E3%81%82&_charset_=UTF-8#sec",
            false
        )]
    );
    page.eval(
        "var f = document.getElementById('f');
         f.setAttribute('accept-charset', 'iso-8859-1');
         f.querySelector('[name=k]').value = '\\u20AC';
         f.submit(); 0",
    );
    page.engine.run_all_due_tasks();
    assert_eq!(
        page.navigations(),
        [form_to(
            "https://example.test/go?k=%80&_charset_=windows-1252#sec",
            false
        )]
    );

    // Re-entrancy: nested `requestSubmit()` and `button.click()` are ignored
    // while `firing submission events` is set; nested `form.submit()` succeeds
    // and is superseded by the outer `requestSubmit()` unless canceled.
    assert_eq!(
        page.eval(
            "document.body.innerHTML =
               '<form id=r action=/outer><input name=v value=1><button id=sb>go</button></form>';
             var r = document.getElementById('r');
             var sb = document.getElementById('sb');
             var count = 0;
             var mode = 'supersede';
             r.addEventListener('submit', e => {
               count++;
               r.requestSubmit();
               sb.click();
               r.action = '/inner';
               r.submit();
               r.action = '/outer';
               if (mode === 'cancel') e.preventDefault();
               if (mode === 'throw') { e.preventDefault(); throw new Error('boom'); }
             });
             r.requestSubmit();
             count"
        ),
        "1"
    );
    page.engine.run_all_due_tasks();
    assert_eq!(
        page.navigations(),
        [form_to("https://example.test/outer?v=1", false)]
    );

    page.eval("mode = 'cancel'; r.requestSubmit(); 0");
    page.engine.run_all_due_tasks();
    assert_eq!(
        page.navigations(),
        [form_to("https://example.test/inner?v=1", false)]
    );

    // Throwing listener still clears `firing submission events`.
    assert_eq!(
        page.eval("mode = 'throw'; r.requestSubmit(); mode = 'supersede'; count = 0; r.requestSubmit(); count"),
        "1"
    );
    page.engine.run_all_due_tasks();
    assert_eq!(
        page.navigations(),
        [form_to("https://example.test/outer?v=1", false)]
    );
}

#[test]
fn planned_navigation_generation_targets_referrer_and_post_noop() {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    let top_token = Some(engine.main_token());
    let doc = engine
        .create_window(top, "https://example.test/page.html", Instant::now())
        .expect("window");
    let client = RecordingClient::default();
    engine.set_frame_client(Box::new(client.clone()));
    engine.document_ready(top, DocumentReadiness::Loaded);

    eval_on(
        &mut engine,
        "document.appendChild(document.createElement('html')).appendChild(document.createElement('body'));
         document.body.innerHTML =
           '<iframe name=kid></iframe>' +
           '<form id=f action=/first><input name=a value=1></form>' +
           '<form id=f2 action=/middle><input name=m value=9></form>';
         var f = document.getElementById('f');
         var f2 = document.getElementById('f2');
         // First submission opens `_blank`, `f2` queues in between, then `f`'s
         // second submission supersedes the first (moving behind `f2` in task order).
         f.target = '_blank';
         f.submit();
         f2.submit();
         f.target = '_self';
         f.action = '/second';
         f.submit();
         // Removing the form after queueing still completes the planned navigation.
         f.remove(); 0",
    );
    assert!(client.take_navs().is_empty());
    assert!(client.take_opens().is_empty());
    engine.run_all_due_tasks();
    assert_eq!(
        client.take_opens(),
        [],
        "superseded _blank submission must not spawn a window"
    );
    assert_eq!(
        client.take_navs(),
        [
            RecordedNav {
                frame: top_token,
                navigation: form_to("https://example.test/middle?m=9", false),
                referrer_policy: ReferrerPolicy::Default,
                noreferrer: false,
            },
            RecordedNav {
                frame: top_token,
                navigation: form_to("https://example.test/second?a=1", false),
                referrer_policy: ReferrerPolicy::Default,
                noreferrer: false,
            },
        ]
    );

    // `rel="noreferrer"` sets `NoReferrer` and `noreferrer: true`.
    eval_on(
        &mut engine,
        "document.body.insertAdjacentHTML('beforeend',
           '<form id=nr rel=\"noreferrer\" action=/priv><input name=x value=2></form>');
         document.getElementById('nr').submit(); 0",
    );
    engine.run_all_due_tasks();
    assert_eq!(
        client.take_navs(),
        [RecordedNav {
            frame: top_token,
            navigation: form_to("https://example.test/priv?x=2", false),
            referrer_policy: ReferrerPolicy::NoReferrer,
            noreferrer: true,
        }]
    );

    // `_blank` defaults to `noopener: true`; `rel="opener"` turns it off.
    eval_on(
        &mut engine,
        "document.body.insertAdjacentHTML('beforeend',
           '<form id=b1 target=_blank action=/pop1></form>' +
           '<form id=b2 target=_blank rel=opener action=/pop2></form>');
         document.getElementById('b1').submit();
         document.getElementById('b2').submit(); 0",
    );
    engine.run_all_due_tasks();
    assert_eq!(
        client.take_opens(),
        [
            RecordedOpen {
                url: "https://example.test/pop1?".to_owned(),
                name: String::new(),
                noopener: true,
                noreferrer: false,
                referrer_policy: ReferrerPolicy::Default,
                post_data: None,
                form_submission: true,
            },
            RecordedOpen {
                url: "https://example.test/pop2?".to_owned(),
                name: String::new(),
                noopener: false,
                noreferrer: false,
                referrer_policy: ReferrerPolicy::Default,
                post_data: None,
                form_submission: true,
            },
        ]
    );

    // `formtarget` routes to the named iframe (`frame != top_token`); initial
    // `about:blank` forces `replace = true`, while a loaded parent targeting a
    // non-initial unloaded document keeps `replace = false`.
    eval_on(
        &mut engine,
        "document.body.insertAdjacentHTML('beforeend',
           '<form id=tf action=/child><button id=tbtn formtarget=kid>go</button></form>');
         document.getElementById('tf').requestSubmit(document.getElementById('tbtn')); 0",
    );
    engine.run_all_due_tasks();
    let navs = client.take_navs();
    assert_eq!(navs.len(), 1);
    assert!(navs[0].frame.is_some() && navs[0].frame != top_token);
    assert_eq!(
        navs[0].navigation,
        form_to("https://example.test/child?", true)
    );

    let child_frame = *crate::child_frames(&mut engine)
        .first()
        .expect("child iframe");
    let _child_doc = engine
        .create_window(
            child_frame,
            "https://example.test/loading.html",
            Instant::now(),
        )
        .expect("child window");
    eval_on(
        &mut engine,
        "document.getElementById('tf').requestSubmit(document.getElementById('tbtn')); 0",
    );
    engine.run_all_due_tasks();
    let navs = client.take_navs();
    assert_eq!(navs.len(), 1);
    assert_eq!(
        navs[0].navigation,
        form_to("https://example.test/child?", false)
    );

    // HTTP POST emits `FrameNavigation::Post`; `method=dialog` fires `submit`
    // and `formdata` events and queues no navigation; `data:` navigates without
    // mutating query.
    assert_eq!(
        eval_on(
            &mut engine,
            "document.body.insertAdjacentHTML('beforeend',
               '<form id=p method=post action=/post><input name=k value=v></form>' +
               '<form id=d method=dialog action=/dlg><input name=k value=v></form>' +
               '<form id=data action=\"data:text/plain,hello\"><input name=k value=v></form>');
             var log = [];
             for (var id of ['p', 'd']) {
               var el = document.getElementById(id);
               el.addEventListener('submit', () => log.push(id + ':submit'));
               el.addEventListener('formdata', () => log.push(id + ':formdata'));
               el.requestSubmit();
             }
             document.getElementById('data').submit();
             log.join(',')"
        ),
        "p:submit,p:formdata,d:submit,d:formdata"
    );
    engine.run_all_due_tasks();
    assert_eq!(
        client.take_navs(),
        [
            RecordedNav {
                frame: top_token,
                navigation: FrameNavigation::Post {
                    url: "https://example.test/post".to_owned(),
                    replace: false,
                    content_type: "application/x-www-form-urlencoded".to_owned(),
                    body: dom::BodyData::from_bytes(b"k=v".as_slice().into()),
                },
                referrer_policy: ReferrerPolicy::Default,
                noreferrer: false,
            },
            RecordedNav {
                frame: top_token,
                navigation: form_to("data:text/plain,hello", false),
                referrer_policy: ReferrerPolicy::Default,
                noreferrer: false,
            },
        ]
    );

    // `SandboxFlags::FORMS` blocks both `submit()` and `requestSubmit()` before `submit`,
    // while invalid submitter arguments still throw `TypeError`.
    engine.dom_mut().mutate(|cx| {
        cx.set_sandbox(doc.get(cx.gc), SandboxFlags::FORMS.bits(), false);
    });
    assert_eq!(
        eval_on(
            &mut engine,
            "document.body.insertAdjacentHTML('beforeend',
               '<form id=sb action=/blocked><input id=inp name=a value=1></form>');
             var sb = document.getElementById('sb');
             var fired = false;
             sb.addEventListener('submit', () => { fired = true; });
             sb.addEventListener('formdata', () => { fired = true; });
             var err = 'ok';
             try { sb.requestSubmit(document.getElementById('inp')); } catch (e) { err = e.name; }
             sb.requestSubmit();
             sb.submit();
             err + ':' + fired"
        ),
        "TypeError:false"
    );
    engine.run_all_due_tasks();
    assert_eq!(client.take_navs(), []);
}

fn find_id(engine: &mut crate::TestEngine, id: &str) -> (NodeId, NodeId) {
    let doc_id = engine
        .documents_in_tree_order()
        .into_iter()
        .next()
        .expect("doc");
    let node_id = engine.dom_mut().read(|cx| {
        let mut stack = vec![cx.node_by_id(doc_id).expect("doc node")];
        while let Some(node) = stack.pop() {
            if cx
                .attribute_value_by_id(node, dom::names::local::ID)
                .is_some_and(|v| v.borrow().to_str() == id)
            {
                return cx.node_id(node);
            }
            let mut child = cx.first_child(node);
            while let Some(c) = child {
                stack.push(c);
                child = cx.next_sibling(c);
            }
        }
        panic!("missing element #{id}");
    });
    (doc_id, node_id)
}

#[test]
fn button_click_activation_and_image_coordinates() {
    let mut page = Page::new("https://example.test/");
    page.load();
    page.eval(
        "document.body.innerHTML =
           '<form id=f action=/hit>' +
             '<input id=img type=image name=pt>' +
             '<button id=sub name=s value=ok>ok</button>' +
             '<button id=dis disabled name=d value=no>no</button>' +
           '</form>'; 0",
    );
    let (doc_id, img_id) = find_id(&mut page.engine, "img");
    page.engine.set_layout(Box::new(SingleBoxLayout {
        document: doc_id,
        target: img_id,
        rect: RectF::new(10.0, 20.0, 100.0, 80.0),
    }));

    assert_eq!(
        page.eval(
            "var f = document.getElementById('f');
             var img = document.getElementById('img');
             var seenInSubmit = null;
             f.addEventListener('submit', e => {
               var fd = new FormData(f, img);
               seenInSubmit = fd.get('pt.x') + ',' + fd.get('pt.y');
             });
             img.dispatchEvent(new MouseEvent('click', { clientX: 33, clientY: 66 }));
             var afterFd = new FormData(f, img);
             seenInSubmit + '|' + afterFd.get('pt.x') + ',' + afterFd.get('pt.y')"
        ),
        "23,46|0,0"
    );
    page.engine.run_all_due_tasks();
    assert_eq!(
        page.navigations(),
        [form_to("https://example.test/hit?pt.x=23&pt.y=46", false)]
    );

    // Simulated `.click()` always reports `(0, 0)`, even when the element's
    // border box starts at negative viewport coordinates (scrolled past origin).
    page.engine.set_layout(Box::new(SingleBoxLayout {
        document: doc_id,
        target: img_id,
        rect: RectF::new(-10.0, -20.0, 100.0, 80.0),
    }));
    assert_eq!(
        page.eval("seenInSubmit = null; img.click(); seenInSubmit"),
        "0,0"
    );
    page.engine.run_all_due_tasks();
    assert_eq!(
        page.navigations(),
        [form_to("https://example.test/hit?pt.x=0&pt.y=0", false)]
    );

    // Disabled button click and canceled click do not submit; enabled submit button does.
    assert_eq!(
        page.eval(
            "var dis = document.getElementById('dis');
             var sub = document.getElementById('sub');
             var fired = 0;
             f.addEventListener('submit', () => { fired++; });
             dis.click();
             dis.dispatchEvent(new MouseEvent('click', { cancelable: true }));
             var cancel = e => e.preventDefault();
             sub.addEventListener('click', cancel);
             sub.click();
             sub.removeEventListener('click', cancel);
             sub.click();
             fired"
        ),
        "1"
    );
    page.engine.run_all_due_tasks();
    assert_eq!(
        page.navigations(),
        [form_to("https://example.test/hit?s=ok", false)]
    );
}

#[test]
fn enter_key_implicit_submission() {
    let mut page = Page::new("https://example.test/");
    page.load();
    page.engine.set_page_focused(true);

    // 1. Enabled default button: Enter clicks the default button (`click` then `submit` with `submitter === def`).
    page.eval(
        "document.body.innerHTML =
           '<form id=f action=/def>' +
             '<input id=a name=a value=1>' +
             '<input id=b name=b value=2>' +
             '<button id=def name=btn value=yes>Go</button>' +
           '</form>';
         var log = [];
         var def = document.getElementById('def');
         var f = document.getElementById('f');
         def.addEventListener('click', e => log.push('click:' + e.isTrusted));
         f.addEventListener('submit', e => log.push('submit:' + (e.submitter === def))); 0",
    );
    let (doc_id, input_a) = find_id(&mut page.engine, "a");
    page.engine.set_layout(Box::new(SingleBoxLayout {
        document: doc_id,
        target: input_a,
        rect: RectF::new(0.0, 0.0, 100.0, 20.0),
    }));
    page.eval("document.getElementById('a').focus(); 0");
    page.engine.handle_key(&enter_key());
    assert_eq!(page.eval("log.join(',')"), "click:true,submit:true");
    page.engine.run_all_due_tasks();
    assert_eq!(
        page.navigations(),
        [form_to("https://example.test/def?a=1&b=2&btn=yes", false)]
    );

    // 2. Disabled default button: Enter does nothing.
    page.eval("log = []; def.disabled = true; document.getElementById('a').focus(); 0");
    page.engine.handle_key(&enter_key());
    assert_eq!(page.eval("log.join(',')"), "");
    page.engine.run_all_due_tasks();
    assert_eq!(page.navigations(), []);

    // 3. No default button + 2 blocking inputs: Enter does nothing.
    page.eval("def.remove(); log = []; document.getElementById('a').focus(); 0");
    page.engine.handle_key(&enter_key());
    assert_eq!(page.eval("log.join(',')"), "");
    page.engine.run_all_due_tasks();
    assert_eq!(page.navigations(), []);

    // 4. No default button + 1 blocking input (`type=email`, where `selection_applies` is false,
    //    plus non-blocking checkbox): submits with `submitter === null`.
    page.eval(
        "document.getElementById('a').type = 'email';
         document.getElementById('a').value = 'u@example.test';
         document.getElementById('b').type = 'checkbox';
         log = [];
         var subWasNull = false;
         f.addEventListener('submit', e => { subWasNull = e.submitter === null; });
         document.getElementById('a').focus(); 0",
    );
    page.engine.handle_key(&enter_key());
    assert_eq!(page.eval("String(subWasNull)"), "true");
    page.engine.run_all_due_tasks();
    assert_eq!(
        page.navigations(),
        [form_to(
            "https://example.test/def?a=u%40example.test",
            false
        )]
    );
}

#[test]
fn remote_form_submission_respects_noreferrer() {
    let (mut engine, root, _, _) = crate::remote_message::subframe();
    let client = RecordingClient::default();
    engine
        .local_root(root)
        .expect("subframe local root")
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(client.clone())),
            ..Default::default()
        });
    engine.document_ready(root, DocumentReadiness::Loaded);
    crate::remote_message::eval(
        &mut engine,
        root,
        "(() => { \
           if (!document.body) { \
             document.appendChild(document.createElement('html')).appendChild(document.createElement('body')); \
           } \
           document.body.innerHTML = \
             '<form id=nr target=_top rel=noreferrer action=\"https://a.test/priv\"><input name=k value=1></form>' + \
             '<form id=pub target=_top action=\"https://a.test/pub\"></form>'; \
           document.getElementById('nr').submit(); \
           document.getElementById('pub').submit(); \
           return 'ok'; \
         })()",
    );
    assert_eq!(client.take_remote_navs(), []);
    engine.run_all_due_tasks();
    assert_eq!(
        client.take_remote_navs(),
        [
            RecordedRemoteNav {
                target: crate::remote_message::TOP,
                url: "https://a.test/priv?k=1".to_owned(),
                replace: false,
                referrer_policy: ReferrerPolicy::NoReferrer,
                post_data: None,
                form_submission: true,
            },
            RecordedRemoteNav {
                target: crate::remote_message::TOP,
                url: "https://a.test/pub?".to_owned(),
                replace: false,
                referrer_policy: ReferrerPolicy::Default,
                post_data: None,
                form_submission: true,
            },
        ]
    );

    // Cross-process `POST` calls `navigate_remote_form` with body + policy.
    crate::remote_message::eval(
        &mut engine,
        root,
        "(() => { \
           document.body.innerHTML = \
             '<form id=rp method=post enctype=\"text/plain\" target=_top rel=noreferrer action=\"https://a.test/submit\">' + \
               '<input name=a value=\"hello\">' + \
             '</form>'; \
           document.getElementById('rp').submit(); \
           return 'ok'; \
         })()",
    );
    engine.run_all_due_tasks();
    assert_eq!(
        client.take_remote_navs(),
        [RecordedRemoteNav {
            target: crate::remote_message::TOP,
            url: "https://a.test/submit".to_owned(),
            replace: false,
            referrer_policy: ReferrerPolicy::NoReferrer,
            post_data: Some(("text/plain".to_owned(), b"a=hello\r\n".to_vec())),
            form_submission: true,
        }]
    );
}

#[test]
fn post_submission_enctypes_fragment_and_new_window() {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let top = engine.top_frame();
    let _doc = engine
        .create_window(top, "https://example.test/page.html", Instant::now())
        .expect("window");
    let client = RecordingClient::default();
    engine.set_frame_client(Box::new(client.clone()));
    engine.document_ready(top, DocumentReadiness::Loaded);

    // 1. All three `enctype`s, `formmethod`/`formenctype` overrides, and `accept-charset`.
    // 2. Same-URL `#frag` `POST` sends a real `FrameNavigation::Post` (not `SameDocument`, `replace: false`).
    // 3. `_blank` `POST` carries `post_data` in `NewWindowAsked`.
    eval_on(
        &mut engine,
        "document.appendChild(document.createElement('html')).appendChild(document.createElement('body'));
         document.body.innerHTML =
           '<form id=u method=post action=\"/u\" accept-charset=\"iso-2022-jp\"><input name=k value=\"\\u3042\"></form>' +
           '<form id=t method=get action=\"/page.html#frag\"><input name=x value=\"a b\">' +
             '<button id=tp formmethod=post formenctype=\"text/plain\">go</button></form>' +
           '<form id=m method=post enctype=\"multipart/form-data\" target=_blank action=\"/up\"><input name=n value=\"v\"></form>';
         document.getElementById('u').submit();
         document.getElementById('t').requestSubmit(document.getElementById('tp'));
         document.getElementById('m').submit(); 0",
    );
    engine.run_all_due_tasks();
    let navs = client.take_navs();
    assert_eq!(navs.len(), 2);
    assert_eq!(
        navs[0].navigation,
        FrameNavigation::Post {
            url: "https://example.test/u".to_owned(),
            replace: false,
            content_type: "application/x-www-form-urlencoded".to_owned(),
            body: dom::BodyData::from_bytes(b"k=%1B%24B%24%22%1B%28B".as_slice().into()),
        }
    );
    assert_eq!(
        navs[1].navigation,
        FrameNavigation::Post {
            url: "https://example.test/page.html#frag".to_owned(),
            replace: false,
            content_type: "text/plain".to_owned(),
            body: dom::BodyData::from_bytes(b"x=a b\r\n".as_slice().into()),
        }
    );
    let opens = client.take_opens();
    assert_eq!(opens.len(), 1);
    assert_eq!(opens[0].url, "https://example.test/up");
    assert!(opens[0].noopener);
    assert!(opens[0].form_submission);
    let (ct, body) = opens[0].post_data.as_ref().expect("multipart post_data");
    let boundary = ct
        .strip_prefix("multipart/form-data; boundary=")
        .expect("multipart boundary header");
    assert!(boundary.starts_with("----WebKitFormBoundary"));
    let body_str = std::str::from_utf8(body).expect("utf8 multipart");
    assert!(body_str.contains(&format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"n\"\r\n\r\nv\r\n--{boundary}--\r\n"
    )));

    // 4. Present empty `formaction=""` overrides `<form action="...">` and resolves
    // to the document URL (HTML §4.10.21.4 & §4.10.21.6).
    eval_on(
        &mut engine,
        "document.body.innerHTML =
           '<form id=ea method=get action=\"/other\"><button id=eb formaction=\"\">go</button></form>';
         document.getElementById('ea').requestSubmit(document.getElementById('eb')); 0",
    );
    engine.run_all_due_tasks();
    let navs = client.take_navs();
    assert_eq!(navs.len(), 1);
    assert_eq!(
        navs[0].navigation,
        FrameNavigation::To {
            url: "https://example.test/page.html?".to_owned(),
            replace: false,
            form_submission: true,
        }
    );
}
