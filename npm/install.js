#!/usr/bin/env node
// Downloads the pg binary for this computer from the GitHub release of this
// package's version and checks it against SHA256SUMS (packed into the
// package when it was published). Runs after `npm install`; when install
// scripts are turned off, bin/pg runs it on the first call instead.
//
// It then points npm's pg command straight at the binary (on Windows pg,
// pg.cmd and pg.ps1): through Node every call took about 0.1 s more, on
// Windows about 0.5 s.
"use strict";
const fs = require("fs");
const path = require("path");

const REPO = "Utku4836/Paragma";
const OS = { win32: "windows", linux: "linux", darwin: "darwin" };
const ARCH = { x64: "x64", arm64: "arm64" };

/** The release asset's name for this computer: pg-windows-x64.exe */
function assetName() {
  const os = OS[process.platform];
  const arch = ARCH[process.arch];
  if (!os || !arch) return null;
  return `pg-${os}-${arch}${os === "windows" ? ".exe" : ""}`;
}

/** Where the binary is kept: next to bin/pg, inside the package. */
function binaryPath() {
  const name = assetName();
  return name && path.join(__dirname, "bin", name);
}

/** Whether the binary is there, and not the script that stands in for it. */
function ready() {
  const file = binaryPath();
  try {
    return Boolean(file) && fs.statSync(file).size > 1e6;
  } catch {
    return false;
  }
}

function expectedSum(name) {
  const file = path.join(__dirname, "SHA256SUMS");
  if (!fs.existsSync(file)) return null;
  for (const line of fs.readFileSync(file, "utf8").split("\n")) {
    const [sum, asset] = line.trim().split(/\s+\*?/);
    if (asset === name) return sum;
  }
  return null;
}

function get(url, redirects = 5) {
  const https = require("https");
  return new Promise((resolve, reject) => {
    https
      .get(url, { headers: { "User-Agent": "paragma-installer" } }, (res) => {
        if ([301, 302, 303, 307, 308].includes(res.statusCode) && res.headers.location && redirects > 0) {
          res.resume();
          resolve(get(new URL(res.headers.location, url).toString(), redirects - 1));
        } else if (res.statusCode !== 200) {
          res.resume();
          reject(new Error(`HTTP ${res.statusCode} for ${url}`));
        } else {
          resolve(res);
        }
      })
      .on("error", reject);
  });
}

/** Downloads, unpacks and checks the binary; returns its path. */
async function install({ quiet = false } = {}) {
  const name = assetName();
  if (!name) throw new Error(`no pg build for ${process.platform}/${process.arch}`);
  const dest = binaryPath();
  if (ready()) return dest;
  const version = require("./package.json").version;
  const url = `https://github.com/${REPO}/releases/download/v${version}/${name}.gz`;
  if (!quiet) process.stderr.write(`paragma: downloading pg ${version} for ${process.platform}/${process.arch}...\n`);
  const want = expectedSum(name);
  if (!want || !/^[a-f0-9]{64}$/i.test(want)) {
    throw new Error("missing or invalid checksum for " + name);
  }
  // A failed stream must not leave an executable partial download behind.
  // Two invocations in the same process also need distinct staging files.
  const { createHash, randomUUID } = require("crypto");
  const { pipeline } = require("stream/promises");
  const tmp = dest + "." + randomUUID() + ".tmp";
  const hash = createHash("sha256");
  const gunzip = require("zlib").createGunzip();
  gunzip.on("data", (chunk) => hash.update(chunk));
  const res = await get(url);
  try {
    await pipeline(res, gunzip, fs.createWriteStream(tmp, { flags: "wx", mode: 0o600 }));
    if (hash.digest("hex") !== want.toLowerCase()) {
      throw new Error("the downloaded " + name + " does not match its checksum");
    }
    if (process.platform !== "win32") fs.chmodSync(tmp, 0o755);
    fs.renameSync(tmp, dest);
  } finally {
    fs.rmSync(tmp, { force: true });
  }
  if (!quiet) process.stderr.write("paragma: ready. Connect your coding agents with: pg setup\n");
  return dest;
}

/** What npm calls it: paragma, where pg is another program. */
const COMMANDS = ["pg", "paragma"];

const MARK = "written by paragma (install.js): runs pg itself, not through Node";

/**
 * npm's shims for pg that run it through Node, with what each becomes:
 * pg (Git Bash and other sh), pg.cmd and pg.ps1, in the folder of a global
 * install (<prefix>, the package in <prefix>/node_modules/paragma) or of a
 * local one (node_modules/.bin). A shim is known by the launcher path npm
 * wrote in it; the new one is written as npm writes them and points inside
 * the package too, so npm still treats it as its own: an update writes it
 * anew (the first call then points it again), an uninstall removes it.
 */
function shims(exe) {
  const launcher = path.join(__dirname, "bin", "pg");
  const dirs = [path.resolve(__dirname, "..", ".."), path.resolve(__dirname, "..", ".bin")];
  const found = [];
  for (const dir of dirs) {
    const slash = (p) => path.relative(dir, p).split(path.sep).join("/");
    const back = (p) => path.relative(dir, p).split(path.sep).join("\\");
    const sh = [
      "#!/bin/sh",
      `# ${MARK}`,
      'case "$0" in',
      `  *\\\\*) basedir=$(dirname "$(echo "$0" | sed -e 's,\\\\,/,g')") ;;`,
      "  */*) basedir=${0%/*} ;;",
      "  *) basedir=. ;;",
      "esac",
      `if [ -f "$basedir/${slash(exe)}" ]; then`,
      `  exec "$basedir/${slash(exe)}" "$@"`,
      "fi",
      "# the binary is gone (an update): Node's launcher downloads it again",
      `exec node "$basedir/${slash(launcher)}" "$@"`,
      "",
    ].join("\n");
    const cmd = [
      "@ECHO off",
      `REM ${MARK}`,
      "GOTO start",
      ":find_dp0",
      "SET dp0=%~dp0",
      "EXIT /b",
      ":start",
      "SETLOCAL",
      "CALL :find_dp0",
      `IF NOT EXIST "%dp0%\\${back(exe)}" GOTO node`,
      `endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%dp0%\\${back(exe)}" %*`,
      ":node",
      "REM the binary is gone (an update): Node's launcher downloads it again",
      `endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "node" "%dp0%\\${back(launcher)}" %*`,
      "",
    ].join("\r\n");
    const ps1 = [
      "#!/usr/bin/env pwsh",
      `# ${MARK}`,
      "$basedir=Split-Path $MyInvocation.MyCommand.Definition -Parent",
      "# --done 1,3 is an array here: passed on as 1,3 (as PowerShell passes it",
      "# to a program it runs itself), not as \"1 3\"",
      "$a=@(foreach ($x in $args) { if ($x -is [array]) { $x -join ',' } else { $x } })",
      `if (-not (Test-Path "$basedir/${slash(exe)}")) {`,
      "  # the binary is gone (an update): Node's launcher downloads it again",
      `  & node "$basedir/${slash(launcher)}" @a`,
      "  exit $LASTEXITCODE",
      "}",
      "if ($MyInvocation.ExpectingInput) {",
      `  $input | & "$basedir/${slash(exe)}" @a`,
      "} else {",
      `  & "$basedir/${slash(exe)}" @a`,
      "}",
      "exit $LASTEXITCODE",
      "",
    ].join("\n");
    const files = COMMANDS.flatMap((name) => [
      [name, `"$basedir/${slash(launcher)}" "$@"`, sh],
      [`${name}.cmd`, `"%dp0%\\${back(launcher)}" %*`, cmd],
      [`${name}.ps1`, `"$basedir/${slash(launcher)}" $args`, ps1],
    ]);
    for (const [name, viaNode, text] of files) {
      const file = path.join(dir, name);
      let now;
      try {
        now = fs.readFileSync(file, "utf8");
      } catch {
        continue;
      }
      if (now.includes(viaNode)) found.push({ file, text });
    }
  }
  return found;
}

/**
 * On Linux and macOS npm's pg is a link to the launcher, in <prefix>/bin of
 * a global install (the package in <prefix>/lib/node_modules/paragma) or in
 * node_modules/.bin of a local one. Each such link is made one to the
 * binary. It still leads into the package, so npm still treats it as its
 * own: an update writes it anew, an uninstall removes it.
 */
function relink(exe) {
  const launcher = fs.realpathSync(path.join(__dirname, "bin", "pg"));
  const dirs = [path.resolve(__dirname, "..", "..", "..", "bin"), path.resolve(__dirname, "..", ".bin")];
  let changed = 0;
  for (const link of dirs.flatMap((dir) => COMMANDS.map((name) => path.join(dir, name)))) {
    const dir = path.dirname(link);
    const tmp = `${link}.${process.pid}.tmp`;
    try {
      if (!fs.lstatSync(link).isSymbolicLink() || fs.realpathSync(link) !== launcher) continue;
      fs.symlinkSync(path.relative(fs.realpathSync(dir), fs.realpathSync(exe)), tmp);
      fs.renameSync(tmp, link);
      changed++;
    } catch {
      // not there, or not ours to write: pg still works, through Node
      fs.rmSync(tmp, { force: true });
    }
  }
  return changed;
}

/** Points npm's pg command at the binary; how many files were changed. */
function direct(exe) {
  if (!exe || !ready()) return 0;
  if (process.platform !== "win32") return relink(exe);
  let changed = 0;
  for (const { file, text } of shims(exe)) {
    const tmp = `${file}.${process.pid}.tmp`;
    try {
      fs.writeFileSync(tmp, text);
      fs.renameSync(tmp, file);
      changed++;
    } catch {
      fs.rmSync(tmp, { force: true });
    }
  }
  return changed;
}

module.exports = { install, binaryPath, assetName, direct, ready };

if (require.main === module) {
  install()
    .then(direct)
    .catch((e) => {
      // the install itself does not fail: bin/pg tries again on the first call
      process.stderr.write(`paragma: ${e.message}; pg will try again when it first runs.\n`);
    });
}
