//! `feather-viewer [--size 1024x768] [--scale 1] [--png picture.png] [--no-script] <address>...`
//! loads each page, runs its scripts (unless `--no-script`), prints what
//! was found, draws it, and with `--png` saves the picture (of the last
//! page, if there are several).
//!
//! `feather-viewer --window [--size 1024x768] [--no-script] <address>` shows the page in a
//! window instead: the wheel, the arrow keys, Page Up, Page Down, Home, End
//! and the space bar scroll, F5 loads the page again, Escape closes.

use feather_dom::NodeKind;
use feather_viewer::{
    RenderOptions, Scripting, SheetSource, WindowOptions, descendants, load, load_scripted, render,
    show, start_cdp_server, title,
};

fn usage() -> ! {
    eprintln!(
        "usage: feather-viewer [--size 1024x768] [--scale 1] [--png picture.png] [--no-script] <address>...
                feather-viewer --window [--size 1024x768] [--no-script] <address>
                feather-viewer --remote-debugging-port <port> [address]"
    );
    std::process::exit(2);
}

fn main() {
    let mut addresses: Vec<String> = Vec::new();
    let mut options = RenderOptions::default();
    let mut png: Option<String> = None;
    let mut window = false;
    let mut close_after = None;
    let mut remote_debugging_port: Option<u16> = None;
    let mut scripting = true;
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--png" => png = Some(arguments.next().unwrap_or_else(|| usage())),
            "--window" => window = true,
            "--no-script" => scripting = false,
            "--remote-debugging-port" => match arguments.next().and_then(|p| p.parse().ok()) {
                Some(port) => remote_debugging_port = Some(port),
                None => usage(),
            },
            arg if arg.starts_with("--remote-debugging-port=") => {
                match arg["--remote-debugging-port=".len()..].parse() {
                    Ok(port) => remote_debugging_port = Some(port),
                    Err(_) => usage(),
                }
            }
            // For tests: the window or CDP server closes by itself.
            "--close-after-ms" => match arguments.next().and_then(|time| time.parse().ok()) {
                Some(milliseconds) => {
                    close_after = Some(std::time::Duration::from_millis(milliseconds));
                }
                None => usage(),
            },
            "--size" => {
                let size = arguments.next().unwrap_or_else(|| usage());
                let parsed = size
                    .split_once('x')
                    .and_then(|(width, height)| Some((width.parse().ok()?, height.parse().ok()?)));
                match parsed {
                    Some((width @ 1..=16384, height @ 1..=16384)) => {
                        (options.width, options.height) = (width, height);
                    }
                    _ => usage(),
                }
            }
            "--scale" => match arguments.next().and_then(|scale| scale.parse().ok()) {
                Some(scale) if (0.25..=8.0).contains(&scale) => options.scale = scale,
                _ => usage(),
            },
            option if option.starts_with("--") => usage(),
            // A file of this machine may be named by its path.
            _ => match feather_viewer::address_of_file(std::path::Path::new(&argument)) {
                Some(address) => addresses.push(address),
                None => addresses.push(argument),
            },
        }
    }
    if let Some(port) = remote_debugging_port {
        if addresses.len() > 1 {
            usage();
        }
        let initial_url = addresses.first().map(String::as_str);
        let handle = match start_cdp_server(port, initial_url) {
            Ok(handle) => handle,
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        };
        println!("DevTools listening on {}", handle.ws_browser_url());
        println!("HTTP discovery at {}/json/version", handle.http_url());
        let deadline = close_after.map(|after| std::time::Instant::now() + after);
        while !handle.is_closed() {
            if let Some(limit) = deadline
                && std::time::Instant::now() >= limit
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        handle.shutdown();
        return;
    }
    if addresses.is_empty() {
        usage();
    }
    let client =
        match feather_net::Client::new("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Feather/0.1") {
            Ok(client) => client,
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        };
    if window {
        let [address] = addresses.as_slice() else {
            usage();
        };
        // `FEATHER_TEST_WINDOW=x,y` puts the window at a place on the
        // desktop, for tests on a display nobody is looking at.
        let position = std::env::var("FEATHER_TEST_WINDOW").ok().and_then(|place| {
            let (x, y) = place.split_once(',')?;
            Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
        });
        let options = WindowOptions {
            width: options.width,
            height: options.height,
            position,
            close_after,
            scripting,
        };
        if let Err(error) = show(&client, address, &options) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    for address in addresses {
        let loaded = if scripting {
            let settings = Scripting {
                viewport: (options.width, options.height),
                ..Scripting::default()
            };
            load_scripted(&client, &address, &settings)
        } else {
            load(&client, &address)
        };
        let mut page = match loaded {
            Ok(page) => page,
            Err(error) => {
                println!("{address}\n  FAILED: {error}");
                continue;
            }
        };
        if let Some(script) = page.script.as_mut() {
            let stats = script.stats();
            println!(
                "  scripts: {} run, {} wrappers, {} KB of script heap, {} uncaught errors",
                stats.scripts_run,
                stats.wrappers,
                stats.heap_bytes / 1024,
                script.errors().len()
            );
            for message in script.take_console().iter().take(20) {
                println!("    console.{}: {}", message.level.as_str(), message.text);
            }
        }
        let document = &page.document;
        let (mut elements, mut text_bytes) = (0usize, 0usize);
        for node in descendants(document, document.root()) {
            match document.kind(node) {
                NodeKind::Element => elements += 1,
                NodeKind::Text => text_bytes += document.text(node).map_or(0, str::len),
                _ => {}
            }
        }
        let count = |wanted: fn(&SheetSource) -> bool| {
            page.sheets
                .iter()
                .filter(|sheet| wanted(&sheet.source))
                .count()
        };
        let inline = count(|source| matches!(source, SheetSource::Inline));
        let linked = count(|source| matches!(source, SheetSource::Linked(_)));
        let imported = count(|source| matches!(source, SheetSource::Imported(_)));
        let rules: usize = page
            .sheets
            .iter()
            .map(|sheet| sheet.sheet.rules.len())
            .sum();
        let css_bytes: usize = page.sheets.iter().map(|sheet| sheet.text_bytes).sum();
        let ms = |duration: std::time::Duration| duration.as_secs_f64() * 1000.0;

        println!("{}", page.url.href());
        println!(
            "  status {}, {} bytes read as {:?}, {} ({:?})",
            page.status,
            page.html_bytes,
            page.syntax,
            page.encoding.encoding.name(),
            page.encoding.source
        );
        if let Some(error) = &page.xml_error {
            println!("  XML error at {error}");
        }
        println!(
            "  title: {}",
            title(document).unwrap_or_else(|| "(none)".into())
        );
        println!(
            "  tree: {} nodes, {elements} elements, {text_bytes} bytes of text, {} KB held",
            document.node_count(),
            document.heap_bytes() / 1024
        );
        println!(
            "  stylesheets: {inline} inline, {linked} linked, {imported} imported, {} failed; {css_bytes} bytes, {rules} top-level rules",
            page.failed.len()
        );
        for (href, reason) in &page.failed {
            println!("    not loaded: {href} ({reason})");
        }
        println!(
            "  time: fetch {:.0} ms, decode and parse the page {:.1} ms, fetch CSS {:.0} ms, parse CSS {:.1} ms",
            ms(page.timing.fetch),
            ms(page.timing.parse_html),
            ms(page.timing.fetch_css),
            ms(page.timing.parse_css)
        );
        if !page.fonts.is_empty() {
            let bytes: usize = page.fonts.iter().map(|font| font.bytes.len()).sum();
            println!(
                "  fonts: {} files, {} KB, fetched in {:.0} ms",
                page.fonts.len(),
                bytes / 1024,
                ms(page.timing.fetch_fonts)
            );
        }

        let drawn = match render(&page, &client, &options) {
            Ok(drawn) => drawn,
            Err(error) => {
                println!("  NOT DRAWN: {error}");
                continue;
            }
        };
        for (address, reason) in &drawn.rejected_fonts {
            println!("    font not usable: {address} ({reason})");
        }
        if !drawn.images.is_empty() || !drawn.images.failed.is_empty() {
            println!(
                "  pictures: {} loaded ({} KB as files), {} failed, in {:.0} ms",
                drawn.images.len(),
                drawn.images.file_bytes / 1024,
                drawn.images.failed.len(),
                ms(drawn.timing.images)
            );
            for (address, reason) in drawn.images.failed.iter().take(10) {
                println!("    not loaded: {address} ({reason})");
            }
        }
        let (width, height) = drawn.layout.size();
        println!(
            "  drawn at {}x{} (scale {}): page {width:.0}x{height:.0}; style {:.1} ms, layout {:.1} ms, paint {:.1} ms",
            options.width,
            options.height,
            options.scale,
            ms(drawn.timing.style),
            ms(drawn.timing.layout),
            ms(drawn.timing.paint)
        );
        // Read while the page, its styles, its boxes and its picture are
        // all still held: what one open page costs.
        if let Some(memory) = feather_viewer::process_memory() {
            let mb = |bytes: usize| bytes as f64 / (1024.0 * 1024.0);
            let in_ram = match memory.private_working_set {
                Some(bytes) => format!("{:.1} MB of it in RAM, ", mb(bytes)),
                None => String::new(),
            };
            println!(
                "  memory of the process with this page open: {:.1} MB private ({in_ram}peak {:.1} MB); working set {:.1} MB",
                mb(memory.private_bytes),
                mb(memory.peak_private_bytes),
                mb(memory.working_set)
            );
        }
        if let Some(path) = &png {
            match drawn.surface.save_png(path) {
                Ok(()) => println!("  picture saved to {path}"),
                Err(error) => println!("  picture NOT saved to {path}: {error}"),
            }
        }
    }
}
