"""Compares what depclaim reads from real lock files with what other parsers read.

    python tests/compare.py FOLDER

Downloads the files into FOLDER once (about 30 MB), reads them with Python's
own JSON and TOML parsers and with PyYAML, and compares the names.
"""

import concurrent.futures
import json
import pathlib
import re
import subprocess
import sys
import tomllib
import urllib.request

import yaml

FILES = """
npm/cli latest package-lock.json
electron/fiddle main yarn.lock
mochajs/mocha main package-lock.json
nodejs/undici main package.json
prettier/prettier main yarn.lock
babel/babel main yarn.lock
facebook/react main yarn.lock
mui/material-ui master pnpm-lock.yaml
vitejs/vite main pnpm-lock.yaml
vuejs/core main pnpm-lock.yaml
withastro/astro main pnpm-lock.yaml
sveltejs/kit main pnpm-lock.yaml
oven-sh/bun main bun.lock
anomalyco/opencode dev bun.lock
elysiajs/elysia main bun.lock
python-poetry/poetry main poetry.lock
pydantic/pydantic main uv.lock
astral-sh/uv main uv.lock
pdm-project/pdm main pdm.lock
rails/rails main Gemfile.lock
discourse/discourse main Gemfile.lock
mastodon/mastodon main Gemfile.lock
composer/composer main composer.lock
koel/koel master composer.lock
matomo-org/matomo 5.x-dev composer.lock
jellyfin/jellyfin master Directory.Packages.props
"""


def fetch(folder, line):
    repo, branch, path = line.split()
    file = folder / repo.replace("/", "-") / path
    if not file.exists():
        file.parent.mkdir(parents=True, exist_ok=True)
        try:
            with urllib.request.urlopen(f"https://raw.githubusercontent.com/{repo}/{branch}/{path}", timeout=60) as answer:
                file.write_bytes(answer.read())
        except OSError as error:
            print(f"skipped {repo} {path}: {error}")
            return None
    return file


def npm_target(name, spec):
    """The registry name a version in a lock file or manifest stands for."""
    if spec.startswith("npm:"):
        found = re.match(r"npm:(@?[^@]+)@", spec)
        return found[1] if found else name
    if re.match(r"(file|link|portal|workspace|exec|jsr|git[a-z+]*|https?|github):|\.|/", spec) or "/" in spec.split("patch:")[0]:
        return None if not spec.startswith("patch:") else name
    return name


def split(spec):
    at = spec.index("@", 1)
    return spec[:at], spec[at + 1 :]


def expected(file):
    text = file.read_text("utf8")
    kind = file.name
    if kind == "package.json":
        data = json.loads(text)
        fields = ["dependencies", "devDependencies", "peerDependencies", "optionalDependencies"]
        return {npm_target(n, v) for f in fields for n, v in data.get(f, {}).items()}
    if kind == "package-lock.json":
        names = set()
        for key, entry in json.loads(text)["packages"].items():
            address = entry.get("resolved", "http")
            if "node_modules/" in key and not entry.get("link") and not entry.get("inBundle") and address.startswith("http") and "codeload" not in address:
                names.add(entry.get("name") or key.split("node_modules/")[-1])
        return names
    if kind == "yarn.lock" and "__metadata:" in text:
        data = yaml.load(text, yaml.CSafeLoader)
        return {n for n, v in (split(e["resolution"]) for k, e in data.items() if k != "__metadata") if v.startswith("npm:")}
    if kind == "yarn.lock":
        names = set()
        for block in re.split(r"\n\n", text):
            head = next((line for line in block.splitlines() if line and not line.startswith(("#", " "))), None)
            if head and 'resolved "https://codeload' not in block:
                names |= {npm_target(*split(s.strip().strip('"'))) for s in head.rstrip(":").split(",")}
        return names
    if kind == "pnpm-lock.yaml":
        # The file can hold several documents, and the newer format is JSON with tabs.
        documents = yaml.load_all(text.replace("\t", " "), yaml.CSafeLoader)
        pairs = [split(key.split("(")[0]) for d in documents for key in d.get("packages") or {}]
        return {name for name, version in pairs if version[0].isdigit()}
    if kind == "bun.lock":
        # YAML allows a comma at the end, and otherwise contains JSON.
        entries = yaml.load(text, yaml.CSafeLoader)["packages"].values()
        plain = [e for e in entries if not (len(e) > 2 and isinstance(e[2], dict) and e[2].get("bundled"))]
        return {name for name, version in (split(e[0]) for e in plain) if version[0].isdigit()}
    if file.suffix == ".lock" and kind in ("poetry.lock", "uv.lock", "pdm.lock"):
        names = set()
        for package in tomllib.loads(text)["package"]:
            source = package.get("source", {})
            if source.get("type", "legacy") == "legacy" and not {"git", "editable", "virtual", "directory", "path", "url"} & set(source) and "git" not in package and "path" not in package:
                names.add(package["name"])
        return names
    if kind == "Gemfile.lock":
        section = re.search(r"^GEM\n.*?(?=^\S)", text, re.M | re.S)[0]
        return set(re.findall(r"^    (\S+) \(", section, re.M))
    if kind == "composer.lock":
        data = json.loads(text)
        return {p["name"].lower() for p in data["packages"] + data["packages-dev"] if "packagist.org" in p.get("notification-url", "")}
    return set(re.findall(r'<(?:PackageVersion|PackageReference|GlobalPackageReference) Include="([^"$]+)"', text))


def main():
    folder = pathlib.Path(sys.argv[1])
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        files = [f for f in pool.map(lambda l: fetch(folder, l), FILES.strip().splitlines()) if f]
    run = ["cargo", "run", "--quiet", "--release", "--locked", "--example", "names", "--", *map(str, files)]
    ours = {}
    for line in subprocess.run(run, capture_output=True, text=True, encoding="utf8", check=True).stdout.splitlines():
        file, _, name, _ = line.split("\t")
        ours.setdefault(file, set()).add(name)
    total = different = 0
    for file in files:
        mine, theirs = ours.get(str(file), set()), expected(file) - {None}
        total += len(theirs)
        for word, names in (("missed", theirs - mine), ("extra", mine - theirs)):
            if names:
                different += len(names)
                print(f"{file.parent.name}/{file.name}: {word} {sorted(names)[:8]}")
    print(f"{total} names in {len(files)} files, {different} different")
    sys.exit(1 if different or len(files) < 15 else 0)


main()
