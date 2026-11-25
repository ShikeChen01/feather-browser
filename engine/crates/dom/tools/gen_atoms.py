"""Generates src/atom_table.rs: the static table of interned names.

Run from anywhere:  python crates/dom/tools/gen_atoms.py
The table is sorted bytewise so a name can be found by binary search, and
each name gets a constant in `feather_dom::atom`.
"""

import os
import re

HTML_ELEMENTS = """
a abbr acronym address applet area article aside audio b base basefont bdi bdo
bgsound big blink blockquote body br button canvas caption center cite code col
colgroup data datalist dd del details dfn dialog dir div dl dt em embed
fieldset figcaption figure font footer form frame frameset h1 h2 h3 h4 h5 h6
head header hgroup hr html i iframe image img input ins isindex kbd keygen
label legend li link listing main map mark marquee menu menuitem meta meter
multicol nav nextid nobr noembed noframes noscript object ol optgroup option
output p param picture plaintext pre progress q rb rp rt rtc ruby s samp
script search section select selectedcontent slot small source spacer span
strike strong style sub summary sup table tbody td template textarea tfoot th
thead time title tr track tt u ul var video wbr xmp
"""

MATHML_ELEMENTS = """
math mi mo mn ms mtext annotation-xml mglyph malignmark annotation semantics
mrow mfrac msqrt mroot mstyle merror mpadded mphantom mfenced menclose msub
msup msubsup munder mover munderover mmultiscripts mtable mtr mtd maction
mspace mprescripts none mlabeledtr maligngroup
"""

# SVG element names whose case the parser has to restore (13.2.6.5).
SVG_CAMEL_ELEMENTS = """
altGlyph altGlyphDef altGlyphItem animateColor animateMotion animateTransform
clipPath feBlend feColorMatrix feComponentTransfer feComposite
feConvolveMatrix feDiffuseLighting feDisplacementMap feDistantLight
feDropShadow feFlood feFuncA feFuncB feFuncG feFuncR feGaussianBlur feImage
feMerge feMergeNode feMorphology feOffset fePointLight feSpecularLighting
feSpotLight feTile feTurbulence foreignObject glyphRef linearGradient
radialGradient textPath
"""

SVG_ELEMENTS = """
svg animate circle color-profile cursor defs desc ellipse filter font-face
font-face-format font-face-name font-face-src font-face-uri g glyph hkern
line marker mask metadata missing-glyph mpath path pattern polygon polyline
rect set stop switch symbol text tref tspan use view vkern
"""

# SVG attribute names whose case the parser has to restore (13.2.6.1).
SVG_CAMEL_ATTRIBUTES = """
attributeName attributeType baseFrequency baseProfile calcMode clipPathUnits
diffuseConstant edgeMode filterUnits glyphRef gradientTransform gradientUnits
kernelMatrix kernelUnitLength keyPoints keySplines keyTimes lengthAdjust
limitingConeAngle markerHeight markerUnits markerWidth maskContentUnits
maskUnits numOctaves pathLength patternContentUnits patternTransform
patternUnits pointsAtX pointsAtY pointsAtZ preserveAlpha preserveAspectRatio
primitiveUnits refX refY repeatCount repeatDur requiredExtensions
requiredFeatures specularConstant specularExponent spreadMethod startOffset
stdDeviation stitchTiles surfaceScale systemLanguage tableValues targetX
targetY textLength viewBox viewTarget xChannelSelector yChannelSelector
zoomAndPan
"""

ATTRIBUTES = """
abbr accept accept-charset accesskey action align alink allow alt archive
async autocapitalize autocomplete autofocus autoplay axis background bgcolor
border cellpadding cellspacing char charoff charset checked cite class
classid clear code codebase codetype color cols colspan compact content
contenteditable controls coords crossorigin data datetime declare decoding
default defer dir dirname disabled download draggable encoding enctype
enterkeyhint face fetchpriority for form formaction formenctype formmethod
formnovalidate formtarget frame frameborder headers height hidden high href
hreflang hspace http-equiv id inert inputmode integrity is ismap itemid
itemprop itemref itemscope itemtype kind label lang language link list
loading longdesc loop low marginheight marginwidth max maxlength media method
min minlength multiple muted name nohref nonce noresize noshade novalidate
nowrap object onclick onerror onload open optimum part pattern ping
placeholder playsinline popover poster preload profile prompt readonly
referrerpolicy rel required rev reversed role rows rowspan rules sandbox
scheme scope scrolling selected shadowrootclonable
shadowrootcustomelementregistry shadowrootdelegatesfocus shadowrootmode
shadowrootserializable shadowrootslotassignment shape size sizes slot span
spellcheck src srcdoc srclang srcset standby start step style summary
tabindex target text title translate type usemap valign value valuetype
version vlink vspace width wrap
actuate arcrole show space xlink xmlns
xlink:actuate xlink:arcrole xlink:href xlink:role xlink:show xlink:title
xlink:type xml:lang xml:space xmlns:xlink
definitionurl definitionURL
cx cy d dx dy fill fill-opacity fill-rule font-family font-size font-weight
offset opacity points r rx ry stop-color stop-opacity stroke stroke-dasharray
stroke-linecap stroke-linejoin stroke-opacity stroke-width text-anchor
transform x x1 x2 y y1 y2 display mathvariant
"""


def words(block):
    return block.split()


def const_name(name):
    # camelCase -> CAMEL_CASE, anything that is not alphanumeric -> '_'.
    s = re.sub(r"(?<=[a-z0-9])(?=[A-Z])", "_", name)
    s = re.sub(r"[^A-Za-z0-9]", "_", s)
    return s.upper()


def main():
    names = {""}
    for block in (HTML_ELEMENTS, MATHML_ELEMENTS, SVG_ELEMENTS, ATTRIBUTES):
        names.update(words(block))
    for block in (SVG_CAMEL_ELEMENTS, SVG_CAMEL_ATTRIBUTES):
        for w in words(block):
            names.add(w)
            names.add(w.lower())

    ordered = sorted(names, key=lambda s: s.encode("utf-8"))
    consts = {}
    for n in ordered:
        c = "EMPTY" if n == "" else const_name(n)
        if c in consts:
            raise SystemExit(f"constant clash: {n!r} and {consts[c]!r} -> {c}")
        consts[c] = n

    out = []
    out.append("// Generated by tools/gen_atoms.py. Do not edit by hand.")
    out.append("")
    out.append("use super::Atom;")
    out.append("")
    out.append("/// The names known at compile time, sorted bytewise. An [`Atom`] below")
    out.append("/// `STATIC_NAMES.len()` is an index into this table.")
    out.append(f"pub(crate) static STATIC_NAMES: [&str; {len(ordered)}] = [")
    for n in ordered:
        out.append(f'    "{n}",')
    out.append("];")
    out.append("")
    for i, n in enumerate(ordered):
        c = "EMPTY" if n == "" else const_name(n)
        out.append(f"/// `{n}`" if n else "/// The empty name.")
        out.append(f"pub const {c}: Atom = Atom({i});")
    out.append("")

    here = os.path.dirname(os.path.abspath(__file__))
    path = os.path.join(here, "..", "src", "atom_table.rs")
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(out))
    print(f"{len(ordered)} names -> {os.path.normpath(path)}")


if __name__ == "__main__":
    main()
