# Changelog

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
