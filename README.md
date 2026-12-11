# depclaim

[![RepoShine 96/100](https://img.shields.io/badge/RepoShine-96%2F100-0b6e7a)](https://kindware.dev/reposhine/?repo=Brutus1066/depclaim)

Which of your dependency names could someone else claim on npm, PyPI, RubyGems or Packagist?

![depclaim finding four claimable names in a project](https://raw.githubusercontent.com/Brutus1066/depclaim/main/docs/depclaim.png)

Companies install their own packages from private registries: `@shop/design-system` from npm.shop.internal, `shop-pricing` from an internal PyPI. If nobody owns those names on the public registry, anyone can publish them there, and a build that looks in both places can install the stranger's code instead. This is dependency confusion. It got into Apple, Microsoft and PayPal in 2021, and it still turns up in bug bounty programmes because it only takes one forgotten name.

depclaim reads a project's manifests and lock files, asks each public registry about every name once, and tells you which ones anyone could claim. It is one program: no account and no setup, and nothing is ever published.

## Install

On Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/Brutus1066/depclaim/main/install.ps1 | iex
```

On Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/Brutus1066/depclaim/main/install.sh | sh
```

Both check the download's SHA-256 and put `depclaim` on your PATH. Or use `cargo install depclaim --locked` with Rust 1.89 or newer. Every release file has a signed build attestation: `gh attestation verify FILE --repo Brutus1066/depclaim`.

## Usage

```sh
depclaim                       # this folder and everything below it
depclaim ~/code/shop api/requirements.txt
depclaim https://shop.example.com/package.json     # a manifest left on a website
depclaim --all                 # list the names that are fine too
depclaim --json
```

It exits with 0 when there is nothing to fix, 1 when something is claimable, held or on both registries, and 2 when some names or files could not be checked, so it can fail a CI job.

What each line means:

| | |
|---|---|
| `CLAIMABLE` | Nobody has the name. For `@scope/name` on npm and `vendor/name` on Packagist, nobody has the scope or vendor either. |
| `ON BOTH` | A lock file or setting says it comes from your private registry, but the public one has a package with the same name. Make sure it is yours. |
| `HELD` | npm took the name after a report and holds it empty: what was there was malicious. |
| `SCOPED` | The name is free, but only the owners of its scope or vendor can publish it (`--all`). |
| `PUBLIC` | Taken on the public registry, as expected (`--all`). |

It also points out settings that make confusion easier: pip's `--extra-index-url`, Poetry's supplemental sources, several global sources in a Gemfile, and Composer repositories with `"canonical": false`. When a private host serves mostly public packages it is reported once as a mirror, not name by name.

## What it reads

| Registry | Files |
|---|---|
| npm | package.json, package-lock.json, npm-shrinkwrap.json, yarn.lock (classic and Berry), pnpm-lock.yaml, .npmrc |
| PyPI | requirements*.txt, constraints*.txt, pyproject.toml (PEP 621 and Poetry), Pipfile, Pipfile.lock, poetry.lock, uv.lock, pdm.lock |
| RubyGems | Gemfile, gems.rb, Gemfile.lock, gems.locked |
| Packagist | composer.json, composer.lock |

Folders such as `node_modules`, `vendor`, `.venv`, `target` and `dist` are skipped. Dependencies from paths, git, URLs and workspaces are left out, because no registry serves them. So are packages that live in the scanned folders themselves, Python's own modules, npm aliases (checked under their real name) and PHP platform packages.

## How it asks

A lock file that shows a package was downloaded from the public registry already proves the name is taken there, so it is not asked about. That keeps a scan of thousands of names to a few requests. The rest are asked about once each, eight at a time; a registry that asks for a pause is not asked again in that run.

The registries see the names depclaim asks about, as they would when you run `npm install`. If an internal name is itself a secret, keep that in mind.

## Limits

- A registry may refuse a free name for its own reasons: npm blocks names too close to popular ones, PyPI reserves some. So a few `CLAIMABLE` names may not be registrable after all, which is good news.
- It cannot see your private registry, only what your files say about it.
- An `.npmrc` that sends a scope to your registry protects the machines that use it. depclaim still reports the name, because a laptop or CI job without that file is not protected.

## If you find one

In your own project, claim the name or scope yourself: publish an empty placeholder package, or create the npm organisation. Better still, give every private package a scope your organisation owns.

In someone else's project, report it through their security contact or bug bounty programme. Do not publish a package under their name unless the programme's rules allow it: code published there can run on their machines.

## Licence

MIT or Apache-2.0, as you like.
