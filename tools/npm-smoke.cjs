// Check a staged release locally, including the real launcher and postinstall
// download path. Never contacts a registry or publishes a package.
// Usage (Linux CI): node tools/npm-smoke.cjs target/release/pg
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const os = require("node:os");
const { execFileSync } = require("node:child_process");
const { createHash } = require("node:crypto");
const { Readable } = require("node:stream");
const https = require("node:https");
const { gzipSync } = require("node:zlib");

async function check(root) {
  const stage = path.join(root, "source");
  fs.cpSync(path.join(__dirname, "..", "npm"), stage, { recursive: true });
  const binary = fs.readFileSync(path.resolve(process.argv[2]));
  const name = require(path.join(stage, "install.js")).assetName();
  assert.ok(name);
  const checksum = createHash("sha256").update(binary).digest("hex");
  fs.writeFileSync(path.join(stage, "SHA256SUMS"), checksum + "  " + name + "\n");
  const version = require(path.join(stage, "package.json")).version;
  const env = { PATH: process.env.PATH, HOME: root, PARAGMA_HOME: path.join(root, "home"),
    PARAGMA_AUTONOMY: "off", PARAGMA_NO_SYNC: "1", PARAGMA_LOOK: "off" };
  const npm = (cwd, args) => execFileSync("npm", [...args, "--offline", "--ignore-scripts", "--no-audit", "--no-fund"],
    { cwd, encoding: "utf8", env: { ...env, npm_config_cache: path.join(root, ".npm") } });
  // npm 11 prints a list of packages, npm 12 an object keyed by package name.
  const [packed] = Object.values(JSON.parse(npm(stage, ["pack", "--json"])));
  assert.equal(packed.version, version);
  assert.ok(packed.files.some(f => f.path === "SHA256SUMS"));
  // only what stands in for the program, never one of somebody's own
  assert.ok(packed.files.every(f => !f.path.endsWith(".tmp") && f.size < 1e5));
  fs.writeFileSync(path.join(root, "package.json"), '{"private":true}');
  npm(root, ["install", path.join(stage, packed.filename)]);
  const pkg = path.join(root, "node_modules", "paragma");
  const { install, binaryPath, ready, direct } = require(path.join(pkg, "install.js"));
  const sums = path.join(pkg, "SHA256SUMS");
  const verified = fs.readFileSync(sums, "utf8");
  const get = https.get;
  let body;
  https.get = (url, options, cb) => {
    assert.equal(url, "https://github.com/Utku4836/Paragma/releases/download/v" + version + "/" + name + ".gz");
    assert.ok(body, "download attempted before checksum validation");
    const res = Readable.from([body]);
    res.statusCode = 200;
    cb(res);
    return res;
  };
  try {
    const checkFailed = async (error) => {
      await assert.rejects(install({ quiet: true }), error);
      assert.ok(!ready());
      assert.ok(!fs.readdirSync(path.join(pkg, "bin")).some(f => f.endsWith(".tmp")));
    };
    fs.writeFileSync(sums, "");
    await checkFailed(/missing or invalid/);
    fs.writeFileSync(sums, verified);
    body = gzipSync("incomplete");
    await checkFailed(/does not match/);
    body = body.subarray(0, 8);
    await checkFailed(/unexpected end/i);
    body = gzipSync(binary, { level: 1 });
    assert.equal(await install({ quiet: true }), binaryPath());
    // through Node's launcher, then straight to the program; where an
    // earlier version's hooks look for it too
    let result;
    for (const run of ["launcher", "direct"]) {
      if (run === "direct") {
        direct(binaryPath()); // (the launcher did it on its first call)
        for (const name of ["pg", "paragma"]) {
          assert.equal(fs.realpathSync(path.join(root, "node_modules/.bin", name)), fs.realpathSync(binaryPath()));
        }
      }
      for (const command of ["node_modules/.bin/pg", "node_modules/.bin/paragma", "node_modules/paragma/bin/" + name]) {
        result = execFileSync(path.join(root, command), ["--version"], { cwd: root, encoding: "utf8", env });
        assert.equal(result.trim(), "pg " + version, run + " " + command);
      }
    }
    console.log(packed.filename, packed.size, "bytes; offline install, checksum, truncated input, launcher:", result.trim());
  } finally {
    https.get = get;
  }
}
const root = fs.mkdtempSync(path.join(os.tmpdir(), "pg-package-"));
check(root).finally(() => fs.rmSync(root, { recursive: true, force: true })).catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
