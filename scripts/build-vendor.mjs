// Bundles the calling library into ui/vendor/acs-calling.js (exposed as window.AcsCalling).
// Run with `npm run vendor` after `npm ci`. The output is not committed.
import { build } from "esbuild";
import { copyFile, mkdir, stat } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const out = join(root, "ui", "vendor");
await mkdir(out, { recursive: true });
await build({
  entryPoints: [join(root, "scripts", "vendor-entry.js")],
  outfile: join(out, "acs-calling.js"),
  bundle: true,
  format: "iife",
  globalName: "AcsCalling",
  platform: "browser",
  target: ["chrome110", "safari16"],
  minify: true,
  legalComments: "none",
  logLevel: "warning",
});
// The library's licence and notices travel with it.
const pkg = join(root, "node_modules", "@azure", "communication-calling");
await copyFile(join(pkg, "LICENSE"), join(out, "acs-calling.LICENSE.txt"));
await copyFile(join(pkg, "NOTICES.txt"), join(out, "acs-calling.NOTICES.txt"));
const { size } = await stat(join(out, "acs-calling.js"));
console.log(`ui/vendor/acs-calling.js ${(size / 1048576).toFixed(1)} MB`);
