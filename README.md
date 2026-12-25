# depclaim

[![RepoShine 96/100](https://img.shields.io/badge/RepoShine-96%2F100-0b6e7a)](https://kindware.dev/reposhine/?repo=Brutus1066/depclaim)

Which of your dependency names could someone else claim on npm, PyPI, RubyGems, Packagist or NuGet?

![depclaim finding three claimable names in a made-up project](https://raw.githubusercontent.com/Brutus1066/depclaim/main/docs/depclaim.png)

Companies install their own packages from private registries: `@shop/design-system` from npm.shop.example, `shop-pricing` from an internal PyPI. If nobody owns those names on the public registry, anyone can publish them there, and a build that looks in both places can install the stranger's code instead. This is dependency confusion. It got into Apple, Microsoft and PayPal in 2021, and it still turns up in bug bounty programmes because it only takes one forgotten name.

depclaim reads a project's manifests and lock files, asks each public registry about every name once, and tells you which ones anyone could claim. It is one program: no account and no setup, and nothing is ever published.

## Install

On Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/Brutus1066/depclaim/main/install.ps1 | iex
```

On Linux and macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/Brutus1066/depclaim/main/install.sh | sh
```

Both check the download's SHA-256 and put `depclaim` on your PATH. Or use `cargo install depclaim --locked` with Rust 1.89 or newer. Every release file has a signed build attestation: `gh attestation verify FILE --repo Brutus1066/depclaim`.

## Usage

```sh
depclaim                       # this folder and everything below it
depclaim ~/code/shop api/requirements.txt
depclaim https://shop.example.com/package.json     # a manifest left on a website
depclaim --ignore '@ourscope/*'  # leave out names you know are safe
depclaim --all                 # list the names that are fine too
depclaim --every               # ask about names a lock file shows were public, too
depclaim --json
depclaim --demo                # a made-up project; nothing is sent
```

It exits with 0 when there is nothing to fix, 1 when something is claimable, held or on both registries, and 2 when some names or files could not be checked, so it can fail a CI job.

What each line means:

| | |
|---|---|
| `CLAIMABLE` | Nobody has the name. For `@scope/name` on npm and `vendor/name` on Packagist, nobody has the scope or vendor either. A package that was removed from npm counts too: its name can be published again. |
| `ON BOTH` | A lock file or setting says it comes from your private registry, but the public one has a package with the same name. Make sure it is yours. |
| `HELD` | npm took the name after a report and holds it empty: what was there was malicious. |
| `SCOPED` | The name is free, but only the owners of its scope or vendor can publish it (`--all`). |
| `REFUSED` | Free, but npm takes no new names with capitals (`--all`). |
| `LOCAL` | Lives in the scanned project, and is not asked about (`--all`). |
| `CAN'T TELL` | The registry did not answer. |
| `PUBLIC` | Taken on the public registry, as expected (`--all`). |

It also points out settings that make confusion easier: pip's `--extra-index-url`, Poetry's supplemental sources, several global sources in a Gemfile, Composer repositories with `"canonical": false`, and several NuGet sources without `packageSourceMapping`. When a private host serves mostly public packages it is reported once as a mirror, not name by name.

## What it reads

| Registry | Files |
|---|---|
| npm | package.json, package-lock.json, npm-shrinkwrap.json, yarn.lock (classic and Berry), pnpm-lock.yaml, bun.lock, .npmrc, .yarnrc.yml, pnpm-workspace.yaml, bunfig.toml |
| PyPI | requirements files (`*requirements*.txt`, `requirements/*.txt`, `.in`, constraints, and what they include with `-r`), pyproject.toml, setup.cfg, setup.py, Pipfile, Pipfile.lock, poetry.lock, uv.lock, pdm.lock, pylock.toml, pip.conf, uv.toml, and the pip part of a conda environment.yml |
| RubyGems | Gemfile, gems.rb, Gemfile.lock, gems.locked, *.gemspec |
| Packagist | composer.json, composer.lock |
| NuGet | *.csproj, *.fsproj, *.vbproj, Directory.Packages.props, Directory.Build.props, packages.config, packages.lock.json, nuget.config |

Folders such as `node_modules`, `vendor`, `.venv`, `target` and `dist` are skipped. Dependencies from paths, git, URLs, JSR and workspaces are left out, because no registry here serves them. So are Python's own modules, npm aliases (checked under their real name) and PHP platform packages.

A package that lives in the same git repository is not reported. In a folder full of projects, though, the source of `shop-pricing` in one of them says nothing about the others that install it.

`tests/compare.py` compares the names read from 26 real lock files, such as those of Vite, Rails and Babel, with what other parsers read. It runs with every change and once a week.

## How it asks

A lock file that shows a package was downloaded from the public registry already proves the name was taken there, so it is not asked about (`--every` does). Yarn Berry, pnpm, bun and PDM do not write down which registry a package came from, so their names are all asked about. The rest are asked about once each, eight at a time; a registry that asks for a pause is not asked again in that run.

The registries see the names depclaim asks about, as they would when you run `npm install`. If an internal name is itself a secret, keep that in mind.

## Limits

- A registry may refuse a free name for its own reasons: npm refuses names too close to existing ones (depclaim says so when it sees one), PyPI blocks some, and NuGet lets companies reserve the start of a name. So a few `CLAIMABLE` names may not be registrable after all, which is good news.
- It cannot see your private registry, only what your files say about it.
- A setup.py or Gemfile is a program. depclaim reads names written out in it, and not those it works out while running. The same goes for `$(Names)` in .NET projects.
- An `.npmrc` that sends a scope to your registry protects the machines that use it. depclaim still reports the name, because a laptop or CI job without that file is not protected.

## If you find one

In your own project, claim the name or scope yourself: publish an empty placeholder package, or create the npm organisation. Better still, give every private package a scope your organisation owns.

In someone else's project, report it through their security contact or bug bounty programme. Do not publish a package under their name unless the programme's rules allow it: code published there can run on their machines.

## Licence

MIT or Apache-2.0, as you like.
