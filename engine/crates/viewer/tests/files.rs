//! Pages that are files of this machine: a page, its stylesheets and its
//! pictures are read from disk, and nothing that is not itself a file may
//! read one.

use std::path::{Path, PathBuf};

use feather_layout::Images;
use feather_viewer::{RenderOptions, SheetSource, Syntax, address_of_file, load, render, title};

const REFUSED: &str = "only a page that is a file";

/// A folder with a small site in it. The folder's name has a space and a
/// letter outside ASCII, as folders of people do.
fn site(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(folder.join("styles")).unwrap();
    std::fs::write(
        folder.join("styles").join("site.css"),
        "@import 'more.css'; p { margin-left: 30px }",
    )
    .unwrap();
    std::fs::write(folder.join("styles").join("more.css"), "p { color: green }").unwrap();

    let mut surface = feather_gfx::Surface::new(3, 2, 1.0).unwrap();
    surface.clear(feather_gfx::Color::rgb(0, 128, 0)).unwrap();
    surface.save_png(folder.join("dot.png")).unwrap();

    std::fs::write(
        folder.join("page one.html"),
        "<!doctype html><meta charset=utf-8><title>Local</title>\
         <link rel=stylesheet href='styles/site.css'>\
         <p><img src='dot.png'><img src='missing.png'>",
    )
    .unwrap();
    std::fs::write(
        folder.join("page.xht"),
        "<html xmlns='http://www.w3.org/1999/xhtml'><head><title>Local XHTML</title></head><body/></html>",
    )
    .unwrap();
    folder
}

fn options() -> RenderOptions {
    RenderOptions {
        width: 200,
        height: 100,
        scale: 1.0,
        ..RenderOptions::default()
    }
}

#[test]
fn a_page_on_disk_brings_its_files() {
    let folder = site("a local site \u{e9}");
    let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();

    let address = address_of_file(&folder.join("page one.html")).unwrap();
    assert!(address.starts_with("file:///"), "{address}");
    assert!(
        address.ends_with("/a%20local%20site%20%C3%A9/page%20one.html"),
        "{address}"
    );

    let page = load(&client, &address).unwrap();
    assert_eq!(page.status, 200);
    assert_eq!(page.syntax, Syntax::Html);
    assert_eq!(title(&page.document).as_deref(), Some("Local"));
    // The imported sheet first, found beside the sheet that imports it.
    assert_eq!(page.sheets.len(), 2, "{:?}", page.failed);
    assert!(
        matches!(&page.sheets[0].source, SheetSource::Imported(url) if url.ends_with("/styles/more.css")),
        "{:?}",
        page.sheets[0].source
    );
    assert!(
        matches!(&page.sheets[1].source, SheetSource::Linked(url) if url.ends_with("/styles/site.css"))
    );

    let drawn = render(&page, &client, &options()).unwrap();
    assert_eq!(drawn.images.len(), 1, "{:?}", drawn.images.failed);
    let picture = drawn.images.image("dot.png").unwrap();
    assert_eq!((picture.width(), picture.height()), (3, 2));
    assert_eq!(drawn.images.failed.len(), 1);
    assert_eq!(drawn.images.failed[0].0, "missing.png");

    // The kind of a file is told by its name: this one is XML.
    let xhtml = load(&client, &address_of_file(&folder.join("page.xht")).unwrap()).unwrap();
    assert_eq!(xhtml.syntax, Syntax::Xml);
    assert_eq!(title(&xhtml.document).as_deref(), Some("Local XHTML"));
}

#[test]
fn only_a_file_may_read_files() {
    let folder = site("a local site for others");
    let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();
    let sheet = address_of_file(&folder.join("styles").join("more.css")).unwrap();
    let picture = address_of_file(&folder.join("dot.png")).unwrap();

    // A page that did not come from disk names the same files.
    let page = load(
        &client,
        &format!(
            "data:text/html;charset=utf-8,<link rel=stylesheet href='{sheet}'><img src='{picture}'>"
        ),
    )
    .unwrap();
    assert!(page.sheets.is_empty());
    assert!(
        page.failed
            .iter()
            .any(|(_, reason)| reason.contains(REFUSED)),
        "{:?}",
        page.failed
    );
    let drawn = render(&page, &client, &options()).unwrap();
    assert_eq!(drawn.images.len(), 0);
    assert!(
        drawn
            .images
            .failed
            .iter()
            .all(|(_, reason)| reason.contains(REFUSED)),
        "{:?}",
        drawn.images.failed
    );
    assert_eq!(drawn.images.failed.len(), 1);

    // Nor can it move the start of its addresses onto the disk.
    let styles_folder = sheet.rsplit_once('/').unwrap().0;
    let moved = load(
        &client,
        &format!(
            "data:text/html;charset=utf-8,<base href='{styles_folder}/'><link rel=stylesheet href='more.css'>"
        ),
    )
    .unwrap();
    assert_ne!(moved.base.scheme(), "file");
    assert!(moved.sheets.is_empty(), "{:?}", moved.sheets.len());
}

#[test]
fn what_is_not_a_file_is_not_read() {
    let folder = site("a local site of refusals");
    let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();
    let page = address_of_file(&folder.join("page one.html")).unwrap();
    let folder_address = page.rsplit_once('/').unwrap().0;

    for address in [
        // A folder, and a file that is not there.
        folder_address.to_string(),
        format!("{folder_address}/"),
        format!("{folder_address}/none.html"),
        // Another machine: refused before anything is asked of it.
        "file://server.invalid/share/page.html".to_string(),
        // No drive, a device, a path with a backslash smuggled in.
        "file:///page.html".to_string(),
        "file:///C:/CON".to_string(),
        format!("{folder_address}/..%5Cpage%20one.html"),
    ] {
        assert!(load(&client, &address).is_err(), "{address}");
    }

    // A path that is not a file has no address.
    assert_eq!(address_of_file(&folder), None);
    assert_eq!(address_of_file(&folder.join("none.html")), None);
}
