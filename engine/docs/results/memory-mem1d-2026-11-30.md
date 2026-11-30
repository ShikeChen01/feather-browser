# Pictures on demand and hidden windows, 2026-11-30 (task mem1d, partial)

The session was wrapped up before this task was finished. What is in, what
was measured, and what remains.

## What is in

`crates/gfx` only (additive; nothing that used it changes behaviour):

- `Image::deferred(width, height, source)`: an image with its size but no
  pixels until it is first drawn on a surface with pixels, read
  (`to_rgba`) or `prepare`d. `release_pixels()` lets go of them for every
  handle (the size stays, so layout never changes) and the next drawing
  makes them again; `has_pixels`, `pixel_bytes`, `is_deferred`. A source
  that fails draws nothing instead of failing the paint.
- `Image::take_drawn()`: whether the image was drawn (or asked for by a
  surface without pixels) since the last call.
- `Surface::probe(w, h, scale)`: a surface without pixels (a 1 by 1 native
  surface keeps its clip, layer and transform stacks). Drawing a display
  list on it draws and decodes nothing and only marks the pictures that
  would be drawn in that area: what the viewer needs to keep pictures
  within one viewport of the visible part and drop the rest.
- `Surface::release_pixels()` / `restore_pixels()` / `has_pixels()`: a
  window's bitmap given back while nobody can see it. Drawing on a released
  surface draws nothing; `present` shows nothing; `read_pixels` and
  `save_png` fail.
- `Surface::draw_image_with(image, dest, Sampling::Nearest)` (native
  `fg_surface_draw_image_sampled`, `D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR`),
  for CSS `image-rendering: pixelated` and `crisp-edges`.
- `tests/deferred.rs`: 4 tests (deferred decode only when drawn for real,
  probe marks without decoding, release and remake, failing source, surface
  release and restore, nearest against bilinear pixels).

`tools/memory-baseline.ps1`: a `viewer-min` program, the viewer minimized
after `-SettleMs` and read `-MinimizedMs` (4 s) later.

## Not done (remains)

1. `crates/viewer`: `PageImages::image_scaled` still decodes at layout time.
   The plan: return `Image::deferred(w, h, decode_scaled(...))` for raster
   and SVG pictures, canvas and video bitmaps as deferred images over a
   shared frame slot; after each scroll repaint and at the idle trim, draw
   the display list on a `Surface::probe` three viewports tall (one above,
   one below), `take_drawn` every held picture and `release_pixels` the
   rest; a byte budget on top.
2. Hidden window (`window.rs`): on `Window::is_hidden`, `release_pixels` on
   the surface and every picture, drop video frames from `PageImages`; on
   show, `restore_pixels` and render again.
3. `image-rendering` in paint: `crates/layout` must carry the computed
   `image_rendering.is_sharp()` into `Cmd::Image` / the tile command and
   call `draw_image_with(.., Sampling::Nearest)` in `play` (claude-l10's
   crate; a few lines).
4. Animated images: the engine decodes only the first frame of a GIF, so
   there are no other frames to defer yet.
5. After-measurements: none, since the viewer does not use the new API yet.
   The `css-images` reftest suite is not in `conformance/` (only
   `css-backgrounds`).

## Before: the viewer today, idle and minimized

`powershell -Command "& .\tools\memory-baseline.ps1 -Programs viewer,viewer-min -Runs 3 -Viewer target\mem1d\before\feather-viewer.exe"`
(the tree's release viewer at the start of the task, copied to
`target/mem1d/before/`). The run was stopped at the wrap-up after five
pages; medians of 3 runs, MB:

| Page | Private bytes | Private WS | Minimized: private bytes | Minimized: private WS |
| --- | ---: | ---: | ---: | ---: |
| blank | 8.2 | 7.1 | 8.2 | 7.1 |
| wikipedia-article | 14.7 | 13.2 | 14.8 | 13.3 |
| wikipedia-table | 20.7 | 19.2 | 20.9 | 19.3 |
| mdn-css-display | 15.0 | 13.4 | 14.9 | 13.4 |
| novel-single-page | 13.9 | 12.8 | 14.2 (1 run) | 13.1 |

Minimizing gives back nothing today: the 4 MB paint surface and every
decoded picture stay. That is what items 1 and 2 above are for.

## Checks of what is in

- `bash target/cargo-locked.sh test -p feather-gfx --target-dir target/gfx -j 2`: all pass (deferred 4 new).
- `bash target/cargo-locked.sh clippy -p feather-gfx --all-targets --target-dir target/clippy -j 2`: clean.
- css-backgrounds before (for the next worker): 161 / 283, `target/reftest/mem1d-before-css-backgrounds.status.txt`.
