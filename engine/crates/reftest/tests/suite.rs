//! A real test of the fetched suite, from the server to the drawing layer:
//! the page is XHTML, its test font arrives through a stylesheet named from
//! the server's root, and the font measures as its makers say it must.

use feather_gfx::{FaceOverride, Font, FontDesc, FontLibrary};
use feather_reftest::{Server, conformance_dir};
use feather_viewer::{SheetSource, Syntax, load};

#[test]
fn a_test_brings_the_ahem_font() {
    let suite = conformance_dir("wpt-css2");
    let test = "css/CSS2/backgrounds/background-position-001.xht";
    if !suite.join(test).is_file() {
        eprintln!("skipped: fetch the suite with `node conformance/fetch.mjs wpt-css2`");
        return;
    }
    let server = Server::start(&suite).unwrap();
    let origin = server.origin();
    let client = feather_net::Client::new("FeatherReftestTest/1.0").unwrap();
    let page = load(&client, &format!("{origin}/{test}")).unwrap();

    assert_eq!(page.syntax, Syntax::Xml);
    assert_eq!(page.xml_error, None);
    assert!(page.failed.is_empty(), "{:?}", page.failed);
    assert_eq!(
        page.sheets[0].source,
        SheetSource::Linked(format!("{origin}/fonts/ahem.css"))
    );
    assert_eq!(page.sheets[1].source, SheetSource::Inline);

    assert_eq!(page.fonts.len(), 1);
    let ahem = &page.fonts[0];
    assert_eq!(ahem.family, "Ahem");
    assert_eq!(ahem.url, format!("{origin}/fonts/Ahem.ttf"));
    let on_disk = std::fs::read(suite.join("fonts/Ahem.ttf")).unwrap();
    assert_eq!(&*ahem.bytes, on_disk.as_slice());

    // The bytes as the drawing layer takes them, under the stylesheet's
    // name: every character one em wide, ascent 0.8 em, descent 0.2 em.
    let mut library = FontLibrary::new().unwrap();
    let face = FaceOverride::new(ahem.family.as_str()).weight(ahem.weight);
    let faces = library.add_bytes_as(&ahem.bytes, &face).unwrap();
    assert_eq!(faces.len(), 1);
    let description = FontDesc::new(&["Ahem", "serif"], 20.0);
    let font = Font::with_library(&description, &library).unwrap();
    assert_eq!(font.measure("XXXX").unwrap().width, 80.0);
    let metrics = font.metrics();
    assert_eq!((metrics.ascent, metrics.descent), (16.0, 4.0));
}
