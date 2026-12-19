"""Build self-contained plugins from one pg release binary (Python 3.11+)."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import tempfile
import tomllib
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

ROOT = Path(__file__).resolve().parents[1]
SCHEMA = "https://agent-plugins.org/schemas/1.0.0/"
PLATFORMS = {"windows": "win32", "darwin": "darwin", "linux": "linux"}


def encode(value):
    return (json.dumps(value, ensure_ascii=False, indent=2) + "\n").encode()


def archive(path, entries):
    # Fixed date, permissions and member order. Never expose a partial zip.
    with tempfile.TemporaryDirectory(dir=path.parent) as directory:
        temp = Path(directory) / path.name
        with ZipFile(temp, "w") as output:
            for name, content in sorted(entries.items()):
                info = ZipInfo(name)
                info.create_system = 3
                executable = Path(name).name in ("pg", "pg.exe")
                info.external_attr = (0o100755 if executable else 0o100644) << 16
                output.writestr(info, content, compress_type=ZIP_DEFLATED, compresslevel=6)
        with ZipFile(temp) as check:
            bad = check.testzip()
            if bad:
                raise ValueError(f"Bad archive member: {bad}")
        os.replace(temp, path)
    print(hashlib.sha256(path.read_bytes()).hexdigest(), path.name)


def build(binary, target, out, *, desktop_only=False):
    platform, arch = target.split("-")
    program = binary.read_bytes()
    if not program or (program.startswith(b"MZ") != (platform == "windows")):
        raise ValueError("Check the pg binary and target OS")
    exe = "pg.exe" if platform == "windows" else "pg"
    package = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]
    meta = dict(name="paragma", version=package["version"], author={"name": "Utku4836"},
                description="Local project memory, notes, decisions and test history for coding agents.",
                homepage=package["repository"], license=package["license"])
    common = {
        "icon.png": (ROOT / ".github/assets/icon.png").read_bytes(),
        "LICENSE": (ROOT / "LICENSE").read_bytes(),
        "paragma-bundle.json": encode({"version": package["version"], "platform": platform, "arch": arch}),
    }
    out.mkdir(parents=True, exist_ok=True)

    entry = "server/" + exe
    manifest = dict(meta, manifest_version="0.3", display_name="Paragma", icon="icon.png",
                    compatibility={"platforms": [PLATFORMS[platform]]},
                    server={"type": "binary", "entry_point": entry,
                            "mcp_config": {"command": "${__dirname}/" + entry,
                                           "args": ["mcp", "--client", "claude-desktop"]}})
    archive(out / f"paragma-desktop-{target}.mcpb",
            {**common, entry: program, "manifest.json": encode(manifest)})

    if desktop_only:
        return

    for skill in ("coding", "projects", "knowledge"):
        common[f"skills/paragma-{skill}/SKILL.md"] = (ROOT / f"src/skills/{skill}.md").read_bytes()
    common["bin/" + exe] = program

    claude = {"paragma": {"command": "${CLAUDE_PLUGIN_ROOT}/bin/" + exe, "args": ["mcp", "--client", "claude"]}}
    archive(out / f"paragma-claude-code-{target}.zip", {
        **common, ".claude-plugin/plugin.json": encode(meta), ".mcp.json": encode(claude),
    })

    server = {"type": "stdio", "command": "./bin/" + exe, "args": ["mcp", "--client", "codex"]}
    codex = {
        **common,
        "plugin.json": encode({"$schema": SCHEMA + "plugin.schema.json", **meta}),
        "mcp.json": encode({"$schema": SCHEMA + "mcp.schema.json", "mcpServers": {"paragma": server}}),
    }
    marketplace = {"name": "paragma-local", "plugins": [{
        "name": "paragma", "source": {"source": "local", "path": "./plugins/paragma"},
        "policy": {"installation": "AVAILABLE", "authentication": "ON_INSTALL"}, "category": "Productivity",
    }]}
    archive(out / f"paragma-codex-{target}.zip", {
        ".agents/plugins/marketplace.json": encode(marketplace),
        **{"plugins/paragma/" + k: v for k, v in codex.items()},
    })


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("target", choices=[f"{p}-{a}" for p in PLATFORMS for a in ("x64", "arm64")])
    parser.add_argument("--out", type=Path, default=ROOT / "target/plugins")
    parser.add_argument("--desktop-only", action="store_true", help="Build only the Claude Desktop MCP bundle.")
    args = parser.parse_args()
    build(args.binary, args.target, args.out, desktop_only=args.desktop_only)
