import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";

// Cargo 的目标平台过滤覆盖运行时依赖和构建工具，输出只含上游版本、网址及声明。
const target = "x86_64-pc-windows-msvc";
const metadata = JSON.parse(execFileSync("cargo", ["metadata", "--locked", "--format-version", "1", "--filter-platform", target], { encoding: "utf8", maxBuffer: 32 * 1024 * 1024 }));
const supplements = {
  ...Object.fromEntries(["windows-namespace-request-sys", "io-buffers", "win-authorization-sys",
    "win-error-codes", "win-shared-os-owned-handle", "wtf-string"].map(name => [name, "windows-threadpool-sys.txt"])),
  "alloc-stdlib": "alloc-stdlib.txt",
  "selectors": "selectors-MPL-2.0.txt",
  "tauri-plugin": "tauri-plugin.txt",
  "webview2-com": "webview2-rs.txt",
  "webview2-com-sys": "webview2-rs.txt",
  "webview2-com-macros": "webview2-rs.txt",
};
const sections = ["QuanY third-party notices", "Dependency sources are available at the versioned URLs below. License texts retain their upstream terms."];
const licenseAppendix = new Map();
function licenseReference(text) {
  // MIT notices commonly differ only in their copyright header. Keep each header
  // with its package and share the unchanged grant and conditions.
  const mitStart = text.indexOf("Permission is hereby granted, free of charge, to any person obtaining a copy");
  const pieces = mitStart >= 0 ? [text.slice(0, mitStart).trim(), text.slice(mitStart).trim()] : [text];
  const refs = [];
  for (const piece of pieces) {
    if (!piece) continue;
    const hash = createHash("sha256").update(piece).digest("hex").slice(0, 16);
    if (!licenseAppendix.has(hash)) licenseAppendix.set(hash, piece);
    refs.push("License Appendix #" + hash);
  }
  return refs;
}
function collect(name, version, license, url, directory) {
  const paths = readdirSync(directory, {withFileTypes: true})
    .filter(entry => entry.isFile() && /^(licen[cs]e|copying|copyright|notice|unlicense)([._-]|$)/i.test(entry.name))
    .map(entry => join(directory, entry.name)).sort();
  if (!paths.length && supplements[name]) paths.push(join("scripts/license-texts", supplements[name]));
  if (!paths.length) throw Error("Missing license text for " + name + " " + version);
  const declarations = paths.map(path => {
    const content = readFileSync(path, "utf8").trim();
    return licenseReference(content).join("; ");
  });
  sections.push([name + " " + version + " | " + license + " | " + url, ...declarations].join("\n"));
}
// Keep only target-applicable runtime dependency closure from the shipped roots;
// build tools do not become part of the shipped binaries' notice inventory.
const nodesById = new Map(metadata.resolve.nodes.map(node => [node.id, node]));
const roots = metadata.packages.filter(pkg => pkg.name === "quany" || pkg.name === "quany-cli");
const included = new Set(roots.map(pkg => pkg.id));
const pending = [...included];
while (pending.length) {
  const node = nodesById.get(pending.pop());
  for (const dep of node.deps) {
    if (!dep.dep_kinds.some(kind => kind.kind === null)) continue;
    if (included.has(dep.pkg)) continue;
    included.add(dep.pkg);
    pending.push(dep.pkg);
  }
}
for (const pkg of metadata.packages.filter(p => p.source && included.has(p.id)).sort((a,b) => a.id.localeCompare(b.id, "en"))) {
  collect(pkg.name, pkg.version, pkg.license, "https://crates.io/crates/" + pkg.name + "/" + pkg.version, dirname(pkg.manifest_path));
}
// 锁文件中的生产依赖随前端分发，包含编辑器的传递依赖。
const { packages } = JSON.parse(readFileSync("package-lock.json", "utf8"));
for (const path of Object.keys(packages).filter(path => path && !packages[path].dev)) {
  // 嵌套依赖的键形如 `node_modules/a/node_modules/b`，包名取最后一个 `node_modules/` 之后的部分，
  // 否则会拼出 `.../package/a/node_modules/b/v/...` 这样不存在的 npm 网址。
  const directory = path;
  const name = path.slice(path.lastIndexOf("node_modules/") + "node_modules/".length);
  const pkg = JSON.parse(readFileSync(join(directory, "package.json"), "utf8"));
  collect(name, pkg.version, pkg.license, "https://www.npmjs.com/package/" + name + "/v/" + pkg.version, directory);
}
// WebView2 SDK 的具体版本由 `webview2-com-sys` 锁定。Cargo.lock 只记录 crate 版本，因此优先读取锁文件中
// 标注的 SDK 版本，其次读取该 crate 内置加载器的文件版本，最后才回退到不带版本的包主页，避免硬编码后静默过时。
function lockedWebView2SdkVersion(lock) {
  const marked = lock.match(/Microsoft\.Web\.WebView2\/(\d+\.\d+\.\d+\.\d+)/)
    ?? lock.match(/webview2-sdk\s*=\s*"(\d+\.\d+\.\d+\.\d+)"/i);
  return marked ? marked[1] : null;
}

function loaderFileVersion(directory) {
  // `VS_FIXEDFILEINFO` 以固定签名开头，其后是结构版本与文件版本号。
  let bytes;
  try {
    bytes = readFileSync(join(directory, "x64", "WebView2Loader.dll"));
  } catch {
    return null;
  }
  for (let at = 0; at + 16 <= bytes.length; at++) {
    if (bytes.readUInt32LE(at) !== 0xfeef04bd || bytes.readUInt32LE(at + 4) !== 0x00010000) continue;
    const high = bytes.readUInt32LE(at + 8), low = bytes.readUInt32LE(at + 12);
    return [high >>> 16, high & 0xffff, low >>> 16, low & 0xffff].join(".");
  }
  return null;
}

const cargoLock = readFileSync("Cargo.lock", "utf8");
const webview2Sys = metadata.packages.find(pkg => pkg.name === "webview2-com-sys");
const webview2Sdk = lockedWebView2SdkVersion(cargoLock)
  ?? (webview2Sys ? loaderFileVersion(dirname(webview2Sys.manifest_path)) : null);
if (!webview2Sdk) {
  // 不静默输出可能过时的版本号：退回包主页，并把原因写到标准错误。
  process.stderr.write("notices: could not determine the bundled WebView2 SDK version from Cargo.lock "
    + "or the webview2-com-sys loader; linking the package page instead\n");
}
sections.push("Microsoft WebView2 SDK loader\nhttps://www.nuget.org/packages/Microsoft.Web.WebView2"
  + (webview2Sdk ? "/" + webview2Sdk : ""),
  ...["Microsoft-WebView2-SDK.txt", "Microsoft-WebView2-NOTICE.txt"].map(file => readFileSync(join("scripts/license-texts", file), "utf8")));
const themeLicense = "QuanY built-in themes (MIT)\n" + readFileSync("themes/LICENSE", "utf8");
sections.push("License appendix", ...[...licenseAppendix].map(([hash, text]) => "License Appendix #" + hash + "\n" + text));
process.stdout.write([readFileSync("LICENSE", "utf8"), readFileSync("NOTICE", "utf8"), themeLicense, ...sections].join("\n\n") + "\n");
