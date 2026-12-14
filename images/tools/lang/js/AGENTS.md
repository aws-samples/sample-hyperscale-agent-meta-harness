# images/tools/lang/js

## Purpose

The pinned JS tools of the language tool set: eslint with eslint's and typescript-eslint's recommended rules, eslint-plugin-security,
prettier, typescript 6.0.3 (typescript-eslint 8.70 supports below 6.1) and pnpm 12.

## Ownership

Owned by `images/tools/AGENTS.md`. `tools/lang/install.sh` installs it into every family's
language tool set.

## Local Contracts

- `package.json` pins exact versions; `package-lock.json` pins every package by integrity.
  `install.sh` runs `npm ci --ignore-scripts`, so no lifecycle script runs; pnpm 12 then runs
  through its package's bin script with its platform binary package from the lock.
- Regenerate the lockfile with the pinned Node (`npm install --package-lock-only
  --ignore-scripts`) inside the language test container; a changed lockfile reinstalls the set.
- `package.json` carries an `overrides` entry that pins `minimatch` to 11.0.12, and the lock pins the same release with the releases of its dependencies that its ranges ask for. `eslint` and `typescript-eslint` ask for `^10`; 11.0.12 is outside GHSA-g3hv-75wg-m249, GHSA-cf2h-pxjq-68xw, GHSA-c859-jr93-m5j4, GHSA-hqmv-qgp3-jx75 and GHSA-3924-r96c-gp9w (issue 1334). Remove the override when the ranges of `eslint` and `typescript-eslint` allow 11.0.12 or later.
- The lock pins `cross-spawn` 7.1.2 inside `eslint`'s `^7.0.6`, with no override: it is outside GHSA-m6qr-m48x-3xhh and GHSA-w3gc-668g-rf8f (issue 1334).
- Move a transitive pin with `npm update <name> --package-lock-only --ignore-scripts`, so npm chooses the version and writes its integrity; add `--before` only when an exact older version is needed.

## Work Guidance

## Verification

```bash
scripts/gates-lang-tools.sh
```

## Child DOX Index

None.
