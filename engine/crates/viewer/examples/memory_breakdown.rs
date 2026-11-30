//! Where the memory of one open page goes, component by component.
//!
//!   cargo run --release -p feather-viewer --features mem-breakdown --example memory_breakdown \
//!       --target-dir target/viewer -- [--size 1280x800] [--json] <file or address>
//!
//! Built only with the `mem-breakdown` feature, so normal builds and tests of
//! the viewer are unchanged. It installs a counting allocator (every Rust
//! allocation of the process goes through it), loads the page, styles, lays
//! out and paints it once, as `feather-viewer --png` does, and then lets go
//! of the parts one at a time. What each release frees is that part's cost:
//!
//! - Rust heap: exact live bytes from the counting allocator;
//! - native: the change in the process heap's allocated bytes
//!   (`HeapSummary`, which C++ `new` and most of Direct2D, DirectWrite and
//!   WIC allocate from) and in private bytes (blocks taken directly with
//!   `VirtualAlloc`, such as large pixel buffers).
//!
//! The picture is read back once after painting, which (like presenting it
//! in a window) makes Direct2D carry out the batched drawing.
//!
//! It also prints what the crates report about themselves
//! (`Document::heap_bytes`, `Styles::memory`, `Page::memory`,
//! `PageImages::decoded_pixel_bytes`) next to the measured figures, the
//! process's committed address space by kind (private, mapped, image) and
//! its heaps, and the transient peaks of loading and drawing. `--json`
//! prints all of it as one JSON object instead. `FEATHER_MEM_REPEAT=n` draws
//! the page n more times afterwards and prints what stays after each;
//! `FEATHER_MEM_REGIONS=1` lists the largest private allocations.

use std::alloc::{GlobalAlloc, Layout, System};
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering::Relaxed};

use feather_dom::NodeKind;
use feather_viewer::{RenderOptions, descendants, load, process_memory, render};

// ----- the counting allocator -----

struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);
static BLOCKS: AtomicIsize = AtomicIsize::new(0);
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

fn grew(by: isize) {
    let now = LIVE.fetch_add(by, Relaxed) + by;
    PEAK.fetch_max(now, Relaxed);
}

// SAFETY: every call is passed on unchanged to the system allocator; the
// counters are only arithmetic on atomics.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let block = unsafe { System.alloc(layout) };
        if !block.is_null() {
            grew(layout.size() as isize);
            BLOCKS.fetch_add(1, Relaxed);
            ALLOCATIONS.fetch_add(1, Relaxed);
        }
        block
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let block = unsafe { System.alloc_zeroed(layout) };
        if !block.is_null() {
            grew(layout.size() as isize);
            BLOCKS.fetch_add(1, Relaxed);
            ALLOCATIONS.fetch_add(1, Relaxed);
        }
        block
    }
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        unsafe { System.dealloc(block, layout) };
        LIVE.fetch_sub(layout.size() as isize, Relaxed);
        BLOCKS.fetch_sub(1, Relaxed);
    }
    unsafe fn realloc(&self, block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let moved = unsafe { System.realloc(block, layout, new_size) };
        if !moved.is_null() {
            grew(new_size as isize - layout.size() as isize);
            ALLOCATIONS.fetch_add(1, Relaxed);
        }
        moved
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

// ----- what Windows says -----

#[repr(C)]
#[derive(Default)]
struct HeapSummary {
    cb: u32,
    allocated: usize,
    committed: usize,
    reserved: usize,
    max_reserve: usize,
}

#[repr(C)]
#[derive(Default)]
struct BasicInformation {
    base: usize,
    allocation_base: usize,
    allocation_protect: u32,
    partition: u16,
    size: usize,
    state: u32,
    protect: u32,
    kind: u32,
}

const MEM_COMMIT: u32 = 0x1000;
const MEM_PRIVATE: u32 = 0x20000;
const MEM_MAPPED: u32 = 0x40000;
const MEM_IMAGE: u32 = 0x100_0000;
const PAGE_GUARD: u32 = 0x100;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetProcessHeap() -> *mut c_void;
    fn GetProcessHeaps(count: u32, heaps: *mut *mut c_void) -> u32;
    fn HeapSummary(heap: *mut c_void, flags: u32, summary: *mut HeapSummary) -> i32;
    fn VirtualQuery(address: *const c_void, info: *mut BasicInformation, length: usize) -> usize;
}

fn heap_summary(heap: *mut c_void) -> Option<HeapSummary> {
    let mut summary = HeapSummary {
        cb: size_of::<HeapSummary>() as u32,
        ..HeapSummary::default()
    };
    // SAFETY: `summary` is valid for writing and its size is in `cb`.
    (unsafe { HeapSummary(heap, 0, &mut summary) } != 0).then_some(summary)
}

/// The process heap's allocated and committed bytes, and the committed
/// bytes of every other heap together.
fn heaps() -> (usize, usize, usize, usize) {
    // SAFETY: plain queries; the buffer is valid for `capacity` handles.
    let main = unsafe { GetProcessHeap() };
    let (allocated, committed) =
        heap_summary(main).map_or((0, 0), |summary| (summary.allocated, summary.committed));
    let mut handles = vec![std::ptr::null_mut(); 256];
    let count = unsafe { GetProcessHeaps(handles.len() as u32, handles.as_mut_ptr()) } as usize;
    let mut others = 0;
    for &heap in handles.iter().take(count.min(handles.len())) {
        if heap != main {
            others += heap_summary(heap).map_or(0, |summary| summary.committed);
        }
    }
    (allocated, committed, others, count)
}

/// Committed memory of the address space by kind: private, mapped, image.
fn regions() -> (usize, usize, usize) {
    let (mut private, mut mapped, mut image) = (0, 0, 0);
    let mut address = 0usize;
    loop {
        let mut info = BasicInformation::default();
        // SAFETY: VirtualQuery only reads the address space map.
        let got = unsafe {
            VirtualQuery(
                address as *const c_void,
                &mut info,
                size_of::<BasicInformation>(),
            )
        };
        if got == 0 || info.size == 0 {
            break;
        }
        if info.state == MEM_COMMIT && info.protect & PAGE_GUARD == 0 {
            match info.kind {
                MEM_PRIVATE => private += info.size,
                MEM_MAPPED => mapped += info.size,
                MEM_IMAGE => image += info.size,
                _ => {}
            }
        }
        match info.base.checked_add(info.size) {
            Some(next) if next > address => address = next,
            _ => break,
        }
    }
    (private, mapped, image)
}

/// The largest committed private allocations (by allocation base), for
/// telling what holds memory outside the heaps: base, committed bytes,
/// protection of the first committed region.
fn largest_private(count: usize) -> Vec<(usize, usize, u32)> {
    let mut by_base: std::collections::HashMap<usize, (usize, u32)> = Default::default();
    let mut address = 0usize;
    loop {
        let mut info = BasicInformation::default();
        // SAFETY: as in `regions`.
        let got = unsafe {
            VirtualQuery(
                address as *const c_void,
                &mut info,
                size_of::<BasicInformation>(),
            )
        };
        if got == 0 || info.size == 0 {
            break;
        }
        if info.state == MEM_COMMIT && info.kind == MEM_PRIVATE {
            let entry = by_base.entry(info.allocation_base).or_insert((0, info.protect));
            entry.0 += info.size;
        }
        match info.base.checked_add(info.size) {
            Some(next) if next > address => address = next,
            _ => break,
        }
    }
    let mut list: Vec<_> = by_base.into_iter().map(|(base, (size, protect))| (base, size, protect)).collect();
    list.sort_by(|a, b| b.1.cmp(&a.1));
    list.truncate(count);
    list
}

#[derive(Clone, Copy, Debug)]
struct Snapshot {
    live: isize,
    blocks: isize,
    heap_allocated: usize,
    heap_committed: usize,
    other_heaps: usize,
    private_bytes: usize,
    working_set: usize,
    /// Committed private blocks that belong to no heap: `VirtualAlloc`ed
    /// buffers, thread stacks, the process's own structures.
    outside_heaps: isize,
}

fn snapshot() -> Snapshot {
    let memory = process_memory();
    let (heap_allocated, heap_committed, other_heaps, _) = heaps();
    Snapshot {
        live: LIVE.load(Relaxed),
        blocks: BLOCKS.load(Relaxed),
        heap_allocated,
        heap_committed,
        other_heaps,
        private_bytes: memory.map_or(0, |memory| memory.private_bytes),
        working_set: memory.map_or(0, |memory| memory.working_set),
        outside_heaps: regions().0 as isize - heap_committed as isize - other_heaps as isize,
    }
}

fn kb(bytes: isize) -> String {
    format!("{:.1}", bytes as f64 / 1024.0)
}

struct Report {
    json: bool,
    rows: Vec<(String, String)>,
}

impl Report {
    fn line(&mut self, key: &str, text: String) {
        if !self.json {
            println!("{text}");
        }
        self.rows.push((key.to_string(), text));
    }
    fn number(&mut self, key: &str, value: isize) {
        self.rows.push((key.to_string(), value.to_string()));
    }
}

fn main() {
    let start = snapshot();
    let mut json = false;
    let mut options = RenderOptions {
        width: 1280,
        height: 800,
        scale: 1.0,
    };
    let mut address = None;
    // `--session`: the window's path (`BrowserSession`, scripts, interaction state).
    let mut session = false;
    let mut scripting = true;
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--json" => json = true,
            "--session" => session = true,
            "--no-script" => scripting = false,
            "--size" => {
                let size = arguments.next().unwrap_or_default();
                if let Some((w, h)) = size.split_once('x')
                    && let (Ok(w), Ok(h)) = (w.parse(), h.parse())
                {
                    (options.width, options.height) = (w, h);
                }
            }
            _ => {
                address = Some(
                    feather_viewer::address_of_file(std::path::Path::new(&argument))
                        .unwrap_or(argument),
                )
            }
        }
    }
    let Some(address) = address else {
        eprintln!("usage: memory_breakdown [--size 1280x800] [--json] <file or address>");
        std::process::exit(2);
    };
    let mut report = Report {
        json,
        rows: Vec::new(),
    };
    // `FEATHER_MEM_COMPILE=1`: what compiling each `.js` file next to the
    // page (in `res/`) keeps, against the size of its source.
    if std::env::var_os("FEATHER_MEM_COMPILE").is_some() {
        compile_breakdown(&address);
    }
    if session {
        session_breakdown(&address, &options, scripting, start, &mut report);
        print_json(&report);
        return;
    }

    let client = feather_net::Client::new("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Feather/0.1")
        .expect("a network client");
    let with_client = snapshot();

    PEAK.store(LIVE.load(Relaxed), Relaxed);
    let page = load(&client, &address).unwrap_or_else(|error| {
        eprintln!("{address}: {error}");
        std::process::exit(1);
    });
    let load_peak = PEAK.load(Relaxed);
    let loaded = snapshot();

    PEAK.store(LIVE.load(Relaxed), Relaxed);
    let drawn = render(&page, &client, &options).unwrap_or_else(|error| {
        eprintln!("{address}: not drawn: {error}");
        std::process::exit(1);
    });
    // Drawing is batched until the picture is read, saved or presented:
    // reading it, as presenting it in a window would, finishes the paint.
    let batched = snapshot();
    drop(drawn.surface.read_pixels());
    let render_peak = PEAK.load(Relaxed);
    let open = snapshot();
    let process = process_memory();
    let (open_private_regions, open_mapped, open_image) = regions();
    // `FEATHER_MEM_REGIONS=1`: the largest private allocations with the page open.
    if std::env::var_os("FEATHER_MEM_REGIONS").is_some() {
        for (base, size, protect) in largest_private(20) {
            eprintln!("  private block at {base:#x}: {} KB (protection {protect:#x})", size / 1024);
        }
    }

    // What the crates say about themselves.
    let document = &page.document;
    let (mut elements, mut text_nodes, mut text_bytes) = (0usize, 0usize, 0usize);
    let (mut attributes, mut attribute_bytes) = (0usize, 0usize);
    for node in descendants(document, document.root()) {
        match document.kind(node) {
            NodeKind::Element => {
                elements += 1;
                for attribute in document.attributes(node) {
                    attributes += 1;
                    attribute_bytes += document.attr_value(attribute).len();
                }
            }
            NodeKind::Text => {
                text_nodes += 1;
                text_bytes += document.text(node).map_or(0, str::len);
            }
            _ => {}
        }
    }
    let style_memory = drawn.styles.memory();
    let layout_memory = drawn.layout.memory();
    let sheet_text: usize = page.sheets.iter().map(|sheet| sheet.text_bytes).sum();
    let rules: usize = page.sheets.iter().map(|sheet| sheet.sheet.rules.len()).sum();
    let font_bytes: usize = page.fonts.iter().map(|font| font.bytes.len()).sum();

    report.line("address", address.clone());
    report.line(
        "counts",
        format!(
            "  {} bytes of HTML; {} nodes ({elements} elements, {text_nodes} text, {text_bytes} bytes of text); {} sheets ({sheet_text} bytes, {rules} top-level rules); {} unique styles; {} boxes; {} pictures ({} KB as files, {} decoded); {} web fonts ({} KB)",
            page.html_bytes,
            document.node_count(),
            page.sheets.len(),
            drawn.styles.unique().len(),
            layout_memory.boxes,
            drawn.images.len(),
            drawn.images.file_bytes / 1024,
            drawn.images.decoded_count(),
            page.fonts.len(),
            font_bytes / 1024,
        ),
    );
    for (key, value) in [
        ("html_bytes", page.html_bytes),
        ("nodes", document.node_count()),
        ("elements", elements),
        ("text_nodes", text_nodes),
        ("text_bytes", text_bytes),
        ("attributes", attributes),
        ("attribute_value_bytes", attribute_bytes),
        ("node_size", size_of::<feather_dom::Node>()),
        ("attribute_size", size_of::<feather_dom::Attribute>()),
        ("sheets", page.sheets.len()),
        ("sheet_text_bytes", sheet_text),
        ("rules", rules),
        ("unique_styles", drawn.styles.unique().len()),
        ("boxes", layout_memory.boxes),
        ("layout_transient_bytes", layout_memory.layout_bytes),
        ("layout_transient_boxes", layout_memory.layout_boxes),
        ("lines", layout_memory.lines),
        ("fragments", layout_memory.fragments),
        ("images", drawn.images.len()),
        ("image_file_bytes", drawn.images.file_bytes),
        ("images_decoded", drawn.images.decoded_count()),
        ("decoded_pixel_bytes", drawn.images.decoded_pixel_bytes()),
        ("web_fonts", page.fonts.len()),
        ("web_font_bytes", font_bytes),
        ("reported_dom", document.heap_bytes()),
        ("reported_style_total", style_memory.total()),
        ("reported_style_node_table", style_memory.node_table),
        ("reported_style_styles", style_memory.styles),
        ("reported_style_groups", style_memory.groups),
        ("reported_style_pseudo", style_memory.pseudo_table),
        ("reported_style_custom", style_memory.custom_properties),
        ("reported_layout", layout_memory.bytes),
        ("allocations_total", ALLOCATIONS.load(Relaxed)),
    ] {
        report.number(key, value as isize);
    }

    // Letting go of the parts one by one: each step's change is its cost.
    let Snapshot {
        live: live_open,
        heap_allocated: native_open,
        private_bytes: private_open,
        ..
    } = open;
    let mut last = open;
    let mut steps: Vec<(&str, Snapshot)> = Vec::new();
    {
        // `Rendered` keeps its font library in a private field: it goes when
        // this block ends, after the public parts have been let go of.
        let drawn = drawn;
        drop(drawn.surface);
        steps.push(("surface", snapshot()));
        drop(drawn.layout);
        steps.push(("layout", snapshot()));
        drop(drawn.images);
        steps.push(("images", snapshot()));
        drop(drawn.styles);
        steps.push(("styles", snapshot()));
        drop(drawn.rejected_fonts);
    }
    steps.push(("font_library", snapshot()));
    let mut page = page;
    drop(std::mem::take(&mut page.sheets));
    steps.push(("sheets", snapshot()));
    drop(std::mem::take(&mut page.fonts));
    steps.push(("web_fonts", snapshot()));
    drop(std::mem::replace(
        &mut page.document,
        feather_dom::Document::new(),
    ));
    steps.push(("dom", snapshot()));
    drop(page);
    steps.push(("rest_of_page", snapshot()));
    drop(client);
    steps.push(("net_client", snapshot()));

    report.line(
        "phase_head",
        format!(
            "  {:<16} {:>10} {:>10} {:>12} {:>12} {:>12}",
            "after", "private KB", "Rust KB", "heap alloc KB", "heap commit KB", "outside KB"
        ),
    );
    for (name, at) in [
        ("start", &start),
        ("client", &with_client),
        ("loaded", &loaded),
        ("drawn_batched", &batched),
        ("painted", &open),
    ] {
        report.line(
            &format!("phase_{name}"),
            format!(
                "  {name:<16} {:>10} {:>10} {:>12} {:>12} {:>12}",
                kb(at.private_bytes as isize),
                kb(at.live),
                kb(at.heap_allocated as isize),
                kb(at.heap_committed as isize + at.other_heaps as isize),
                kb(at.outside_heaps)
            ),
        );
        report.number(&format!("{name}_private"), at.private_bytes as isize);
        report.number(&format!("{name}_rust"), at.live);
        report.number(&format!("{name}_heap_allocated"), at.heap_allocated as isize);
        report.number(&format!("{name}_heap_committed"), at.heap_committed as isize + at.other_heaps as isize);
        report.number(&format!("{name}_outside_heaps"), at.outside_heaps);
    }
    report.line(
        "table_head",
        format!(
            "  {:<16} {:>10} {:>12} {:>12} {:>12}",
            "part freed", "Rust KB", "native KB", "private KB", "outside KB"
        ),
    );
    for (name, now) in &steps {
        let rust = last.live - now.live;
        let native = (last.heap_allocated as isize - now.heap_allocated as isize) - rust;
        let private = last.private_bytes as isize - now.private_bytes as isize;
        report.line(
            &format!("step_{name}"),
            format!(
                "  {name:<16} {:>10} {:>12} {:>12} {:>12}",
                kb(rust),
                kb(native),
                kb(private),
                kb(last.outside_heaps - now.outside_heaps)
            ),
        );
        report.number(&format!("{name}_rust"), rust);
        report.number(&format!("{name}_native"), native);
        report.number(&format!("{name}_private"), private);
        report.number(&format!("{name}_outside"), last.outside_heaps - now.outside_heaps);
        last = *now;
    }
    let end = last;

    // `FEATHER_MEM_REPEAT=n`: load and draw the page n more times in this
    // process, letting go of everything each time, to tell memory that is
    // reused from memory that piles up.
    if let Some(times) = std::env::var("FEATHER_MEM_REPEAT")
        .ok()
        .and_then(|times| times.parse::<usize>().ok())
    {
        let client =
            feather_net::Client::new("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Feather/0.1")
                .expect("a network client");
        for time in 1..=times {
            let Ok(page) = load(&client, &address) else {
                break;
            };
            let Ok(drawn) = render(&page, &client, &options) else {
                break;
            };
            drop(drawn.surface.read_pixels());
            drop(drawn);
            drop(page);
            let now = snapshot();
            report.line(
                &format!("repeat_{time}"),
                format!(
                    "  drawn again ({time}) and let go of: private bytes {} KB, outside heaps {} KB",
                    kb(now.private_bytes as isize),
                    kb(now.outside_heaps)
                ),
            );
            report.number(&format!("repeat_{time}_private"), now.private_bytes as isize);
        }
    }

    // The state with the page open, by kind.
    let (private_regions, mapped, image) = regions();
    report.line(
        "open",
        format!(
            "  page open: private bytes {} KB, working set {} KB; Rust heap live {} KB in {} blocks (peak while loading {} KB, while drawing {} KB); process heap {} KB allocated / {} KB committed; other heaps {} KB committed",
            kb(private_open as isize),
            kb(open.working_set as isize),
            kb(live_open),
            open.blocks,
            kb(load_peak),
            kb(render_peak),
            kb(native_open as isize),
            kb(open.heap_committed as isize),
            kb(open.other_heaps as isize),
        ),
    );
    if let Some(process) = process {
        report.number("peak_private_bytes", process.peak_private_bytes as isize);
        report.number("peak_working_set", process.peak_working_set as isize);
    }
    for (key, value) in [
        ("load_peak_rust", load_peak),
        ("render_peak_rust", render_peak),
        ("open_private", private_open as isize),
        ("open_working_set", open.working_set as isize),
        ("open_rust", live_open),
        ("open_blocks", open.blocks),
        ("open_heap_allocated", native_open as isize),
        ("open_heap_committed", open.heap_committed as isize),
        ("open_other_heaps", open.other_heaps as isize),
        ("open_private_regions", open_private_regions as isize),
        ("open_mapped", open_mapped as isize),
        ("open_image", open_image as isize),
        ("end_private", end.private_bytes as isize),
        ("end_rust", end.live),
        ("end_heap_allocated", end.heap_allocated as isize),
        ("end_heap_committed", end.heap_committed as isize),
        ("end_other_heaps", end.other_heaps as isize),
    ] {
        report.number(key, value);
    }
    let (heap_allocated, heap_committed, other_heaps, heap_count) = heaps();
    report.line(
        "end",
        format!(
            "  everything freed: private bytes {} KB; Rust heap {} KB; process heap {} KB allocated / {} KB committed; {heap_count} heaps, the others {} KB committed; committed address space now: private {} KB, mapped {} KB, image {} KB",
            kb(end.private_bytes as isize),
            kb(end.live),
            kb(heap_allocated as isize),
            kb(heap_committed as isize),
            kb(other_heaps as isize),
            kb(private_regions as isize),
            kb(mapped as isize),
            kb(image as isize),
        ),
    );
    print_json(&report);
}

fn print_json(report: &Report) {
    if report.json {
        let mut out = String::from("{");
        for (index, (key, value)) in report.rows.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            let numeric = !value.is_empty()
                && value
                    .bytes()
                    .enumerate()
                    .all(|(i, b)| b.is_ascii_digit() || (i == 0 && b == b'-'));
            if numeric {
                out.push_str(&format!("\"{key}\":{value}"));
            } else {
                let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
                out.push_str(&format!("\"{key}\":\"{escaped}\""));
            }
        }
        out.push('}');
        println!("{out}");
    }
}

/// The window's path, as `feather-viewer --window` takes it: a
/// `BrowserSession` (HTTP cache, cookies) loads the page with its scripts,
/// an `Interaction` is made for it and the page is drawn as one somebody
/// may use; then the parts are let go of one at a time.
fn session_breakdown(
    address: &str,
    options: &RenderOptions,
    scripting: bool,
    start: Snapshot,
    report: &mut Report,
) {
    use feather_viewer::{BrowserSession, Interaction, RenderCache};
    let mut steps: Vec<(&str, Snapshot)> = vec![("start", start)];
    let mut session = BrowserSession::new("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Feather/0.1")
        .unwrap_or_else(|error| {
            eprintln!("no session: {error}");
            std::process::exit(1);
        });
    if !scripting {
        session.set_scripting(None);
    }
    steps.push(("session", snapshot()));
    PEAK.store(LIVE.load(Relaxed), Relaxed);
    let mut page = session.navigate(address).unwrap_or_else(|error| {
        eprintln!("{address}: {error}");
        std::process::exit(1);
    });
    let load_peak = PEAK.load(Relaxed);
    steps.push(("loaded", snapshot()));
    let interaction = Interaction::for_page(&page);
    steps.push(("interaction", snapshot()));
    let mut cache = RenderCache::new();
    PEAK.store(LIVE.load(Relaxed), Relaxed);
    let drawn = session
        .render_interactive(&page, options, &mut cache, &interaction, None)
        .unwrap_or_else(|error| {
            eprintln!("{address}: not drawn: {error}");
            std::process::exit(1);
        });
    drop(drawn.surface.read_pixels());
    let render_peak = PEAK.load(Relaxed);
    steps.push(("painted", snapshot()));
    if let Some(script) = page.script.as_mut() {
        script.mark_drawn(&page.document);
    }
    let open = snapshot();
    if std::env::var_os("FEATHER_MEM_REGIONS").is_some() {
        for (base, size, protect) in largest_private(20) {
            eprintln!("  private block at {base:#x}: {} KB (protection {protect:#x})", size / 1024);
        }
    }
    let stats = page.script.as_ref().map(|script| script.stats());
    report.line(
        "session_counts",
        format!(
            "  {address}
  {} nodes ({} KB reported); styles {} KB reported; layout {} KB reported; {} pictures ({} KB as files, {} KB decoded pixels); script: {}",
            page.document.node_count(),
            page.document.heap_bytes() / 1024,
            drawn.styles.memory().total() / 1024,
            drawn.layout.memory().bytes / 1024,
            drawn.images.len(),
            drawn.images.file_bytes / 1024,
            drawn.images.decoded_pixel_bytes() / 1024,
            match stats {
                Some(stats) => format!(
                    "{} run, {} wrappers, {} listeners, {} KB JS heap reported, {} collections",
                    stats.scripts_run,
                    stats.wrappers,
                    stats.listeners,
                    stats.heap_bytes / 1024,
                    stats.gc_count
                ),
                None => "none".into(),
            }
        ),
    );
    report.line(
        "session_phase_head",
        format!("  {:<16} {:>10} {:>10} {:>12}", "after", "private KB", "Rust KB", "heap alloc KB"),
    );
    for (name, at) in &steps {
        report.line(
            &format!("session_phase_{name}"),
            format!(
                "  {name:<16} {:>10} {:>10} {:>12}",
                kb(at.private_bytes as isize),
                kb(at.live),
                kb(at.heap_allocated as isize)
            ),
        );
        report.number(&format!("session_{name}_private"), at.private_bytes as isize);
    }
    report.number("session_load_peak_rust", load_peak);
    report.number("session_render_peak_rust", render_peak);

    let mut freed: Vec<(&str, Snapshot)> = Vec::new();
    let script = page.script.take();
    drop(script);
    freed.push(("script_runtime", snapshot()));
    drop(interaction);
    freed.push(("interaction", snapshot()));
    {
        let drawn = drawn;
        drop(drawn.surface);
        freed.push(("surface", snapshot()));
        drop(drawn.layout);
        freed.push(("layout", snapshot()));
        drop(drawn.images);
        freed.push(("images", snapshot()));
        drop(drawn.styles);
        freed.push(("styles", snapshot()));
    }
    freed.push(("drawn_rest", snapshot()));
    drop(cache);
    freed.push(("render_cache", snapshot()));
    drop(std::mem::take(&mut page.sheets));
    freed.push(("sheets", snapshot()));
    drop(std::mem::take(&mut page.fonts));
    freed.push(("web_fonts", snapshot()));
    drop(std::mem::replace(&mut page.document, feather_dom::Document::new()));
    freed.push(("dom", snapshot()));
    drop(page);
    freed.push(("rest_of_page", snapshot()));
    drop(session);
    freed.push(("session", snapshot()));
    report.line(
        "session_table_head",
        format!(
            "  {:<16} {:>10} {:>12} {:>12}",
            "part freed", "Rust KB", "native KB", "private KB"
        ),
    );
    let mut last = open;
    for (name, now) in &freed {
        let rust = last.live - now.live;
        let native = (last.heap_allocated as isize - now.heap_allocated as isize) - rust;
        let private = last.private_bytes as isize - now.private_bytes as isize;
        report.line(
            &format!("session_step_{name}"),
            format!("  {name:<16} {:>10} {:>12} {:>12}", kb(rust), kb(native), kb(private)),
        );
        report.number(&format!("session_{name}_rust"), rust);
        report.number(&format!("session_{name}_native"), native);
        report.number(&format!("session_{name}_private_freed"), private);
        last = *now;
    }
    report.line(
        "session_end",
        format!(
            "  everything freed: private bytes {} KB; Rust heap {} KB",
            kb(last.private_bytes as isize),
            kb(last.live)
        ),
    );
}

fn compile_breakdown(address: &str) {
    let Some(path) = address.strip_prefix("file:///") else {
        return;
    };
    let path = path.replace("%20", " ");
    let folder = std::path::Path::new(&path).parent().map(|p| p.join("res"));
    let Some(Ok(entries)) = folder.map(std::fs::read_dir) else {
        return;
    };
    let (mut sources, mut kept_total) = (0usize, 0isize);
    let mut scripts = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".js") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let before = LIVE.load(Relaxed);
        PEAK.store(before, Relaxed);
        let compiled = feather_js::compile_script(&text);
        let kept = LIVE.load(Relaxed) - before;
        let peak = PEAK.load(Relaxed) - before;
        println!(
            "  compiled {name}: source {} KB, kept {} KB ({:.1}x), peak {} KB{}",
            text.len() / 1024,
            kept / 1024,
            kept as f64 / text.len().max(1) as f64,
            peak / 1024,
            if compiled.is_err() { ", failed" } else { "" }
        );
        sources += text.len();
        kept_total += kept;
        scripts.push(compiled);
    }
    println!(
        "  all scripts: source {} KB, compiled and kept {} KB",
        sources / 1024,
        kept_total / 1024
    );
}
