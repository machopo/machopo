//! Text tracks from script: `HTMLTrackElement`, `addTextTrack()`, `TextTrack`,
//! `TextTrackList`, `TextTrackCueList` and `TrackEvent`; which tracks are used by themselves,
//! and what comes of a `<track>` whose file is wanted. There is nothing in any track.

use crate::history::Page;

const HELPERS: &str = "
    var log = [];
    // A `<video>` that isn't in the document, whose list's events are logged.
    function video(markup = '') {
      const video = document.createElement('video');
      watch(video.textTracks);
      video.innerHTML = markup;
      return video;
    }
    function watch(list) {
      for (const type of ['addtrack', 'removetrack', 'change']) {
        list.addEventListener(type, e => log.push(type + (e.track ? ' ' + name(e.track) : '')));
      }
    }
    function name(track) { return track.label || track.id || track.kind; }
    function modes(video) { return Array.from(video.textTracks, track => track.mode).join(); }
    // Its `<track>`, whose events are logged.
    function track(attributes = {}) {
      const track = document.createElement('track');
      for (const name in attributes) track.setAttribute(name, attributes[name]);
      track.onerror = () => log.push('error ' + name_of(track));
      track.onload = () => log.push('load ' + name_of(track));
      return track;
    }
    function name_of(track) { return track.label + ' ' + track.readyState; }";

fn page() -> Page {
    let mut page = Page::new("https://example.test/dir/page.html");
    page.exec(HELPERS);
    page
}

fn log(page: &mut Page) -> String {
    page.engine.run_all_due_tasks();
    page.value("log.splice(0).join()")
}

fn check(page: &mut Page, checks: &[(&str, &str)]) {
    for (expression, expected) in checks {
        assert_eq!(page.value(expression), *expected, "{expression}");
    }
}

#[test]
fn the_interfaces() {
    let mut page = page();
    page.exec("var t = document.createElement('track'), v = video()");
    check(
        &mut page,
        &[
            ("t", "[object HTMLTrackElement]"),
            ("t.track", "[object TextTrack]"),
            ("v.textTracks", "[object TextTrackList]"),
            (
                "[TextTrack, TextTrackList].every(one => Object.getPrototypeOf(one) === EventTarget)",
                "true",
            ),
            (
                "[t.track === t.track, v.textTracks === v.textTracks]",
                "true,true",
            ),
            (
                "[HTMLTrackElement.NONE, t.LOADING, t.LOADED, t.ERROR]",
                "0,1,2,3",
            ),
            (
                "[TextTrack, TextTrackList, TextTrackCueList, HTMLTrackElement].map(one => { try { new one } catch (e) { return e.name } })",
                "TypeError,TypeError,TypeError,TypeError",
            ),
            // What a player asks for to know whether cues would be shown.
            (
                "[typeof VTTCue, typeof TextTrackCue, 'addCue' in t.track]",
                "undefined,undefined,false",
            ),
            (
                "Object.getOwnPropertyDescriptor(window, 'TextTrack').enumerable",
                "false",
            ),
            (
                "v.textTracks = 1, t.track = 1, [v.textTracks, t.track]",
                "[object TextTrackList],[object TextTrack]",
            ),
            (
                "Object.getOwnPropertyDescriptor(TextTrackList.prototype, 'length').get.call(t.track)",
                "!TypeError",
            ),
            (
                "Object.getOwnPropertyDescriptor(TextTrack.prototype, 'mode').get.call(v.textTracks)",
                "!TypeError",
            ),
        ],
    );
}

#[test]
fn a_track_element_reflects_its_attributes() {
    let mut page = page();
    page.exec("var t = document.createElement('track')");
    check(
        &mut page,
        &[
            (
                "[t.kind, t.src, t.srclang, t.label, t.default, t.readyState]",
                "subtitles,,,,false,0",
            ),
            ("t.setAttribute('kind', 'CapTions'), t.kind", "captions"),
            ("t.setAttribute('kind', 'captions '), t.kind", "metadata"),
            ("t.setAttribute('kind', ''), t.kind", "metadata"),
            (
                "t.kind = 'Chapters', [t.getAttribute('kind'), t.kind]",
                "Chapters,chapters",
            ),
            (
                "t.src = 'a.vtt', [t.getAttribute('src'), t.src]",
                "a.vtt,https://example.test/dir/a.vtt",
            ),
            (
                "t.srclang = 'nan', t.label = 'L', t.default = true, t.outerHTML",
                "<track kind=\"Chapters\" src=\"a.vtt\" srclang=\"nan\" label=\"L\" default=\"\">",
            ),
            // Its track is what they say at the time.
            (
                "[t.track.kind, t.track.label, t.track.language, `(${t.track.id})`]",
                "chapters,L,nan,()",
            ),
            (
                "t.id = 'i', t.label = 'M', t.srclang = 'yue', t.removeAttribute('kind'), [t.track.kind, t.track.label, t.track.language, t.track.id]",
                "subtitles,M,yue,i",
            ),
            ("`(${t.track.inBandMetadataTrackDispatchType})`", "()"),
        ],
    );
}

#[test]
fn a_track_of_scripts() {
    let mut page = page();
    page.exec("var v = video()");
    check(
        &mut page,
        &[
            ("v.addTextTrack()", "!TypeError"),
            ("v.addTextTrack('Subtitles')", "!TypeError"),
            ("v.addTextTrack('')", "!TypeError"),
            ("v.textTracks.length", "0"),
            (
                "['subtitles', 'captions', 'descriptions', 'chapters', 'metadata'].map(kind => v.addTextTrack(kind).kind)",
                "subtitles,captions,descriptions,chapters,metadata",
            ),
            (
                "(t => [t.mode, `(${t.label})(${t.language})(${t.id})`])(v.addTextTrack('captions', undefined, undefined))",
                "hidden,()()()",
            ),
            (
                "(t => [t.label, t.language, t === v.textTracks[6]])(v.addTextTrack('captions', 'L', 'nan'))",
                "L,nan,true",
            ),
        ],
    );
    assert_eq!(
        log(&mut page),
        "addtrack subtitles,addtrack captions,addtrack descriptions,addtrack chapters,\
         addtrack metadata,addtrack captions,addtrack L",
        "they are hidden from the start: nothing changed"
    );
    page.exec(
        "try { v.addTextTrack('x') } catch (e) { log.push(e.message) }
         v.textTracks.addEventListener('addtrack', e => {
           log.push(e.constructor.name, e.isTrusted, e.bubbles, e.cancelable, e.target === v.textTracks);
         });
         v.addTextTrack('captions', 'M');",
    );
    assert_eq!(
        log(&mut page),
        "Failed to execute 'addTextTrack' on 'HTMLMediaElement': The provided value 'x' is not a \
         valid enum value of type TextTrackKind.,addtrack M,TrackEvent,true,false,false,true"
    );
}

#[test]
fn the_list_is_in_tree_order_and_then_scripts() {
    let mut page = page();
    page.exec(
        "var v = video(), list = v.textTracks;
         v.addTextTrack('captions', 'x');
         var a = track({ label: 'a' }), b = track({ label: 'b', id: 'i' }), c = track({ label: 'c', id: 'i' });
         function all() { return Array.from(list, name); }
         v.append(b, document.createElement('source'), c);
         v.addTextTrack('captions', 'y');
         v.prepend(a);",
    );
    check(
        &mut page,
        &[
            ("[...all(), list.length]", "a,b,c,x,y,5"),
            ("[list[0] === a.track, list[4].label, list[5]]", "true,y,"),
            ("[...list].length", "5"),
            ("Object.keys(list)", "0,1,2,3,4"),
            ("list.getTrackById('i').label", "b"),
            (
                "[list.getTrackById('j'), list.getTrackById('')?.label]",
                ",a",
            ),
            ("list.getTrackById()", "!TypeError"),
        ],
    );
    assert_eq!(
        log(&mut page),
        "addtrack x,addtrack b,addtrack c,addtrack y,addtrack a"
    );
    // Only a child is in it, and only while it is.
    page.exec("var div = document.createElement('div'); v.append(div); div.append(a); b.remove()");
    assert_eq!(page.value("all()"), "c,x,y");
    assert_eq!(log(&mut page), "removetrack a,removetrack b");
    page.exec("v.innerHTML = ''");
    assert_eq!(page.value("all()"), "x,y");
    assert_eq!(log(&mut page), "removetrack c");
    // Each media element has its own.
    page.exec(
        "var w = document.createElement('audio'); watch(w.textTracks); w.append(b); v.append(b)",
    );
    assert_eq!(page.value("[w.textTracks.length, all()]"), "0,b,x,y");
    assert_eq!(log(&mut page), "addtrack b,removetrack b,addtrack b");
}

#[test]
fn a_mode_and_its_change() {
    let mut page = page();
    page.exec("var v = video(), t = v.addTextTrack('captions'), u = v.addTextTrack('captions')");
    log(&mut page);
    check(
        &mut page,
        &[
            (
                "t.mode = 'shown', t.mode = 'Showing', t.mode = '', t.mode",
                "hidden",
            ),
            ("t.mode = 'hidden'", "hidden"),
        ],
    );
    assert_eq!(log(&mut page), "", "it is as it was");
    page.exec(
        "v.textTracks.addEventListener('change', e => log.push(e.constructor.name, e.isTrusted, e.bubbles));
         t.mode = 'showing'; u.mode = 'showing'; t.mode = 'disabled'; log.push('not yet')",
    );
    assert_eq!(
        log(&mut page),
        "not yet,change,Event,true,false",
        "once for all that changed before it"
    );
    page.exec("t.mode = 'hidden'");
    assert_eq!(log(&mut page), "change,Event,true,false", "and once more");
    // What changes once that is told is told in its turn, after what came before it.
    page.exec(
        "v.textTracks.addEventListener('change', () => { u.mode = 'hidden' }, { once: true });
         t.mode = 'showing'; u.mode = 'disabled'; v.addTextTrack('captions', 'a')",
    );
    assert_eq!(
        log(&mut page),
        "change,Event,true,false,addtrack a,change,Event,true,false"
    );
    // One in no list has nobody to tell: a media element's children are in one, no others.
    page.exec(
        "var alone = track({ src: 'a.vtt' }), div = document.createElement('div');
         alone.track.mode = 'showing'; div.append(alone); alone.track.mode = 'hidden'",
    );
    assert_eq!(page.value("alone.track.mode"), "hidden");
    assert_eq!(log(&mut page), "");
}

#[test]
fn there_is_no_cue_in_it() {
    let mut page = page();
    page.exec("var t = video().addTextTrack('captions')");
    check(
        &mut page,
        &[
            ("t.cues", "[object TextTrackCueList]"),
            (
                "[t.cues === t.cues, t.activeCues === t.activeCues, t.cues === t.activeCues]",
                "true,true,false",
            ),
            (
                "[t.cues.length, t.cues[0], t.cues.getCueById('a'), t.cues.getCueById(''), [...t.cues].length]",
                "0,,,,0",
            ),
            ("t.cues.getCueById()", "!TypeError"),
            (
                "(cues => (t.mode = 'disabled', [t.cues, t.activeCues, t.mode = 'showing', t.cues === cues]))(t.cues)",
                ",,showing,true",
            ),
        ],
    );
}

#[test]
fn the_file_of_one_that_is_used_fails() {
    let mut page = page();
    page.exec("var v = video(), t = track({ label: 'a', src: 'a.vtt' }); v.append(t)");
    assert_eq!(log(&mut page), "addtrack a");
    assert_eq!(page.value("t.readyState"), "0", "nobody wants it");
    page.exec("t.track.mode = 'hidden'; log.push(name_of(t))");
    assert_eq!(
        log(&mut page),
        "a 0,change,error a 3",
        "in a task, by when it says so"
    );
    page.exec("t.track.mode = 'showing'; t.track.mode = 'disabled'; t.track.mode = 'showing'");
    assert_eq!(log(&mut page), "change", "it is known already");
    page.exec("t.src = 'a.vtt'");
    assert_eq!(log(&mut page), "", "the same one");
    page.exec("t.src = 'b.vtt'; t.src = 'c.vtt'");
    assert_eq!(log(&mut page), "error a 3", "another, told of once");
    page.exec(
        "t.addEventListener('error', () => { t.src = 'd.vtt' }, { once: true });
         t.src = 'b.vtt'; t.src = 'c.vtt'; v.addTextTrack('captions', 'x')",
    );
    assert_eq!(
        log(&mut page),
        "error a 3,addtrack x,error a 3",
        "and another in its turn"
    );
    page.exec("t.removeAttribute('src')");
    assert_eq!(log(&mut page), "error a 3", "none");
    page.exec("t.label = 'b'; t.label = 'a'; t.kind = 'captions'; t.srclang = 'nan'");
    assert_eq!(log(&mut page), "", "nothing of where it is");
    page.exec("t.track.mode = 'disabled'; t.src = 'd.vtt'");
    assert_eq!(log(&mut page), "change");
    page.exec("t.track.mode = 'hidden'");
    assert_eq!(
        log(&mut page),
        "change,error a 3",
        "the new one, once it is used"
    );
    // Its event is one of an element: not a `TrackEvent`, and it goes no further.
    page.exec(
        "v.addEventListener('error', () => log.push('bubbled'));
         t.addEventListener('error', e => log.push(e.constructor.name, e.isTrusted, e.bubbles));
         t.src = 'e.vtt'",
    );
    assert_eq!(log(&mut page), "error a 3,Event,true,false");
    // One in no media element is wanted by nobody till it is in one.
    page.exec("var u = track({ label: 'b', src: 'b.vtt' }); u.track.mode = 'hidden'");
    assert_eq!(log(&mut page), "");
    page.exec("v.append(u)");
    assert_eq!(log(&mut page), "addtrack b,error b 3");
}

#[test]
fn what_is_used_by_itself() {
    for (tracks, expected) in [
        // The first default one of the subtitles and captions, of the descriptions and of
        // the chapters, and all of the metadata's.
        (
            "subtitles subtitles+ captions+",
            "disabled,showing,disabled",
        ),
        ("captions+ subtitles+", "showing,disabled"),
        (
            "descriptions+ captions+ descriptions+",
            "showing,showing,disabled",
        ),
        ("chapters chapters+ chapters+", "disabled,showing,disabled"),
        ("metadata+ metadata metadata+", "hidden,disabled,hidden"),
        ("subtitles captions", "disabled,disabled"),
    ] {
        let mut page = page();
        page.exec(&format!(
            "var v = video('{tracks}'.split(' ').map(kind =>
               `<track kind=${{kind.replace('+', kind.endsWith('+') ? ' default' : '')}}>`).join(''));
             log = [];"
        ));
        assert_eq!(
            page.value("new Set(modes(v).split(',')).size"),
            "1",
            "not before a task: {tracks}"
        );
        page.engine.run_all_due_tasks();
        assert_eq!(page.value("modes(v)"), expected, "{tracks}");
        let changes = page.value("log.filter(one => one === 'change').length");
        let expected = u32::from(expected.contains("ing") || expected.contains("hidden"));
        assert_eq!(changes, expected.to_string(), "{tracks}");
    }
}

#[test]
fn each_is_chosen_no_more_than_once() {
    let mut page = page();
    // What script says of one before is what counts.
    page.exec(
        "var v = video('<track label=a default><track label=b default>');
         v.textTracks[0].mode = 'hidden'",
    );
    page.engine.run_all_due_tasks();
    assert_eq!(page.value("modes(v)"), "hidden,showing");
    // One that comes later changes nothing of those that were there.
    page.exec("v.textTracks[1].mode = 'disabled'; v.append(track({ label: 'c' }))");
    page.engine.run_all_due_tasks();
    assert_eq!(page.value("modes(v)"), "hidden,disabled,disabled");
    // It may be chosen itself, unless another is shown.
    page.exec("v.append(track({ label: 'd', default: '' }))");
    page.engine.run_all_due_tasks();
    assert_eq!(page.value("modes(v)"), "hidden,disabled,disabled,showing");
    page.exec("v.append(track({ label: 'e', default: '' }))");
    page.engine.run_all_due_tasks();
    assert_eq!(
        page.value("modes(v)"),
        "hidden,disabled,disabled,showing,disabled"
    );
    // One that was taken out and is back is as good as new.
    page.exec("var b = v.children[1]; v.children[4].remove(); v.children[3].remove(); b.remove(); v.append(b)");
    page.engine.run_all_due_tasks();
    assert_eq!(
        page.value("[modes(v), v.textTracks[2].label]"),
        "hidden,disabled,showing,b"
    );
}

#[test]
fn one_that_script_shows_counts_for_what_is_chosen() {
    let mut page = page();
    page.exec(
        "var v = video(); v.addTextTrack('subtitles').mode = 'showing';
         v.append(track({ kind: 'captions', default: '' }), track({ kind: 'chapters', default: '' }))",
    );
    page.engine.run_all_due_tasks();
    assert_eq!(page.value("modes(v)"), "disabled,showing,showing");
}

#[test]
fn a_document_without_a_window_does_nothing_till_it_has_one() {
    for make in [
        "document.implementation.createHTMLDocument('').createElement('div')",
        "document.createElement('template').content",
    ] {
        let mut page = page();
        page.exec(&format!(
            "var root = {make};
             var v = root.ownerDocument.createElement('video');
             watch(v.textTracks);
             var t = root.ownerDocument.createElement('track');
             t.label = 'a'; t.default = true;
             t.onerror = () => log.push('error ' + t.readyState);
             root.append(v); v.append(t);
             v.addTextTrack('captions', 'x').mode = 'disabled';"
        ));
        assert_eq!(log(&mut page), "", "{make}");
        assert_eq!(
            page.value("[modes(v), t.readyState]"),
            "disabled,disabled,0"
        );
        page.exec("document.body.append(v)");
        assert_eq!(log(&mut page), "change,error 3", "{make}");
        assert_eq!(page.value("modes(v)"), "showing,disabled", "{make}");
    }
    // Nobody asked for its list.
    let mut page = page();
    page.exec(
        "var other = document.implementation.createHTMLDocument('');
         var v = other.createElement('video'), t = other.createElement('track');
         t.default = true; v.append(t); document.body.append(v)",
    );
    log(&mut page);
    assert_eq!(page.value("modes(v)"), "showing");
    // It was in use already.
    page.exec(
        "var other = document.implementation.createHTMLDocument('');
         var v = other.createElement('video'), t = other.createElement('track');
         t.onerror = () => log.push('error');
         t.track.mode = 'hidden'; v.append(t);",
    );
    assert_eq!(log(&mut page), "");
    page.exec("document.body.append(v)");
    assert_eq!(log(&mut page), "error");
    // It leaves before it is told, and is back.
    page.exec(
        "watch(v.textTracks); t.src = 'b.vtt'; v.addTextTrack('captions').mode = 'showing';
         other.adoptNode(v); document.adoptNode(v)",
    );
    assert_eq!(
        log(&mut page),
        "error,addtrack captions,change",
        "once each"
    );
}

#[test]
fn a_copy_has_a_track_of_its_own() {
    let mut page = page();
    page.exec("var v = video('<track label=a src=a.vtt default>'); v.addTextTrack('captions');");
    log(&mut page);
    page.exec("var w = v.cloneNode(true); watch(w.textTracks); var t = w.firstChild;");
    check(
        &mut page,
        &[
            (
                "[v.firstChild.readyState, t.readyState, modes(w)]",
                "3,0,disabled",
            ),
            (
                "[t.track === v.firstChild.track, t.track === w.textTracks[0]]",
                "false,true",
            ),
        ],
    );
    assert_eq!(log(&mut page), "addtrack a,change");
    assert_eq!(page.value("[t.readyState, modes(w)]"), "3,showing");
}

#[test]
fn the_handlers() {
    let mut page = page();
    page.exec(
        "var v = document.createElement('video'), list = v.textTracks;
         for (const type of ['addtrack', 'removetrack', 'change'])
           list['on' + type] = function (e) { log.push(type, this === list, name(e.track || {})) };
         var t = v.addTextTrack('captions', 'a'); t.mode = 'showing';
         t.oncuechange = function (e) { log.push(e.type, this === t) };
         t.dispatchEvent(new Event('cuechange'));
         var u = track({ label: 'b' }); v.append(u); u.remove();",
    );
    assert_eq!(
        log(&mut page),
        "cuechange,true,addtrack,true,a,change,true,,addtrack,true,b,removetrack,true,b"
    );
    assert_eq!(
        page.value("[t.oncuechange = 1, t.oncuechange, list.onchange = null, list.onchange]"),
        "1,,,"
    );
}

#[test]
fn a_track_event_of_scripts() {
    let mut page = page();
    page.exec("var t = video().addTextTrack('captions')");
    check(
        &mut page,
        &[
            ("new TrackEvent()", "!TypeError"),
            (
                "(e => [e.type, e.track, e.bubbles, e.cancelable, e.composed, e.isTrusted])(new TrackEvent('a'))",
                "a,,false,false,false,false",
            ),
            (
                "(e => [e.track === t, e.bubbles, e.cancelable, e.composed])(new TrackEvent('a', { track: t, bubbles: true, cancelable: true, composed: true }))",
                "true,true,true,true",
            ),
            (
                "(e => [e.bubbles, e.cancelable, e.composed])(new TrackEvent('a', { cancelable: true }))",
                "false,true,false",
            ),
            (
                "(e => [e.bubbles, e.cancelable, e.composed])(new TrackEvent('a', { composed: true }))",
                "false,false,true",
            ),
            ("new TrackEvent('a', { track: null }).track", "null"),
            ("new TrackEvent('a', { track: undefined }).track", "null"),
            ("new TrackEvent('a', { track: {} })", "!TypeError"),
            (
                "new TrackEvent('a', { track: video().textTracks })",
                "!TypeError",
            ),
            (
                "new TrackEvent('a', { track: document.createElement('track') })",
                "!TypeError",
            ),
            (
                "[new TrackEvent('a') instanceof Event, 'track' in new Event('a')]",
                "true,false",
            ),
        ],
    );
}

/// Script keeps none of them: the elements do.
#[test]
fn what_script_put_on_them_stays() {
    let mut page = page();
    page.exec(
        "var v = video('<track label=a>');
         v.textTracks.mine = 1; v.firstChild.track.mine = 2;
         v.addTextTrack('captions').mine = 3;
         v.textTracks[1].cues.mine = 4;",
    );
    log(&mut page);
    page.exec("gc()");
    assert_eq!(
        page.value("[v.textTracks.mine, v.textTracks[0].mine, v.textTracks[1].mine, v.textTracks[1].cues.mine]"),
        "1,2,3,4"
    );
    // And one of them keeps its media element, whose list it is in.
    page.exec("var t = v.textTracks[1]; v = null; t.mode = 'showing'");
    page.exec("gc()");
    assert_eq!(log(&mut page), "change");
}
