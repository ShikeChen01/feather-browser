use feather_css::{
    AnPlusB, AttributeOp, CaseSensitivity, Combinator, NamespacePrefix, PseudoClass, PseudoElement,
    Specificity, SubclassSelector, TypeSelector, parse_forgiving_relative_selector_list,
    parse_forgiving_selector_list, parse_relative_selector_list, parse_selector_list,
};

/// Valid selectors gathered from WPT `css/selectors/parsing/*.html` and Selectors Level 4 spec examples.
const WPT_VALID_SELECTORS: &[&str] = &[
    // parse-universal.html
    "*",
    "div :first-child",
    "div *:first-child",
    // parse-class.html
    "*.pastoral",
    ".pastoral",
    "h1.pastoral",
    "p.pastoral.marine",
    // parse-id.html
    "h1#chapter1",
    "#chapter1",
    "*#z98y",
    // parse-descendant.html
    "h1 em",
    "div * p",
    "div p *[href]",
    // parse-child.html
    "body > p",
    "div ol>li p",
    // parse-sibling.html
    "math + p",
    "h1.opener + h2",
    "h1 ~ pre",
    // parse-attribute.html
    "[att]",
    "[att=val]",
    "[att~=val]",
    "[att|=val]",
    "h1[title]",
    "span[class='example']",
    "a[hreflang=fr]",
    "a[hreflang|='en']",
    "[att^=val]",
    "[att$=val]",
    "[att*=val]",
    "object[type^=\"image/\"]",
    "a[href$=\".html\"]",
    "p[title*=\"hello\"]",
    "[*|att]",
    "[|att]",
    // parse-focus-visible.html
    ":focus-visible",
    "a:focus-visible",
    ":focus:not(:focus-visible)",
    // parse-anplusb.html (all 4 nth-* functions x 12 valid forms = 48 cases)
    ":nth-child(1n+0)",
    ":nth-child(n+0)",
    ":nth-child(n)",
    ":nth-child(-n+0)",
    ":nth-child(-n)",
    ":nth-child(N)",
    ":nth-child(+n+3)",
    ":nth-child( +n + 7 )",
    ":nth-child(  N- 123)",
    ":nth-child(n- 10)",
    ":nth-child(-n\n- 1)",
    ":nth-child( 23n\n\n+\n\n123 )",
    ":nth-last-child(1n+0)",
    ":nth-last-child(n+0)",
    ":nth-last-child(n)",
    ":nth-last-child(-n+0)",
    ":nth-last-child(-n)",
    ":nth-last-child(N)",
    ":nth-last-child(+n+3)",
    ":nth-last-child( +n + 7 )",
    ":nth-last-child(  N- 123)",
    ":nth-last-child(n- 10)",
    ":nth-last-child(-n\n- 1)",
    ":nth-last-child( 23n\n\n+\n\n123 )",
    ":nth-of-type(1n+0)",
    ":nth-of-type(n+0)",
    ":nth-of-type(n)",
    ":nth-of-type(-n+0)",
    ":nth-of-type(-n)",
    ":nth-of-type(N)",
    ":nth-of-type(+n+3)",
    ":nth-of-type( +n + 7 )",
    ":nth-of-type(  N- 123)",
    ":nth-of-type(n- 10)",
    ":nth-of-type(-n\n- 1)",
    ":nth-of-type( 23n\n\n+\n\n123 )",
    ":nth-last-of-type(1n+0)",
    ":nth-last-of-type(n+0)",
    ":nth-last-of-type(n)",
    ":nth-last-of-type(-n+0)",
    ":nth-last-of-type(-n)",
    ":nth-last-of-type(N)",
    ":nth-last-of-type(+n+3)",
    ":nth-last-of-type( +n + 7 )",
    ":nth-last-of-type(  N- 123)",
    ":nth-last-of-type(n- 10)",
    ":nth-last-of-type(-n\n- 1)",
    ":nth-last-of-type( 23n\n\n+\n\n123 )",
    // parse-has.html
    ":has(a)",
    ":has(#a)",
    ":has(.a)",
    ":has([a])",
    ":has([a=\"b\"])",
    ":has([a|=\"b\"])",
    ":has(:hover)",
    "*:has(.a)",
    ".a:has(.b)",
    ".a:has(> .b)",
    ".a:has(~ .b)",
    ".a:has(+ .b)",
    ".a:has(.b) .c",
    ".a .b:has(.c)",
    ".a .b:has(.c .d)",
    ".a .b:has(.c .d) .e",
    ".a:has(.b:is(.c .d))",
    ".a:is(.b:has(.c) .d)",
    ".a:not(:has(.b))",
    ".a:has(:not(.b))",
    ".a:has(.b):has(.c)",
    "*|*:has(*)",
    ":has(*|*)",
    // parse-has-forgiving-selector.html & parse-has-disallow-nesting-has-inside-has.html
    ":has(:is(:has(*)))",
    ":has(:where(:has(*)))",
    ":has(:is(:has(*), script))",
    ":has(:where(:has(*), script))",
    ":has(:is(.a, 123))",
    // parse-heading.html
    ":heading",
    ":heading(2)",
    ":heading(99999)",
    ":heading(0)",
    ":heading(0, 1, 2)",
    ":heading(0, 1, 2, 3, 4, 5, 6, 7, 8, 9)",
    ":heading(-1)",
    "h1:heading",
    "h1:heading(1)",
    "h1:heading(2)",
    // parse-is.html & parse-where.html
    ":is(ul,ol,.list) > [hidden]",
    ":is(:hover,:focus)",
    "a:is(:not(:hover))",
    ":is(#a)",
    ".a.b ~ :is(.c.d ~ .e.f)",
    ".a.b ~ .c.d:is(span.e + .f, .g.h > .i.j .k)",
    ":where(ul,ol,.list) > [hidden]",
    ":where(:hover,:focus)",
    "a:where(:not(:hover))",
    ":where(#a)",
    ".a.b ~ :where(.c.d ~ .e.f)",
    ".a.b ~ .c.d:where(span.e + .f, .g.h > .i.j .k)",
    // parse-is-where.html (both :is and :where, including forgiving cases)
    ":is(div )",
    ":where(div )",
    ":is(div + bar, div ~ .baz)",
    ":where(div + bar, div ~ .baz)",
    ":is(:is(div))",
    ":where(:is(div))",
    ":is(:where(div))",
    ":where(:where(div))",
    ":host(:is(div))",
    ":host(:where(div))",
    ":host(:is(div ))",
    ":host(:where(div ))",
    ":host(:is(div .foo))",
    ":host(:where(div .foo))",
    ":is(:hover, :active)",
    ":where(:hover, :active)",
    ":is(div):hover",
    ":where(div):hover",
    ":is(div)::before",
    ":where(div)::before",
    ":is(::before)",
    ":where(::before)",
    ":is(div) + bar",
    ":where(div) + bar",
    "::part(foo):is(:hover)",
    "::part(foo):where(:hover)",
    "::part(foo):is([attr='value'])",
    "::part(foo):where([attr='value'])",
    ":not(:is(div))",
    ":not(:where(div))",
    ":not(:is(div .foo))",
    ":not(:where(div .foo))",
    ":is(,,,)",
    ":where(,,,)",
    ":host(:is(,,,))",
    ":host(:where(,,,))",
    ":host(:is(.a, .b+.c, .d))",
    ":host(:where(.a, .b+.c, .d))",
    ":is(::before:HOVER, .a)",
    ":where(::before:HOVER, .a)",
    ":has(:is(:has(.a+.b)))",
    ":has(:where(:has(.a+.b)))",
    ":is(::before:HOVER  )",
    ":where(::before:HOVER  )",
    // parse-not.html
    "button:not([disabled])",
    "*:not(foo)",
    ":not(:link):not(:visited)",
    "*|*:not(*)",
    ":not(:hover)",
    ":not(*|*)",
    "foo:not(bar)",
    ":not(:not(foo))",
    ":not(.a .b)",
    ":not(.a + .b)",
    ":not(.a .b ~ c)",
    ":not(span.a, div.b)",
    ":not(.a .b ~ c, .d .e)",
    ":not(:host)",
    ":not(:host(.a))",
    ":host(:not(.a))",
    ":not(:host(:not(.a)))",
    ":not([disabled][selected])",
    ":not([disabled],[selected])",
    // parse-part.html
    "::part(--foo)",
    "::part(bar)",
    "::part(--)",
    "::part(--0)",
    "::part(foo bar)",
    "::part(-foo bar)",
    "::part(a b c)",
    "::PART(Foo Bar)",
    "::part(a/*comment*/b)",
    "::part(foo):focus",
    "::part(foo):hover",
    "::part(foo):focus-within",
    "::part(foo)::before",
    "::part(foo)::after",
    "::part(foo)::placeholder",
    "::part(foo)::first-line",
    "::part(foo)::first-letter",
    "::part(foo)::file-selector-button",
    "::part(foo)::marker",
    "::part(foo):is(:focus)",
    "::part(foo):not(:hover)",
    "::part(foo):not(:hover, :focus)",
    ":lang(en)::part(foo)",
    ":dir(ltr)::part(foo)",
    "::part(foo):lang(en)",
    "::part(foo):dir(ltr)",
    "::part(foo):disabled",
    "::part(foo):checked",
    "::part(foo):is(ul)",
    "::part(foo):is(nav ul)",
    "::part(foo):where(ul)",
    "::part(foo):where(nav ul)",
    // parse-slotted.html & CSS Scoping Level 1
    "::slotted(bar)",
    "::slotted([attr=\"foo\"])",
    "::slotted(*)",
    "::slotted(.class)",
    "::SLOTTED( div.card )",
    "::slotted(:not(foo))",
    "::slotted(:not(:nth-last-of-type(2)):not([slot=\"foo\"]))",
    "::slotted(:first-child)",
    "::slotted(:hover)",
    "::slotted(:has(:first-child:last-child))",
    "::slotted(div)::before",
    "::slotted(div)::after",
    "::slotted(div)::before:hover",
    "::slotted(li)::marker",
    "::slotted(input)::placeholder",
    "slot[name=\"header\"]::slotted(h2.title)",
    // CSS Scoping Level 1 :host / :host() / :host-context()
    ":host",
    ":HOST",
    ":host(*)",
    ":host(.foo)",
    ":HOST( div#app.dark[dir=rtl] )",
    ":host::before",
    ":host(.active)::after",
    ":host(.a) > slot::slotted(p)",
    ":host::part(inner)",
    ":host-context(*)",
    ":host-context(.dark)",
    ":HOST-CONTEXT( body#app.dark )",
    ":host-context(.dark) .card",
    ":host-context(.dark)::before",
    // parse-state.html
    ":state(--foo)",
    ":state(bar)",
    ":state(--)",
    ":state(--0)",
    ":host(:state(--foo))",
    "my-input[type=\"foo\"]:state(checked)",
    "my-input[type=\"foo\"]:state(--0)::before",
    "my-input[type=\"foo\"]:state(--0)::part(inner)",
    "my-input[type=\"foo\"]:state(--0)::part(inner):state(bar)",
    "::part(inner):state(bar)::before",
    "::part(inner):state(bar)::after",
    // Additional Selectors Level 4 specification examples
    "svg|rect",
    "svg|*",
    "|div",
    "|*",
    "*|div",
    "[ns|attr=\"val\" i]",
    "[attr=\"val\" s]",
    "[attr=\"val\" I]",
    "[attr=\"val\" S]",
    "[attr=val i]",
    "[attr=\"val\"i]",
    "li:nth-child(2n+1 of .important, .featured)",
    "li:nth-last-child(odd of li.visible)",
    "col.selected || td",
    "td:nth-col(2n+1)",
    "td:nth-last-col(3)",
    "p:before",
    "p:after",
    "p:first-line",
    "p:first-letter",
    "p::before:hover",
    "p:lang(en, \"fr-CH\", de-AT)",
    "p:dir(rtl)",
    "u+a",
    "u+b",
    "#\\31 23",
    ".foo\\:bar",
    "div > p + span ~ a",
    "a:any-link:visited:hover:active:focus",
    "input:enabled:read-write:valid:in-range:required",
    ":root > body:not(:empty)",
    "video:playing:muted",
    "dialog:modal:open",
    "section :scope > h2",
];

/// Invalid selectors gathered from WPT `css/selectors/parsing/*.html` and Selectors Level 4 spec.
const WPT_INVALID_SELECTORS: &[&str] = &[
    // invalid-pseudos.html
    ":-internal-animating-full-screen-transition",
    ":-internal-fullscreen-document",
    ":-internal-html-document",
    ":-internal-media-document",
    ":-khtml-drag",
    ":-webkit-animating-full-screen-transition",
    ":-webkit-full-page-media",
    ":-webkit-full-screen-ancestor",
    ":-webkit-full-screen-controls-hidden",
    ":-webkit-full-screen-document",
    "::-apple-attachment-controls-container",
    "::-internal-loading-auto-fill-button",
    // parse-anplusb.html (all 4 nth-* functions x 16 invalid forms = 64 cases)
    ":nth-child(n- 1 2)",
    ":nth-child(n-b1)",
    ":nth-child(n-+1)",
    ":nth-child(n-1n)",
    ":nth-child(-n -b1)",
    ":nth-child(-1n- b1)",
    ":nth-child(-n-13b1)",
    ":nth-child(-n-+1)",
    ":nth-child(-n+n)",
    ":nth-child(+ 1n)",
    ":nth-child(  n +12 3)",
    ":nth-child(  12 n )",
    ":nth-child(+12n-0+1)",
    ":nth-child(+12N -- 1)",
    ":nth-child(+12 N )",
    ":nth-child(+ n + 7)",
    ":nth-last-child(n- 1 2)",
    ":nth-last-child(n-b1)",
    ":nth-last-child(n-+1)",
    ":nth-last-child(n-1n)",
    ":nth-last-child(-n -b1)",
    ":nth-last-child(-1n- b1)",
    ":nth-last-child(-n-13b1)",
    ":nth-last-child(-n-+1)",
    ":nth-last-child(-n+n)",
    ":nth-last-child(+ 1n)",
    ":nth-last-child(  n +12 3)",
    ":nth-last-child(  12 n )",
    ":nth-last-child(+12n-0+1)",
    ":nth-last-child(+12N -- 1)",
    ":nth-last-child(+12 N )",
    ":nth-last-child(+ n + 7)",
    ":nth-of-type(n- 1 2)",
    ":nth-of-type(n-b1)",
    ":nth-of-type(n-+1)",
    ":nth-of-type(n-1n)",
    ":nth-of-type(-n -b1)",
    ":nth-of-type(-1n- b1)",
    ":nth-of-type(-n-13b1)",
    ":nth-of-type(-n-+1)",
    ":nth-of-type(-n+n)",
    ":nth-of-type(+ 1n)",
    ":nth-of-type(  n +12 3)",
    ":nth-of-type(  12 n )",
    ":nth-of-type(+12n-0+1)",
    ":nth-of-type(+12N -- 1)",
    ":nth-of-type(+12 N )",
    ":nth-of-type(+ n + 7)",
    ":nth-last-of-type(n- 1 2)",
    ":nth-last-of-type(n-b1)",
    ":nth-last-of-type(n-+1)",
    ":nth-last-of-type(n-1n)",
    ":nth-last-of-type(-n -b1)",
    ":nth-last-of-type(-1n- b1)",
    ":nth-last-of-type(-n-13b1)",
    ":nth-last-of-type(-n-+1)",
    ":nth-last-of-type(-n+n)",
    ":nth-last-of-type(+ 1n)",
    ":nth-last-of-type(  n +12 3)",
    ":nth-last-of-type(  12 n )",
    ":nth-last-of-type(+12n-0+1)",
    ":nth-last-of-type(+12N -- 1)",
    ":nth-last-of-type(+12 N )",
    ":nth-last-of-type(+ n + 7)",
    // parse-has-disallow-nesting-has-inside-has.html
    ".a:has(.b:has(.c))",
    // parse-has.html
    ":has",
    ".a:has",
    ".a:has b",
    ":has()",
    ":has(123)",
    ":has(.a, 123)",
    // parse-heading.html
    ":heading()",
    ":heading(1.0)",
    ":heading(1.4)",
    ":heading(n)",
    ":heading(odd)",
    ":heading(even)",
    ":heading(2n)",
    ":heading(2n+1)",
    ":heading(2n+2)",
    ":heading(-n+3)",
    ":heading(2n, 3n)",
    ":heading(2, 3n)",
    ":heading(2 of .foo)",
    ":heading(2n of .foo)",
    ":heading(calc(1))",
    ":heading(max(1, 2))",
    ":heading(min(1, 2)",
    ":heading(var(--level))",
    // parse-is-where.html
    ":is(# C4єанйтж╕/┘ГЁжЮХєа▓┐ЁЭБМєаСеЁЭЖА%=[ямм0)",
    // parse-not.html
    ":not()",
    ":not(:not())",
    ":not(::before)",
    ":not(:unknownpseudo)",
    ":not(.a, :unknownpseudo)",
    ":not(:unknownpseudo, .a)",
    ":host(:not(.a .b))",
    // parse-part.html & CSS Shadow Parts invalid cases
    ":part()",
    ":part(0)",
    ":part('foo')",
    ":part([foo])",
    "::part",
    "::part()",
    "::part(   )",
    "::part(foo, bar)",
    "::part(123)",
    "::part(\"foo\")",
    "::part(foo) + ::part(bar)",
    "::part(foo) div",
    "::part(foo).bar",
    "::part(foo)::part(bar)",
    "::part(foo)::slotted(div)",
    "::part(foo):hover::part(bar)",
    "::part(foo):has(li)",
    "::part(foo):first-child",
    "::part(foo):host",
    "::part(foo):host(.a)",
    "::part(foo):host-context(.a)",
    "::part(foo):not(div)",
    "::part(foo):not(:first-child)",
    "::part(foo):not(:hover :focus)",
    // parse-slotted.html & CSS Scoping Level 1 invalid cases
    "::slotted",
    "::slotted()",
    "::slotted(   )",
    "::slotted(0)",
    ":slotted(foo)",
    "::slotted(div p)",
    "::slotted(div > p)",
    "::slotted(div + p)",
    "::slotted(div ~ p)",
    "::slotted(div, span)",
    "::slotted(::before)",
    "::slotted(::part(a))",
    "::slotted(foo):first-child",
    "::slotted(foo):hover",
    "::slotted(foo):focus",
    "::slotted(foo):lang(en)",
    "::slotted(foo):dir(ltr)",
    "::slotted(foo) + ::slotted(bar)",
    "::slotted(foo) div",
    "::slotted(foo).bar",
    "::slotted(foo)::slotted(bar)",
    "::slotted(foo)::part(bar)",
    "::slotted(foo)::before::after",
    // CSS Scoping Level 1 :host() / :host-context() invalid cases
    ":host()",
    ":host(   )",
    ":host(.a .b)",
    ":host(.a > .b)",
    ":host(.a + .b)",
    ":host(.a ~ .b)",
    ":host(.a, .b)",
    ":host(::before)",
    ":host(::part(a))",
    ":host-context",
    ":host-context()",
    ":host-context(   )",
    ":host-context(div .dark)",
    ":host-context(div > .dark)",
    ":host-context(.a, .b)",
    ":host-context(::before)",
    // parse-state.html
    ":state",
    ":state(",
    ":state()",
    ":state(0)",
    ":state(0rem)",
    ":state(url())",
    ":state(foo(1))",
    ":state(:host)",
    "my-input::after:state(foo)",
    "::part(inner):state(bar)::before:state(foo)",
    "::part(inner):state(bar)::after:state(foo)",
    "my-input::first-letter:state(foo)",
    "::slotted(foo):state(foo)",
    // Additional grammar invalid cases
    "",
    "   ",
    ",",
    "div,",
    ",div",
    "div,,p",
    "> div",
    "+ div",
    "~ div",
    "|| div",
    "div >",
    "div > > p",
    "div + ~ p",
    "#123",
    ".123",
    ".",
    "div.",
    "div..a",
    "[]",
    "[=val]",
    "[attr=]",
    "[attr=123]",
    "[attr=\"val\" x]",
    "[attr=\"val\" i s]",
    "[*|*]",
    "ns|",
    "*|",
    "|",
    "::",
    ":",
    ":::before",
    "::before div",
    "::before::after",
    ":nth-of-type(2n of .foo)",
    ":nth-child(2n of)",
    ":nth-child(2n of ::before)",
    ":lang()",
    ":lang(123)",
    ":dir()",
    ":dir(ltr rtl)",
    ":has(::before)",
];

#[test]
fn wpt_valid_selectors() {
    let mut passed = 0;
    for &sel in WPT_VALID_SELECTORS {
        let res = parse_selector_list(sel);
        assert!(res.is_ok(), "expected VALID selector {sel:?}, got {res:?}");
        passed += 1;
    }
    println!("selectors valid: {passed}/{}", WPT_VALID_SELECTORS.len());
}

#[test]
fn wpt_invalid_selectors() {
    let mut passed = 0;
    for &sel in WPT_INVALID_SELECTORS {
        let res = parse_selector_list(sel);
        assert!(
            res.is_err(),
            "expected INVALID selector {sel:?}, got {res:?}"
        );
        passed += 1;
    }
    println!(
        "selectors invalid: {passed}/{}",
        WPT_INVALID_SELECTORS.len()
    );
}

#[test]
fn selector_ast_details() {
    // Namespaces & attribute matchers + i/s flags
    let list = parse_selector_list("svg|rect[xlink|href^='https://' i][data-x=foo s]").unwrap();
    assert_eq!(list.selectors.len(), 1);
    let c = &list.selectors[0].first;
    match c.type_selector {
        Some(TypeSelector::Type {
            namespace: NamespacePrefix::Named(ns),
            name,
        }) => {
            assert_eq!(list.str(ns), "svg");
            assert_eq!(list.str(name), "rect");
        }
        other => panic!("unexpected type selector: {other:?}"),
    }
    assert_eq!(c.subclasses.len(), 2);
    match &c.subclasses[0] {
        SubclassSelector::Attribute(a) => {
            assert!(matches!(a.namespace, NamespacePrefix::Named(ns) if list.str(ns) == "xlink"));
            assert_eq!(list.str(a.name), "href");
            let m = a.matcher.unwrap();
            assert_eq!(m.op, AttributeOp::Prefix);
            assert_eq!(list.str(m.value), "https://");
            assert_eq!(m.case_sensitivity, Some(CaseSensitivity::Insensitive));
        }
        other => panic!("unexpected subclass: {other:?}"),
    }
    match &c.subclasses[1] {
        SubclassSelector::Attribute(a) => {
            assert_eq!(a.namespace, NamespacePrefix::None);
            assert_eq!(list.str(a.name), "data-x");
            let m = a.matcher.unwrap();
            assert_eq!(m.op, AttributeOp::Exact);
            assert_eq!(list.str(m.value), "foo");
            assert_eq!(m.case_sensitivity, Some(CaseSensitivity::Sensitive));
        }
        other => panic!("unexpected subclass: {other:?}"),
    }

    // All combinators including column `||` and `u+a` (not unicode-range!)
    let list = parse_selector_list("col.a || td > u+a ~ span em").unwrap();
    let sel = &list.selectors[0];
    let combs: Vec<Combinator> = sel.rest.iter().map(|(c, _)| *c).collect();
    assert_eq!(
        combs,
        vec![
            Combinator::Column,
            Combinator::Child,
            Combinator::NextSibling,
            Combinator::SubsequentSibling,
            Combinator::Descendant,
        ]
    );

    // :nth-child(An+B of S)
    let list = parse_selector_list("li:nth-child(2n+1 of .hot, #top)").unwrap();
    match &list.selectors[0].first.subclasses[0] {
        SubclassSelector::PseudoClass(PseudoClass::NthChild { an_plus_b, of }) => {
            assert_eq!(*an_plus_b, AnPlusB::new(2, 1));
            assert_eq!(of.as_ref().unwrap().len(), 2);
        }
        other => panic!("unexpected pseudo-class: {other:?}"),
    }

    // Forgiving selector list drops invalid entries while preserving valid ones
    let forgiving = parse_forgiving_selector_list("div, :unknown, #ok, .bad..class, span").unwrap();
    assert_eq!(forgiving.selectors.len(), 3);

    // Forgiving inside :has(:is(:has(*), script)) drops :has(*), keeps script
    let has_is = parse_selector_list(":has(:is(:has(*), script))").unwrap();
    match &has_is.selectors[0].first.subclasses[0] {
        SubclassSelector::PseudoClass(PseudoClass::Has(rels)) => {
            assert_eq!(rels.len(), 1);
            match &rels[0].selector.first.subclasses[0] {
                SubclassSelector::PseudoClass(PseudoClass::Is(inner)) => {
                    assert_eq!(inner.len(), 1);
                }
                other => panic!("unexpected inner: {other:?}"),
            }
        }
        other => panic!("unexpected outer: {other:?}"),
    }

    // Relative selector list API
    let rels = parse_relative_selector_list("> .a, + .b, ~ .c, .d").unwrap();
    assert_eq!(
        rels.selectors
            .iter()
            .map(|r| r.combinator)
            .collect::<Vec<_>>(),
        vec![
            Combinator::Child,
            Combinator::NextSibling,
            Combinator::SubsequentSibling,
            Combinator::Descendant,
        ]
    );
    let forgiving_rels = parse_forgiving_relative_selector_list("> .a, ???, + .b").unwrap();
    assert_eq!(forgiving_rels.selectors.len(), 2);

    // Pseudo-element details
    let pe = parse_selector_list("x-el::part(a b):hover::before").unwrap();
    assert_eq!(pe.selectors[0].first.pseudo_elements.len(), 2);
    assert!(matches!(
        &pe.selectors[0].first.pseudo_elements[0].pseudo_element,
        PseudoElement::Part(parts) if parts.len() == 2
    ));
}

#[test]
fn selector_specificity_spec_examples() {
    let cases: &[(&str, (u32, u32, u32))] = &[
        // Selectors Level 4 §17 examples
        ("*", (0, 0, 0)),
        ("li", (0, 0, 1)),
        ("ul li", (0, 0, 2)),
        ("ul ol+li", (0, 0, 3)),
        ("h1 + *[rel=up]", (0, 1, 1)),
        ("ul ol li.red", (0, 1, 3)),
        ("li.red.level", (0, 2, 1)),
        ("#x34y", (1, 0, 0)),
        ("#s12:not(foo)", (1, 0, 1)),
        (".foo :is(.bar, #baz)", (1, 1, 0)),
        // :where() always contributes (0, 0, 0)
        (":where(#a, .b, div)", (0, 0, 0)),
        ("div:where(#id.cls)", (0, 0, 1)),
        // :is() takes maximum specificity of valid arguments
        (":is(#a, .b.c, div)", (1, 0, 0)),
        (":is(:unknown, .b, span)", (0, 1, 0)),
        (":is(:unknown)", (0, 0, 0)),
        // :not() takes maximum specificity of arguments (does not add 0,1,0 itself)
        (":not(div)", (0, 0, 1)),
        (":not(#a, .b)", (1, 0, 0)),
        // :has() takes maximum specificity of relative selector arguments
        ("a:has(> img)", (0, 0, 2)),
        ("a:has(> #hero, .thumb)", (1, 0, 1)),
        // :nth-child with and without `of S`
        ("li:nth-child(2n+1)", (0, 1, 1)),
        ("li:nth-child(2n+1 of .foo)", (0, 2, 1)),
        ("li:nth-child(2n+1 of .foo, #bar)", (1, 1, 1)),
        ("li:nth-last-child(odd of .a.b)", (0, 3, 1)),
        // Pseudo-elements, ::part, ::slotted, :host, :host-context
        ("p::before", (0, 0, 2)),
        ("p:first-line", (0, 0, 2)),
        ("x-el::part(btn):hover", (0, 1, 2)),
        ("::part(a)", (0, 0, 1)),
        ("::part(a b c)", (0, 0, 1)),
        ("x-el.active::part(a b):hover::before", (0, 2, 3)),
        ("::slotted(*)", (0, 0, 1)),
        ("::slotted(p)", (0, 0, 2)),
        ("::slotted(.item)", (0, 1, 1)),
        ("::slotted(#hero.card[open])", (1, 2, 1)),
        ("slot[name=\"a\"]::slotted(div.x)", (0, 2, 3)),
        ("::slotted(p)::before", (0, 0, 3)),
        (":host", (0, 1, 0)),
        (":host(*)", (0, 1, 0)),
        (":host(div)", (0, 1, 1)),
        (":host(.dark)", (0, 2, 0)),
        (":host(#app.dark[dir=rtl])", (1, 3, 0)),
        (":host(:where(#id))", (0, 1, 0)),
        (":host(:is(#id, .foo))", (1, 1, 0)),
        (":host-context(*)", (0, 1, 0)),
        (":host-context(.dark)", (0, 2, 0)),
        (":host-context(body#app.dark) .item", (1, 3, 1)),
        // Ordering verification via list max_specificity
        ("div, #id, .cls", (1, 0, 0)),
    ];

    for &(sel, (a, b, c)) in cases {
        let parsed =
            parse_selector_list(sel).unwrap_or_else(|e| panic!("failed to parse {sel:?}: {e:?}"));
        assert_eq!(
            parsed.max_specificity(),
            Specificity::new(a, b, c),
            "wrong specificity for {sel:?}"
        );
    }

    assert!(Specificity::new(1, 0, 0) > Specificity::new(0, 99, 99));
    assert!(Specificity::new(0, 1, 0) > Specificity::new(0, 0, 99));
    println!("specificity cases: {}/{}", cases.len(), cases.len());
}

#[test]
fn css_scoping_selector_ast_details() {
    // :host -> Simple("host")
    let host = parse_selector_list(":HOST").unwrap();
    assert!(matches!(
        &host.selectors[0].first.subclasses[0],
        SubclassSelector::PseudoClass(PseudoClass::Simple(id)) if host.str(*id) == "host"
    ));

    // :host(.foo#bar) -> Host(CompoundSelector)
    let host_fn = parse_selector_list(":host(.foo#bar)").unwrap();
    match &host_fn.selectors[0].first.subclasses[0] {
        SubclassSelector::PseudoClass(PseudoClass::Host(c)) => {
            assert_eq!(c.subclasses.len(), 2);
        }
        other => panic!("unexpected :host(...) AST: {other:?}"),
    }

    // :host-context(body.dark) -> HostContext(CompoundSelector)
    let host_ctx = parse_selector_list(":host-context(body.dark)").unwrap();
    match &host_ctx.selectors[0].first.subclasses[0] {
        SubclassSelector::PseudoClass(PseudoClass::HostContext(c)) => {
            assert!(matches!(
                c.type_selector,
                Some(TypeSelector::Type { name, .. }) if host_ctx.str(name) == "body"
            ));
            assert_eq!(c.subclasses.len(), 1);
        }
        other => panic!("unexpected :host-context(...) AST: {other:?}"),
    }

    // ::slotted(p.lead)::before -> [Slotted(p.lead), Simple("before")]
    let slotted = parse_selector_list("slot::slotted(p.lead)::before").unwrap();
    let pes = &slotted.selectors[0].first.pseudo_elements;
    assert_eq!(pes.len(), 2);
    assert!(matches!(&pes[0].pseudo_element, PseudoElement::Slotted(_)));
    assert!(matches!(
        &pes[1].pseudo_element,
        PseudoElement::Simple(id) if slotted.str(*id) == "before"
    ));

    // ::PART(Foo Bar) preserves part identifier case and splits cleanly.
    let part = parse_selector_list("::PART(Foo Bar)").unwrap();
    match &part.selectors[0].first.pseudo_elements[0].pseudo_element {
        PseudoElement::Part(names) => {
            let strs: Vec<&str> = names.iter().map(|&id| part.str(id)).collect();
            assert_eq!(strs, vec!["Foo", "Bar"]);
        }
        other => panic!("unexpected ::part(...) AST: {other:?}"),
    }

    // ::part(foo):is(:hover :focus) drops the invalid complex selector forgivingly.
    let part_is = parse_selector_list("::part(foo):is(:hover :focus, :active)").unwrap();
    match &part_is.selectors[0].first.pseudo_elements[0].pseudo_classes[0] {
        PseudoClass::Is(list) => assert_eq!(list.len(), 1),
        other => panic!("unexpected :is(...) after ::part: {other:?}"),
    }
}
