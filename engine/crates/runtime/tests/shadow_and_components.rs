//! End-to-end tests for Shadow DOM, Declarative Shadow DOM, Custom Elements,
//! cross-frame `postMessage`, `<track>` / WebVTT `TextTrack` / `VTTCue`,
//! Canvas JPEG export, and streaming `fetch` + `CancelToken` abort.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use feather_dom::Document;
use feather_fetch::Fetcher;
use feather_runtime::{Network, Runtime, RuntimeOptions, ScriptLoader};

struct MapLoader(HashMap<String, String>);

impl ScriptLoader for MapLoader {
    fn fetch(&mut self, url: &str) -> Result<String, String> {
        self.0
            .get(url)
            .cloned()
            .ok_or_else(|| format!("not found: {url}"))
    }
}

fn runtime(url: &str, loader: Option<Box<dyn ScriptLoader>>) -> Runtime {
    let options = RuntimeOptions {
        url: url.into(),
        task_time: Duration::from_millis(2000),
        ..RuntimeOptions::default()
    };
    Runtime::new(options, loader).expect("runtime")
}

fn load_with(
    url: &str,
    html: &str,
    loader: Option<Box<dyn ScriptLoader>>,
) -> (Runtime, Document) {
    let mut rt = runtime(url, loader);
    let mut doc = rt.parse_document(html);
    rt.finish_parsing(&mut doc);
    settle(&mut rt, &mut doc);
    (rt, doc)
}

fn load(html: &str) -> (Runtime, Document) {
    load_with("http://test.local/dir/page.html", html, None)
}

fn settle(rt: &mut Runtime, doc: &mut Document) {
    for _ in 0..200 {
        rt.run_until_idle(doc, Duration::from_secs(2));
        match rt.next_wakeup_ms() {
            Some(ms) if ms <= 50 => thread::sleep(Duration::from_millis(ms.max(1))),
            _ => break,
        }
    }
}

fn eval(rt: &mut Runtime, doc: &mut Document, src: &str) -> String {
    let e = rt.evaluate(doc, src);
    if let Some(x) = e.exception {
        return format!("threw {x}");
    }
    e.text
}

fn decode_base64(input: &str) -> Vec<u8> {
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::new();
    let mut buf: u32 = 0;
    let mut bits = 0u32;
    for b in input.bytes() {
        if b == b'=' {
            break;
        }
        if let Some(v) = val(b) {
            buf = (buf << 6) | u32::from(v);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((buf >> bits) as u8);
            }
        }
    }
    out
}

#[test]
fn shadow_root_attach_properties_and_gc() {
    let (mut rt, mut doc) = load("<div id=host></div><div id=closedHost></div><img id=img>");
    let res = eval(
        &mut rt,
        &mut doc,
        r#"
        const host = document.getElementById('host');
        const sr = host.attachShadow({
          mode: 'open',
          delegatesFocus: true,
          slotAssignment: 'named',
          clonable: true,
          serializable: true,
        });
        sr.innerHTML = '<input id="innerInput" type="text"><span class="x">hello</span>';
        const innerInput = sr.getElementById('innerInput');
        innerInput.focus();

        const closedHost = document.getElementById('closedHost');
        const closed = closedHost.attachShadow({ mode: 'closed' });
        closed.innerHTML = '<b id="secret">shh</b>';

        const errImg = (() => { try { document.getElementById('img').attachShadow({ mode: 'open' }); return 'ok'; } catch (e) { return e.name; } })();
        const errDup = (() => { try { host.attachShadow({ mode: 'open' }); return 'ok'; } catch (e) { return e.name; } })();
        const errBadMode = (() => { try { document.createElement('div').attachShadow({ mode: 'bogus' }); return 'ok'; } catch (e) { return e.name; } })();

        // Clone behavior respects `clonable`.
        const clonedOpen = host.cloneNode(true);
        const clonedClosed = closedHost.cloneNode(true);

        // Detached shadow root root/connected checks.
        const det = document.createElement('section');
        const detSr = det.attachShadow({ mode: 'open' });
        const detChild = document.createElement('em');
        detChild.expando = 42;
        detSr.appendChild(detChild);
        window._detHost = det;

        JSON.stringify({
          isSR: sr instanceof ShadowRoot,
          isFrag: sr instanceof DocumentFragment,
          mode: sr.mode,
          hostEq: sr.host === host,
          shadowRootEq: host.shadowRoot === sr,
          delegatesFocus: sr.delegatesFocus,
          slotAssignment: sr.slotAssignment,
          clonable: sr.clonable,
          serializable: sr.serializable,
          closedHidden: closedHost.shadowRoot === null,
          closedMode: closed.mode,
          closedHostEq: closed.host === closedHost,
          byId: sr.getElementById('innerInput') === innerInput,
          qs: sr.querySelector('.x').textContent,
          qsaLen: sr.querySelectorAll('*').length,
          srActive: sr.activeElement === innerInput,
          docActiveRetarget: document.activeElement === host,
          rootNotComposed: innerInput.getRootNode() === sr,
          rootComposed: innerInput.getRootNode({ composed: true }) === document,
          connected: innerInput.isConnected,
          detRootNotComposed: detChild.getRootNode() === detSr,
          detRootComposed: detChild.getRootNode({ composed: true }) === det,
          detConnected: detChild.isConnected,
          clonedOpenHasShadow: clonedOpen.shadowRoot !== null && clonedOpen.shadowRoot.querySelector('.x').textContent === 'hello',
          clonedClosedNoShadow: clonedClosed.shadowRoot === null,
          errImg,
          errDup,
          errBadMode,
        });
        "#,
    );
    assert_eq!(
        res,
        r#"{"isSR":true,"isFrag":true,"mode":"open","hostEq":true,"shadowRootEq":true,"delegatesFocus":true,"slotAssignment":"named","clonable":true,"serializable":true,"closedHidden":true,"closedMode":"closed","closedHostEq":true,"byId":true,"qs":"hello","qsaLen":2,"srActive":true,"docActiveRetarget":true,"rootNotComposed":true,"rootComposed":true,"connected":true,"detRootNotComposed":true,"detRootComposed":true,"detConnected":false,"clonedOpenHasShadow":true,"clonedClosedNoShadow":true,"errImg":"NotSupportedError","errDup":"NotSupportedError","errBadMode":"TypeError"}"#
    );

    // Detached host + shadow root ephemeron group survives GC with expando intact.
    rt.collect_garbage(&mut doc);
    rt.collect_garbage(&mut doc);
    assert_eq!(
        eval(&mut rt, &mut doc, "window._detHost.shadowRoot.firstChild.expando"),
        "42"
    );
}

#[test]
fn declarative_shadow_dom_get_html_set_html_unsafe_and_dom_parser() {
    let (mut rt, mut doc) = load(
        r#"<div id=h><template shadowrootmode="open" shadowrootserializable><span id=s>DSD</span><slot></slot></template><em>light</em></div><div id=target></div>"#,
    );
    let res = eval(
        &mut rt,
        &mut doc,
        r#"
        const h = document.getElementById('h');
        const sr = h.shadowRoot;
        const dsdText = sr && sr.getElementById('s') ? sr.getElementById('s').textContent : null;
        const htmlDefault = h.getHTML();
        const htmlSerializable = h.getHTML({ serializableShadowRoots: true });

        // Closed shadow root explicitly passed in `shadowRoots`.
        const c = document.createElement('div');
        const csr = c.attachShadow({ mode: 'closed' });
        csr.innerHTML = '<i>priv</i>';
        const htmlClosedDefault = c.getHTML({ serializableShadowRoots: true });
        const htmlClosedExplicit = c.getHTML({ shadowRoots: [csr] });

        // setHTMLUnsafe attaches DSD, whereas innerHTML does NOT.
        const t = document.getElementById('target');
        t.innerHTML = '<div id="noDsd"><template shadowrootmode="open"><p>nope</p></template></div>';
        const innerHadShadow = document.getElementById('noDsd').shadowRoot !== null;

        t.setHTMLUnsafe('<div id="yesDsd"><template shadowrootmode="open"><p>yep</p></template></div>');
        const unsafeHadShadow = document.getElementById('yesDsd').shadowRoot !== null
          && document.getElementById('yesDsd').shadowRoot.querySelector('p').textContent === 'yep';

        // ShadowRoot.prototype.setHTMLUnsafe + getHTML.
        sr.setHTMLUnsafe('<div id="nested"><template shadowrootmode="open" shadowrootserializable><b>deep</b></template></div>');
        const srNested = sr.getElementById('nested').shadowRoot !== null
          && sr.getHTML({ serializableShadowRoots: true }).includes('shadowrootmode="open"');

        // Document.parseHTMLUnsafe attaches DSD.
        const parsedUnsafe = Document.parseHTMLUnsafe('<div id="u"><template shadowrootmode="open"><p>u</p></template></div>');
        const parseUnsafeHasShadow = parsedUnsafe.getElementById('u').shadowRoot !== null;

        // DOMParser.parseFromString MUST NOT attach DSD per HTML spec.
        const parsedDom = new DOMParser().parseFromString('<div id="p"><template shadowrootmode="open"><p>p</p></template></div>', 'text/html');
        const domParserNoShadow = parsedDom.getElementById('p').shadowRoot === null
          && parsedDom.querySelector('template') !== null;

        JSON.stringify({
          dsdText,
          htmlDefault,
          hasTemplateOpen: htmlSerializable.includes('<template shadowrootmode="open"') && htmlSerializable.includes('<em>light</em>'),
          htmlClosedDefault,
          hasTemplateClosed: htmlClosedExplicit.includes('<template shadowrootmode="closed"><i>priv</i></template>'),
          innerHadShadow,
          unsafeHadShadow,
          srNested,
          parseUnsafeHasShadow,
          domParserNoShadow,
        });
        "#,
    );
    assert_eq!(
        res,
        r#"{"dsdText":"DSD","htmlDefault":"<em>light</em>","hasTemplateOpen":true,"htmlClosedDefault":"","hasTemplateClosed":true,"innerHadShadow":false,"unsafeHadShadow":true,"srNested":true,"parseUnsafeHasShadow":true,"domParserNoShadow":true}"#
    );
}

#[test]
fn slots_assignment_flatten_manual_and_slotchange() {
    let (mut rt, mut doc) = load("<div id=host><h1 slot=title>Title</h1><p>Para</p>raw</div><div id=closed><span>c</span></div><div id=manual><i id=m1>1</i><i id=m2>2</i></div>");
    let res = eval(
        &mut rt,
        &mut doc,
        r#"
        const host = document.getElementById('host');
        const sr = host.attachShadow({ mode: 'open' });
        sr.innerHTML = '<slot name="title">fb-title</slot><slot>fb-default</slot>';
        const [titleSlot, defSlot] = sr.querySelectorAll('slot');
        const h1 = host.querySelector('h1');
        const p = host.querySelector('p');
        const txt = host.lastChild;

        // Closed shadow root must hide `assignedSlot` (open-only per DOM spec).
        const closed = document.getElementById('closed');
        const csr = closed.attachShadow({ mode: 'closed' });
        csr.innerHTML = '<slot></slot>';
        const closedAssignedSlotNull = closed.firstChild.assignedSlot === null;

        // Flatten fallback test.
        const fbHost = document.createElement('div');
        const fbSr = fbHost.attachShadow({ mode: 'open' });
        fbSr.innerHTML = '<slot><span id="fb">fallback</span></slot>';
        const fbSlot = fbSr.querySelector('slot');
        const fbUnflat = fbSlot.assignedNodes().length;
        const fbFlat = fbSlot.assignedNodes({ flatten: true }).length;

        // Manual slot assignment.
        const manual = document.getElementById('manual');
        const msr = manual.attachShadow({ mode: 'open', slotAssignment: 'manual' });
        msr.innerHTML = '<slot></slot>';
        const mslot = msr.querySelector('slot');
        const m1 = document.getElementById('m1');
        const m2 = document.getElementById('m2');

        window.slotLog = [];
        let syncCount = 0;
        sr.addEventListener('slotchange', (e) => {
          window.slotLog.push('open:' + e.target.name + ':' + e.bubbles + ':' + e.composed);
        });
        host.addEventListener('slotchange', () => {
          window.slotLog.push('host-should-not-see');
        });
        msr.addEventListener('slotchange', () => {
          window.slotLog.push('manual:' + mslot.assignedElements().map(el => el.id).join(','));
        });

        mslot.assign(m2, m1);
        syncCount += window.slotLog.length;

        const extra = document.createElement('div');
        extra.slot = 'title';
        host.appendChild(extra);
        syncCount += window.slotLog.length;

        JSON.stringify({
          slotName: titleSlot.name,
          h1SlotAttr: h1.slot,
          h1Assigned: h1.assignedSlot === titleSlot,
          txtAssigned: txt.assignedSlot === defSlot,
          titleAssignedElems: titleSlot.assignedElements().map(e => e.tagName),
          defAssignedNodesLen: defSlot.assignedNodes().length,
          defAssignedElems: defSlot.assignedElements().map(e => e.tagName),
          closedAssignedSlotNull,
          fbUnflat,
          fbFlat,
          manualElems: mslot.assignedElements().map(e => e.id),
          syncCount,
        });
        "#,
    );
    assert_eq!(
        res,
        r#"{"slotName":"title","h1SlotAttr":"title","h1Assigned":true,"txtAssigned":true,"titleAssignedElems":["H1","DIV"],"defAssignedNodesLen":2,"defAssignedElems":["P"],"closedAssignedSlotNull":true,"fbUnflat":0,"fbFlat":1,"manualElems":["m2","m1"],"syncCount":0}"#
    );
    // Microtasks drained at the end of evaluate(): initial slot insertions into `sr` +
    // manual `assign()` fired `slotchange` asynchronously, bubbled to shadowRoot,
    // and did NOT cross to host (`composed: false`).
    assert_eq!(
        eval(&mut rt, &mut doc, "JSON.stringify(window.slotLog)"),
        r#"["open:title:true:false","open::true:false","manual:m2,m1"]"#
    );

    // Changing slot attribute on light child triggers slotchange for both old and new slots.
    eval(
        &mut rt,
        &mut doc,
        "window.slotLog = []; document.querySelector('#host p').setAttribute('slot', 'title');",
    );
    let log2 = eval(&mut rt, &mut doc, "JSON.stringify(window.slotLog)");
    assert!(log2.contains("open:title:true:false"), "got {log2}");
    assert!(log2.contains("open::true:false"), "got {log2}");
}

#[test]
fn shadow_event_dispatch_retargeting_and_composed_path() {
    let (mut rt, mut doc) = load("<div id=openHost></div><div id=otherHost></div><div id=closedHost></div>");
    let res = eval(
        &mut rt,
        &mut doc,
        r#"
        const openHost = document.getElementById('openHost');
        const openSr = openHost.attachShadow({ mode: 'open' });
        openSr.innerHTML = '<button id="btn">go</button><span id="sameTree">o</span>';
        const btn = openSr.getElementById('btn');
        const sameTree = openSr.getElementById('sameTree');

        const otherHost = document.getElementById('otherHost');
        const otherSr = otherHost.attachShadow({ mode: 'open' });
        otherSr.innerHTML = '<span id="otherInner">r</span>';
        const otherInner = otherSr.getElementById('otherInner');

        // 1. Non-composed event stops at shadow root.
        const nonComp = [];
        btn.addEventListener('ping', (e) => nonComp.push('btn:' + (e.target === btn) + ':' + e.composed));
        openSr.addEventListener('ping', (e) => nonComp.push('sr:' + (e.target === btn)));
        openHost.addEventListener('ping', () => nonComp.push('host'));
        document.addEventListener('ping', () => nonComp.push('doc'));
        btn.dispatchEvent(new CustomEvent('ping', { bubbles: true, composed: false }));

        // 2. DOM §2.9: when target and relatedTarget are in the SAME shadow tree,
        // propagation stops at the shadow root so hosts don't see self-transitions.
        const sameTreeLog = [];
        openSr.addEventListener('same-rel', () => sameTreeLog.push('sr'));
        openHost.addEventListener('same-rel', () => sameTreeLog.push('host'));
        btn.dispatchEvent(new MouseEvent('same-rel', { bubbles: true, composed: true, relatedTarget: sameTree }));

        // 3. Composed event with relatedTarget in another shadow tree crosses boundary
        // and retargets BOTH `target` (to openHost) and `relatedTarget` (to otherHost).
        const comp = [];
        let openPathAtDoc = null;
        btn.addEventListener('pong', (e) => comp.push('btn:' + (e.target === btn) + ':' + (e.relatedTarget === otherHost)));
        openSr.addEventListener('pong', (e) => comp.push('sr:' + (e.target === btn) + ':' + (e.relatedTarget === otherHost)));
        openHost.addEventListener('pong', (e) => comp.push('host:' + (e.target === openHost) + ':' + (e.relatedTarget === otherHost)));
        document.addEventListener('pong', (e) => {
          comp.push('doc:' + (e.target === openHost) + ':' + (e.relatedTarget === otherHost));
          openPathAtDoc = e.composedPath().map(x => x === window ? 'window' : x === document ? 'doc' : x === openSr ? 'openSr' : x.id || x.tagName);
        });
        btn.dispatchEvent(new MouseEvent('pong', { bubbles: true, composed: true, relatedTarget: otherInner }));

        // 4. Closed shadow root hides internal nodes in `composedPath()` outside the shadow tree.
        const closedHost = document.getElementById('closedHost');
        const closedSr = closedHost.attachShadow({ mode: 'closed' });
        closedSr.innerHTML = '<button id="cbtn">c</button>';
        const cbtn = closedSr.getElementById('cbtn');
        let closedPathInside = null;
        let closedPathOutside = null;
        let closedTargetOutside = null;
        closedSr.addEventListener('cping', (e) => {
          closedPathInside = e.composedPath().map(x => x === window ? 'window' : x === document ? 'doc' : x === closedSr ? 'closedSr' : x.id || x.tagName);
        });
        document.addEventListener('cping', (e) => {
          closedTargetOutside = e.target === closedHost;
          closedPathOutside = e.composedPath().map(x => x === window ? 'window' : x === document ? 'doc' : x === closedSr ? 'closedSr' : x.id || x.tagName);
        });
        cbtn.dispatchEvent(new CustomEvent('cping', { bubbles: true, composed: true }));

        JSON.stringify({
          nonComp,
          sameTreeLog,
          comp,
          openPathAtDoc,
          closedTargetOutside,
          closedInsideHasCbtn: closedPathInside.includes('cbtn') && closedPathInside.includes('closedSr'),
          closedOutsideStartsAtHost: closedPathOutside[0] === 'closedHost' && !closedPathOutside.includes('cbtn') && !closedPathOutside.includes('closedSr') && closedPathOutside[closedPathOutside.length - 1] === 'window',
        });
        "#,
    );
    assert_eq!(
        res,
        r#"{"nonComp":["btn:true:false","sr:true"],"sameTreeLog":["sr"],"comp":["btn:true:true","sr:true:true","host:true:true","doc:true:true"],"openPathAtDoc":["btn","openSr","openHost","BODY","HTML","doc","window"],"closedTargetOutside":true,"closedInsideHasCbtn":true,"closedOutsideStartsAtHost":true}"#
    );
}

#[test]
fn computed_style_inside_shadow_trees() {
    let (mut rt, mut doc) = load(
        r#"
        <style>
          p { color: rgb(255, 0, 0); }
        </style>
        <div id="host"><span class="slotted">slot-me</span></div>
        <p id="outer">outer</p>
        "#,
    );
    let res = eval(
        &mut rt,
        &mut doc,
        r#"
        const host = document.getElementById('host');
        const sr = host.attachShadow({ mode: 'open' });
        sr.innerHTML = '<style>:host { background-color: rgb(1, 2, 3); } p { color: rgb(0, 128, 0); } ::slotted(.slotted) { color: rgb(0, 0, 255); }</style><p id="inner">inner</p><slot></slot>';
        const inner = sr.getElementById('inner');
        const outer = document.getElementById('outer');
        const slotted = host.querySelector('.slotted');
        JSON.stringify({
          outerColor: getComputedStyle(outer).color,
          innerColor: getComputedStyle(inner).color,
          hostBg: getComputedStyle(host).backgroundColor,
          slottedColor: getComputedStyle(slotted).color,
        });
        "#,
    );
    assert_eq!(
        res,
        r#"{"outerColor":"rgb(255, 0, 0)","innerColor":"rgb(0, 128, 0)","hostBg":"rgb(1, 2, 3)","slottedColor":"rgb(0, 0, 255)"}"#
    );
}

#[test]
fn custom_elements_registry_lifecycle_upgrade_and_gc() {
    let (mut rt, mut doc) = load("<x-card id=pre label=init></x-card><div id=mount></div>");
    let res = eval(
        &mut rt,
        &mut doc,
        r#"
        window.log = [];
        window.whenResolved = null;
        window.whenBadErr = null;

        customElements.whenDefined('x-card').then((ctor) => {
          window.whenResolved = (ctor === XCard);
        });
        customElements.whenDefined('notvalid').catch((e) => {
          window.whenBadErr = e.name;
        });

        const invalidNameErr = (() => {
          try { customElements.define('badname', class extends HTMLElement {}); return 'ok'; }
          catch (e) { return e.name; }
        })();
        const forbiddenNameErr = (() => {
          try { customElements.define('font-face', class extends HTMLElement {}); return 'ok'; }
          catch (e) { return e.name; }
        })();

        class XCard extends HTMLElement {
          static get observedAttributes() { return ['label', 'count']; }
          constructor() {
            super();
            window.log.push('ctor:' + this.id);
          }
          connectedCallback() {
            window.log.push('conn:' + this.id);
          }
          disconnectedCallback() {
            window.log.push('disc:' + this.id);
          }
          adoptedCallback() {
            window.log.push('adopt:' + this.id);
          }
          attributeChangedCallback(name, oldVal, newVal) {
            window.log.push('attr:' + this.id + ':' + name + ':' + oldVal + '->' + newVal);
          }
          greet() { return 'hi-' + this.getAttribute('label'); }
        }
        window.XCard = XCard;

        customElements.define('x-card', XCard);

        const dupNameErr = (() => {
          try { customElements.define('x-card', class extends HTMLElement {}); return 'ok'; }
          catch (e) { return e.name; }
        })();
        const dupCtorErr = (() => {
          try { customElements.define('x-other', XCard); return 'ok'; }
          catch (e) { return e.name; }
        })();

        const pre = document.getElementById('pre');
        const created = document.createElement('x-card');
        created.id = 'ce';
        created.setAttribute('label', 'a');
        document.getElementById('mount').appendChild(created);
        created.setAttribute('label', 'b');
        created.removeAttribute('label');
        created.remove();

        const direct = new XCard();
        direct.id = 'newed';
        direct.setAttribute('count', '1');
        document.getElementById('mount').appendChild(direct);

        // customElements.upgrade on a detached subtree.
        const detBox = document.createElement('div');
        detBox.innerHTML = '<x-card id="upg"></x-card>';
        customElements.upgrade(detBox);
        const upgIsInstance = detBox.firstChild instanceof XCard;

        // adoptNode triggers adoptedCallback.
        const otherDoc = document.implementation.createHTMLDocument('other');
        otherDoc.adoptNode(direct);

        JSON.stringify({
          regGet: customElements.get('x-card') === XCard,
          regGetName: customElements.getName(XCard),
          preInstance: pre instanceof XCard,
          preGreet: pre.greet(),
          createdInstance: created instanceof XCard,
          directInstance: direct instanceof XCard,
          directTag: direct.tagName,
          upgIsInstance,
          invalidNameErr,
          forbiddenNameErr,
          dupNameErr,
          dupCtorErr,
        });
        "#,
    );
    assert_eq!(
        res,
        r#"{"regGet":true,"regGetName":"x-card","preInstance":true,"preGreet":"hi-init","createdInstance":true,"directInstance":true,"directTag":"X-CARD","upgIsInstance":true,"invalidNameErr":"SyntaxError","forbiddenNameErr":"SyntaxError","dupNameErr":"NotSupportedError","dupCtorErr":"NotSupportedError"}"#
    );
    assert_eq!(
        eval(
            &mut rt,
            &mut doc,
            "JSON.stringify([window.whenResolved, window.whenBadErr])"
        ),
        r#"[true,"SyntaxError"]"#
    );
    let log = eval(&mut rt, &mut doc, "JSON.stringify(window.log)");
    assert!(log.contains("ctor:pre"), "log: {log}");
    assert!(log.contains("attr:pre:label:null->init"), "log: {log}");
    assert!(log.contains("conn:pre"), "log: {log}");
    assert!(log.contains("attr:ce:label:null->a"), "log: {log}");
    assert!(log.contains("conn:ce"), "log: {log}");
    assert!(log.contains("attr:ce:label:a->b"), "log: {log}");
    assert!(log.contains("attr:ce:label:b->null"), "log: {log}");
    assert!(log.contains("disc:ce"), "log: {log}");
    assert!(log.contains("conn:newed"), "log: {log}");
    assert!(log.contains("adopt:newed"), "log: {log}");

    // GC stress: drop JS references to XCard class and verify registry tracing keeps
    // constructor, prototype, callbacks, and pending `whenDefined` alive!
    eval(
        &mut rt,
        &mut doc,
        r#"
        delete window.XCard;
        window.lateResolved = false;
        customElements.whenDefined('x-late').then(() => { window.lateResolved = true; });
        "#,
    );
    for _ in 0..5 {
        rt.collect_garbage(&mut doc);
    }
    let after_gc = eval(
        &mut rt,
        &mut doc,
        r#"
        window.log = [];
        const el = document.createElement('x-card');
        el.id = 'postgc';
        document.body.appendChild(el);
        el.setAttribute('label', 'alive');
        customElements.define('x-late', class extends HTMLElement {});
        JSON.stringify({
          hasGet: typeof customElements.get('x-card') === 'function',
          greet: el.greet(),
          log: window.log,
        });
        "#,
    );
    assert_eq!(
        after_gc,
        r#"{"hasGet":true,"greet":"hi-alive","log":["ctor:","conn:postgc","attr:postgc:label:null->alive"]}"#
    );
    assert_eq!(eval(&mut rt, &mut doc, "String(window.lateResolved)"), "true");
}

#[test]
fn cross_frame_post_message_cloning_and_origin_checks() {
    let mut files = HashMap::new();
    files.insert(
        "http://test.local/child.html".into(),
        r#"<!doctype html><script>
        window.received = [];
        window.addEventListener('message', (e) => {
          window.received.push({ data: e.data, origin: e.origin, hasSource: e.source === window.parent });
          e.source.postMessage({ reply: e.data.msg + '!', nums: [1, 2, 3] }, e.origin);
        });
        </script>"#
            .into(),
    );
    let loader: Box<dyn ScriptLoader> = Box::new(MapLoader(files));
    let (mut rt, mut doc) = load_with(
        "http://test.local/parent.html",
        r#"<iframe id="same" src="http://test.local/child.html"></iframe><iframe id="xorig" src="http://other.example/x.html"></iframe>"#,
        Some(loader),
    );

    let sync_checks = eval(
        &mut rt,
        &mut doc,
        r#"
        window.replies = [];
        window.addEventListener('message', (e) => {
          window.replies.push({ data: e.data, origin: e.origin, fromChild: e.source === document.getElementById('same').contentWindow });
        });

        const childWin = document.getElementById('same').contentWindow;
        const payload = { msg: 'hello', nested: { arr: [true, null, 7] } };
        window._sentPayload = payload;

        // Valid targetOrigin matches child.
        childWin.postMessage(payload, 'http://test.local');
        // Mismatched targetOrigin is silently dropped (not delivered).
        childWin.postMessage({ msg: 'blocked' }, 'http://wrong.example');

        // Malformed targetOrigin throws SyntaxError DOMException on both Window and opaque WindowProxy.
        const badOriginErr = (() => {
          try { childWin.postMessage('x', 'not a url'); return 'ok'; }
          catch (e) { return e.name; }
        })();
        const opaqueBadOriginErr = (() => {
          try { document.getElementById('xorig').contentWindow.postMessage('x', ':::bad'); return 'ok'; }
          catch (e) { return e.name; }
        })();
        // Cross-origin opaque WindowProxy accepts valid targetOrigin without throwing.
        const opaqueOk = (() => {
          try { document.getElementById('xorig').contentWindow.postMessage({ a: 1 }, '*'); return 'ok'; }
          catch (e) { return e.name; }
        })();
        // Non-cloneable function throws DataCloneError.
        const cloneErr = (() => {
          try { childWin.postMessage(() => {}, '*'); return 'ok'; }
          catch (e) { return e.name; }
        })();

        JSON.stringify({ badOriginErr, opaqueBadOriginErr, opaqueOk, cloneErr });
        "#,
    );
    assert_eq!(
        sync_checks,
        r#"{"badOriginErr":"SyntaxError","opaqueBadOriginErr":"SyntaxError","opaqueOk":"ok","cloneErr":"DataCloneError"}"#
    );

    settle(&mut rt, &mut doc);

    let after = eval(
        &mut rt,
        &mut doc,
        r#"
        (() => {
          const cw = document.getElementById('same').contentWindow;
          return JSON.stringify({
            childCount: cw.received.length,
            childMsg: cw.received[0].data.msg,
            childNested: cw.received[0].data.nested.arr,
            childOrigin: cw.received[0].origin,
            childHasSource: cw.received[0].hasSource,
            clonedDistinctObject: cw.received[0].data !== window._sentPayload,
            replyCount: window.replies.length,
            replyData: window.replies[0].data,
            replyOrigin: window.replies[0].origin,
            replyFromChild: window.replies[0].fromChild,
          });
        })()
        "#,
    );
    assert_eq!(
        after,
        r#"{"childCount":1,"childMsg":"hello","childNested":[true,null,7],"childOrigin":"http://test.local","childHasSource":true,"clonedDistinctObject":true,"replyCount":1,"replyData":{"reply":"hello!","nums":[1,2,3]},"replyOrigin":"http://test.local","replyFromChild":true}"#
    );
}

#[test]
fn media_track_webvtt_cues_active_cues_and_cuechange() {
    let mut files = HashMap::new();
    files.insert(
        "http://test.local/subs.vtt".into(),
        "WEBVTT\n\nc1\n00:00:01.000 --> 00:00:03.000\n<b>First</b> line\n\nc2\n00:00:04.000 --> 00:00:06.000\nSecond line\n"
            .into(),
    );
    let loader: Box<dyn ScriptLoader> = Box::new(MapLoader(files));
    let (mut rt, mut doc) = load_with(
        "http://test.local/page.html",
        r#"<video id="v"><track id="t" kind="subtitles" srclang="en" label="English" src="http://test.local/subs.vtt" default></video>"#,
        Some(loader),
    );

    let res = eval(
        &mut rt,
        &mut doc,
        r#"
        const v = document.getElementById('v');
        const t = document.getElementById('t');
        const tr = t.track;
        window.cueChanges = 0;
        tr.addEventListener('cuechange', () => { window.cueChanges++; });

        // Constructible VTTCue and getCueAsHTML().
        const manualCue = new VTTCue(10, 12, '<i>hello</i> world');
        manualCue.id = 'm1';
        const cueFrag = manualCue.getCueAsHTML();
        const extraTrack = v.addTextTrack('captions', 'Extra', 'en');
        extraTrack.addCue(manualCue);

        JSON.stringify({
          trackCount: v.textTracks.length,
          firstIsTrack: v.textTracks[0] === tr,
          readyState: t.readyState,
          kind: tr.kind,
          label: tr.label,
          language: tr.language,
          mode: tr.mode,
          cueCount: tr.cues.length,
          cue0: [tr.cues[0].id, tr.cues[0].startTime, tr.cues[0].endTime, tr.cues[0].text],
          cue1: [tr.cues[1].id, tr.cues[1].startTime, tr.cues[1].endTime, tr.cues[1].text],
          initialActive: tr.activeCues.length,
          manualCueHtmlText: cueFrag.textContent,
          extraCuesLen: extraTrack.cues.length,
        });
        "#,
    );
    assert_eq!(
        res,
        r#"{"trackCount":2,"firstIsTrack":true,"readyState":2,"kind":"subtitles","label":"English","language":"en","mode":"showing","cueCount":2,"cue0":["c1",1,3,"<b>First</b> line"],"cue1":["c2",4,6,"Second line"],"initialActive":0,"manualCueHtmlText":"hello world","extraCuesLen":1}"#
    );

    // Load a 10-second silent WAV on `<video>` (or test activeCues via addTextTrack + seeking):
    // Even without a media resource, seeking a loaded WAV moves `currentTime` and updates `activeCues` + fires `cuechange`!
    let wav_b64 = {
        // 8 kHz mono 16-bit PCM WAV, 7 seconds of silence.
        let rate = 8000u32;
        let frames = rate * 7;
        let data = frames * 2;
        let mut out = Vec::with_capacity(44 + data as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data.to_le_bytes());
        out.resize(out.len() + data as usize, 0);
        const T: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for c in out.chunks(3) {
            let n = (u32::from(c[0]) << 16)
                | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
                | u32::from(*c.get(2).unwrap_or(&0));
            for i in 0..4 {
                if i <= c.len() {
                    s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    s.push('=');
                }
            }
        }
        s
    };
    eval(
        &mut rt,
        &mut doc,
        &format!("document.getElementById('v').src = 'data:audio/wav;base64,{wav_b64}';"),
    );
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        rt.run_until_idle(&mut doc, Duration::from_millis(50));
        if eval(&mut rt, &mut doc, "document.getElementById('v').readyState >= 1") == "true" {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        eval(&mut rt, &mut doc, "document.getElementById('v').readyState >= 1"),
        "true"
    );

    eval(&mut rt, &mut doc, "document.getElementById('v').currentTime = 2.0;");
    settle(&mut rt, &mut doc);
    assert_eq!(
        eval(
            &mut rt,
            &mut doc,
            "(() => { const tr = document.getElementById('t').track; return JSON.stringify([tr.activeCues.length, tr.activeCues[0] && tr.activeCues[0].id, window.cueChanges]); })()"
        ),
        r#"[1,"c1",1]"#
    );

    eval(&mut rt, &mut doc, "document.getElementById('v').currentTime = 5.0;");
    settle(&mut rt, &mut doc);
    assert_eq!(
        eval(
            &mut rt,
            &mut doc,
            "(() => { const tr = document.getElementById('t').track; return JSON.stringify([tr.activeCues.length, tr.activeCues[0] && tr.activeCues[0].id, window.cueChanges]); })()"
        ),
        r#"[1,"c2",2]"#
    );
}

#[test]
fn canvas_jpeg_data_url_to_blob_and_offscreen_convert_to_blob() {
    let (mut rt, mut doc) = load("<canvas id=c width=16 height=12></canvas>");
    let url = eval(
        &mut rt,
        &mut doc,
        r#"
        const c = document.getElementById('c');
        const ctx = c.getContext('2d');
        ctx.fillStyle = 'rgb(200, 40, 20)';
        ctx.fillRect(0, 0, 16, 12);
        c.toDataURL('image/jpeg', 0.85);
        "#,
    );
    assert!(
        url.starts_with("data:image/jpeg;base64,"),
        "expected JPEG data URL, got {}",
        &url[..url.len().min(60)]
    );
    let b64 = url
        .strip_prefix("data:image/jpeg;base64,")
        .expect("jpeg prefix");
    let jpeg_bytes = decode_base64(b64);
    assert!(jpeg_bytes.starts_with(&[0xFF, 0xD8]), "JPEG SOI marker");
    let decoded = feather_gfx::Image::decode(&jpeg_bytes).expect("WIC decodes JPEG");
    assert_eq!((decoded.width(), decoded.height()), (16, 12));
    let rgba = decoded.to_rgba().expect("rgba");
    // Center pixel should be strongly reddish (~200, 40, 20).
    let at = (6 * 16 + 8) * 4;
    assert!(rgba[at] > 170, "red channel was {}", rgba[at]);
    assert!(rgba[at + 1] < 80, "green channel was {}", rgba[at + 1]);
    assert!(rgba[at + 2] < 60, "blue channel was {}", rgba[at + 2]);

    // Case-insensitive MIME + toBlob + OffscreenCanvas.convertToBlob.
    let setup = eval(
        &mut rt,
        &mut doc,
        r#"
        (() => {
          window.blobInfo = null;
          window.offscreenInfo = null;
          const c = document.getElementById('c');
          c.toBlob((blob) => {
            blob.arrayBuffer().then((buf) => {
              const bytes = new Uint8Array(buf);
              window.blobInfo = [blob.type, bytes[0], bytes[1], bytes.length > 50];
            });
          }, 'IMAGE/JPEG', 0.8);

          const oc = new OffscreenCanvas(10, 8);
          const octx = oc.getContext('2d');
          octx.fillStyle = '#00aa44';
          octx.fillRect(0, 0, 10, 8);
          oc.convertToBlob({ type: 'image/jpeg', quality: 0.75 }).then((blob) =>
            blob.arrayBuffer().then((buf) => {
              const bytes = new Uint8Array(buf);
              window.offscreenInfo = [blob.type, bytes[0], bytes[1], bytes.length > 50];
            })
          );
          return 'ok';
        })()
        "#,
    );
    assert_eq!(setup, "ok");
    settle(&mut rt, &mut doc);
    assert_eq!(
        eval(&mut rt, &mut doc, "JSON.stringify(window.blobInfo)"),
        r#"["image/jpeg",255,216,true]"#
    );
    assert_eq!(
        eval(&mut rt, &mut doc, "JSON.stringify(window.offscreenInfo)"),
        r#"["image/jpeg",255,216,true]"#
    );
}

#[test]
fn streaming_fetch_incremental_chunks_and_cancel_token_abort() {
    // Part A: True incremental chunked streaming — chunk 1 arrives in JS
    // BEFORE the server sends chunk 2 or EOF!
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind chunked server");
    let addr = listener.local_addr().expect("local_addr");
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let mut req_buf = [0u8; 4096];
        let mut total = 0usize;
        while total < req_buf.len() {
            match stream.read(&mut req_buf[total..]) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    total += n;
                    if req_buf[..total].windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
            }
        }
        let part1 = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nfirst\r\n";
        let _ = stream.write_all(part1);
        let _ = stream.flush();
        // Hold chunk 2 until JS proves it received chunk 1!
        let _ = release_rx.recv_timeout(Duration::from_secs(5));
        let part2 = b"6\r\nsecond\r\n0\r\n\r\n";
        let _ = stream.write_all(part2);
        let _ = stream.flush();
    });

    let origin = format!("http://{addr}");
    let fetcher = Fetcher::new("feather-test").expect("fetcher");
    let mut rt = runtime(&format!("{origin}/page.html"), None);
    rt.set_network(Network {
        fetcher: Some(fetcher.clone()),
        ..Network::default()
    });
    let mut doc = rt.parse_document("<p>stream</p>");
    rt.finish_parsing(&mut doc);
    rt.run_until_idle(&mut doc, Duration::from_secs(1));

    eval(
        &mut rt,
        &mut doc,
        &format!(
            r#"
            window.chunks = [];
            window.streamDone = false;
            window.streamErr = null;
            fetch('{origin}/stream').then(async (res) => {{
              window.streamStatus = res.status;
              const reader = res.body.getReader();
              const dec = new TextDecoder();
              for (;;) {{
                const {{ value, done }} = await reader.read();
                if (done) {{ window.streamDone = true; break; }}
                window.chunks.push(dec.decode(value));
              }}
            }}).catch((e) => {{ window.streamErr = String(e); }});
            "#
        ),
    );

    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        rt.run_until_idle(&mut doc, Duration::from_millis(50));
        if eval(&mut rt, &mut doc, "window.chunks.join('')") == "first" {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        eval(
            &mut rt,
            &mut doc,
            "JSON.stringify([window.streamStatus, window.chunks, window.streamDone, window.streamErr])"
        ),
        r#"[200,["first"],false,null]"#,
        "chunk 1 must reach JS while server is still holding chunk 2"
    );

    // Release chunk 2 + EOF.
    let _ = release_tx.send(());
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        rt.run_until_idle(&mut doc, Duration::from_millis(50));
        if eval(&mut rt, &mut doc, "String(window.streamDone)") == "true" {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        eval(
            &mut rt,
            &mut doc,
            "JSON.stringify([window.chunks.join(''), window.streamDone, window.streamErr])"
        ),
        r#"["firstsecond",true,null]"#
    );
    let _ = server.join();

    // Part B: CancelToken aborts a stalled fetch promptly (< 500 ms).
    let stall_listener = TcpListener::bind("127.0.0.1:0").expect("bind stall server");
    let stall_addr = stall_listener.local_addr().expect("stall local_addr");
    let (accepted_tx, accepted_rx) = mpsc::channel::<()>();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let stall_server = thread::spawn(move || {
        let Ok((mut stream, _)) = stall_listener.accept() else {
            return;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let mut req_buf = [0u8; 4096];
        let mut total = 0usize;
        while total < req_buf.len() {
            match stream.read(&mut req_buf[total..]) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    total += n;
                    if req_buf[..total].windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
            }
        }
        let _ = accepted_tx.send(());
        // Stall without writing any response headers until told to stop.
        let _ = stop_rx.recv_timeout(Duration::from_secs(5));
    });

    let stall_origin = format!("http://{stall_addr}");
    eval(
        &mut rt,
        &mut doc,
        &format!(
            r#"
            window.ac = new AbortController();
            window.abortName = null;
            fetch('{stall_origin}/hang', {{ signal: window.ac.signal }})
              .then(() => {{ window.abortName = 'unexpected-ok'; }})
              .catch((e) => {{ window.abortName = e.name; }});
            "#
        ),
    );
    assert!(
        accepted_rx.recv_timeout(Duration::from_secs(3)).is_ok(),
        "stalled server should accept the in-flight request"
    );

    let abort_start = Instant::now();
    eval(&mut rt, &mut doc, "window.ac.abort();");
    while abort_start.elapsed() < Duration::from_secs(3) {
        rt.run_until_idle(&mut doc, Duration::from_millis(50));
        if eval(&mut rt, &mut doc, "String(window.abortName)") == "AbortError"
            && !rt.has_pending_work()
        {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let abort_elapsed = abort_start.elapsed();
    let _ = stop_tx.send(());
    let _ = stall_server.join();

    assert_eq!(
        eval(&mut rt, &mut doc, "String(window.abortName)"),
        "AbortError"
    );
    assert!(
        abort_elapsed < Duration::from_millis(500),
        "CancelToken abort took too long: {abort_elapsed:?}"
    );
}
