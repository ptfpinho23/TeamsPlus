// Builds a copy of the UI with stand-ins for the Rust side, and serves it on localhost with
// the same security policy header the app uses.
const fs = require("fs"), path = require("path"), http = require("http");
const REPO = path.join(__dirname, "..");
const SITE = path.join(__dirname, ".site");
exports.build = () => {
  fs.rmSync(SITE, { recursive: true, force: true });
  fs.mkdirSync(path.join(SITE, "vendor"), { recursive: true });
  for (const f of fs.readdirSync(path.join(REPO, "ui"))) {
    const src = path.join(REPO, "ui", f);
    if (fs.statSync(src).isFile()) fs.copyFileSync(src, path.join(SITE, f));
  }
  for (const f of ["mock-call.js", "mock.js", "mock.css"]) fs.copyFileSync(path.join(__dirname, "mocks", f), path.join(SITE, f));
  fs.copyFileSync(path.join(__dirname, "mocks", "mock-acs.js"), path.join(SITE, "vendor", "acs-calling.js"));
  const patch = (file, find, put) => {
    const p = path.join(SITE, file); const s = fs.readFileSync(p, "utf8");
    if (!s.includes(find)) throw new Error(`${file}: ${find} not found`);
    fs.writeFileSync(p, s.replace(find, put));
  };
  patch("call.html", '<script src="call.js"></script>', '<script src="mock-call.js"></script><script src="call.js"></script>');
  patch("index.html", "</head>", '<link rel="stylesheet" href="mock.css"><script src="mock.js"></script></head>');
};
exports.serve = () => new Promise((resolve) => {
  const csp = JSON.parse(fs.readFileSync(path.join(REPO, "src-tauri/tauri.conf.json"), "utf8")).app.security.csp;
  const types = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css", ".png": "image/png", ".svg": "image/svg+xml" };
  const server = http.createServer((req, res) => {
    const file = path.join(SITE, decodeURIComponent(new URL(req.url, "http://x").pathname));
    if (!file.startsWith(SITE) || !fs.existsSync(file) || !fs.statSync(file).isFile()) { res.writeHead(404); return res.end(); }
    res.writeHead(200, { "Content-Type": types[path.extname(file)] || "application/octet-stream", "Content-Security-Policy": csp });
    res.end(fs.readFileSync(file));
  });
  server.listen(0, "127.0.0.1", () => resolve({ server, base: `http://localhost:${server.address().port}` }));
});
// Playwright is not a dependency of Teams+: install it anywhere and point PLAYWRIGHT at it if needed.
exports.chromium = require(process.env.PLAYWRIGHT || "playwright").chromium;
exports.shots = path.join(__dirname, ".shots");
fs.mkdirSync(exports.shots, { recursive: true });
