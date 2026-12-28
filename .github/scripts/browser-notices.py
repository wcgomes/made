#!/usr/bin/env python3
"""Write third-party/agent-browser.txt for the pinned agent-browser release,
or third-party/agent-desktop.txt for the pinned agent-desktop release.

Usage: git clone --depth 1 --branch v<version> \\
           https://github.com/vercel-labs/<tool> SOURCE
       browser-notices.py [--tool agent-browser|agent-desktop] --source SOURCE
           --work DIR

Only for an update of the pins; the result is committed. The releases have no
notices of their own, so they come from the source: its license and the crates
that are linked for Made's three targets, and for agent-browser the scripts it
carries for pages, and the packages and the font of the dashboard inside it.
The lock files name the versions, and each archive is checked against their
hashes and only read. DIR keeps the downloads. A component without a license
text in its archive is printed, and gets the standard text of the license that
it declares.
"""

from __future__ import annotations

import argparse
import base64
import collections
import hashlib
import json
import os
import re
import subprocess
import sys
import tarfile
import textwrap
import urllib.request
from pathlib import Path, PurePosixPath

ROOT = Path(__file__).resolve().parents[2]
PINS = Path(__file__).with_name("agent-browser.json")
NOTICES = ROOT / "third-party/agent-browser.txt"
# The targets of the release files that the pins name.
TARGETS = ("aarch64-apple-darwin", "x86_64-unknown-linux-gnu", "x86_64-pc-windows-gnu")
LICENSE_FILE = re.compile(r"^(licen[cs]es?|unlicen[cs]e|copying|copyright|notice)([-._ ].*)?$", re.IGNORECASE)
NOT_A_TEXT = (".rs", ".js", ".mjs", ".cjs", ".ts", ".json", ".map", ".html", ".toml")
# In the style sheet of the dashboard, though only a development dependency.
STYLES = ("tailwindcss",)
# Only a style sheet of it is embedded, nothing of its command line.
WITHOUT_DEPENDENCIES = ("shadcn",)
# Parts of Next.js with their own license that its pages run.
NEXT_PARTS = ("react", "react-dom", "react-server-dom-turbopack", "scheduler", "process", "buffer", "native-url",
              "path-to-regexp", "safe-stable-stringify", "stacktrace-parser", "superstruct", "web-vitals")
RULE = "=" * 78
MIT = """MIT License

%s

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
"""
# The font that the dashboard's pages load; its own files name this holder.
GEIST = """Copyright 2024 The Geist Project Authors (https://github.com/vercel/geist-font)

This Font Software is licensed under the SIL Open Font License, Version 1.1.
This license is copied below, and is also available with a FAQ at:
https://openfontlicense.org

-----------------------------------------------------------
SIL OPEN FONT LICENSE Version 1.1 - 26 February 2007
-----------------------------------------------------------

PREAMBLE
The goals of the Open Font License (OFL) are to stimulate worldwide
development of collaborative font projects, to support the font creation
efforts of academic and linguistic communities, and to provide a free and
open framework in which fonts may be shared and improved in partnership
with others.

The OFL allows the licensed fonts to be used, studied, modified and
redistributed freely as long as they are not sold by themselves. The
fonts, including any derivative works, can be bundled, embedded,
redistributed and/or sold with any software provided that any reserved
names are not used by derivative works. The fonts and derivatives,
however, cannot be released under any other type of license. The
requirement for fonts to remain under this license does not apply
to any document created using the fonts or their derivatives.

DEFINITIONS
"Font Software" refers to the set of files released by the Copyright
Holder(s) under this license and clearly marked as such. This may
include source files, build scripts and documentation.

"Reserved Font Name" refers to any names specified as such after the
copyright statement(s).

"Original Version" refers to the collection of Font Software components as
distributed by the Copyright Holder(s).

"Modified Version" refers to any derivative made by adding to, deleting,
or substituting -- in part or in whole -- any of the components of the
Original Version, by changing formats or by porting the Font Software to a
new environment.

"Author" refers to any designer, engineer, programmer, technical
writer or other person who contributed to the Font Software.

PERMISSION & CONDITIONS
Permission is hereby granted, free of charge, to any person obtaining
a copy of the Font Software, to use, study, copy, merge, embed, modify,
redistribute, and sell modified and unmodified copies of the Font
Software, subject to the following conditions:

1) Neither the Font Software nor any of its individual components,
in Original or Modified Versions, may be sold by itself.

2) Original or Modified Versions of the Font Software may be bundled,
redistributed and/or sold with any software, provided that each copy
contains the above copyright notice and this license. These can be
included either as stand-alone text files, human-readable headers or
in the appropriate machine-readable metadata fields within text or
binary files as long as those fields can be easily viewed by the user.

3) No Modified Version of the Font Software may use the Reserved Font
Name(s) unless explicit written permission is granted by the corresponding
Copyright Holder. This restriction only applies to the primary font name as
presented to the users.

4) The name(s) of the Copyright Holder(s) or the Author(s) of the Font
Software shall not be used to promote, endorse or advertise any
Modified Version, except to acknowledge the contribution(s) of the
Copyright Holder(s) and the Author(s) or with their explicit written
permission.

5) The Font Software, modified or unmodified, in part or in whole,
must be distributed entirely under this license, and must not be
distributed under any other license. The requirement for fonts to
remain under this license does not apply to any document created
using the Font Software.

TERMINATION
This license becomes null and void if any of the above conditions are
not met.

DISCLAIMER
THE FONT SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO ANY WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT
OF COPYRIGHT, PATENT, TRADEMARK, OR OTHER RIGHT. IN NO EVENT SHALL THE
COPYRIGHT HOLDER BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY,
INCLUDING ANY GENERAL, SPECIAL, INDIRECT, INCIDENTAL, OR CONSEQUENTIAL
DAMAGES, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
FROM, OUT OF THE USE OR INABILITY TO USE THE FONT SOFTWARE OR FROM
OTHER DEALINGS IN THE FONT SOFTWARE.
"""

BROWSER_INTRO = """Made's Agent Browser is run by the program agent-browser, a release of
https://github.com/vercel-labs/agent-browser/tree/v%s
under the Apache License 2.0, whose text follows. It is unmodified, except
that on macOS Made's package signs it again. The program contains the
components listed after it, each under its own license. Their texts are at
the end, each once, below the names of the components it came with. For the
dashboard, the list has all that its packages need to run, also what its
build left out."""
DESKTOP_INTRO = """Made's Agent Desktop is run by the program agent-desktop, a release of
https://github.com/vercel-labs/agent-desktop/tree/v%s
under the Apache License 2.0, whose text follows. On macOS and Linux a second
program of the same release helps it. They are unmodified, except that on
macOS Made's package signs them again. The programs contain the components
listed after them, each under its own license; the list has those of all
systems. Their texts are at the end, each once, below the names of the
components it came with."""

# The Wayland protocols that agent-desktop uses. The code of its crates is made
# from these files, whose authors are named only in them. A crate has others,
# some under another license, that the program does not contain.
PROTOCOLS = ("wayland", "ext-data-control-v1", "ext-foreign-toplevel-list-v1", "ext-image-capture-source-v1",
             "ext-image-copy-capture-v1", "xdg-output-unstable-v1", "virtual-keyboard-unstable-v1",
             "wlr-foreign-toplevel-management-unstable-v1", "wlr-output-management-unstable-v1",
             "wlr-screencopy-unstable-v1", "wlr-virtual-pointer-unstable-v1")

# (name, its pins, the file to write, targets of its crates, manifest of its
# program, how the file begins, its Wayland protocols)
Tool = collections.namedtuple("Tool", "name pins notices targets manifest intro protocols")
BROWSER = Tool("agent-browser", PINS, NOTICES, TARGETS, "cli/Cargo.toml", BROWSER_INTRO, ())
DESKTOP = Tool("agent-desktop", Path(__file__).with_name("agent-desktop.json"),
               ROOT / "third-party/agent-desktop.txt",
               ("aarch64-apple-darwin", "x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc"),
               "src/Cargo.toml", DESKTOP_INTRO, PROTOCOLS)
TOOLS = {tool.name: tool for tool in (BROWSER, DESKTOP)}

# (name, version, license, where it comes from, texts)
Component = collections.namedtuple("Component", "name version license origin texts")


def fail(message: str) -> None:
    raise SystemExit(f"notices: {message}")


def is_license(path: str) -> bool:
    name = PurePosixPath(path).name
    return bool(LICENSE_FILE.match(name)) and not name.lower().endswith(NOT_A_TEXT)


def source_version(source: Path, tool: Tool) -> str:
    if tool is BROWSER:
        return json.loads((source / "package.json").read_text(encoding="utf-8"))["version"]
    manifest = (source / "Cargo.toml").read_text(encoding="utf-8")
    return re.search(r'^version\s*=\s*"(.*)"', manifest, re.MULTILINE).group(1)


def protocol_texts(folder: Path, protocols: tuple[str, ...], left: set[str]) -> list[str]:
    """The notices in the protocol files of a crate; takes those it finds from `left`."""
    texts = []
    for path in sorted(folder.rglob("*.xml")):
        if path.stem in protocols:
            text = re.search(r"<copyright>(.*?)</copyright>", path.read_text(encoding="utf-8"), re.DOTALL).group(1)
            texts.append(textwrap.dedent(text.replace("<![CDATA[", "").replace("]]>", "").strip("\n")))
            left.discard(path.stem)
    return texts


def crates(source: Path, work: Path, tool: Tool) -> list[Component]:
    """The crates linked for any target; cargo checks each against the lock."""
    env = dict(os.environ, CARGO_HOME=str(work / "cargo"))
    names: set[tuple[str, str]] = set()
    for target in tool.targets:
        command = ["cargo", "tree", "--manifest-path", str(source / tool.manifest), "--locked", "--target", target,
                   "--edges", "normal,no-proc-macro", "--prefix", "none", "--format", "{p}"]
        lines = subprocess.run(command, cwd=work, env=env, stdout=subprocess.PIPE, text=True, check=True).stdout
        for line in filter(None, lines.splitlines()):
            name, version = line.split()[:2]
            # Its own crates, such as agent-desktop-core, have its license.
            if name != tool.name and not name.startswith(f"{tool.name}-"):
                names.add((name, version[1:]))
    found = []
    left = set(tool.protocols)
    for name, version in sorted(names):
        folder = next((work / "cargo/registry/src").glob(f"*/{name}-{version}"))
        texts = [
            path.read_text(encoding="utf-8", errors="replace")
            for path in sorted(folder.rglob("*"))
            if path.is_file() and is_license(path.name)
        ]
        texts += protocol_texts(folder, tool.protocols, left)
        manifest = (folder / "Cargo.toml").read_text(encoding="utf-8")
        declared = re.search(r'^license = "(.*)"', manifest, re.MULTILINE)
        found.append(Component(name, version, declared.group(1) if declared else "see text",
                               f"https://crates.io/crates/{name}/{version}", texts))
    if left:
        fail(f"no crate has the protocols {', '.join(sorted(left))}")
    return found


def lock_blocks(text: str, section: str) -> dict[str, list[str]]:
    """The entries of one top section of a pnpm lock file, as their lines."""
    body = re.split(r"^\S.*:$", text.split(f"\n{section}:\n", 1)[1], maxsplit=1, flags=re.MULTILINE)[0]
    blocks: dict[str, list[str]] = {}
    for line in body.splitlines():
        key = re.match(r"^  ('?)(\S.*?)\1:( \{\})?$", line)
        if key:
            lines = blocks.setdefault(key.group(2), [])
        elif line.strip():
            lines.append(line)
    return blocks


def dependencies(lines: list[str], indent: int) -> list[tuple[str, str]]:
    """The `name: version` pairs below `dependencies:` of a block."""
    pairs = []
    inside = False
    for line in lines:
        depth = len(line) - len(line.lstrip())
        if depth == indent:
            inside = line.strip() == "dependencies:"
        elif inside and depth == indent + 2:
            name, version = line.strip().split(":", 1)
            pairs.append((name.strip("'"), version.strip().strip("'")))
        elif inside and depth == indent + 4 and line.strip().startswith("version:"):
            pairs[-1] = (pairs[-1][0], line.split(":", 1)[1].strip().strip("'"))
    return pairs


def package_key(name: str, version: str) -> str:
    """An alias names the package it stands for."""
    return version if re.match(r"^@?[a-z].*@", version.split("(")[0]) else f"{name}@{version}"


def packages(source: Path, work: Path) -> list[Component]:
    """What the dashboard's own packages need to run, whether or not the
    bundler left all of it out."""
    text = (source / "pnpm-lock.yaml").read_text(encoding="utf-8")
    known, snapshots = lock_blocks(text, "packages"), lock_blocks(text, "snapshots")
    waiting = [package_key(*pair) for pair in dependencies(lock_blocks(text, "importers")["packages/dashboard"], 4)]
    waiting += [key for style in STYLES for key in known if re.match(rf"^{re.escape(style)}@", key)]
    seen: set[str] = set()
    while waiting:
        key = waiting.pop()
        if key in seen or key.startswith("@types/"):
            continue
        seen.add(key)
        if key.rsplit("@", 1)[0].split("@")[0] not in WITHOUT_DEPENDENCIES:
            waiting += [package_key(*pair) for pair in dependencies(snapshots[key], 4)]
    found = []
    for key in sorted({key.split("(")[0] for key in seen}):
        name, version = key.rsplit("@", 1)
        integrity = re.search(r"integrity: sha512-([^}\s,]+)", " ".join(known[key]))
        if integrity is None:
            fail(f"no hash for {key}")
        found.append(package(name, version, integrity.group(1), work / "npm"))
        if name == "next":
            found.append(polyfills(work / "npm" / f"next-{version}.tgz"))
    found.append(Component("Geist font", "", "OFL-1.1", "https://github.com/vercel/geist-font", [GEIST]))
    return found


def polyfills(next_archive: Path) -> Component:
    """core-js, which Next.js puts into every page and which names itself."""
    with tarfile.open(next_archive) as files:
        script = files.extractfile("package/dist/build/polyfills/polyfill-nomodule.js").read().decode("utf-8")
    version, holder = re.search(r'version:"([^"]+)",mode:"[a-z]+",copyright:"([^"]+)"', script).groups()
    return Component("core-js", version, "MIT", f"https://github.com/zloirock/core-js/tree/v{version}", [MIT % holder])


def package(name: str, version: str, integrity: str, cache: Path) -> Component:
    archive = cache / f"{name.replace('/', '+')}-{version}.tgz"
    if not archive.is_file():
        cache.mkdir(parents=True, exist_ok=True)
        address = f"https://registry.npmjs.org/{name}/-/{name.split('/')[-1]}-{version}.tgz"
        with urllib.request.urlopen(address, timeout=60) as reply:
            archive.write_bytes(reply.read())
    if base64.b64encode(hashlib.sha512(archive.read_bytes()).digest()).decode() != integrity:
        archive.unlink()
        fail(f"hash mismatch for {name} {version}")
    texts = []
    declared = None
    with tarfile.open(archive) as files:
        for member in sorted(files.getmembers(), key=lambda member: member.name):
            # Below the folder that every archive has.
            path = member.name.split("/", 1)[-1]
            if not member.isfile():
                continue
            if path == "package.json":
                declared = json.load(files.extractfile(member)).get("license")
            wanted = True
            if name == "next" and "/" in path:
                wanted = path.startswith("dist/compiled/") and path.split("/", 2)[2].rsplit("/", 1)[0] in NEXT_PARTS
            if wanted and is_license(path):
                texts.append(files.extractfile(member).read().decode("utf-8", "replace"))
    return Component(name, version, declared or "see text", f"https://www.npmjs.com/package/{name}/v/{version}", texts)


def scripts(source: Path) -> list[Component]:
    """What the program puts into pages."""
    axe = source / "cli/src/native/a11y"
    axe_version = re.match(r"/\*! axe v(\S+)", (axe / "axe.min.js").read_text(encoding="utf-8")).group(1)
    hook = (source / "cli/src/native/react/installHook.js").read_text(encoding="utf-8")
    header = re.match(r"/\*!\n(.*?)\*/", hook, re.DOTALL).group(1)
    return [
        Component("axe-core", axe_version, "MPL-2.0",
                  f"unmodified; its source is at https://github.com/dequelabs/axe-core/tree/v{axe_version}",
                  [(axe / name).read_text(encoding="utf-8")
                   for name in ("LICENSE-axe-core.txt", "LICENSE-axe-core-THIRD-PARTY.txt")]),
        Component("React DevTools installHook.js", "", "MIT", "https://github.com/facebook/react",
                  [re.sub(r"^ \* ?", "", header, flags=re.MULTILINE)]),
    ]


def label(component: Component) -> str:
    return f"{component.name} {component.version}".strip()


def write(version: str, license_text: str, sections: list[tuple[str, list[Component]]], tool: Tool = BROWSER) -> str:
    out = [
        f"Third-party notices for {tool.name} {version}",
        "",
        tool.intro % version,
        "",
        RULE, tool.name, RULE, "", license_text.strip(), "",
    ]
    out += [
        "The Rust standard library, which every Rust program contains, is by the Rust",
        "Project contributors (https://github.com/rust-lang/rust) and used under the",
        "same license.",
        "",
    ]
    texts: dict[str, tuple[str, list[str]]] = {}
    for title, components in sections:
        out += [RULE, title, RULE, ""]
        for component in components:
            out.append(f"{label(component)} ({component.license})")
            out.append(f"    {component.origin}")
            own = component.texts
            if not own and "Apache-2.0" in component.license:
                out.append("    Its archive has no license text. It is used under the Apache License 2.0 above.")
            elif not own and component.license == "MIT":
                out.append("    Its archive has no license text; the standard one is below.")
                own = [MIT % "Copyright (c) the authors of the components named above"]
            elif not own:
                fail(f"no text for the license of {label(component)}: {component.license}")
            for text in own:
                names = texts.setdefault(" ".join(text.split()), (text, []))[1]
                if label(component) not in names:
                    names.append(label(component))
        out.append("")
    out += [RULE, "License texts", RULE, ""]
    for text, names in texts.values():
        out += ["-" * 78, "For: " + ", ".join(names), "-" * 78, ""]
        out += [line.rstrip() for line in text.strip("\r\n\ufeff").splitlines()]
        out.append("")
    return "\n".join(out).rstrip() + "\n"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--tool", choices=sorted(TOOLS), default=BROWSER.name)
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out", type=Path, default=None)
    args = parser.parse_args()
    tool = TOOLS[args.tool]
    source, work = args.source.resolve(), args.work.resolve()
    version = json.loads(tool.pins.read_text(encoding="utf-8"))["version"]
    if source_version(source, tool) != version:
        fail(f"{source} is not {tool.name} {version}")
    work.mkdir(parents=True, exist_ok=True)
    sections = [("Rust crates", crates(source, work, tool))]
    if tool is BROWSER:
        sections = [
            ("Scripts for web pages", scripts(source)),
            *sections,
            ("Packages of the dashboard", packages(source, work)),
        ]
    text = write(version, (source / "LICENSE").read_text(encoding="utf-8"), sections, tool)
    (args.out or tool.notices).write_bytes(text.encode("utf-8"))
    for title, components in sections:
        print(f"{title}: {len(components)}")
        for component in components:
            if not component.texts:
                print(f"  no license text: {label(component)} ({component.license})")


if __name__ == "__main__":
    sys.exit(main())
