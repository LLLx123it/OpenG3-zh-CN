# Contributing to OpenG3

## Golden rules

1. **English only.** All code, identifiers, comments, UI strings, documentation, and commit
   messages are in English. (The project is a rewrite of a French prototype — do not
   reintroduce French.)
2. **Never commit DJI firmware material.** No stock firmware, extracted libraries, `*.img`
   images, or reverse-engineering dumps. See [docs/SAFETY.md](docs/SAFETY.md); theme art
   follows [assets/README.md](assets/README.md).
3. **Anything that touches the device follows the anti-brick rules** in
   [docs/SAFETY.md](docs/SAFETY.md). A reversible path to stock must always exist.
4. **Respect provenance.** Credit upstreams and public techniques, and keep original work
   clearly separated from pre-existing work. Credits live in the README and the GitHub project
   description; the mandatory license attribution is in [NOTICE](NOTICE).
5. **Clean base, no dead code.** OpenG3 is a fresh rewrite, not a copy of the prototype.
   Re-implement in English; do not paste old code. If a path isn't used, delete it.
6. **Protect author privacy.** Attribute everything to the generic identity
   **"OpenG3 contributors"**. No real names, emails, handles, or locations in code,
   comments, docs, or commits — the maintainer's own contact link in the README is the one
   exception, by their choice. Set a privacy-preserving git identity for this repo
   **before** committing (see below).

## Privacy / anonymous attribution

- Copyright line everywhere: `Copyright (C) 2026 OpenG3 contributors`.
- Before the first commit, set a repo-local git identity that does **not** reveal you:

  ```
  git config user.name  "OpenG3"
  git config user.email "<your-github-id>+openg3@users.noreply.github.com"
  ```

  (A GitHub `…@users.noreply.github.com` address keeps your real email private.)
- Don't put personal data in the credits / project description either — use your project identity
  (the maintainer's contact link is theirs to publish).

## License headers

OpenG3 is **AGPL-3.0-or-later**. Every new source file starts with:

```
// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors
```

By contributing you agree to license your contribution under AGPL-3.0-or-later.

## Desktop code (Rust)

- Run the local checks before you push: `sh scripts/check.sh` (clippy with
  `-D warnings`, the tests, and the builds). OpenG3 builds on your own machine —
  there is no cloud CI.
- `cargo clippy` must pass clean (`-D warnings`). rustfmt is **not** enforced —
  the code uses a deliberate dense style.
- Keep OS-specific code behind traits/`cfg` so macOS/Linux ports stay feasible
  (see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) → Portability).
- Add/keep unit tests; the prototype shipped with a passing test suite — don't regress it.

## Goggles mods (C)

- Built with the Android NDK (r27c), target `aarch64`.
- No dead code (prototype rule carried over): if a path isn't used, remove it.

## Commits

- Imperative, English, scoped (e.g. `bridge: add daily update check`).
- Small and reviewable.
