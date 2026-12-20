//! The engine as a [`Renderer`]: an address goes in, a picture of the page
//! in an 800 by 600 window comes out.

use std::panic::{AssertUnwindSafe, catch_unwind};

use feather_viewer::RenderOptions;

use crate::{CRASH, Picture, Renderer, VIEWPORT};

/// Loads pages with the engine's loader and draws them with its viewer.
/// One per thread: the drawing layer's objects stay on the thread that
/// made them.
pub struct Engine {
    client: feather_net::Client,
}

impl Engine {
    pub fn new() -> Result<Engine, String> {
        let client =
            feather_net::Client::new("FeatherReftest/0.1").map_err(|error| error.to_string())?;
        Ok(Engine { client })
    }

    /// Loads and draws a page, keeping what was computed on the way.
    /// `about:blank` is not handled here.
    pub fn draw(&self, url: &str) -> Result<feather_viewer::Rendered, String> {
        let options = RenderOptions {
            width: VIEWPORT.0,
            height: VIEWPORT.1,
            scale: 1.0,
            ..RenderOptions::default()
        };
        // A panic anywhere in the engine is a bug to count, not a reason
        // to stop the run.
        let drawn = catch_unwind(AssertUnwindSafe(|| {
            let page =
                feather_viewer::load(&self.client, url).map_err(|error| error.to_string())?;
            if page.status != 200 {
                return Err(format!("the server answered {}", page.status));
            }
            feather_viewer::render(&page, &self.client, &options).map_err(|error| error.to_string())
        }));
        match drawn {
            Ok(result) => result,
            Err(panic) => {
                let message = panic
                    .downcast_ref::<&str>()
                    .map(|text| text.to_string())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "a panic without a message".into());
                Err(format!("{CRASH}{message}"))
            }
        }
    }
}

impl Renderer for Engine {
    fn render(&mut self, url: &str) -> Result<Picture, String> {
        let (width, height) = VIEWPORT;
        if url == "about:blank" {
            return Ok(Picture {
                width,
                height,
                rgba: vec![255; (width * height * 4) as usize],
            });
        }
        let drawn = self.draw(url)?;
        let rgba = drawn
            .surface
            .read_pixels()
            .map_err(|error| error.to_string())?;
        Ok(Picture {
            width,
            height,
            rgba,
        })
    }
}
