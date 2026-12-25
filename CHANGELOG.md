# Changelog

## 1.0.0 - 2026-12-25

**Run it again if 0.1 found nothing.** It could miss names, for the reasons under Fixed.

New:

- NuGet: project files, central package versions, packages.config, packages.lock.json and nuget.config.
- bun.lock, .yarnrc.yml, bunfig.toml, pnpm-workspace.yaml and pnpm 13's lock files.
- requirements folders, .in files and included files, setup.py, setup.cfg, build requirements, pylock.toml, pip.conf, uv.toml, conda environments and gemspecs.
- Names that were on npm and were removed. Anyone can publish them again.
- `--ignore`, `--every` and `--demo`.
- Builds for macOS, and an installer that works there.

Fixed, names that were missed:

- pnpm-lock.yaml and pdm.lock do not say which registry a package came from, but were taken as proof that it was the public one.
- A package's source in one project hid its name in every other project of the same folder. An .npmrc also counted for projects outside its folder.
- A Pipfile.lock or Gemfile.lock with several sources could show a private package as public.
- Gems with their own `source:`, and gems after an `if ... end` in a source block.
- pnpm's `catalog:` dependencies.
- Folders that could not be opened were left out without a word. They now end in exit code 2.

Fixed, false alarms:

- Packages bundled inside another npm package, from JSR, from uv's git, path and workspace sources, and from git repositories in composer.lock.

Changed:

- In JSON, `npmrc_scope_registry` is now `only_taken_from`, and there are the states `local` and `refused`.

## 0.1.1 - 2026-12-11

- README: RepoShine badge. No change to the program.

## 0.1.0 - 2026-12-11

First release.

- Reads package.json, package-lock.json, npm-shrinkwrap.json, yarn.lock
  (classic and Berry), pnpm-lock.yaml, .npmrc, requirements*.txt,
  pyproject.toml (PEP 621 and Poetry), Pipfile, Pipfile.lock, poetry.lock,
  uv.lock, pdm.lock, Gemfile, Gemfile.lock, composer.json and composer.lock.
- Asks npm, PyPI, RubyGems and Packagist about each name once: claimable,
  free but in someone's scope or vendor, held by npm after a report, or taken.
- Warns about names that come from a private registry while the public one
  has a package of the same name, and about risky settings such as
  `--extra-index-url`.
- Recognises private mirrors of a public registry.
- Reads manifests from https:// addresses too.
