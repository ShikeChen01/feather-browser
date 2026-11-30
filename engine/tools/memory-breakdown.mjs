// Runs the viewer's memory_breakdown example over the memory page set and
// prints the median of each figure, page by page, as Markdown tables.
//
//   node tools/memory-breakdown.mjs [--runs 3] [--exe target/membase/memory_breakdown.exe] [--json out.json]
//
// Build the example first (from engine/):
//   bash target/cargo-locked.sh build --release -p feather-viewer --features mem-breakdown \
//       --example memory_breakdown --target-dir target/viewer -j 2

import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const engine = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const option = (name, fallback) => {
  const at = process.argv.indexOf(name);
  return at > 0 ? process.argv[at + 1] : fallback;
};
const runs = Number(option("--runs", "3"));
const exe = path.resolve(engine, option("--exe", "target/membase/memory_breakdown.exe"));
const jsonOut = option("--json", "");
const manifest = JSON.parse(readFileSync(path.join(engine, "conformance-local/memory-pages/manifest.json"), "utf8"));

const median = (values) => {
  const sorted = [...values].sort((a, b) => a - b);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
};

const results = {};
for (const page of manifest) {
  const file = path.join(engine, page.path);
  const readings = [];
  for (let run = 0; run < runs; run++) {
    const text = execFileSync(exe, ["--json", "--size", "1280x800", file], { encoding: "utf8", timeout: 300000 });
    readings.push(JSON.parse(text.trim().split("\n").pop()));
  }
  const merged = {};
  for (const key of Object.keys(readings[0])) {
    merged[key] = typeof readings[0][key] === "number" ? median(readings.map((r) => r[key])) : readings[0][key];
  }
  results[page.name] = merged;
  process.stderr.write(`${page.name}: ${(merged.open_private / 1048576).toFixed(1)} MB private open\n`);
}
if (jsonOut) writeFileSync(path.resolve(engine, jsonOut), JSON.stringify(results, null, 1));

const mb = (bytes) => (bytes / 1048576).toFixed(2);
const names = Object.keys(results);

console.log("\n### Counts\n");
console.log("| Page | HTML KB | Nodes | Text KB | CSS KB | Rules | Unique styles | Boxes | Pictures (decoded) | Picture files KB | Decoded px MB | Web fonts KB |");
console.log("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
for (const name of names) {
  const r = results[name];
  console.log(`| ${name} | ${(r.html_bytes / 1024).toFixed(0)} | ${r.nodes} | ${(r.text_bytes / 1024).toFixed(0)} | ${(r.sheet_text_bytes / 1024).toFixed(0)} | ${r.rules} | ${r.unique_styles} | ${r.boxes} | ${r.images} (${r.images_decoded}) | ${(r.image_file_bytes / 1024).toFixed(0)} | ${mb(r.decoded_pixel_bytes)} | ${(r.web_font_bytes / 1024).toFixed(0)} |`);
}

console.log("\n### What each part frees when let go of (MB; Rust heap + native heap)\n");
const parts = ["surface", "layout", "images", "styles", "font_library", "sheets", "web_fonts", "dom", "rest_of_page", "net_client"];
console.log(`| Page | ${parts.join(" | ")} | sum |`);
console.log(`| --- | ${parts.map(() => "---:").join(" | ")} | ---: |`);
for (const name of names) {
  const r = results[name];
  const cells = parts.map((part) => r[`${part}_rust`] + r[`${part}_native`]);
  console.log(`| ${name} | ${cells.map(mb).join(" | ")} | ${mb(cells.reduce((a, b) => a + b, 0))} |`);
}

console.log("\n### Rust heap only, measured vs. what the crates report (MB)\n");
console.log("| Page | DOM freed | Document::heap_bytes | Styles freed | Styles::memory | Layout freed | Page::memory | Sheets freed | CSS text |");
console.log("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
for (const name of names) {
  const r = results[name];
  console.log(`| ${name} | ${mb(r.dom_rust)} | ${mb(r.reported_dom)} | ${mb(r.styles_rust)} | ${mb(r.reported_style_total)} | ${mb(r.layout_rust)} | ${mb(r.reported_layout)} | ${mb(r.sheets_rust)} | ${mb(r.sheet_text_bytes)} |`);
}

console.log("\n### The process (MB)\n");
console.log("| Page | Private at start | Loaded | Drawn (batched) | Painted (open) | Peak private | Peak WS | Rust live open | Rust peak drawing | Heap alloc open | Heap commit open | Outside heaps open | Private after all freed |");
console.log("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
for (const name of names) {
  const r = results[name];
  console.log(`| ${name} | ${mb(r.start_private)} | ${mb(r.loaded_private)} | ${mb(r.drawn_batched_private)} | ${mb(r.painted_private)} | ${mb(r.peak_private_bytes)} | ${mb(r.peak_working_set)} | ${mb(r.open_rust)} | ${mb(r.render_peak_rust)} | ${mb(r.painted_heap_allocated)} | ${mb(r.painted_heap_committed)} | ${mb(r.painted_outside_heaps)} | ${mb(r.end_private)} |`);
}
