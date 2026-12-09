//! From the document and its styles to the box tree (CSS 2.1 sections
//! 9.2, 12 and 17.2.1), and from the inline-level boxes of each block
//! container to its list of inline items with their text collapsed
//! (CSS Text 3 section 4.1.1) and measured.
//!
//! Everything here walks with explicit stacks: the depth of the document
//! costs memory, never call stack.

use std::collections::HashMap;
use std::sync::Arc;

use feather_dom::{Document, Namespace, NodeId, NodeKind, atom};
use feather_forms::FormState;
use feather_style::{
    BackgroundImage, ComputedStyle, Content, ContentItem, Display, Float, ListStyleImage,
    ListStylePosition, ListStyleType, Overflow, Position, Styles, TextTransform, WhiteSpace,
};

use crate::controls::{self, CONTROL_BASE, Control, ControlKind, MAX_CANVAS_SIZE, Spec};
use crate::fonts::{NO_IMAGE, Resources};
use crate::lists;
use crate::tree::{BoxId, Item, ItemKind, Kind, LBox, NIL, Tree, flag};

/// Boxes nested deeper than this are attached to their ancestor at this
/// depth instead (as an HTML parser flattens a tree that is too deep).
pub(crate) const MAX_BOX_DEPTH: u32 = 20_000;

/// Where the text of a text box comes from.
#[derive(Clone, Copy)]
enum TextSrc {
    Node(NodeId),
    /// A range of `Builder::owned`: generated content.
    Owned(u32, u32),
}

/// No text.
const NO_TEXT: u32 = u32::MAX;

enum Children {
    /// Fast path: light-tree sibling chain (zero allocation).
    Light(Option<NodeId>),
    /// Flat-tree children list (allocated only for shadow `<slot>` elements).
    Flat { list: Vec<NodeId>, index: usize },
}

struct Frame {
    /// The node whose children are being added.
    node: NodeId,
    children: Children,
    /// The box the children go into.
    box_id: BoxId,
    /// The frame made `box_id` (and must finish it); false for the
    /// document and for `display: contents`.
    owns_box: bool,
    /// The node is an element that may have an `::after`.
    element: bool,
    depth: u32,
}

struct CounterInstance {
    value: i32,
    /// Index of the frame whose closing ends the counter's scope.
    owner: u32,
    /// What a list item adds to it (the `list-item` counter only).
    step: i32,
}

pub(crate) struct Builder<'a, 'r> {
    doc: &'a Document,
    styles: &'a Styles,
    res: &'r mut Resources<'a>,
    pub t: Tree,
    text_src: Vec<TextSrc>,
    owned: String,
    anon_styles: HashMap<(u32, u8), u32>,
    pseudo_styles: HashMap<[usize; 9], u32>,
    stack: Vec<Frame>,
    counter_ids: HashMap<String, u32>,
    counters: Vec<Vec<CounterInstance>>,
    /// (frame index, counter id) for every live counter instance, in the
    /// order they were made.
    counter_log: Vec<(u32, u32)>,
    quote_depth: i32,
    list_item_counter: u32,
    root_seen: bool,
    /// The name of the element whose boxes are being made.
    node_name: u16,
    name_ids: HashMap<feather_dom::Atom, u16>,
    /// `(block_box, fl_style_id)` collected for elements matching `::first-line`.
    raw_first_lines: Vec<(BoxId, u32)>,
    /// The live state of the page's form controls, if it is being used.
    forms: Option<&'a FormState>,
    /// The element with focus: a text control shows its caret.
    focused: Option<NodeId>,
    /// Stands in for `forms` when there is none: every control shows its
    /// attributes.
    empty_forms: FormState,
    /// By box: whether right-to-left `bidi-override` reaches its text
    /// through inline boxes (0 not known, 1 no, 2 yes). Made the first
    /// time the walk up is long (text deep in nested inline boxes).
    override_memo: Vec<u8>,
    /// By block: the block whose first line an outside marker before it
    /// moves into (0 not known, 1 none, the box plus 2). Made the first
    /// time the walk down is long (list items nested in list items).
    marker_memo: Vec<u32>,
}

fn style_key(style: &ComputedStyle) -> [usize; 9] {
    [
        Arc::as_ptr(&style.font) as usize,
        Arc::as_ptr(&style.text) as usize,
        Arc::as_ptr(&style.layout) as usize,
        Arc::as_ptr(&style.size) as usize,
        Arc::as_ptr(&style.margin) as usize,
        Arc::as_ptr(&style.padding) as usize,
        Arc::as_ptr(&style.border) as usize,
        Arc::as_ptr(&style.paint) as usize,
        Arc::as_ptr(&style.flex) as usize,
    ]
}

fn is_collapsible_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

/// True if text with this content makes no box of its own between
/// blocks: only white space that collapses away (CSS 2.1 section 9.2.2.1).
fn is_ws_only(text: &str, white_space: WhiteSpace) -> bool {
    if !white_space.collapses_spaces() {
        return text.is_empty();
    }
    let keeps_newlines = white_space.preserves_newlines();
    text.chars()
        .all(|ch| is_collapsible_space(ch) && !(keeps_newlines && ch == '\n'))
}

fn parse_span(value: Option<&str>, min: u32, max: u32, default: u32) -> u32 {
    let Some(value) = value else {
        return default;
    };
    let digits: String = value
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .take(9)
        .collect();
    match digits.parse::<u32>() {
        Ok(number) => number.clamp(min, max),
        Err(_) => default,
    }
}

fn parse_int(value: Option<&str>) -> Option<i32> {
    let value = value?.trim();
    let (negative, digits) = match value.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, value.strip_prefix('+').unwrap_or(value)),
    };
    let digits: String = digits
        .chars()
        .take_while(char::is_ascii_digit)
        .take(10)
        .collect();
    let number = digits.parse::<i64>().ok()?;
    let number = if negative { -number } else { number };
    Some(number.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
}

impl<'a, 'r> Builder<'a, 'r> {
    pub(crate) fn new(
        doc: &'a Document,
        styles: &'a Styles,
        res: &'r mut Resources<'a>,
        viewport: (f32, f32),
    ) -> Builder<'a, 'r> {
        let mut style_table: Vec<ComputedStyle> = styles.unique().to_vec();
        if style_table.is_empty() {
            style_table.push(ComputedStyle::initial());
        }
        let style_font = vec![u32::MAX; style_table.len()];
        let clean = |value: f32| {
            if value.is_finite() {
                value.clamp(0.0, 1.0e7)
            } else {
                0.0
            }
        };
        let tree = Tree {
            boxes: Vec::new(),
            styles: style_table,
            style_font,
            style_bg: Vec::new(),
            fonts: Vec::new(),
            images: Vec::new(),
            text: String::new(),
            items: Vec::new(),
            advances: Vec::new(),
            viewport: (clean(viewport.0), clean(viewport.1)),
            max_depth: 0,
            names: vec![Box::from("")],
            box_name: Vec::new(),
            in_inline: Vec::new(),
            first_line_boxes: Vec::new(),
            first_line_text: Vec::new(),
            controls: Vec::new(),
            joins: Vec::new(),
            vertical: false,
            combined: std::collections::HashMap::new(),
        };
        Builder {
            doc,
            styles,
            res,
            t: tree,
            text_src: Vec::new(),
            owned: String::new(),
            anon_styles: HashMap::new(),
            pseudo_styles: HashMap::new(),
            stack: Vec::new(),
            counter_ids: HashMap::new(),
            counters: Vec::new(),
            counter_log: Vec::new(),
            quote_depth: 0,
            list_item_counter: 0,
            root_seen: false,
            node_name: 0,
            name_ids: HashMap::new(),
            raw_first_lines: Vec::new(),
            forms: None,
            focused: None,
            empty_forms: FormState::new(),
            override_memo: Vec::new(),
            marker_memo: Vec::new(),
        }
    }

    /// Form controls show what `forms` holds (for a page nobody uses:
    /// what their attributes say), and `focused` shows a caret.
    pub(crate) fn with_forms(
        mut self,
        forms: Option<&'a FormState>,
        focused: Option<NodeId>,
    ) -> Builder<'a, 'r> {
        self.forms = forms;
        self.focused = focused;
        self
    }

    // ----- small helpers -----

    fn new_box(&mut self, kind: Kind, node: Option<NodeId>, style: u32, flags: u32) -> BoxId {
        let style = if (style as usize) < self.t.styles.len() {
            style
        } else {
            0
        };
        self.ensure_font(style);
        let id = self.t.boxes.len() as BoxId;
        self.t.boxes.push(LBox::new(kind, node, style, flags));
        let named = node.is_some() && (kind != Kind::Text || flags & flag::BREAK != 0);
        self.t.box_name.push(if named { self.node_name } else { 0 });
        id
    }

    /// The number of an element's name in the tree's table.
    fn name_id(&mut self, node: NodeId) -> u16 {
        let Some(name) = self.doc.element_name(node) else {
            return 0;
        };
        if let Some(&id) = self.name_ids.get(&name.local) {
            return id;
        }
        let id = if self.t.names.len() < usize::from(u16::MAX) {
            self.t.names.push(Box::from(self.doc.atom_str(name.local)));
            (self.t.names.len() - 1) as u16
        } else {
            0
        };
        self.name_ids.insert(name.local, id);
        id
    }

    fn ensure_font(&mut self, style: u32) {
        let index = style as usize;
        if self.t.style_font.len() < self.t.styles.len() {
            self.t.style_font.resize(self.t.styles.len(), u32::MAX);
        }
        if self.t.style_bg.len() < self.t.styles.len() {
            self.t.style_bg.resize(self.t.styles.len(), None);
        }
        if self.t.style_font[index] == u32::MAX {
            let font = self.res.font_for(&self.t.styles[index]);
            self.t.style_font[index] = font;
            let style = &self.t.styles[index];
            if let BackgroundImage::Url(address) = &style.paint.background_image {
                let repeat = style.paint.background_repeat;
                let zoom = style.font.zoom;
                let mut bg = self
                    .res
                    .background(address, repeat.repeats_x(), repeat.repeats_y());
                // A picture's size is in CSS pixels at zoom 1.
                if zoom != 1.0
                    && let Some(bg) = bg.as_mut()
                {
                    bg.w *= zoom;
                    bg.h *= zoom;
                    bg.tile_w *= zoom;
                    bg.tile_h *= zoom;
                }
                self.t.style_bg[index] = bg;
            }
        }
    }

    /// The style of an anonymous box inside a box with style `parent`.
    fn anon_style(&mut self, parent: u32, display: Display) -> u32 {
        if let Some(&id) = self.anon_styles.get(&(parent, display as u8)) {
            return id;
        }
        let mut style = ComputedStyle::inherit_from(&self.t.styles[parent as usize]);
        if display != Display::Inline {
            Arc::make_mut(&mut style.layout).display = display;
        }
        let id = self.t.styles.len() as u32;
        self.t.styles.push(style);
        self.anon_styles.insert((parent, display as u8), id);
        id
    }

    /// The number of a style that is not in the document's table (a
    /// pseudo-element's).
    fn extra_style(&mut self, style: &ComputedStyle) -> u32 {
        let key = style_key(style);
        if let Some(&id) = self.pseudo_styles.get(&key) {
            return id;
        }
        let id = self.t.styles.len() as u32;
        self.t.styles.push(style.clone());
        self.pseudo_styles.insert(key, id);
        id
    }

    fn html(&self, node: NodeId, name: feather_dom::Atom) -> bool {
        self.doc.is_html_element(node, name)
    }

    /// Whether an absolutely/fixed positioned element would have been
    /// block-level in static flow (CSS 2.1 §10.3.7 / §10.6.4). The style
    /// crate blockifies `display` before layout sees it, so we inspect any
    /// inline `style` attribute `display` declaration and fall back to the
    /// element's HTML UA display type.
    fn is_static_block_level(&self, node: NodeId, display: Display) -> bool {
        if let Some(inline_style) = self.doc.attribute(node, atom::STYLE) {
            let mut explicit: Option<bool> = None;
            for decl in inline_style.split(';') {
                let Some((prop, val)) = decl.split_once(':') else {
                    continue;
                };
                if prop.trim().eq_ignore_ascii_case("display") {
                    let val = val
                        .split('!')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    explicit = match val.as_str() {
                        "inline" | "inline-block" | "inline-table" | "inline-flex"
                        | "inline-grid" => Some(false),
                        "block" | "list-item" | "table" | "flow-root" | "flex" | "grid" => {
                            Some(true)
                        }
                        _ => explicit,
                    };
                }
            }
            if let Some(is_block) = explicit {
                return is_block;
            }
        }
        if matches!(
            display,
            Display::Table | Display::FlowRoot | Display::Flex | Display::Grid | Display::ListItem
        ) {
            return true;
        }
        if self.doc.known_namespace(node) != Some(Namespace::Html) {
            return false;
        }
        let Some(name) = self.doc.element_name(node) else {
            return false;
        };
        matches!(
            self.doc.atom_str(name.local),
            "html"
                | "body"
                | "div"
                | "p"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "address"
                | "article"
                | "aside"
                | "blockquote"
                | "center"
                | "dd"
                | "details"
                | "dialog"
                | "dir"
                | "dl"
                | "dt"
                | "fieldset"
                | "figcaption"
                | "figure"
                | "footer"
                | "form"
                | "header"
                | "hgroup"
                | "hr"
                | "legend"
                | "li"
                | "listing"
                | "main"
                | "menu"
                | "nav"
                | "ol"
                | "plaintext"
                | "pre"
                | "search"
                | "section"
                | "summary"
                | "ul"
                | "xmp"
                | "table"
                | "caption"
                | "colgroup"
                | "col"
                | "thead"
                | "tbody"
                | "tfoot"
                | "tr"
                | "td"
                | "th"
        )
    }

    fn owned_text(&mut self, text: &str) -> u32 {
        let start = self.owned.len() as u32;
        self.owned.push_str(text);
        let id = self.text_src.len() as u32;
        self.text_src.push(TextSrc::Owned(start, text.len() as u32));
        id
    }

    fn add_generated_text(&mut self, parent: BoxId, style: u32, text: &str, extra_flags: u32) {
        if text.is_empty() {
            return;
        }
        let white_space = self.t.styles[style as usize].text.white_space;
        let mut flags = flag::GENERATED | flag::ANON | extra_flags;
        if is_ws_only(text, white_space) {
            flags |= flag::WS_ONLY;
        }
        let source = self.owned_text(text);
        let id = self.new_box(Kind::Text, None, style, flags);
        self.t.boxes[id as usize].a = source;
        self.t.append(parent, id);
    }

    // ----- the walk -----

    fn children_of(&self, node: NodeId) -> Children {
        if let Some(sr) = self.doc.shadow_root(node) {
            return Children::Light(self.doc.first_child(sr));
        }
        if self.doc.is_slot(node) && self.doc.is_in_shadow_tree(node) {
            return Children::Flat {
                list: self.doc.flat_tree_children(node),
                index: 0,
            };
        }
        Children::Light(self.doc.first_child(node))
    }

    pub(crate) fn run(mut self) -> Tree {
        let doc = self.doc;
        let viewport_style = 0;
        let viewport = self.new_box(Kind::Viewport, None, viewport_style, flag::BFC | flag::ANON);
        self.stack.push(Frame {
            node: doc.root(),
            children: Children::Light(doc.first_child(doc.root())),
            box_id: viewport,
            owns_box: true,
            element: false,
            depth: 0,
        });
        let max_visits = doc.node_count().saturating_mul(4).saturating_add(1024);
        let mut visits = 0usize;
        while let Some(frame) = self.stack.last_mut() {
            let next_child = match &mut frame.children {
                Children::Light(slot) => {
                    let c = *slot;
                    if let Some(child) = c {
                        *slot = doc.next_sibling(child);
                    }
                    c
                }
                Children::Flat { list, index } => {
                    let c = list.get(*index).copied();
                    if c.is_some() {
                        *index += 1;
                    }
                    c
                }
            };
            match next_child {
                Some(child) if visits < max_visits => {
                    visits += 1;
                    let (parent_box, depth) = (frame.box_id, frame.depth);
                    match doc.kind(child) {
                        NodeKind::Text => self.add_text(parent_box, child),
                        NodeKind::Element => self.open_element(child, parent_box, depth),
                        _ => {}
                    }
                }
                _ => self.close_frame(),
            }
        }
        if !self.raw_first_lines.is_empty() {
            self.resolve_first_lines();
        }
        self.prepare_inline_contents();
        self.t.fonts = self.res.infos.clone();
        self.t.images = self.res.image_infos.clone();
        self.t.max_depth = self.measure_depth();
        // The tree is complete: give back the room its arenas grew into.
        self.t.boxes.shrink_to_fit();
        self.t.box_name.shrink_to_fit();
        self.t.items.shrink_to_fit();
        self.t.advances.shrink_to_fit();
        self.t.text.shrink_to_fit();
        self.t
    }

    fn close_frame(&mut self) {
        let Some(frame) = self.stack.pop() else {
            return;
        };
        let index = self.stack.len() as u32;
        if frame.element {
            // `::after` is the last child; its own counters are scoped by
            // this frame, which is still the innermost scope here.
            self.stack.push(frame);
            let (node, box_id) = {
                let frame = &self.stack[index as usize];
                (frame.node, frame.box_id)
            };
            self.add_pseudo(node, box_id, true);
            let frame = self.stack.pop();
            self.end_counter_scope(index);
            if let Some(frame) = frame
                && frame.owns_box
            {
                self.first_letter(frame.node, frame.box_id);
                self.finish_box(frame.box_id);
            }
        } else {
            self.end_counter_scope(index);
            if frame.owns_box {
                self.finish_box(frame.box_id);
            }
        }
    }

    fn add_text(&mut self, parent: BoxId, node: NodeId) {
        let Some(text) = self.doc.text(node) else {
            return;
        };
        if text.is_empty() {
            return;
        }
        // Text directly in the viewport (outside the root element) is not
        // rendered.
        if self.t.boxes[parent as usize].kind == Kind::Viewport {
            return;
        }
        let style = self.styles.id(node).unwrap_or(0);
        let white_space = self.styles.get(node).text.white_space;
        let mut flags = 0;
        if is_ws_only(text, white_space) {
            flags |= flag::WS_ONLY;
        }
        if text.chars().all(is_collapsible_space) {
            flags |= flag::SPACES;
        }
        let source = self.text_src.len() as u32;
        self.text_src.push(TextSrc::Node(node));
        let id = self.new_box(Kind::Text, Some(node), style, flags);
        self.t.boxes[id as usize].a = source;
        self.t.append(parent, id);
    }

    fn open_element(&mut self, node: NodeId, parent_box: BoxId, parent_depth: u32) {
        let doc = self.doc;
        let styles = self.styles;
        let style = styles.get(node);
        let display = style.display();
        if display == Display::None {
            return;
        }
        let style_id = styles.id(node).unwrap_or(0);
        let is_root = !self.root_seen && self.t.boxes[parent_box as usize].kind == Kind::Viewport;
        if self.t.boxes[parent_box as usize].kind == Kind::Viewport && !is_root {
            // A second element child of the document: not rendered.
            return;
        }
        if is_root {
            self.root_seen = true;
        }
        self.node_name = self.name_id(node);
        self.element_counters(node, style);

        let too_deep = parent_depth >= MAX_BOX_DEPTH;
        if (display == Display::Contents && !is_root) || too_deep {
            let children = self.children_of(node);
            self.stack.push(Frame {
                node,
                children,
                box_id: parent_box,
                owns_box: false,
                element: true,
                depth: parent_depth,
            });
            self.add_pseudo(node, parent_box, false);
            return;
        }

        let mut flags = 0u32;
        match style.layout.float {
            Float::Left => flags |= flag::FLOAT_LEFT,
            Float::Right => flags |= flag::FLOAT_RIGHT,
            Float::None => {}
        }
        match style.layout.position {
            Position::Absolute => flags |= flag::ABS,
            Position::Fixed => flags |= flag::FIXED,
            Position::Relative | Position::Sticky => flags |= flag::REL,
            Position::Static => {}
        }
        if flags & flag::POSITIONED_OUT != 0 && self.is_static_block_level(node, display) {
            flags |= flag::WAS_BLOCK;
        }
        if is_root {
            // The root element establishes a BFC; it may still float or be
            // positioned against the initial containing block.
            flags |= flag::ROOT | flag::BFC;
        }
        let node_id = Some(node);

        // Elements that are not their children.
        if self.html(node, atom::BR) {
            let id = self.new_box(Kind::Text, node_id, style_id, flag::BREAK);
            self.t.boxes[id as usize].a = NO_TEXT;
            self.t.append(parent_box, id);
            return;
        }
        if self.html(node, atom::WBR) {
            self.add_generated_text(parent_box, style_id, "\u{200B}", 0);
            return;
        }
        if let Some(replaced) = self.replaced_element(node) {
            // Internal table display types (other than columns, which remain
            // block-level replaced) on a replaced element fall back to
            // inline-level (CSS Display 3).
            let inline_level = display.is_inline_level()
                || matches!(
                    display,
                    Display::TableRowGroup
                        | Display::TableHeaderGroup
                        | Display::TableFooterGroup
                        | Display::TableRow
                        | Display::TableCell
                        | Display::TableCaption
                );
            match replaced {
                Replaced::Image(image) => {
                    let mut flags = flags;
                    if inline_level && flags & flag::OUT_OF_FLOW == 0 {
                        flags |= flag::INLINE_LEVEL;
                    }
                    let id = self.new_box(Kind::Replaced, node_id, style_id, flags);
                    self.t.boxes[id as usize].a = image;
                    self.t.append(parent_box, id);
                    return;
                }
                Replaced::Empty { default_size } => {
                    let mut flags = flags | flag::NO_IMAGE;
                    if inline_level && flags & flag::OUT_OF_FLOW == 0 {
                        flags |= flag::INLINE_LEVEL;
                    }
                    let id = self.new_box(Kind::Replaced, node_id, style_id, flags);
                    self.t.boxes[id as usize].a = NO_IMAGE;
                    self.t.boxes[id as usize].b = u32::from(default_size);
                    self.t.append(parent_box, id);
                    return;
                }
                Replaced::Control(spec) => {
                    let mut flags = flags;
                    if inline_level && flags & flag::OUT_OF_FLOW == 0 {
                        flags |= flag::INLINE_LEVEL;
                    }
                    let id = self.new_box(Kind::Replaced, node_id, style_id, flags);
                    let index = self.add_control(*spec, style_id);
                    self.t.boxes[id as usize].a = NO_IMAGE;
                    self.t.boxes[id as usize].b = CONTROL_BASE.saturating_add(index);
                    self.t.append(parent_box, id);
                    return;
                }
                Replaced::AltText(alt) => {
                    // The alternative text, in an inline box, or in an
                    // inline-block when the element has a size.
                    let sized = !style.size.width.is_auto() || !style.size.height.is_auto();
                    let block = !inline_level || sized || flags & flag::OUT_OF_FLOW != 0;
                    let id = if block {
                        let mut flags = flags | flag::BFC;
                        if inline_level && flags & flag::OUT_OF_FLOW == 0 {
                            flags |= flag::INLINE_LEVEL;
                        }
                        self.new_box(Kind::Block, node_id, style_id, flags)
                    } else {
                        self.new_box(Kind::Inline, node_id, style_id, flags & flag::REL)
                    };
                    self.t.append(parent_box, id);
                    let text_style = self.anon_style(style_id, Display::Inline);
                    self.add_generated_text(id, text_style, &alt, 0);
                    self.finish_box(id);
                    return;
                }
            }
        }

        let (box_id, depth) = self.make_element_box(
            node_id,
            style_id,
            style,
            display,
            flags,
            parent_box,
            parent_depth,
        );
        let parent_is_root = self.t.boxes[parent_box as usize].has(flag::ROOT)
            || (self.t.boxes[parent_box as usize].kind == Kind::Table
                && self.t.boxes[parent_box as usize].parent != NIL
                && self.t.boxes[self.t.boxes[parent_box as usize].parent as usize]
                    .has(flag::ROOT));
        if self.html(node, atom::BODY) && parent_is_root && box_id != NIL {
            self.t.boxes[box_id as usize].flags |= flag::BODY;
        }
        if self.html(node, atom::BUTTON) && box_id != NIL {
            self.fill_empty_button(node, box_id, style_id);
        }
        if self.t.boxes[box_id as usize].kind == Kind::Cell {
            let colspan = parse_span(doc.attribute(node, atom::COLSPAN), 1, 1000, 1);
            let rowspan = parse_span(doc.attribute(node, atom::ROWSPAN), 0, 65534, 1);
            let cell = &mut self.t.boxes[box_id as usize];
            cell.a = if rowspan == 0 { 65534 } else { rowspan };
            cell.b = colspan;
        }
        if matches!(
            self.t.boxes[box_id as usize].kind,
            Kind::Col | Kind::ColGroup
        ) {
            let span = parse_span(doc.attribute(node, atom::SPAN), 1, 1000, 1);
            self.t.boxes[box_id as usize].b = span;
        }
        let children = self.children_of(node);
        self.stack.push(Frame {
            node,
            children,
            box_id,
            owns_box: true,
            element: true,
            depth,
        });
        if self.t.boxes[box_id as usize].has(flag::LIST_ITEM) {
            self.add_marker(box_id, style_id, style);
        }
        if matches!(
            self.t.boxes[box_id as usize].kind,
            Kind::Block | Kind::Cell | Kind::Caption
        ) && let Some(fl) = styles.first_line(node)
        {
            let fl_style = self.extra_style(fl);
            self.raw_first_lines.push((box_id, fl_style));
        }
        self.add_pseudo(node, box_id, false);
    }

    /// Makes the box (or the wrapper and grid boxes of a table) for an
    /// element or pseudo-element and appends it to `parent`. Returns the
    /// box that takes the children, and its depth.
    #[allow(clippy::too_many_arguments)]
    fn make_element_box(
        &mut self,
        node_id: Option<NodeId>,
        style_id: u32,
        style: &ComputedStyle,
        display: Display,
        mut flags: u32,
        parent: BoxId,
        parent_depth: u32,
    ) -> (BoxId, u32) {
        let overflow_clips = !matches!(style.layout.overflow_x, Overflow::Visible | Overflow::Clip)
            || !matches!(style.layout.overflow_y, Overflow::Visible | Overflow::Clip);
        let out_of_flow = flags & flag::OUT_OF_FLOW != 0;
        let kind = match display {
            Display::Inline => Kind::Inline,
            Display::Block | Display::ListItem => {
                if overflow_clips || out_of_flow {
                    flags |= flag::BFC;
                }
                if display == Display::ListItem {
                    flags |= flag::LIST_ITEM;
                }
                Kind::Block
            }
            Display::Flex => {
                flags |= flag::BFC;
                Kind::Flex
            }
            Display::InlineFlex => {
                flags |= flag::BFC;
                if !out_of_flow {
                    flags |= flag::INLINE_LEVEL;
                }
                Kind::Flex
            }
            Display::Grid => {
                flags |= flag::BFC;
                Kind::Grid
            }
            Display::InlineGrid => {
                flags |= flag::BFC;
                if !out_of_flow {
                    flags |= flag::INLINE_LEVEL;
                }
                Kind::Grid
            }
            Display::FlowRoot => {
                flags |= flag::BFC;
                Kind::Block
            }
            Display::InlineBlock => {
                flags |= flag::BFC;
                if !out_of_flow {
                    flags |= flag::INLINE_LEVEL;
                }
                Kind::Block
            }
            Display::Table | Display::InlineTable => {
                let mut wrapper_flags = flags | flag::BFC;
                if display == Display::InlineTable && !out_of_flow {
                    wrapper_flags |= flag::INLINE_LEVEL;
                }
                let wrapper = self.new_box(Kind::TableWrapper, node_id, style_id, wrapper_flags);
                self.t.append(parent, wrapper);
                let grid = self.new_box(Kind::Table, node_id, style_id, flag::BFC);
                self.t.append(wrapper, grid);
                return (grid, parent_depth + 2);
            }
            Display::TableRowGroup => Kind::RowGroup,
            Display::TableHeaderGroup => {
                flags |= flag::HEADER;
                Kind::RowGroup
            }
            Display::TableFooterGroup => {
                flags |= flag::FOOTER;
                Kind::RowGroup
            }
            Display::TableRow => Kind::Row,
            Display::TableColumnGroup => Kind::ColGroup,
            Display::TableColumn => Kind::Col,
            Display::TableCell => {
                flags |= flag::BFC;
                Kind::Cell
            }
            Display::TableCaption => {
                flags |= flag::BFC;
                Kind::Caption
            }
            Display::None | Display::Contents => Kind::Block,
        };
        if kind == Kind::Inline {
            // An inline box is never floated or absolutely positioned (the
            // style has made those blocks already); it can be relative.
            flags &= flag::REL | flag::BEFORE | flag::AFTER;
        }
        if kind.is_table_part() {
            // Internal table boxes are not floated or positioned out of
            // flow (the style blockifies them when they are).
            flags &= !(flag::OUT_OF_FLOW);
        }
        let id = self.new_box(kind, node_id, style_id, flags);
        self.t.append(parent, id);
        (id, parent_depth + 1)
    }

    fn replaced_element(&mut self, node: NodeId) -> Option<Replaced> {
        let doc = self.doc;
        if doc.known_namespace(node) == Some(Namespace::Svg) {
            let image = self.res.inline_svg(node);
            if image != NO_IMAGE {
                return Some(Replaced::Image(image));
            }
            return Some(Replaced::Empty { default_size: true });
        }
        if self.html(node, atom::IMG) {
            if let Some(src) = doc.attribute(node, atom::SRC) {
                let image = self.res.image(src);
                if image != NO_IMAGE {
                    return Some(Replaced::Image(image));
                }
            }
            return Some(match doc.attribute(node, atom::ALT) {
                Some(alt) if !alt.trim().is_empty() => Replaced::AltText(alt.to_string()),
                _ => Replaced::Empty {
                    default_size: false,
                },
            });
        }
        if self.html(node, atom::OBJECT) {
            let image = doc
                .attribute(node, atom::DATA)
                .map_or(NO_IMAGE, |data| self.res.image(data));
            if image != NO_IMAGE {
                return Some(Replaced::Image(image));
            }
            // Without a picture an object shows its children.
            return None;
        }
        if self.html(node, atom::EMBED) {
            let image = doc
                .attribute(node, atom::SRC)
                .map_or(NO_IMAGE, |src| self.res.image(src));
            if image != NO_IMAGE {
                return Some(Replaced::Image(image));
            }
            return Some(Replaced::Empty { default_size: true });
        }
        if self.html(node, atom::INPUT)
            || self.html(node, atom::TEXTAREA)
            || self.html(node, atom::SELECT)
        {
            let forms = self.forms.unwrap_or(&self.empty_forms);
            if let Some(spec) = controls::spec(doc, node, forms, self.focused) {
                return Some(Replaced::Control(Box::new(spec)));
            }
        }
        if self.html(node, atom::INPUT) {
            let kind = doc.attribute(node, atom::TYPE).unwrap_or("text");
            if kind.eq_ignore_ascii_case("image") {
                let image = doc
                    .attribute(node, atom::SRC)
                    .map_or(NO_IMAGE, |src| self.res.image(src));
                if image != NO_IMAGE {
                    return Some(Replaced::Image(image));
                }
                return Some(match doc.attribute(node, atom::ALT) {
                    Some(alt) if !alt.trim().is_empty() => Replaced::AltText(alt.to_string()),
                    _ => Replaced::AltText("Submit".to_string()),
                });
            }
            let label = match doc.attribute(node, atom::VALUE) {
                Some(value) => value.to_string(),
                None if kind.eq_ignore_ascii_case("submit") => "Submit".to_string(),
                None if kind.eq_ignore_ascii_case("reset") => "Reset".to_string(),
                None => String::new(),
            };
            if label.trim().is_empty() {
                return None;
            }
            return Some(Replaced::AltText(label));
        }
        if self.html(node, atom::CANVAS) {
            // HTML 4.12.5: the canvas's intrinsic size is its bitmap's,
            // `width` and `height` (300 by 150 when missing or invalid).
            let dimension = |name, default: u32| match doc.attribute(node, name) {
                Some(value) => {
                    let digits: String = value
                        .trim_start_matches([' ', '\t', '\n', '\r', '\x0c'])
                        .chars()
                        .take_while(char::is_ascii_digit)
                        .take(9)
                        .collect();
                    digits
                        .parse::<u32>()
                        .map_or(default, |number| number.min(MAX_CANVAS_SIZE))
                }
                None => default,
            };
            let width = dimension(atom::WIDTH, 300);
            let height = dimension(atom::HEIGHT, 150);
            return Some(Replaced::Image(self.res.canvas(node, width, height)));
        }
        if self.html(node, atom::VIDEO) {
            // Its current frame, or its `poster` image when no live frame is active.
            return Some(Replaced::Image(
                self.res.video(node, doc.attribute(node, atom::POSTER)),
            ));
        }
        if self.html(node, atom::IFRAME) {
            return Some(Replaced::Empty { default_size: true });
        }
        None
    }

    /// Measures a form control and files it in the tree: its number.
    fn add_control(&mut self, spec: Spec, style: u32) -> u32 {
        self.ensure_font(style);
        let font = self.t.style_font.get(style as usize).copied().unwrap_or(0);
        let info = self.res.infos.get(font as usize).copied().unwrap_or_default();
        let size = self
            .t
            .styles
            .get(style as usize)
            .map_or(16.0, |style| style.font.size);
        let size = if size.is_finite() {
            size.clamp(0.0, 10_000.0)
        } else {
            16.0
        };
        let (ascent, descent) = if info.ascent + info.descent > 0.0 {
            (info.ascent, info.descent)
        } else {
            ((size * 0.9).round(), (size * 0.25).round())
        };
        let line = (ascent + descent).max(1.0);

        let start = self.t.text.len() as u32;
        self.t.text.push_str(&spec.text);
        let adv = self.t.advances.len();
        for (index, piece) in spec.text.split('\n').enumerate() {
            if index > 0 {
                self.t.advances.push(0.0);
            }
            if !piece.is_empty() {
                self.res.measure(font, piece, &mut self.t.advances);
            }
        }
        let chars = spec.text.chars().count();
        self.t.advances.resize(adv + chars, 0.0);
        let text_width: f32 = self.t.advances[adv..].iter().sum();
        let mut scratch = Vec::new();
        self.res.measure(font, "0", &mut scratch);
        let zero = scratch
            .first()
            .copied()
            .filter(|width| width.is_finite() && *width > 0.0)
            .unwrap_or(size * 0.5);
        let mut widest = 0.0f32;
        if matches!(spec.kind, ControlKind::Select | ControlKind::ListBox) {
            for option in &spec.options {
                scratch.clear();
                self.res.measure(font, option, &mut scratch);
                widest = widest.max(scratch.iter().sum());
            }
        }
        let (width, height) = controls::intrinsic(&spec, line, zero, text_width, widest);
        let index = self.t.controls.len() as u32;
        self.t.controls.push(Control {
            kind: spec.kind,
            width,
            height,
            start,
            len: spec.text.len() as u32,
            adv: adv as u32,
            chars: chars as u32,
            placeholder: spec.placeholder,
            checked: spec.checked,
            indeterminate: spec.indeterminate,
            disabled: spec.disabled,
            focused: spec.focused,
            caret: spec.caret,
            selection: spec.selection,
            frac: spec.frac,
            ascent,
            descent,
            selected: spec.selected,
        });
        index
    }

    /// An empty `<button>` gets a line box of its own font's height, as
    /// in browsers: a zero-width space for content.
    fn fill_empty_button(&mut self, node: NodeId, box_id: BoxId, style_id: u32) {
        let doc = self.doc;
        let empty = doc.children(node).all(|child| match doc.kind(child) {
            NodeKind::Element => false,
            NodeKind::Text => doc.text(child).is_none_or(|text| text.chars().all(is_collapsible_space)),
            _ => true,
        });
        if empty {
            let text_style = self.anon_style(style_id, Display::Inline);
            self.add_generated_text(box_id, text_style, "\u{200B}", 0);
        }
    }

    // ----- generated content -----

    fn add_pseudo(&mut self, node: NodeId, parent: BoxId, after: bool) {
        let styles = self.styles;
        let style = if after {
            styles.after(node)
        } else {
            styles.before(node)
        };
        let Some(style) = style else {
            return;
        };
        let Content::Items(items) = &style.paint.content else {
            return;
        };
        let display = style.display();
        if display == Display::None {
            return;
        }
        if self.t.boxes[parent as usize].kind == Kind::Viewport {
            return;
        }
        let depth = self.stack.last().map_or(0, |frame| frame.depth);
        if depth >= MAX_BOX_DEPTH {
            return;
        }
        let style_id = self.extra_style(style);
        // The pseudo-element's own counters live in the element's scope.
        self.apply_counters(style);
        let mut flags = if after { flag::AFTER } else { flag::BEFORE };
        match style.layout.float {
            Float::Left => flags |= flag::FLOAT_LEFT,
            Float::Right => flags |= flag::FLOAT_RIGHT,
            Float::None => {}
        }
        match style.layout.position {
            Position::Absolute => flags |= flag::ABS,
            Position::Fixed => flags |= flag::FIXED,
            Position::Relative | Position::Sticky => flags |= flag::REL,
            Position::Static => {}
        }
        let display = if display == Display::Contents {
            Display::Inline
        } else {
            display
        };
        let (box_id, _) = self.make_element_box(None, style_id, style, display, flags, parent, depth);
        let text_style = self.anon_style(style_id, Display::Inline);
        // Text from several items is one run of text (it is shaped and
        // measured as one).
        let mut run = String::new();
        for item in items.iter() {
            match item {
                ContentItem::Text(text) => run.push_str(text),
                ContentItem::Image(address) => {
                    let image = self.res.image(address);
                    if image != NO_IMAGE {
                        self.add_generated_text(box_id, text_style, &run, 0);
                        run.clear();
                        let replaced = self.new_box(
                            Kind::Replaced,
                            None,
                            text_style,
                            flag::INLINE_LEVEL | flag::ANON,
                        );
                        self.t.boxes[replaced as usize].a = image;
                        self.t.append(box_id, replaced);
                    }
                }
                ContentItem::OpenQuote => {
                    let depth = self.quote_depth.max(0) as usize;
                    run.push_str(style.quotes().open(depth));
                    self.quote_depth = self.quote_depth.saturating_add(1);
                }
                ContentItem::CloseQuote => {
                    if self.quote_depth > 0 {
                        self.quote_depth -= 1;
                        run.push_str(style.quotes().close(self.quote_depth as usize));
                    }
                }
                ContentItem::NoOpenQuote => {
                    self.quote_depth = self.quote_depth.saturating_add(1);
                }
                ContentItem::NoCloseQuote => {
                    if self.quote_depth > 0 {
                        self.quote_depth -= 1;
                    }
                }
                ContentItem::Counter { name, style: kind } => {
                    let value = self.counter_value(name);
                    run.push_str(&lists::format_counter(value, *kind));
                }
                ContentItem::Counters {
                    name,
                    separator,
                    style: kind,
                } => {
                    let values = self.counter_values(name);
                    let mut text = String::new();
                    for (index, value) in values.iter().enumerate() {
                        if index > 0 {
                            text.push_str(separator);
                        }
                        text.push_str(&lists::format_counter(*value, *kind));
                    }
                    run.push_str(&text);
                }
            }
        }
        self.add_generated_text(box_id, text_style, &run, 0);
        if self.t.boxes[box_id as usize].has(flag::LIST_ITEM) {
            self.t.boxes[box_id as usize].flags &= !flag::LIST_ITEM;
        }
        self.finish_box(box_id);
    }

    // ----- ::first-letter (5.12.2) -----

    /// Gives the first letter of the first line of a block container the
    /// style of its `::first-letter`, in an inline box of its own (or a
    /// float): the letter with the punctuation around it.
    fn first_letter(&mut self, node: NodeId, block: BoxId) {
        let styles = self.styles;
        let Some(style) = styles.first_letter(node) else {
            return;
        };
        {
            let b = &self.t.boxes[block as usize];
            if !matches!(b.kind, Kind::Block | Kind::Cell | Kind::Caption) {
                return;
            }
        }
        // The first text of the first line, through inline boxes and the
        // blocks the box starts with.
        let mut at = self.t.boxes[block as usize].first_child;
        let mut steps = 0u32;
        let target = loop {
            steps += 1;
            if at == NIL || steps > 100_000 {
                return;
            }
            let b = &self.t.boxes[at as usize];
            if b.out_of_flow() || b.kind == Kind::Marker {
                at = self.next_in_first_line(at, block);
                continue;
            }
            match b.kind {
                Kind::Text => {
                    if b.has(flag::BREAK | flag::FIRST_LETTER) {
                        return;
                    }
                    if b.has(flag::WS_ONLY) {
                        at = self.next_in_first_line(at, block);
                        continue;
                    }
                    break at;
                }
                Kind::Inline => {
                    if b.has(flag::FIRST_LETTER) {
                        return;
                    }
                    at = if b.first_child != NIL {
                        b.first_child
                    } else {
                        self.next_in_first_line(at, block)
                    };
                }
                Kind::Block if !b.has(flag::INLINE_LEVEL | flag::BFC) => {
                    if b.first_child == NIL {
                        return;
                    }
                    at = b.first_child;
                }
                _ => return,
            }
        };
        let source = self.t.boxes[target as usize].a;
        let text: String = match self.text_src.get(source as usize) {
            Some(&TextSrc::Node(node)) => self.doc.text(node).unwrap_or("").to_string(),
            Some(&TextSrc::Owned(start, len)) => self
                .owned
                .get(start as usize..(start + len) as usize)
                .unwrap_or("")
                .to_string(),
            None => return,
        };
        // White space before it, punctuation, one letter, punctuation.
        let mut end = 0usize;
        let mut chars = text.char_indices().peekable();
        while let Some(&(_, ch)) = chars.peek() {
            if !is_collapsible_space(ch) {
                break;
            }
            chars.next();
        }
        let letter_start = chars.peek().map_or(text.len(), |&(index, _)| index);
        while let Some(&(index, ch)) = chars.peek() {
            if !crate::punct::is_punctuation(ch) {
                break;
            }
            end = index + ch.len_utf8();
            chars.next();
        }
        let mut had_letter = false;
        if let Some(&(index, ch)) = chars.peek()
            && !ch.is_whitespace()
        {
            had_letter = true;
            end = index + ch.len_utf8();
            chars.next();
            // Marks that combine with the letter stay with it.
            while let Some(&(index, ch)) = chars.peek() {
                let combining =
                    matches!(ch as u32, 0x300..=0x36F | 0x1AB0..=0x1AFF | 0x20D0..=0x20FF);
                if !combining && !crate::punct::is_punctuation(ch) {
                    break;
                }
                end = index + ch.len_utf8();
                chars.next();
            }
        }
        if end <= letter_start {
            return;
        }
        let parent = self.t.boxes[target as usize].parent;
        if parent == NIL {
            return;
        }
        // When the first letter lies inside an inline child (such as `::before`)
        // that overrides `color`, preserve that color if `::first-letter` only
        // inherited the block's color.
        let letter_style = if parent != block
            && style.color() == self.t.style(block).color()
            && self.t.style(parent).color() != self.t.style(block).color()
        {
            let mut merged = style.clone();
            Arc::make_mut(&mut merged.text).color = self.t.style(parent).text.color;
            let sid = self.t.styles.len() as u32;
            self.t.styles.push(merged);
            sid
        } else {
            self.extra_style(style)
        };
        let text_style = self.anon_style(letter_style, Display::Inline);
        let floated = style.layout.float != Float::None;
        let holder = if floated {
            let side = if style.layout.float == Float::Left {
                flag::FLOAT_LEFT
            } else {
                flag::FLOAT_RIGHT
            };
            self.new_box(
                Kind::Block,
                None,
                letter_style,
                side | flag::BFC | flag::ANON | flag::FIRST_LETTER,
            )
        } else {
            self.new_box(
                Kind::Inline,
                None,
                letter_style,
                flag::ANON | flag::FIRST_LETTER,
            )
        };
        self.t.insert_before(parent, holder, target);
        let first = self.owned_text(&text[..end]);
        let letter = self.new_box(
            Kind::Text,
            None,
            text_style,
            flag::GENERATED | flag::ANON | flag::FIRST_LETTER,
        );
        self.t.boxes[letter as usize].a = first;
        self.t.append(holder, letter);
        if floated {
            self.finish_box(holder);
        }
        // What is left of the text.
        let rest = &text[end..];
        if rest.is_empty() {
            let next_after = if !had_letter {
                self.next_in_first_line(target, block)
            } else {
                NIL
            };
            self.kill(target);
            // If `target` held only leading punctuation (e.g. `open-quote` in
            // `::before`), continue into the following text box for the letter.
            if !had_letter && next_after != NIL {
                self.first_letter_continue(next_after, block, letter_style, text_style);
            }
        } else {
            let white_space = self.t.style(target).text.white_space;
            let ws_only = is_ws_only(rest, white_space);
            let rest = self.owned_text(rest);
            let b = &mut self.t.boxes[target as usize];
            b.a = rest;
            if ws_only {
                b.flags |= flag::WS_ONLY;
            }
        }
    }

    /// Continues `::first-letter` into the next text box when the first text
    /// box held only leading punctuation (such as a `::before` opening quote).
    fn first_letter_continue(
        &mut self,
        start: BoxId,
        block: BoxId,
        letter_style: u32,
        text_style: u32,
    ) {
        let mut at = start;
        let mut steps = 0u32;
        let target = loop {
            steps += 1;
            if at == NIL || steps > 100_000 {
                return;
            }
            let b = &self.t.boxes[at as usize];
            if b.out_of_flow() || b.kind == Kind::Marker {
                at = self.next_in_first_line(at, block);
                continue;
            }
            match b.kind {
                Kind::Text => {
                    if b.has(flag::BREAK | flag::FIRST_LETTER) {
                        return;
                    }
                    if b.has(flag::WS_ONLY) {
                        at = self.next_in_first_line(at, block);
                        continue;
                    }
                    break at;
                }
                Kind::Inline => {
                    if b.has(flag::FIRST_LETTER) {
                        return;
                    }
                    at = if b.first_child != NIL {
                        b.first_child
                    } else {
                        self.next_in_first_line(at, block)
                    };
                }
                _ => return,
            }
        };
        let source = self.t.boxes[target as usize].a;
        let text: String = match self.text_src.get(source as usize) {
            Some(&TextSrc::Node(node)) => self.doc.text(node).unwrap_or("").to_string(),
            Some(&TextSrc::Owned(start, len)) => self
                .owned
                .get(start as usize..(start + len) as usize)
                .unwrap_or("")
                .to_string(),
            None => return,
        };
        let mut end = 0usize;
        let mut chars = text.char_indices().peekable();
        while let Some(&(index, ch)) = chars.peek() {
            if !crate::punct::is_punctuation(ch) {
                break;
            }
            end = index + ch.len_utf8();
            chars.next();
        }
        if let Some(&(index, ch)) = chars.peek()
            && !ch.is_whitespace()
        {
            end = index + ch.len_utf8();
            chars.next();
            while let Some(&(index, ch)) = chars.peek() {
                let combining =
                    matches!(ch as u32, 0x300..=0x36F | 0x1AB0..=0x1AFF | 0x20D0..=0x20FF);
                if !combining && !crate::punct::is_punctuation(ch) {
                    break;
                }
                end = index + ch.len_utf8();
                chars.next();
            }
        }
        if end == 0 {
            return;
        }
        let parent = self.t.boxes[target as usize].parent;
        if parent == NIL {
            return;
        }
        let holder = self.new_box(
            Kind::Inline,
            None,
            letter_style,
            flag::ANON | flag::FIRST_LETTER,
        );
        self.t.insert_before(parent, holder, target);
        let first = self.owned_text(&text[..end]);
        let letter = self.new_box(
            Kind::Text,
            None,
            text_style,
            flag::GENERATED | flag::ANON | flag::FIRST_LETTER,
        );
        self.t.boxes[letter as usize].a = first;
        self.t.append(holder, letter);
        let rest = &text[end..];
        if rest.is_empty() {
            self.kill(target);
        } else {
            let white_space = self.t.style(target).text.white_space;
            let ws_only = is_ws_only(rest, white_space);
            let rest = self.owned_text(rest);
            let b = &mut self.t.boxes[target as usize];
            b.a = rest;
            if ws_only {
                b.flags |= flag::WS_ONLY;
            }
        }
    }

    // ----- ::first-line (5.12.1) -----

    fn resolve_first_lines(&mut self) {
        let raw = std::mem::take(&mut self.raw_first_lines);
        // `(target_ifc, owner_block, fl_box)` in outer-to-inner order.
        let mut entries: Vec<(BoxId, BoxId, BoxId)> = Vec::new();
        for (owner, fl_style) in raw {
            if self.t.boxes[owner as usize].has(flag::DEAD) {
                continue;
            }
            if let Some(target) = self.find_first_line_ifc(owner, 0) {
                let fl_box = self.new_box(Kind::Inline, None, fl_style, flag::ANON);
                self.t.boxes[fl_box as usize].parent = target;
                self.t.first_line_boxes.push((target, fl_box));
                entries.push((target, owner, fl_box));
            }
        }
        if entries.is_empty() {
            return;
        }
        // Group unique targets while preserving outer-to-inner order.
        let mut targets: Vec<BoxId> = Vec::new();
        for &(target, _, _) in &entries {
            if !targets.contains(&target) {
                targets.push(target);
            }
        }
        for target in targets {
            let target_base = self.t.style(target).clone();
            let mut merged_fl = target_base.clone();
            let mut changed_color = false;
            let mut changed_lh = false;
            for &(t, owner, fl_box) in &entries {
                if t != target {
                    continue;
                }
                let base = self.t.style(owner);
                let fl = self.t.style(fl_box);
                if fl.text.color != base.text.color {
                    Arc::make_mut(&mut merged_fl.text).color = fl.text.color;
                    changed_color = true;
                }
                if fl.font.line_height != base.font.line_height {
                    Arc::make_mut(&mut merged_fl.font).line_height = fl.font.line_height;
                    changed_lh = true;
                }
            }
            if !changed_color && !changed_lh {
                continue;
            }
            let target_color = target_base.color();
            let fl_color = merged_fl.color();
            // Walk inline descendants of `target` to create first-line text
            // box overrides (and propagate into floats nested inside in-flow
            // inline boxes, per `first-line-floats-002`).
            let mut stack: Vec<(BoxId, bool)> = Vec::new();
            let mut child = self.t.boxes[target as usize].first_child;
            while child != NIL {
                stack.push((child, false));
                child = self.t.boxes[child as usize].next;
            }
            while let Some((at, in_inline)) = stack.pop() {
                let (kind, flags, parent, first_child) = {
                    let b = &self.t.boxes[at as usize];
                    (b.kind, b.flags, b.parent, b.first_child)
                };
                if flags & flag::DEAD != 0 {
                    continue;
                }
                if flags & flag::FLOAT != 0 {
                    if in_inline && changed_color {
                        self.recolor_subtree(at, target_color, fl_color);
                    }
                    continue;
                }
                if flags & (flag::ABS | flag::FIXED | flag::INLINE_LEVEL) != 0 {
                    continue;
                }
                match kind {
                    Kind::Inline => {
                        let mut c = first_child;
                        while c != NIL {
                            stack.push((c, true));
                            c = self.t.boxes[c as usize].next;
                        }
                    }
                    Kind::Text => {
                        if flags & (flag::BREAK | flag::FIRST_LETTER) != 0 {
                            continue;
                        }
                        let cur = self.t.style(at);
                        let mut next_style = cur.clone();
                        let mut any_diff = false;
                        if changed_color && cur.color() == target_color {
                            Arc::make_mut(&mut next_style.text).color = merged_fl.text.color;
                            any_diff = true;
                        }
                        if changed_lh && cur.font.line_height == target_base.font.line_height {
                            Arc::make_mut(&mut next_style.font).line_height =
                                merged_fl.font.line_height;
                            any_diff = true;
                        }
                        if any_diff {
                            let sid = self.t.styles.len() as u32;
                            self.t.styles.push(next_style);
                            let fl_tb = self.new_box(
                                Kind::Text,
                                None,
                                sid,
                                flag::ANON | flag::GENERATED,
                            );
                            self.t.boxes[fl_tb as usize].parent = parent;
                            self.t.first_line_text.push((at, fl_tb));
                        }
                    }
                    _ => {}
                }
            }
        }
        self.t.first_line_text.sort_unstable_by_key(|&(orig, _)| orig);
    }

    fn recolor_subtree(
        &mut self,
        root: BoxId,
        from_color: feather_style::Rgba,
        to_color: feather_style::Rgba,
    ) {
        let mut stack = vec![root];
        let mut guard = 0usize;
        while let Some(at) = stack.pop() {
            guard += 1;
            if guard > 100_000 {
                break;
            }
            let (kind, flags, first_child) = {
                let b = &self.t.boxes[at as usize];
                (b.kind, b.flags, b.first_child)
            };
            if flags & flag::DEAD != 0 {
                continue;
            }
            if kind == Kind::Text && self.t.style(at).color() == from_color {
                let mut s = self.t.style(at).clone();
                Arc::make_mut(&mut s.text).color = to_color;
                let sid = self.t.styles.len() as u32;
                self.t.styles.push(s);
                self.ensure_font(sid);
                self.t.boxes[at as usize].style = sid;
            }
            let mut c = first_child;
            while c != NIL {
                stack.push(c);
                c = self.t.boxes[c as usize].next;
            }
        }
    }

    fn ifc_has_first_line_content(&self, block: BoxId) -> bool {
        let mut stack = Vec::new();
        let mut c = self.t.boxes[block as usize].first_child;
        while c != NIL {
            stack.push((c, false));
            c = self.t.boxes[c as usize].next;
        }
        let mut steps = 0u32;
        while let Some((at, in_inline)) = stack.pop() {
            steps += 1;
            if steps > 100_000 {
                return false;
            }
            let b = &self.t.boxes[at as usize];
            if b.has(flag::DEAD) {
                continue;
            }
            if b.has(flag::FLOAT) {
                if in_inline {
                    return true;
                }
                continue;
            }
            if b.has(flag::ABS | flag::FIXED) {
                continue;
            }
            match b.kind {
                Kind::Text => {
                    if b.has(flag::BREAK) || !b.has(flag::WS_ONLY) {
                        return true;
                    }
                }
                Kind::Inline => {
                    if self.inline_edge_takes_space(at) {
                        return true;
                    }
                    let mut kid = b.first_child;
                    while kid != NIL {
                        stack.push((kid, true));
                        kid = self.t.boxes[kid as usize].next;
                    }
                }
                Kind::Marker
                | Kind::Replaced
                | Kind::Block
                | Kind::Flex
                | Kind::Grid
                | Kind::TableWrapper => {
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    fn find_first_line_ifc(&self, block: BoxId, depth: u32) -> Option<BoxId> {
        if depth > MAX_BOX_DEPTH {
            return None;
        }
        let b = &self.t.boxes[block as usize];
        if b.has(flag::INLINE_KIDS) {
            return self.ifc_has_first_line_content(block).then_some(block);
        }
        let mut child = b.first_child;
        while child != NIL {
            let c = &self.t.boxes[child as usize];
            if c.has(flag::DEAD | flag::OUT_OF_FLOW)
                || matches!(c.kind, Kind::Col | Kind::ColGroup)
            {
                child = c.next;
                continue;
            }
            if c.kind == Kind::Block && !c.has(flag::BFC | flag::INLINE_LEVEL) {
                if let Some(found) = self.find_first_line_ifc(child, depth + 1) {
                    return Some(found);
                }
                child = c.next;
                continue;
            }
            return None;
        }
        None
    }

    /// The box after `at` in document order without going into it, inside
    /// `block`; `NIL` at the end.
    fn next_in_first_line(&self, at: BoxId, block: BoxId) -> BoxId {
        let mut at = at;
        let mut guard = 0u32;
        loop {
            let b = &self.t.boxes[at as usize];
            if b.next != NIL {
                return b.next;
            }
            guard += 1;
            // Past the end of an inline box the line goes on; past the
            // end of a block it does not.
            if b.parent == NIL
                || b.parent == block
                || self.t.boxes[b.parent as usize].kind != Kind::Inline
                || guard > MAX_BOX_DEPTH
            {
                return NIL;
            }
            at = b.parent;
        }
    }

    // ----- counters -----

    fn counter_id(&mut self, name: &str) -> u32 {
        if let Some(&id) = self.counter_ids.get(name) {
            return id;
        }
        let id = self.counters.len() as u32;
        self.counters.push(Vec::new());
        self.counter_ids.insert(name.to_string(), id);
        id
    }

    /// The frame that owns counters made by the element being opened or
    /// by a pseudo-element: the innermost open frame.
    fn scope(&self) -> u32 {
        self.stack.len().saturating_sub(1) as u32
    }

    fn reset_counter(&mut self, id: u32, value: i32, step: i32) {
        let scope = self.scope();
        let stack = &mut self.counters[id as usize];
        match stack.last_mut() {
            Some(top) if top.owner == scope => {
                top.value = value;
                top.step = step;
            }
            _ => {
                stack.push(CounterInstance {
                    value,
                    owner: scope,
                    step,
                });
                self.counter_log.push((scope, id));
            }
        }
    }

    fn increment_counter(&mut self, id: u32, amount: Option<i32>) {
        if self.counters[id as usize].is_empty() {
            self.reset_counter(id, 0, 1);
        }
        if let Some(top) = self.counters[id as usize].last_mut() {
            top.value = top.value.saturating_add(amount.unwrap_or(top.step));
        }
    }

    fn end_counter_scope(&mut self, frame: u32) {
        while let Some(&(owner, id)) = self.counter_log.last() {
            if owner < frame {
                break;
            }
            self.counter_log.pop();
            self.counters[id as usize].pop();
        }
    }

    fn counter_value(&self, name: &str) -> i32 {
        self.counter_ids
            .get(name)
            .and_then(|&id| self.counters[id as usize].last())
            .map_or(0, |instance| instance.value)
    }

    fn counter_values(&self, name: &str) -> Vec<i32> {
        let values: Vec<i32> = self
            .counter_ids
            .get(name)
            .map(|&id| {
                self.counters[id as usize]
                    .iter()
                    .map(|instance| instance.value)
                    .collect()
            })
            .unwrap_or_default();
        if values.is_empty() { vec![0] } else { values }
    }

    fn apply_counters(&mut self, style: &ComputedStyle) {
        // 12.4: resets first, then increments (then `counter-set`).
        for entry in style.counter_reset() {
            let id = self.counter_id(&entry.name);
            self.reset_counter(id, entry.value, 1);
        }
        for entry in style.counter_increment() {
            let id = self.counter_id(&entry.name);
            self.increment_counter(id, Some(entry.value));
        }
        for entry in style.counter_set() {
            let id = self.counter_id(&entry.name);
            if self.counters[id as usize].is_empty() {
                self.reset_counter(id, 0, 1);
            }
            if let Some(top) = self.counters[id as usize].last_mut() {
                top.value = entry.value;
            }
        }
    }

    /// The counters an element changes: its `counter-reset` and
    /// `counter-increment`, and the numbering of HTML lists.
    fn element_counters(&mut self, node: NodeId, style: &ComputedStyle) {
        let doc = self.doc;
        if self.list_item_counter == 0 {
            self.list_item_counter = self.counter_id("list-item") + 1;
        }
        let list_item = self.list_item_counter - 1;
        if style.display() == Display::ListItem {
            let value = if self.html(node, atom::LI) {
                parse_int(doc.attribute(node, atom::VALUE))
            } else {
                None
            };
            match value {
                Some(value) => {
                    if self.counters[list_item as usize].is_empty() {
                        self.reset_counter(list_item, 0, 1);
                    }
                    if let Some(top) = self.counters[list_item as usize].last_mut() {
                        top.value = value;
                    }
                }
                None => self.increment_counter(list_item, None),
            }
        }
        self.apply_counters(style);
        let resets_list_item = style
            .counter_reset()
            .iter()
            .any(|entry| &*entry.name == "list-item");
        let is_list = !resets_list_item
            && (self.html(node, atom::OL)
                || self.html(node, atom::UL)
                || self.html(node, atom::MENU)
                || self.html(node, atom::DIR));
        if is_list {
            // The list's own counter is scoped by the list element: make
            // it once the element's frame exists. The frame is pushed
            // right after this call, so the scope is the next index.
            let reversed = self.html(node, atom::OL) && doc.has_attribute(node, atom::REVERSED);
            let start = if self.html(node, atom::OL) {
                parse_int(doc.attribute(node, atom::START))
            } else {
                None
            };
            let (value, step) = if reversed {
                let items = doc
                    .children(node)
                    .filter(|&child| self.html(child, atom::LI))
                    .count()
                    .min(i32::MAX as usize - 1) as i32;
                (start.unwrap_or(items).saturating_add(1), -1)
            } else {
                (start.unwrap_or(1).saturating_sub(1), 1)
            };
            let scope = self.stack.len() as u32;
            self.counters[list_item as usize].push(CounterInstance {
                value,
                owner: scope,
                step,
            });
            self.counter_log.push((scope, list_item));
        }
    }

    // ----- list markers -----

    fn add_marker(&mut self, item: BoxId, style_id: u32, style: &ComputedStyle) {
        let image = match &style.text.list_style_image {
            ListStyleImage::Url(address) => self.res.image(address),
            ListStyleImage::None => NO_IMAGE,
        };
        let kind = style.text.list_style_type;
        if image == NO_IMAGE && kind == ListStyleType::None {
            return;
        }
        let marker_style = self.anon_style(style_id, Display::Inline);
        let mut flags = flag::ANON | flag::INLINE_LEVEL;
        if style.text.list_style_position == ListStylePosition::Outside {
            flags |= flag::OUTSIDE;
        }
        let text = if image != NO_IMAGE || lists::is_bullet(kind) {
            NO_TEXT
        } else {
            let value = self
                .counters
                .get((self.list_item_counter.max(1) - 1) as usize)
                .and_then(|stack| stack.last())
                .map_or(0, |instance| instance.value);
            let mut text = lists::format_counter(value, kind);
            text.push_str(". ");
            self.owned_text(&text)
        };
        let id = self.new_box(Kind::Marker, None, marker_style, flags);
        self.t.boxes[id as usize].a = image;
        self.t.boxes[id as usize].b = text;
        self.t.append(item, id);
    }

    /// An outside marker sits on the first line of the list item. When
    /// the item starts with a block, the marker moves into that block's
    /// first line (as browsers do), so that both share a line.
    fn settle_marker(&mut self, item: BoxId) {
        let marker = self.t.boxes[item as usize].first_child;
        if marker == NIL
            || self.t.boxes[marker as usize].kind != Kind::Marker
            || !self.t.boxes[marker as usize].has(flag::OUTSIDE)
        {
            return;
        }
        // The first thing in flow after the marker.
        let mut next = self.t.boxes[marker as usize].next;
        while next != NIL {
            let b = &self.t.boxes[next as usize];
            if b.out_of_flow() || (b.kind == Kind::Text && b.has(flag::WS_ONLY)) {
                next = b.next;
            } else {
                break;
            }
        }
        if next == NIL || !self.is_block_level(next) {
            return;
        }
        let Some(target) = self.first_line_block(next) else {
            return;
        };
        // A marker already there (a nested list item's) stays first.
        self.t.unlink(marker);
        let first = self.t.boxes[target as usize].first_child;
        self.t.insert_before(target, marker, first);
    }

    /// The block whose first line holds the first line of block `start`:
    /// down through first in-flow children that are plain blocks, to one
    /// with inline children (or an empty one, which is given them).
    /// `None` when a child that is not a plain block is in the way.
    ///
    /// Nested list items each walk down to the deepest one's line: past
    /// `SHORT_WALK` steps the answer is kept for each block on the way
    /// (the blocks below a list item are finished when it is, and the
    /// marker put on the line goes into a block that ends every walk).
    fn first_line_block(&mut self, start: BoxId) -> Option<BoxId> {
        const SHORT_WALK: u32 = 32;
        let mut target = start;
        let mut guard = 0u32;
        let mut path: Vec<BoxId> = Vec::new();
        let found = loop {
            guard += 1;
            if guard > SHORT_WALK {
                if self.marker_memo.len() != self.t.boxes.len() {
                    self.marker_memo.resize(self.t.boxes.len(), 0);
                }
                match self.marker_memo[target as usize] {
                    0 => path.push(target),
                    1 => break None,
                    known => break Some(known - 2),
                }
            }
            let b = &self.t.boxes[target as usize];
            if guard > MAX_BOX_DEPTH {
                // Too deep to say: not kept.
                path.clear();
                break None;
            }
            if b.kind != Kind::Block || b.has(flag::BFC | flag::INLINE_LEVEL) {
                break None;
            }
            if b.has(flag::INLINE_KIDS) {
                break Some(target);
            }
            let mut child = b.first_child;
            while child != NIL && self.t.boxes[child as usize].out_of_flow() {
                child = self.t.boxes[child as usize].next;
            }
            if child == NIL {
                // An empty block child can still hold the outside marker on
                // its first line so the marker does not create an anonymous
                // line box pushing the block down.
                self.t.boxes[target as usize].flags |= flag::INLINE_KIDS;
                break Some(target);
            }
            target = child;
        };
        let known = found.map_or(1, |target| target.saturating_add(2));
        for step in path {
            self.marker_memo[step as usize] = known;
        }
        found
    }

    // ----- finishing a box: the fix-ups of 9.2.1.1 and 17.2.1 -----

    /// In flow and block-level.
    fn is_block_level(&self, id: BoxId) -> bool {
        let b = &self.t.boxes[id as usize];
        if b.out_of_flow() {
            return false;
        }
        match b.kind {
            Kind::Block | Kind::Flex | Kind::Grid | Kind::Replaced | Kind::TableWrapper => {
                !b.has(flag::INLINE_LEVEL)
            }
            _ => false,
        }
    }

    fn is_ws_text(&self, id: BoxId) -> bool {
        let b = &self.t.boxes[id as usize];
        b.kind == Kind::Text && b.has(flag::WS_ONLY)
    }

    fn kill(&mut self, id: BoxId) {
        self.t.unlink(id);
        self.t.boxes[id as usize].flags |= flag::DEAD;
    }

    fn finish_box(&mut self, id: BoxId) {
        // Work list instead of recursion: wrappers made here need
        // finishing too.
        let mut work = vec![id];
        while let Some(id) = work.pop() {
            self.fix_table_structure(id, &mut work);
            match self.t.boxes[id as usize].kind {
                Kind::Inline => self.split_inline(id),
                Kind::Block | Kind::Cell | Kind::Caption | Kind::Viewport => {
                    if self.t.boxes[id as usize].has(flag::LIST_ITEM) {
                        self.settle_marker(id);
                    }
                    self.wrap_inline_runs(id);
                }
                Kind::Flex | Kind::Grid => self.finish_flex_container(id),
                Kind::Table => self.place_captions(id),
                _ => {}
            }
        }
    }

    /// Moves the children `first..=last` of `parent` into `wrapper`,
    /// which takes their place.
    fn wrap_range(&mut self, parent: BoxId, first: BoxId, last: BoxId, wrapper: BoxId) {
        let after = self.t.boxes[last as usize].next;
        let mut at = first;
        loop {
            let next = self.t.boxes[at as usize].next;
            self.t.unlink(at);
            self.t.append(wrapper, at);
            if at == last || next == NIL {
                break;
            }
            at = next;
        }
        self.t.insert_before(parent, wrapper, after);
    }

    /// Wraps every run of consecutive children that `wanted` accepts in
    /// a new anonymous box. White-space text between two accepted
    /// children joins the run. Returns the wrappers.
    fn wrap_runs(
        &mut self,
        parent: BoxId,
        wanted: impl Fn(&LBox) -> bool,
        mut make: impl FnMut(&mut Self) -> BoxId,
        work: &mut Vec<BoxId>,
    ) {
        let mut at = self.t.boxes[parent as usize].first_child;
        while at != NIL {
            if !wanted(&self.t.boxes[at as usize]) {
                at = self.t.boxes[at as usize].next;
                continue;
            }
            let first = at;
            let mut last = at;
            let mut scan = self.t.boxes[at as usize].next;
            while scan != NIL {
                let b = &self.t.boxes[scan as usize];
                if wanted(b) {
                    last = scan;
                } else if !(b.kind == Kind::Text && b.has(flag::WS_ONLY | flag::SPACES)) {
                    break;
                }
                scan = b.next;
            }
            let resume = self.t.boxes[last as usize].next;
            let wrapper = make(self);
            self.wrap_range(parent, first, last, wrapper);
            work.push(wrapper);
            at = resume;
        }
    }

    fn fix_table_structure(&mut self, parent: BoxId, work: &mut Vec<BoxId>) {
        let parent_kind = self.t.boxes[parent as usize].kind;
        let tabular = matches!(
            parent_kind,
            Kind::Table | Kind::RowGroup | Kind::Row | Kind::ColGroup | Kind::Col
        );
        if !tabular {
            // Most boxes have no table part among their children.
            let mut any = false;
            let mut at = self.t.boxes[parent as usize].first_child;
            while at != NIL {
                let b = &self.t.boxes[at as usize];
                if b.kind.is_table_part() {
                    any = true;
                    break;
                }
                at = b.next;
            }
            if !any {
                return;
            }
        }
        let parent_style = self.t.boxes[parent as usize].style;

        // Stage 1 (irrelevant white space) and Stage 2 (missing child
        // wrappers) of 17.2.1 run before Stage 3 (missing parents), so that
        // mixed children inside a table or row-group (such as cells and
        // blocks) are wrapped into one anonymous row rather than separate
        // rows.
        match parent_kind {
            Kind::Table => {
                self.wrap_improper(
                    parent,
                    |kind| {
                        matches!(
                            kind,
                            Kind::RowGroup | Kind::Row | Kind::ColGroup | Kind::Col | Kind::Caption
                        )
                    },
                    Kind::Row,
                    Display::TableRow,
                    work,
                );
                // Rows directly in the table get a row group.
                self.wrap_runs(
                    parent,
                    |b| b.kind == Kind::Row,
                    |this| {
                        let style = this.anon_style(parent_style, Display::TableRowGroup);
                        this.new_box(Kind::RowGroup, None, style, flag::ANON)
                    },
                    work,
                );
                return;
            }
            Kind::RowGroup => {
                self.wrap_improper(
                    parent,
                    |kind| kind == Kind::Row,
                    Kind::Row,
                    Display::TableRow,
                    work,
                );
                return;
            }
            Kind::Row => {
                self.wrap_improper(
                    parent,
                    |kind| kind == Kind::Cell,
                    Kind::Cell,
                    Display::TableCell,
                    work,
                );
                return;
            }
            Kind::ColGroup => {
                let mut at = self.t.boxes[parent as usize].first_child;
                while at != NIL {
                    let next = self.t.boxes[at as usize].next;
                    if self.t.boxes[at as usize].kind != Kind::Col {
                        self.kill(at);
                    }
                    at = next;
                }
                return;
            }
            Kind::Col => {
                let mut at = self.t.boxes[parent as usize].first_child;
                while at != NIL {
                    let next = self.t.boxes[at as usize].next;
                    self.kill(at);
                    at = next;
                }
                return;
            }
            _ => {}
        }

        // Missing parents, 17.2.1 stage 3: cells get a row.
        self.wrap_runs(
            parent,
            |b| b.kind == Kind::Cell,
            |this| {
                let style = this.anon_style(parent_style, Display::TableRow);
                this.new_box(Kind::Row, None, style, flag::ANON)
            },
            work,
        );
        // ... and rows, row groups, columns and captions get a table.
        let inline_parent = parent_kind == Kind::Inline;
        let mut at = self.t.boxes[parent as usize].first_child;
        let misparented = |kind: Kind| {
            matches!(
                kind,
                Kind::Row | Kind::RowGroup | Kind::ColGroup | Kind::Caption | Kind::Col
            )
        };
        while at != NIL {
            if !misparented(self.t.boxes[at as usize].kind) {
                at = self.t.boxes[at as usize].next;
                continue;
            }
            let first = at;
            let mut last = at;
            let mut scan = self.t.boxes[at as usize].next;
            while scan != NIL {
                let b = &self.t.boxes[scan as usize];
                if misparented(b.kind) {
                    last = scan;
                } else if !(b.kind == Kind::Text && b.has(flag::WS_ONLY | flag::SPACES)) {
                    break;
                }
                scan = b.next;
            }
            let resume = self.t.boxes[last as usize].next;
            let display = if inline_parent {
                Display::InlineTable
            } else {
                Display::Table
            };
            let style = self.anon_style(parent_style, display);
            let mut wrapper_flags = flag::ANON | flag::BFC;
            if inline_parent {
                wrapper_flags |= flag::INLINE_LEVEL;
            }
            let wrapper = self.new_box(Kind::TableWrapper, None, style, wrapper_flags);
            let grid = self.new_box(Kind::Table, None, style, flag::ANON | flag::BFC);
            self.wrap_range(parent, first, last, grid);
            // `wrap_range` put the grid where the run was; the
            // wrapper goes there and takes the grid.
            let after = self.t.boxes[grid as usize].next;
            self.t.unlink(grid);
            self.t.append(wrapper, grid);
            self.t.insert_before(parent, wrapper, after);
            work.push(grid);
            at = resume;
        }
    }

    /// In a table, row group or row: wraps each run of children that are
    /// not `proper` in an anonymous box of `kind`; runs of nothing but
    /// white space are dropped.
    fn wrap_improper(
        &mut self,
        parent: BoxId,
        proper: impl Fn(Kind) -> bool,
        kind: Kind,
        display: Display,
        work: &mut Vec<BoxId>,
    ) {
        let parent_style = self.t.boxes[parent as usize].style;
        let mut at = self.t.boxes[parent as usize].first_child;
        while at != NIL {
            if proper(self.t.boxes[at as usize].kind) {
                at = self.t.boxes[at as usize].next;
                continue;
            }
            let first = at;
            let mut last = at;
            let mut only_space = true;
            let mut scan = at;
            while scan != NIL {
                let b = &self.t.boxes[scan as usize];
                if proper(b.kind) {
                    break;
                }
                if !(b.kind == Kind::Text && b.has(flag::WS_ONLY | flag::SPACES)) {
                    only_space = false;
                }
                last = scan;
                scan = b.next;
            }
            let resume = self.t.boxes[last as usize].next;
            if only_space {
                let mut kill = first;
                loop {
                    let next = self.t.boxes[kill as usize].next;
                    self.kill(kill);
                    if kill == last || next == NIL {
                        break;
                    }
                    kill = next;
                }
            } else {
                let style = self.anon_style(parent_style, display);
                let mut flags = flag::ANON;
                if kind == Kind::Cell {
                    flags |= flag::BFC;
                }
                let wrapper = self.new_box(kind, None, style, flags);
                if kind == Kind::Cell {
                    let cell = &mut self.t.boxes[wrapper as usize];
                    cell.a = 1;
                    cell.b = 1;
                }
                self.wrap_range(parent, first, last, wrapper);
                work.push(wrapper);
            }
            at = resume;
        }
    }

    /// Captions belong to the wrapper box, before or after the grid.
    fn place_captions(&mut self, grid: BoxId) {
        let wrapper = self.t.boxes[grid as usize].parent;
        if wrapper == NIL || self.t.boxes[wrapper as usize].kind != Kind::TableWrapper {
            return;
        }
        let mut at = self.t.boxes[grid as usize].first_child;
        while at != NIL {
            let next = self.t.boxes[at as usize].next;
            if self.t.boxes[at as usize].kind == Kind::Caption {
                let bottom =
                    self.t.style(at).text.caption_side == feather_style::CaptionSide::Bottom;
                self.t.unlink(at);
                if bottom {
                    self.t.append(wrapper, at);
                } else {
                    self.t.insert_before(wrapper, at, grid);
                }
            }
            at = next;
        }
    }

    /// 9.2.1.1: an inline box with a block-level box inside is broken
    /// around it. The inline box is the last child of its parent here; the
    /// blocks and the later pieces of the inline box become its following
    /// siblings.
    fn split_inline(&mut self, inline: BoxId) {
        let mut any = false;
        let mut at = self.t.boxes[inline as usize].first_child;
        while at != NIL {
            if self.is_block_level(at) {
                any = true;
                break;
            }
            at = self.t.boxes[at as usize].next;
        }
        let parent = self.t.boxes[inline as usize].parent;
        if !any || parent == NIL {
            return;
        }
        let mut kids = Vec::new();
        let mut at = self.t.boxes[inline as usize].first_child;
        while at != NIL {
            kids.push(at);
            at = self.t.boxes[at as usize].next;
        }
        let (node, style, keep) = {
            let b = &self.t.boxes[inline as usize];
            (
                b.node,
                b.style,
                b.flags & (flag::REL | flag::BEFORE | flag::AFTER | flag::NO_START | flag::ANON),
            )
        };
        let had_no_end = self.t.boxes[inline as usize].has(flag::NO_END);
        let mut current = inline;
        // Pieces go after the inline box, which may not be the last child
        // (when it was made by a fix-up).
        let after = self.t.boxes[inline as usize].next;
        let mut started = false;
        let rel_style = if keep & flag::REL != 0 {
            let mut s = ComputedStyle::inherit_from(&self.t.styles[style as usize]);
            let src = &self.t.styles[style as usize].layout;
            let (top, right, bottom, left, z_index) = (
                src.top.clone(),
                src.right.clone(),
                src.bottom.clone(),
                src.left.clone(),
                src.z_index,
            );
            let dst = Arc::make_mut(&mut s.layout);
            dst.display = Display::Block;
            dst.position = feather_style::Position::Relative;
            dst.top = top;
            dst.right = right;
            dst.bottom = bottom;
            dst.left = left;
            dst.z_index = z_index;
            let sid = self.t.styles.len() as u32;
            self.t.styles.push(s);
            Some(sid)
        } else {
            None
        };
        for kid in kids {
            if self.is_block_level(kid) {
                self.t.unlink(kid);
                if let Some(sid) = rel_style {
                    let wrap = self.new_box(Kind::Block, None, sid, flag::ANON | flag::REL);
                    self.t.append(wrap, kid);
                    self.t.insert_before(parent, wrap, after);
                } else {
                    self.t.insert_before(parent, kid, after);
                }
                if let Some(node_id) = node {
                    self.t.in_inline.push((kid, node_id.get()));
                }
                self.t.boxes[current as usize].flags |= flag::NO_END;
                let piece = self.new_box(Kind::Inline, node, style, keep | flag::NO_START);
                self.t.box_name[piece as usize] = self.t.box_name[inline as usize];
                self.t.insert_before(parent, piece, after);
                current = piece;
                started = true;
            } else if started {
                self.t.unlink(kid);
                self.t.append(current, kid);
            }
        }
        if had_no_end {
            self.t.boxes[current as usize].flags |= flag::NO_END;
        }
    }

    /// 9.2.1.1 and 9.2.2.1: a block container holds either only
    /// block-level boxes or only inline-level boxes; runs of inline-level
    /// boxes next to blocks are wrapped in anonymous blocks, and white
    /// space that would collapse away makes no box.
    fn wrap_inline_runs(&mut self, parent: BoxId) {
        let mut has_block = false;
        let mut has_inline = false;
        let mut at = self.t.boxes[parent as usize].first_child;
        while at != NIL {
            let b = &self.t.boxes[at as usize];
            if self.is_block_level(at) {
                has_block = true;
            } else if !b.out_of_flow() && !self.is_ws_text(at) {
                has_inline = true;
            }
            at = b.next;
        }
        if !has_block {
            if has_inline {
                self.t.boxes[parent as usize].flags |= flag::INLINE_KIDS;
            } else {
                self.drop_ws(parent, NIL, NIL);
            }
            return;
        }
        if !has_inline {
            self.drop_ws(parent, NIL, NIL);
            return;
        }
        let parent_style = self.t.boxes[parent as usize].style;
        let mut at = self.t.boxes[parent as usize].first_child;
        while at != NIL {
            if self.is_block_level(at) {
                at = self.t.boxes[at as usize].next;
                continue;
            }
            let first = at;
            let mut last = at;
            let mut real = false;
            let mut scan = at;
            while scan != NIL && !self.is_block_level(scan) {
                let b = &self.t.boxes[scan as usize];
                if !b.out_of_flow() && !self.is_ws_text(scan) {
                    real = true;
                }
                last = scan;
                scan = b.next;
            }
            let resume = self.t.boxes[last as usize].next;
            if real {
                let style = self.anon_style(parent_style, Display::Block);
                let wrapper = self.new_box(
                    Kind::Block,
                    None,
                    style,
                    flag::ANON | flag::INLINE_KIDS | flag::WRAPS_INLINE,
                );
                self.wrap_range(parent, first, last, wrapper);
            } else {
                self.drop_ws(parent, first, resume);
            }
            at = resume;
        }
    }

    /// CSS Flexbox Level 1 §4: builds flex items from the direct children of a
    /// flex container. Contiguous runs of inline/text content (excluding
    /// whitespace-only runs) are wrapped into anonymous block flex items;
    /// out-of-flow positioned children remain direct children of the flex
    /// container; `float` has no effect on flex items, and each flex item
    /// establishes an independent formatting context.
    fn finish_flex_container(&mut self, parent: BoxId) {
        let parent_style = self.t.boxes[parent as usize].style;
        let is_inline_content =
            |b: &LBox| matches!(b.kind, Kind::Text | Kind::Inline | Kind::Marker);
        let mut at = self.t.boxes[parent as usize].first_child;
        while at != NIL {
            let (next, flags, kind) = {
                let b = &self.t.boxes[at as usize];
                (b.next, b.flags, b.kind)
            };
            if flags & flag::POSITIONED_OUT != 0 {
                at = next;
                continue;
            }
            if !is_inline_content(&self.t.boxes[at as usize]) {
                let b = &mut self.t.boxes[at as usize];
                b.flags &= !(flag::FLOAT | flag::INLINE_LEVEL);
                if kind == Kind::Block {
                    b.flags |= flag::BFC;
                }
                at = next;
                continue;
            }
            let mut run: Vec<BoxId> = Vec::new();
            let mut real = false;
            let mut scan = at;
            while scan != NIL {
                let b = &self.t.boxes[scan as usize];
                if b.has(flag::POSITIONED_OUT) {
                    scan = b.next;
                    continue;
                }
                if !is_inline_content(b) {
                    break;
                }
                if !self.is_ws_text(scan) {
                    real = true;
                }
                run.push(scan);
                scan = b.next;
            }
            let resume = scan;
            if real && let Some(&first) = run.first() {
                let style = self.anon_style(parent_style, Display::Block);
                let wrapper = self.new_box(
                    Kind::Block,
                    None,
                    style,
                    flag::ANON | flag::BFC | flag::INLINE_KIDS | flag::WRAPS_INLINE,
                );
                self.t.insert_before(parent, wrapper, first);
                for kid in run {
                    self.t.unlink(kid);
                    self.t.append(wrapper, kid);
                }
            } else {
                for kid in run {
                    self.kill(kid);
                }
            }
            at = resume;
        }
    }

    /// Removes the white-space-only text children of `parent` from
    /// `from` (`NIL`: the first child) up to `until` (`NIL`: the end).
    fn drop_ws(&mut self, parent: BoxId, from: BoxId, until: BoxId) {
        let mut at = if from == NIL {
            self.t.boxes[parent as usize].first_child
        } else {
            from
        };
        while at != NIL && at != until {
            let next = self.t.boxes[at as usize].next;
            if self.is_ws_text(at) {
                self.kill(at);
            }
            at = next;
        }
    }

    fn measure_depth(&self) -> u32 {
        let mut max = 0u32;
        let mut depth = 0u32;
        let mut at: BoxId = 0;
        if self.t.boxes.is_empty() {
            return 0;
        }
        loop {
            let b = &self.t.boxes[at as usize];
            if b.first_child != NIL {
                at = b.first_child;
                depth += 1;
                max = max.max(depth);
                continue;
            }
            let mut up = at;
            loop {
                if up == 0 {
                    return max;
                }
                let b = &self.t.boxes[up as usize];
                if b.next != NIL {
                    at = b.next;
                    break;
                }
                if b.parent == NIL {
                    return max;
                }
                up = b.parent;
                depth = depth.saturating_sub(1);
            }
        }
    }

    // ----- inline items -----

    /// For every block container with inline-level children: its items,
    /// with white space collapsed, text transformed and measured.
    fn prepare_inline_contents(&mut self) {
        let count = self.t.boxes.len();
        for index in 0..count {
            let b = &self.t.boxes[index];
            if b.has(flag::INLINE_KIDS) && !b.has(flag::DEAD) && b.kind.is_block_container() {
                self.prepare_ifc(index as BoxId);
            }
        }
    }

    fn prepare_ifc(&mut self, root: BoxId) {
        let start = self.t.items.len() as u32;
        let mut state = Collapse {
            after_space: true,
            after_letter: false,
        };
        // A space at the very start of the block is at the start of a
        // line and would be removed there anyway; `after_space` starts
        // true only to drop it early. It must not hide real content, so
        // emptiness is judged on what is emitted.
        let mut empty = true;
        let mut at = self.t.boxes[root as usize].first_child;
        while at != NIL {
            let (kind, flags) = {
                let b = &self.t.boxes[at as usize];
                (b.kind, b.flags)
            };
            let mut descend = false;
            match kind {
                Kind::Inline => {
                    self.t.items.push(Item {
                        kind: ItemKind::Open,
                        box_id: at,
                        start: 0,
                        len: 0,
                        adv: 0,
                    });
                    if self.inline_edge_takes_space(at) {
                        empty = false;
                    }
                    if self.t.boxes[at as usize].first_child != NIL {
                        descend = true;
                    } else {
                        self.t.items.push(Item {
                            kind: ItemKind::Close,
                            box_id: at,
                            start: 0,
                            len: 0,
                            adv: 0,
                        });
                    }
                }
                Kind::Text => {
                    if flags & flag::BREAK != 0 {
                        self.t.items.push(Item {
                            kind: ItemKind::Break,
                            box_id: at,
                            start: 0,
                            len: 0,
                            adv: 0,
                        });
                        state.after_space = true;
                        state.after_letter = false;
                        empty = false;
                    } else if self.text_items(at, &mut state) {
                        empty = false;
                    }
                }
                Kind::Marker => {
                    self.marker_item(at);
                    empty = false;
                    state.after_space = true;
                }
                _ => {
                    let item_kind = if flags & flag::FLOAT != 0 {
                        ItemKind::Float
                    } else if flags & flag::POSITIONED_OUT != 0 {
                        ItemKind::Abs
                    } else {
                        state.after_space = false;
                        state.after_letter = false;
                        empty = false;
                        ItemKind::Atomic
                    };
                    self.t.items.push(Item {
                        kind: item_kind,
                        box_id: at,
                        start: 0,
                        len: 0,
                        adv: 0,
                    });
                }
            }
            if descend {
                at = self.t.boxes[at as usize].first_child;
                continue;
            }
            // Next in document order, closing inline boxes on the way up.
            loop {
                let b = &self.t.boxes[at as usize];
                if b.next != NIL {
                    at = b.next;
                    break;
                }
                let parent = b.parent;
                if parent == root || parent == NIL {
                    at = NIL;
                    break;
                }
                self.t.items.push(Item {
                    kind: ItemKind::Close,
                    box_id: parent,
                    start: 0,
                    len: 0,
                    adv: 0,
                });
                at = parent;
            }
        }
        let end = self.t.items.len() as u32;
        let b = &mut self.t.boxes[root as usize];
        b.items = (start, end - start);
        if empty {
            b.flags |= flag::IFC_EMPTY;
        }
    }

    /// True if an inline box has a margin, border or padding at its start
    /// or end, which makes its line box real even when it holds no text.
    fn inline_edge_takes_space(&self, id: BoxId) -> bool {
        let b = &self.t.boxes[id as usize];
        let style = self.t.style(id);
        let is_rtl = style.text.direction == feather_style::Direction::Rtl;
        let has_left = if is_rtl {
            !b.has(flag::NO_END)
        } else {
            !b.has(flag::NO_START)
        };
        let has_right = if is_rtl {
            !b.has(flag::NO_START)
        } else {
            !b.has(flag::NO_END)
        };
        let nonzero_lp = |value: &feather_style::LengthPercentage| !value.is_zero();
        let nonzero_margin = |value: &feather_style::LengthPercentageAuto| {
            value.resolve(100.0).unwrap_or(0.0) != 0.0
        };
        (has_left
            && (style.border.left.width != 0.0
                || nonzero_lp(&style.padding.left)
                || nonzero_margin(&style.margin.left)))
            || (has_right
                && (style.border.right.width != 0.0
                    || nonzero_lp(&style.padding.right)
                    || nonzero_margin(&style.margin.right)))
    }

    fn marker_item(&mut self, id: BoxId) {
        let source = self.t.boxes[id as usize].b;
        let (start, len, adv) = if source == NO_TEXT {
            (0, 0, 0)
        } else {
            let text: String = match self.text_src.get(source as usize) {
                Some(&TextSrc::Owned(start, len)) => self
                    .owned
                    .get(start as usize..(start + len) as usize)
                    .unwrap_or("")
                    .to_string(),
                _ => String::new(),
            };
            let start = self.t.text.len() as u32;
            self.t.text.push_str(&text);
            let adv = self.t.advances.len() as u32;
            let font = self.t.font_id(id);
            self.res.measure(font, &text, &mut self.t.advances);
            (start, text.len() as u32, adv)
        };
        self.t.items.push(Item {
            kind: ItemKind::Marker,
            box_id: id,
            start,
            len,
            adv,
        });
    }

    /// Emits the items of one text box. Returns whether anything that
    /// makes a line box real was emitted.
    /// What box `at` says about `bidi-override` for the text in it: `None`
    /// if it says nothing and the text sees the box around it too.
    fn override_at(&self, at: BoxId) -> Option<bool> {
        let b = &self.t.boxes[at as usize];
        let s = self.t.style(at);
        if matches!(
            s.layout.unicode_bidi,
            feather_style::UnicodeBidi::BidiOverride | feather_style::UnicodeBidi::IsolateOverride
        ) {
            return Some(s.text.direction == feather_style::Direction::Rtl);
        }
        if b.kind != Kind::Inline {
            return Some(false);
        }
        None
    }

    /// Whether text in box `at` is overridden to right-to-left: the
    /// nearest `bidi-override` among `at` and the inline boxes around it.
    fn rtl_override(&mut self, at: BoxId) -> bool {
        // Most walks are short: no memory for them.
        let mut p = at;
        for _ in 0..32 {
            if p == NIL || p as usize >= self.t.boxes.len() {
                return false;
            }
            if let Some(found) = self.override_at(p) {
                return found;
            }
            p = self.t.boxes[p as usize].parent;
        }
        if self.override_memo.len() != self.t.boxes.len() {
            self.override_memo.resize(self.t.boxes.len(), 0);
        }
        let mut path = Vec::new();
        let mut p = at;
        let found = loop {
            if p == NIL || p as usize >= self.t.boxes.len() {
                break false;
            }
            match self.override_memo[p as usize] {
                1 => break false,
                2 => break true,
                _ => {}
            }
            path.push(p);
            if let Some(found) = self.override_at(p) {
                break found;
            }
            p = self.t.boxes[p as usize].parent;
        };
        for step in path {
            self.override_memo[step as usize] = if found { 2 } else { 1 };
        }
        found
    }

    fn text_items(&mut self, id: BoxId, state: &mut Collapse) -> bool {
        let source = self.t.boxes[id as usize].a;
        let doc = self.doc;
        // The source text is copied out so that the tree can be written
        // while it is read; generated text is short, node text is read in
        // place.
        let owned_copy;
        let raw: &str = match self.text_src.get(source as usize) {
            Some(&TextSrc::Node(node)) => doc.text(node).unwrap_or(""),
            Some(&TextSrc::Owned(start, len)) => {
                owned_copy = self
                    .owned
                    .get(start as usize..(start + len) as usize)
                    .unwrap_or("")
                    .to_string();
                &owned_copy
            }
            None => "",
        };
        let style = self.t.style(id);
        let white_space = style.text.white_space;
        let collapse = white_space.collapses_spaces();
        let keep_newlines = white_space.preserves_newlines();
        let transform = style.text.text_transform;
        let letter_spacing = style.text.letter_spacing;
        let word_spacing = style.text.word_spacing;
        let font = self.t.font_id(id);
        let rtl_override = self.rtl_override(self.t.boxes[id as usize].parent);

        let mut real = false;
        let mut run_start = self.t.text.len();
        let mut emitter = Emitter {
            font,
            letter_spacing,
            word_spacing,
            box_id: id,
            rtl_override,
        };
        for ch in raw.chars() {
            if collapse {
                if (ch == '\n' || ch == '\u{2029}') && keep_newlines {
                    // Spaces before a preserved line feed go; the ones
                    // after it are dropped by `after_space`.
                    if self.t.text.len() > run_start && self.t.text.ends_with(' ') {
                        self.t.text.pop();
                    }
                    emitter.flush(&mut self.t, self.res, &mut run_start, ItemKind::Break);
                    state.after_space = true;
                    state.after_letter = false;
                    real = true;
                } else if ch == '\u{2028}' && keep_newlines {
                    if self.t.text.len() > run_start && self.t.text.ends_with(' ') {
                        self.t.text.pop();
                    }
                    emitter.flush_ls(&mut self.t, self.res, &mut run_start);
                    state.after_space = true;
                    state.after_letter = false;
                    real = true;
                } else if is_collapsible_space(ch) {
                    if !state.after_space {
                        self.t.text.push(' ');
                        state.after_space = true;
                    }
                    state.after_letter = false;
                } else if crate::bidi::is_control(ch) {
                    self.t.text.push(ch);
                } else {
                    push_transformed(&mut self.t.text, ch, transform, state.after_letter);
                    state.after_space = false;
                    state.after_letter = ch.is_alphanumeric() || ch == '\'' || ch == '\u{2019}';
                    real = true;
                }
            } else {
                match ch {
                    '\n' | '\u{2029}' => {
                        emitter.flush(&mut self.t, self.res, &mut run_start, ItemKind::Break);
                        state.after_letter = false;
                        state.after_space = false;
                        real = true;
                    }
                    '\u{2028}' => {
                        emitter.flush_ls(&mut self.t, self.res, &mut run_start);
                        state.after_letter = false;
                        state.after_space = false;
                        real = true;
                    }
                    '\t' => {
                        emitter.flush(&mut self.t, self.res, &mut run_start, ItemKind::Tab);
                        state.after_letter = false;
                        state.after_space = false;
                        real = true;
                    }
                    '\r' | '\x0c' => {
                        state.after_space = false;
                        real = true;
                    }
                    ch if crate::bidi::is_control(ch) => {
                        self.t.text.push(ch);
                    }
                    _ => {
                        push_transformed(&mut self.t.text, ch, transform, state.after_letter);
                        state.after_letter = ch.is_alphanumeric() || ch == '\'' || ch == '\u{2019}';
                        state.after_space = false;
                        real = true;
                    }
                }
            }
        }
        emitter.flush_text(&mut self.t, self.res, &mut run_start);
        real
    }
}

enum Replaced {
    Image(u32),
    Empty { default_size: bool },
    AltText(String),
    /// A form control drawn by [`controls`].
    Control(Box<Spec>),
}

struct Collapse {
    /// The last character emitted in this inline formatting context was a
    /// collapsible space (or nothing was emitted yet): the next
    /// collapsible space is dropped.
    after_space: bool,
    /// The last character was part of a word (for `capitalize`).
    after_letter: bool,
}

struct Emitter {
    font: u32,
    letter_spacing: f32,
    word_spacing: f32,
    box_id: BoxId,
    rtl_override: bool,
}

impl Emitter {
    /// Ends the current run of text as an item, if it has any.
    fn flush_text(&mut self, tree: &mut Tree, res: &mut Resources<'_>, run_start: &mut usize) {
        let end = tree.text.len();
        if end > *run_start {
            let adv = tree.advances.len();
            // The text is measured where it lies; the advances are
            // appended to the tree's. For an RTL bidi-override run of
            // non-RTL text, measure in visual (reversed + mirrored) order
            // so kerning matches what DirectWrite draws.
            let mut advances = std::mem::take(&mut tree.advances);
            let slice = &tree.text[*run_start..end];
            let measure_reversed = self.rtl_override
                && !slice
                    .chars()
                    .any(|ch| crate::bidi::is_control(ch) || crate::bidi::is_rtl_script_char(ch));
            if measure_reversed {
                let visual: String = slice.chars().rev().map(crate::bidi::mirrored).collect();
                let mut rev_adv = Vec::new();
                res.measure(self.font, &visual, &mut rev_adv);
                advances.extend(rev_adv.into_iter().rev());
            } else {
                res.measure(self.font, slice, &mut advances);
            }
            let has_non_ascii = slice.bytes().any(|b| b >= 0x80);
            if self.letter_spacing != 0.0 || self.word_spacing != 0.0 || has_non_ascii {
                for (advance, ch) in advances[adv..]
                    .iter_mut()
                    .zip(tree.text[*run_start..end].chars())
                {
                    if crate::bidi::is_control(ch) {
                        *advance = 0.0;
                        continue;
                    }
                    *advance += self.letter_spacing;
                    if ch == ' ' || ch == '\u{A0}' {
                        *advance += self.word_spacing;
                    }
                }
            }
            tree.advances = advances;
            tree.items.push(Item {
                kind: ItemKind::Text,
                box_id: self.box_id,
                start: *run_start as u32,
                len: (end - *run_start) as u32,
                adv: adv as u32,
            });
        }
        *run_start = end;
    }

    /// Ends the current run and adds a break or tab item after it.
    fn flush(
        &mut self,
        tree: &mut Tree,
        res: &mut Resources<'_>,
        run_start: &mut usize,
        kind: ItemKind,
    ) {
        self.flush_text(tree, res, run_start);
        tree.items.push(Item {
            kind,
            box_id: self.box_id,
            start: 0,
            len: 0,
            adv: 0,
        });
    }

    /// Ends the current run and adds a Unicode Line Separator (U+2028) break
    /// item (`start = 1`: breaks the line without ending the bidi paragraph).
    fn flush_ls(&mut self, tree: &mut Tree, res: &mut Resources<'_>, run_start: &mut usize) {
        self.flush_text(tree, res, run_start);
        tree.items.push(Item {
            kind: ItemKind::Break,
            box_id: self.box_id,
            start: 1,
            len: 0,
            adv: 0,
        });
    }
}

fn push_transformed(out: &mut String, ch: char, transform: TextTransform, after_letter: bool) {
    match transform {
        TextTransform::None => out.push(ch),
        TextTransform::Uppercase => out.extend(ch.to_uppercase()),
        TextTransform::Lowercase => out.extend(ch.to_lowercase()),
        TextTransform::Capitalize => {
            if !after_letter && ch.is_alphabetic() {
                out.extend(ch.to_uppercase());
            } else {
                out.push(ch);
            }
        }
    }
}
