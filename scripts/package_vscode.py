#!/usr/bin/env python3
"""Deterministic, offline `.vsix` packager for `integrations/vscode`.

Produces a valid OpenVSX / VS Code / Cursor / Windsurf `.vsix` (OPC ZIP package containing
`[Content_Types].xml`, `extension.vsixmanifest`, and `extension/...`) without requiring `vsce`
or network downloads.
"""

from __future__ import annotations

import argparse
import html
import json
import zipfile
from pathlib import Path

CONTENT_TYPES_XML = """<?xml version="1.0" encoding="utf-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension=".json" ContentType="application/json"/>
  <Default Extension=".js" ContentType="application/javascript"/>
  <Default Extension=".svg" ContentType="image/svg+xml"/>
  <Default Extension=".md" ContentType="text/markdown"/>
  <Default Extension=".vsixmanifest" ContentType="text/xml"/>
</Types>
"""

INCLUDED_FILES = [
  "package.json",
  "extension.js",
  "studio_panel.js",
  "icon.svg",
  "README.md",
]


def build_manifest(pkg: dict) -> str:
    publisher = html.escape(str(pkg.get("publisher", "recodeing-local")))
    name = html.escape(str(pkg.get("name", "recodeing")))
    version = html.escape(str(pkg.get("version", "1.9.0")))
    display = html.escape(str(pkg.get("displayName", "Recodeing")))
    desc = html.escape(str(pkg.get("description", "")))
    engine = html.escape(str((pkg.get("engines") or {}).get("vscode", "^1.85.0")))
    cats = ",".join(html.escape(str(c)) for c in (pkg.get("categories") or ["Other"]))
    return f"""<?xml version="1.0" encoding="utf-8"?>
<PackageManifest Version="2.0.0" xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011" xmlns:d="http://schemas.microsoft.com/developer/vsx-schema-design/2011">
  <Metadata>
    <Identity Language="en-US" Id="{name}" Version="{version}" Publisher="{publisher}"/>
    <DisplayName>{display}</DisplayName>
    <Description xml:space="preserve">{desc}</Description>
    <Categories>{cats}</Categories>
  </Metadata>
  <Installation>
    <InstallationTarget Id="Microsoft.VisualStudio.Code" Version="{engine}"/>
  </Installation>
  <Dependencies/>
  <Assets>
    <Asset Type="Microsoft.VisualStudio.Code.Manifest" Path="extension/package.json" Addressable="true"/>
  </Assets>
</PackageManifest>
"""


def write_deterministic_entry(zf: zipfile.ZipFile, arcname: str, data: bytes) -> None:
    info = zipfile.ZipInfo(filename=arcname, date_time=(2026, 1, 1, 0, 0, 0))
    info.compress_type = zipfile.ZIP_DEFLATED
    info.external_attr = 0o644 << 16
    zf.writestr(info, data)


def package_vsix(src_dir: Path, out_path: Path | None = None) -> Path:
    pkg_path = src_dir / "package.json"
    pkg = json.loads(pkg_path.read_text(encoding="utf-8"))
    version = str(pkg["version"])
    name = str(pkg["name"])
    target = out_path or (src_dir / "dist" / f"{name}-{version}.vsix")
    target.parent.mkdir(parents=True, exist_ok=True)

    with zipfile.ZipFile(target, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        write_deterministic_entry(zf, "[Content_Types].xml", CONTENT_TYPES_XML.encode("utf-8"))
        write_deterministic_entry(zf, "extension.vsixmanifest", build_manifest(pkg).encode("utf-8"))
        for rel in INCLUDED_FILES:
            fpath = src_dir / rel
            if fpath.is_file():
                write_deterministic_entry(zf, f"extension/{rel}", fpath.read_bytes())
    return target


def main() -> None:
    repo_root = Path(__file__).resolve().parent.parent
    default_src = repo_root / "integrations" / "vscode"
    parser = argparse.ArgumentParser(description="Package Recodeing VS Code / Cursor / Windsurf .vsix")
    parser.add_argument("--src", type=Path, default=default_src, help="Extension source directory")
    parser.add_argument("--out", type=Path, default=None, help="Output .vsix file path")
    args = parser.parse_args()
    out = package_vsix(args.src, args.out)
    print(f"Packaged VSIX: {out}")


if __name__ == "__main__":
    main()
