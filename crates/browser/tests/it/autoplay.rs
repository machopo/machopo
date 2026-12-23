//! When a page may play before the user has acted on it: what they did in the
//! frames around it, and in the pages before it, whichever renderers those are
//! in.

use net::test_server::{Route, TestServer};
use protocol::input::{InputEvent, Modifiers, MouseButton};

use crate::navigation::server;
use crate::renderer_process::as_a_process;
use crate::site_per_process::{OopifTab, in_process_launcher};

/// Whether an element may play, asked as script asks: `play()` leaves it
/// paused if not.
const PLAYS: &str = r"
const plays = () => {
  const audio = new Audio('/none.wav');
  audio.play().catch(() => {});
  return !audio.paused;
};";

/// A page titled by its host and whether it may play, once loaded and at each
/// press on it.
fn page(rest: &str) -> Route {
    Route::ok(
        "text/html",
        format!(
            "<!DOCTYPE html><style>html {{ height: 100% }}</style><script>{PLAYS}
const say = () => document.title = location.hostname + location.pathname + ' ' + plays();
say();
addEventListener('mouseup', say);
</script>{rest}"
        ),
    )
}

fn until(tab: &mut OopifTab, title: &str) {
    tab.wait_for(|tab| tab.contents.title() == title);
    assert!(!tab.contents.is_crashed());
}

fn click(tab: &mut OopifTab, x: f32, y: f32) {
    for event in [
        InputEvent::mouse_down(x, y, MouseButton::Left, Modifiers::NONE),
        InputEvent::mouse_up(x, y, MouseButton::Left, Modifiers::NONE),
    ] {
        tab.contents.forward_input_event(event);
    }
}

fn goes_to(tab: &mut OopifTab, server: &TestServer, host: &str, path: &str) {
    let url = server.url_for_host(host, path);
    tab.eval_main(&format!("location.href = '{url}'; 0"));
}

/// The user's acting on a page counts for the next, as long as pages of its
/// site take the tab there; an address the user gives begins anew.
#[test]
fn acting_on_a_page_counts_for_the_next_of_its_site() {
    let server = server(&[("/1", page("")), ("/2", page("")), ("/3", page(""))]);
    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(server.url_for_host("a.test", "/1"));
    until(&mut tab, "a.test/1 false");
    goes_to(&mut tab, &server, "a.test", "/2");
    until(&mut tab, "a.test/2 false");
    click(&mut tab, 10.0, 10.0);
    until(&mut tab, "a.test/2 true");

    // Twice over, though no one acts on the page between.
    goes_to(&mut tab, &server, "www.a.test", "/3");
    until(&mut tab, "www.a.test/3 true");
    goes_to(&mut tab, &server, "a.test", "/1");
    until(&mut tab, "a.test/1 true");

    tab.navigate(server.url_for_host("a.test", "/2"));
    until(&mut tab, "a.test/2 false");
    click(&mut tab, 10.0, 10.0);
    until(&mut tab, "a.test/2 true");
    goes_to(&mut tab, &server, "b.test", "/3");
    until(&mut tab, "b.test/3 false");
    // Nor is it remembered for later.
    goes_to(&mut tab, &server, "a.test", "/1");
    until(&mut tab, "a.test/1 false");
    tab.shutdown();
}

/// A page of one site with two iframes of another's, of which the second may
/// play for what the user does around it, each titled in the page as it says
/// whether it plays.
fn with_iframes(launcher: browser::RendererLauncher) {
    let child = Route::ok(
        "text/html",
        format!(
            "<!DOCTYPE html><style>html {{ height: 100% }}</style><script>{PLAYS}
addEventListener('message', () => parent.postMessage(name + plays(), '*'));
</script>"
        ),
    );
    let server = server(&[("/child", child)]);
    let src = server.url_for_host("b.test", "/child");
    let top = crate::navigation::server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!DOCTYPE html><style>
body {{ margin: 0 }} iframe {{ display: block; border: 0; width: 200px; height: 100px }}
</style>
<iframe name=one src='{src}'></iframe><iframe name=two allow=autoplay src='{src}'></iframe>
<script>{PLAYS}
let said = [];
addEventListener('message', (event) => {{
  said.push(event.data);
  if (said.length == 2)
    document.title = [...said.sort(), plays(), ++asked].join();
}});
let asked = 0;
const ask = () => {{
  said = [];
  for (const frame of [frames[0], frames[1]])
    frame.postMessage('', '*');
}};
onload = ask;
</script>"
            ),
        ),
    )]);
    // What the page is asked by DevTools may overtake what it is sent as input:
    // it waits for the browser to have heard of that.
    let acted = |tab: &OopifTab, frame| tab.contents.frame_tree().ever_user_activated(frame);
    let mut tab = OopifTab::start(launcher);
    tab.navigate(top.url_for_host("a.test", "/"));
    until(&mut tab, "onefalse,twofalse,false,1");
    // Beside the iframes.
    click(&mut tab, 400.0, 50.0);
    let root = tab.contents.frame_tree().root();
    tab.wait_for(|tab| acted(tab, root));
    tab.eval_main("ask(); 0");
    until(&mut tab, "onefalse,twotrue,true,2");
    // One that comes after, in a renderer that is told as it starts.
    let later = server.url_for_host("c.test", "/child");
    tab.eval_main(&format!(
        "const later = document.createElement('iframe');
         [later.name, later.allow, later.src] = ['one', 'autoplay', '{later}'];
         later.onload = ask;
         document.querySelector('iframe').replaceWith(later); 0"
    ));
    until(&mut tab, "onetrue,twotrue,true,3");
    // In the first, which reaches the second no other way.
    tab.navigate(top.url_for_host("a.test", "/"));
    until(&mut tab, "onefalse,twofalse,false,1");
    let tree = tab.contents.frame_tree();
    let [one, two] = <[_; 2]>::try_from(tree.children(tree.root())).expect("two iframes");
    assert!(!acted(&tab, one));
    tab.eval_main("document.querySelector('iframe').focus(); 0");
    tab.wait_for(|tab| tab.contents.focused_frame() == one);
    for event in crate::storage_access::key_char("a") {
        tab.contents.forward_input_event(event);
    }
    tab.wait_for(|tab| acted(tab, one));
    assert!(!acted(&tab, two));
    tab.eval_main("ask(); 0");
    until(&mut tab, "onetrue,twotrue,true,2");
    tab.shutdown();
}

#[test]
fn acting_around_an_iframe_in_process() {
    with_iframes(in_process_launcher());
}

#[test]
fn acting_around_an_iframe_multi_process() {
    with_iframes(as_a_process());
}

/// In a page, a page of its origin in one of another's: what the user does in
/// the first activates it too, though not the one between.
#[test]
fn acting_on_a_page_reaches_those_of_its_origin_below() {
    const TELLS: &str = "onmessage = () =>
  top.postMessage(name + navigator.userActivation.hasBeenActive, '*');";
    let top = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<!DOCTYPE html><style>body { margin: 0 }</style><script>
let said = [];
const ask = (n) => {
  said = [n];
  for (const frame of [frames[0], frames[0][0]]) frame.postMessage('', '*');
};
onmessage = (event) => {
  said.push(event.data);
  if (said.length == 3) document.title = said.sort().join();
};
</script>",
            ),
        ),
        (
            "/inner",
            Route::ok(
                "text/html",
                format!("<!DOCTYPE html><script>{TELLS}</script>"),
            ),
        ),
    ]);
    let inner = top.url_for_host("a.test", "/inner");
    let middle = crate::navigation::server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!DOCTYPE html><iframe name=inner src='{inner}'></iframe><script>{TELLS}</script>"
            ),
        ),
    )]);
    let middle = middle.url_for_host("b.test", "/");
    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(top.url_for_host("a.test", "/"));
    tab.wait_for(|tab| tab.contents.last_committed_url() == Some(&top.url_for_host("a.test", "/")));
    tab.eval_main(&format!(
        "const middle = document.createElement('iframe');
         [middle.name, middle.src] = ['middle', '{middle}'];
         middle.onload = () => ask(1);
         document.documentElement.append(middle); 0"
    ));
    until(&mut tab, "1,innerfalse,middlefalse");
    click(&mut tab, 600.0, 400.0);
    let tree = tab.contents.frame_tree();
    let (root, inner) = (tree.root(), tree.children(tree.children(tree.root())[0])[0]);
    assert_eq!(tree.renderer_id(inner), tree.renderer_id(root));
    assert_ne!(tree.local_token(inner), tree.local_token(root));
    tab.wait_for(|tab| tab.contents.frame_tree().ever_user_activated(root));
    assert!(tab.contents.frame_tree().ever_user_activated(inner));
    tab.eval_main("ask(2); 0");
    until(&mut tab, "2,innertrue,middlefalse");
    tab.shutdown();
}

/// An iframe that its page's renderer has too goes on as a tab does: to where
/// it is taken itself.
#[test]
fn acting_on_an_iframe_counts_for_its_next_page() {
    let child = || {
        Route::ok(
            "text/html",
            format!(
                "<!DOCTYPE html><script>{PLAYS}
const say = () => parent.postMessage(location.pathname + ' ' + plays(), '*');
onload = say;
onkeydown = say;
onmessage = (event) => location.href = event.data;
</script>"
            ),
        )
    };
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<!DOCTYPE html><iframe></iframe><script>
onmessage = (event) => document.title = event.data;
document.querySelector('iframe').src = `http://www.a.test:${location.port}/1`;
</script>",
            ),
        ),
        ("/1", child()),
        ("/2", child()),
        ("/3", child()),
    ]);
    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(server.url_for_host("a.test", "/"));
    until(&mut tab, "/1 false");
    let tree = tab.contents.frame_tree();
    let child = tree.children(tree.root())[0];
    assert_eq!(tree.renderer_id(child), tree.renderer_id(tree.root()));
    tab.eval_main("frames[0].postMessage('/2', '*'); 0");
    until(&mut tab, "/2 false");
    tab.eval_main("document.querySelector('iframe').focus(); 0");
    tab.wait_for(|tab| tab.contents.focused_frame() == child);
    for event in crate::storage_access::key_char("a") {
        tab.contents.forward_input_event(event);
    }
    until(&mut tab, "/2 true");
    tab.eval_main("frames[0].postMessage('/3', '*'); 0");
    until(&mut tab, "/3 true");
    tab.shutdown();
}

/// A page of another site's iframe takes the tab to its own site, as the user
/// acts there: it is the iframe's page they acted on.
#[test]
fn acting_on_an_iframe_that_takes_the_tab_on() {
    for (then, expected) in [("a.test", "a.test/1 true"), ("c.test", "c.test/1 false")] {
        let server = server(&[("/1", page(""))]);
        let to = server.url_for_host(then, "/1");
        let child = Route::ok(
            "text/html",
            format!("<!DOCTYPE html><script>onkeydown = () => top.location = '{to}'</script>"),
        );
        let children = crate::navigation::server(&[("/child", child)]);
        let src = children.url_for_host("www.a.test", "/child");
        let top = crate::navigation::server(&[("/", page(&format!("<iframe src='{src}'>")))]);
        let mut tab = OopifTab::start(in_process_launcher());
        tab.navigate(top.url_for_host("b.test", "/"));
        tab.wait_for(|tab| {
            let tree = tab.contents.frame_tree();
            let children = tree.children(tree.root());
            children
                .first()
                .is_some_and(|&child| tree.url(child) == Some(&src))
        });
        let tree = tab.contents.frame_tree();
        let child = tree.children(tree.root())[0];
        tab.eval_main("document.querySelector('iframe').focus(); 0");
        tab.wait_for(|tab| tab.contents.focused_frame() == child);
        for event in crate::storage_access::key_char("a") {
            tab.contents.forward_input_event(event);
        }
        until(&mut tab, expected);
        tab.shutdown();
    }
}
