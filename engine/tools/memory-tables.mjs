// Summarises the CSV written by tools/memory-baseline.ps1 -Csv: medians per
// page and program, and the engine's figures against WebView2 and Chrome.
//
//   node tools/memory-tables.mjs docs/results/memory-baseline-2026-11-29.csv

import { readFileSync } from "node:fs";

const file = process.argv[2];
const lines = readFileSync(file, "utf8").trim().split(/\r?\n/);
const header = lines[0].split(",").map((cell) => cell.replace(/"/g, ""));
const rows = lines.slice(1).map((line) => {
  const cells = line.match(/"([^"]*)"/g).map((cell) => cell.slice(1, -1));
  return Object.fromEntries(header.map((name, index) => [name, cells[index]]));
});
const median = (values) => {
  const sorted = [...values].sort((a, b) => a - b);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
};
const pages = [...new Set(rows.map((row) => row.page))];
const programs = ["viewer", "webview2-nojs", "webview2", "chrome-nojs", "chrome"];
const stat = (page, program, field) => {
  const mine = rows.filter((row) => row.page === page && row.program === program && Number(row.processes) > 0);
  return mine.length ? median(mine.map((row) => Number(row[field]))) : NaN;
};
const f = (value) => (Number.isNaN(value) ? "-" : value.toFixed(1));

for (const [title, field] of [
  ["Private bytes (commit), MB", "private_mb"],
  ["Private working set, MB", "private_ws_mb"],
  ["Peak working set (sum of each process's peak), MB", "peak_ws_mb"],
  ["Peak private bytes (sum of each process's peak), MB", "peak_private_mb"],
]) {
  console.log(`\n#### ${title}\n`);
  console.log(`| Page | ${programs.join(" | ")} | WebView2 no-JS / engine | Chrome no-JS / engine |`);
  console.log(`| --- | ${programs.map(() => "---:").join(" | ")} | ---: | ---: |`);
  const ratios = [[], []];
  for (const page of pages) {
    const values = programs.map((program) => stat(page, program, field));
    const ours = values[0];
    const wv = values[1] / ours;
    const chrome = values[3] / ours;
    ratios[0].push(wv);
    ratios[1].push(chrome);
    console.log(`| ${page} | ${values.map(f).join(" | ")} | ${wv.toFixed(1)}x | ${chrome.toFixed(1)}x |`);
  }
  const all = programs.map((program) => median(pages.map((page) => stat(page, program, field))));
  console.log(`| **median of pages** | ${all.map(f).join(" | ")} | ${median(ratios[0]).toFixed(1)}x | ${median(ratios[1]).toFixed(1)}x |`);
}

console.log("\n#### Processes and their private bytes (first run of each, MB)\n");
for (const page of ["blank", "wikipedia-article"]) {
  for (const program of programs.slice(1)) {
    const row = rows.find((one) => one.page === page && one.program === program);
    if (row) console.log(`- ${page}, ${program} (${row.processes} processes): ${row.kinds}`);
  }
}
