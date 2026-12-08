//! `FormData`, `FormDataEvent`, HTML entry-list construction, GC survival of
//! `File` entries, and Fetch `Body` (`Request`/`Response`) `FormData` support.

use crate::history::Page;

#[test]
fn constructor_and_overloads() {
    let mut page = Page::new("https://example.test/");
    assert_eq!(
        page.eval(
            "var r = [FormData.length, FormData.prototype.append.length, FormData.prototype.set.length, FormDataEvent.length];
             var err = fn => { try { fn(); return 'ok'; } catch (e) { return e.name; } };
             r.push(
               err(() => FormData()),
               err(() => new FormData(null)),
               err(() => new FormData('str')),
               err(() => new FormData(document.createElement('div'))),
               err(() => new FormData(undefined, 'bad')),
               [...new FormData()].length,
               [...new FormData(undefined)].length,
               [...new FormData(undefined, undefined)].length,
               [...new FormData(undefined, null)].length,
             );
             var fd = new FormData();
             r.push(
               err(() => fd.append('a', 'b', 'c')),
               err(() => fd.append('a', 'b', undefined)),
               err(() => fd.set('a', 'b', 'c')),
             );
             fd.append('k\\n1', 'v\\r1');
             fd.set('k\\n2', 'v\\n2');
             r.push(JSON.stringify([...fd]));
             r.join('|')"
        ),
        r#"0|2|2|2|TypeError|TypeError|TypeError|TypeError|TypeError|0|0|0|0|TypeError|TypeError|TypeError|[["k\n1","v\r1"],["k\n2","v\n2"]]"#
    );
}

#[test]
fn file_identity_and_gc_survival() {
    let mut page = Page::new("https://example.test/");
    assert_eq!(
        page.eval(
            "var fd = new FormData();
             var blob = new Blob(['abc'], { type: 'text/plain' });
             fd.append('b1', blob);
             fd.append('b2', blob, undefined);
             fd.append('b3', blob, 'custom.txt');
             var b1 = fd.get('b1');
             var b2 = fd.get('b2');
             var b3 = fd.get('b3');
             var orig = new File(['xyz'], 'orig.txt', { type: 'text/csv', lastModified: 424242 });
             orig.tag = 'kept';
             fd.append('f1', orig);
             fd.append('f2', orig, 'renamed.txt');
             var f1 = fd.get('f1');
             var f2 = fd.get('f2');
             var sameAcrossApis = b1 === fd.get('b1') && b1 === fd.getAll('b1')[0] && b1 === [...fd][0][1];
             var r = [
               b1 instanceof File, b1.name, b1.type, Math.abs(b1.lastModified - Date.now()) < 10000,
               b2 instanceof File, b2.name,
               b3.name, b3.type,
               f1 === orig, f1.tag,
               f2 !== orig, f2.name, f2.type, f2.lastModified,
               sameAcrossApis,
             ];
             // Drop direct JS references and verify GC keeps `FormData`'s File entries alive.
             orig = null; f1 = null; b1 = null; b2 = null; b3 = null; f2 = null;
             gc();
             r.push(fd.get('f1').name, fd.get('f1').tag, fd.get('f2').name, fd.get('b3').size);
             r.join(',')"
        ),
        "true,blob,text/plain,true,true,blob,custom.txt,text/plain,true,kept,true,renamed.txt,text/csv,424242,true,orig.txt,kept,renamed.txt,3"
    );
}

#[test]
fn mutation_iteration_and_url_search_params() {
    let mut page = Page::new("https://example.test/");
    assert_eq!(
        page.eval(
            "var fd = new FormData();
             fd.append('a', '1');
             fd.append('b', '2');
             fd.append('a', '3');
             fd.append('c', '4');
             fd.set('a', '9');
             fd.set('d', '5');
             fd.delete('b');
             var seen = [];
             var ctx = { p: '>' };
             fd.forEach(function(v, k, self) { seen.push(this.p + k + '=' + v + ':' + (self === fd)); }, ctx);
             var usp = new URLSearchParams(fd);
             [
               fd.has('a'), fd.has('b'), fd.get('a'), String(fd.get('b')),
               fd.getAll('a').join('/'),
               fd[Symbol.iterator] === fd.entries,
               [...fd.keys()].join(','),
               [...fd.values()].join(','),
               seen.join(';'),
               usp.toString(),
             ].join('|')"
        ),
        "true|false|9|null|9|true|a,c,d|9,4,5|>a=9:true;>c=4:true;>d=5:true|a=9&c=4&d=5"
    );
}

#[test]
fn construct_entry_list_and_formdata_event() {
    let mut page = Page::new("https://example.test/");
    assert_eq!(
        page.eval(
            "var err = fn => { try { fn(); return 'ok'; } catch (e) { return e.name; } };
             var emptyFd = new FormData();
             var evtErrs = [
               err(() => FormDataEvent('x', { formData: emptyFd })),
               err(() => new FormDataEvent()),
               err(() => new FormDataEvent('x')),
               err(() => new FormDataEvent('x', null)),
               err(() => new FormDataEvent('x', undefined)),
               err(() => new FormDataEvent('x', { formData: null })),
               err(() => new FormDataEvent('x', { formData: undefined })),
               err(() => new FormDataEvent('x', { formData: 'bar' })),
             ];
             var customEvt = new FormDataEvent('bar', { formData: emptyFd, bubbles: true, cancelable: true, composed: true });

             document.body.innerHTML =
               '<button name=ext value=E form=f></button>' +
               '<form id=f accept-charset=windows-1252>' +
                 '<input name=txt value=hi dir=rtl dirname=txt.dir>' +
                 '<input type=hidden name=_CHARSET_ value=ignored>' +
                 '<input type=checkbox name=cb1 checked>' +
                 '<input type=checkbox name=cb2 value=yes checked>' +
                 '<input type=checkbox name=cb3 value=no>' +
                 '<input type=radio name=rad value=r1>' +
                 '<input type=radio name=rad value=r2 checked>' +
                 '<select name=sel multiple>' +
                   '<option value=o1 selected>1</option>' +
                   '<option value=o2 selected disabled>2</option>' +
                   '<optgroup disabled><option value=o3 selected>3</option></optgroup>' +
                   '<option selected>o4</option>' +
                 '</select>' +
                 '<textarea name=ta dir=ltr dirname=ta.dir>a\\nb</textarea>' +
                 '<input type=file name=up>' +
                 '<input name=dis value=x disabled>' +
                 '<fieldset disabled name=fs><input name=infs value=y></fieldset>' +
                 '<datalist><input name=indl value=z></datalist>' +
                 '<output name=out>o</output>' +
                 '<object name=obj></object>' +
                 '<input value=unnamed>' +
                 '<button type=submit name=sub value=S></button>' +
                 '<button type=button name=btn value=B></button>' +
                 '<input type=image name=img>' +
                 '<input type=image id=imgUnnamed>' +
               '</form>' +
               '<form id=other><button type=submit name=osub value=O></button></form>';

             var f = document.getElementById('f');
             var sub = f.querySelector('[name=sub]');
             var img = f.querySelector('[name=img]');
             var imgUnnamed = document.getElementById('imgUnnamed');
             var osub = document.querySelector('[name=osub]');
             var txt = f.querySelector('[name=txt]');

             var submitterErrs = [
               err(() => new FormData(f, txt)),
               err(() => new FormData(f, osub)),
             ];

             var captured = null;
             var reentrant = null;
             var flags = null;
             f.addEventListener('formdata', e => {
               captured = e.formData;
               flags = [e instanceof FormDataEvent, e.isTrusted, e.bubbles, e.cancelable, e.composed].join(',');
               reentrant = err(() => new FormData(f));
               e.formData.append('raw\\n', 'val\\r');
             });
             var fd = new FormData(f, sub);
             // Mutating `event.formData` after construction must not affect `fd`.
             captured.append('late', 'no');
             var fileSame = captured.get('up') === fd.get('up');
             var up = fd.get('up');
             var pairs = [...fd].map(([k, v]) => v instanceof File ? [k, 'FILE:' + v.name + ':' + v.type + ':' + v.size] : [k, v]);

             var imgPairs = [...new FormData(f, img)].filter(([k]) => k.startsWith('img.')).map(p => p.join('='));
             var unnamedImgPairs = [...new FormData(f, imgUnnamed)].filter(([k]) => k === 'x' || k === 'y').map(p => p.join('='));
             var extFirst = [...new FormData(f, document.querySelector('[name=ext]'))][0].join('=');

             // Control `name` with raw CR/LF stays unnormalized in `FormData`.
             var nlForm = document.createElement('form');
             var nlInput = document.createElement('input');
             nlInput.name = 'a\\rb\\n';
             nlInput.value = 'ok';
             nlForm.appendChild(nlInput);
             var nlName = JSON.stringify([...new FormData(nlForm)][0]);

             // Orphan tree still bubbles `formdata`, and throwing listener unlocks `constructing entry list`.
             var orphanParent = document.createElement('div');
             var orphanForm = document.createElement('form');
             orphanParent.appendChild(orphanForm);
             var orphanBubbled = false;
             orphanParent.addEventListener('formdata', () => { orphanBubbled = true; throw new Error('boom'); });
             new FormData(orphanForm);
             var recovered = [...new FormData(orphanForm)].length;

             [
               evtErrs.every(x => x === 'TypeError'),
               customEvt.formData === emptyFd,
               customEvt.bubbles && customEvt.cancelable && customEvt.composed,
               submitterErrs.join(','),
               flags,
               reentrant,
               captured !== fd,
               !fd.has('late'),
               fileSame,
               up instanceof File,
               JSON.stringify(pairs),
               imgPairs.join(','),
               unnamedImgPairs.join(','),
               extFirst,
               nlName,
               orphanBubbled,
               recovered,
             ].join('|')"
        ),
        r#"true|true|true|TypeError,NotFoundError|true,true,true,false,false|InvalidStateError|true|true|true|true|[["txt","hi"],["txt.dir","rtl"],["_CHARSET_","UTF-8"],["cb1","on"],["cb2","yes"],["rad","r2"],["sel","o1"],["sel","o4"],["ta","a\nb"],["ta.dir","ltr"],["up","FILE::application/octet-stream:0"],["sub","S"],["raw\n","val\r"]]|img.x=0,img.y=0|x=0,y=0|ext=E|["a\rb\n","ok"]|true|0"#
    );
}

#[test]
fn fetch_body_roundtrip_and_errors() {
    let mut page = Page::new("https://example.test/");
    page.eval(
        "var log = [];
         var fd = new FormData();
         fd.append('k', '\\uFEFFhello\\nworld');
         fd.append('f', new File(['bin'], 'dir\\\\a\"b.txt', { type: 'text/plain' }));
         var req = new Request('https://example.test/post', { method: 'POST', body: fd });
         var res = new Response(fd);
         // Mutating `fd` after construction must not affect eager snapshots.
         fd.append('after', 'ignored');
         var ct = req.headers.get('content-type');
         log.push('ct:' + /^multipart\\/form-data; boundary=----WebKitFormBoundary[0-9A-Za-z]{16}$/.test(ct));
         var customCt = new Response(fd, { headers: { 'Content-Type': 'text/custom' } }).headers.get('content-type');
         log.push('custom:' + customCt);
         try { new Request('https://example.test/', { method: 'GET', body: fd }); log.push('get:ok'); } catch (e) { log.push('get:' + e.name); }

         req.formData().then(out => {
           var f = out.get('f');
           log.push('req:' + out.get('k').charCodeAt(0) + ':' + JSON.stringify(out.get('k').slice(1)) + ':' + out.has('after') + ':' + (f instanceof File) + ':' + JSON.stringify(f.name) + ':' + f.type + ':' + f.size + ':' + req.bodyUsed);
         });
         res.formData().then(out => log.push('res:' + [...out].length + ':' + res.bodyUsed));
         new Response(new FormData()).formData().then(out => log.push('empty:' + [...out].length));
         new Response('\\uFEFFa=1&b=c+d', { headers: { 'Content-Type': 'application/x-www-form-urlencoded' } })
           .formData()
           .then(out => {
             var arr = [...out];
             log.push('ue:' + arr[0][0].charCodeAt(0) + ':' + arr[0][0].slice(1) + '=' + arr[0][1] + '&' + arr[1][0] + '=' + arr[1][1]);
           });

         var badCt = new Response('a=1', { headers: { 'Content-Type': 'text/plain' } });
         badCt.formData().then(() => log.push('badCt:ok'), e => log.push('badCt:' + e.name + ':' + badCt.bodyUsed));
         var badMp = new Response('--b--b--\\r\\n', { headers: { 'Content-Type': 'multipart/form-data; boundary=b' } });
         badMp.formData().then(() => log.push('badMp:ok'), e => log.push('badMp:' + e.name + ':' + badMp.bodyUsed));
         0",
    );
    assert_eq!(
        page.eval("log.join('|')"),
        r#"ct:true|custom:text/custom|get:TypeError|req:65279:"hello\r\nworld":false:true:"dir\\a%22b.txt":text/plain:3:true|res:2:true|empty:0|ue:65279:a=1&b=c d|badCt:TypeError:true|badMp:TypeError:true"#
    );
}
