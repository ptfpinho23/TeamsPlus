// Rebuilds the app icons in src-tauri/icons from src-tauri/icons/logo.svg.
// Only needed after changing the logo; the results are committed.
//
//   PLAYWRIGHT=/path/to/node_modules/playwright [CHROME=/path/to/chrome] node scripts/make-icons.mjs
//
// A browser draws the SVG at 1024 px, then Tauri's own `icon` command makes each format from it.
import { createRequire } from "node:module";
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const icons = join(root, "src-tauri", "icons");
const { chromium } = createRequire(import.meta.url)(process.env.PLAYWRIGHT || "playwright");

const work = mkdtempSync(join(tmpdir(), "teams-plus-icons-"));
try {
  const browser = await chromium.launch(process.env.CHROME ? { executablePath: process.env.CHROME } : {});
  const page = await browser.newPage({ viewport: { width: 1024, height: 1024 } });
  const svg = readFileSync(join(icons, "logo.svg"));
  await page.setContent(
    `<body style="margin:0"><img width="1024" height="1024" src="data:image/svg+xml;base64,${svg.toString("base64")}">`,
  );
  await page.locator("img").evaluate((img) => img.decode());
  const source = join(work, "logo.png");
  await page.screenshot({ path: source, omitBackground: true });
  await browser.close();

  const out = join(work, "out");
  execFileSync("npx", ["--yes", "@tauri-apps/cli@2", "icon", source, "-o", out], { stdio: "inherit" });
  for (const name of ["32x32.png", "128x128.png", "128x128@2x.png", "icon.png", "icon.ico", "icon.icns"]) {
    copyFileSync(join(out, name), join(icons, name));
  }
  console.log("Icons written to", icons);
} finally {
  rmSync(work, { recursive: true, force: true });
}
