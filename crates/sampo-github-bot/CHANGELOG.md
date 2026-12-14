# sampo-github-bot

## 0.4.19 ... 0.4.20 — 2026-12-14

Version bump only, to follow other packages.

## 0.4.18 — 2026-12-06

### Patch changes

- [7c27fed](https://github.com/bruits/sampo/commit/7c27fedabab996e945ab06d5e4c735b3898a9e5f) Fixed the GitHub bot trying to dismiss a review it did not write, when a pull request's author forged the bot's review state in a changeset or a comment. — Thanks @goulvenclech!

## 0.4.15 ... 0.4.17 — 2026-11-29

Version bump only, to follow other packages.

## 0.4.14 — 2026-10-26

### Patch changes

- [43c9ff1](https://github.com/bruits/sampo/commit/43c9ff19b53afc3f71e47f8f98929a3c3e2a70f4) Fixed the GitHub bot silently skipping every pull request since 0.4.12, so it posts its changeset comment and approval again. — Thanks @goulvenclech!

## 0.4.13 — 2026-10-24

### Patch changes

- [7cfcd43](https://github.com/bruits/sampo/commit/7cfcd4377ddaee8a5433c47266073d6c11dfc8a8) Fixed package names containing a `/` (e.g. `@scope/name` in npm, `vendor/package` in Packagist) failing with `unsupported package kind` when written without their ecosystem prefix, in changesets, `packages.fixed` and `packages.linked` groups, and `sampo add` or `sampo pre` with `-p`. — Thanks @ricardoleal20!

## 0.4.12 — 2026-10-09

### Patch changes

- Updated dependencies: sampo-core (Cargo)@0.18.0

## 0.4.11 — 2026-08-20

### Patch changes

- Updated dependencies: sampo-core (Cargo)@0.17.0

## 0.4.10 — 2026-08-13

### Patch changes

- Updated dependencies: sampo-core (Cargo)@0.16.0

## 0.4.9 — 2026-06-28

### Patch changes

- Updated dependencies: sampo-core (Cargo)@0.15.0

## 0.4.8 — 2026-06-19

### Patch changes

- Updated dependencies: sampo-core (Cargo)@0.14.1

## 0.4.7 — 2026-06-07

### Patch changes

- Updated dependencies: sampo-core (Cargo)@0.14.0

## 0.4.6 — 2026-04-15

### Patch changes

- Updated dependencies: sampo-core@0.13.3

## 0.4.5 — 2026-04-10

### Patch changes

- Updated dependencies: sampo-core@0.13.2

## 0.4.4 — 2026-04-02

### Patch changes

- Updated dependencies: sampo-core@0.13.1

## 0.4.3 — 2026-03-05

### Patch changes

- [cc2df53](https://github.com/bruits/sampo/commit/cc2df53d3486e099b256e6b1635b51cedab1e93c) Fixed multi-line changeset preview not properly indented in GitHub Bot's comment. — Thanks @goulvenclech!
- Updated dependencies: sampo-core@0.13.0

## 0.4.2 — 2026-01-31

### Patch changes

- Updated dependencies: sampo-core@0.12.0

## 0.4.1 — 2026-01-12

### Patch changes

- Updated dependencies: sampo-core@0.11.0

## 0.4.0 — 2025-12-08

### Minor changes

- [8552e90](https://github.com/bruits/sampo/commit/8552e905285d539ad80870cf75b0a20a4a025a26) Bot comments now display custom tags (e.g., `### Added`) when changesets use the `bump (Tag)` format, matching the changelog output. — Thanks @goulvenclech!

### Patch changes

- Updated dependencies: sampo-core@0.10.0

## 0.3.3 — 2025-11-18

### Patch changes

- Updated dependencies: sampo-core@0.9.2

## 0.3.2 — 2025-11-18

### Patch changes

- Updated dependencies: sampo-core@0.9.1

## 0.3.1 — 2025-10-31

### Patch changes

- [673b44d](https://github.com/bruits/sampo/commit/673b44d6966ebf3cf4ce904b67a11fbbc3dc0bb0) Sampo GitHub Bot no longer spams change-request reviews when no changesets are found, and keeps one silent approval review in sync with the presence of changesets in the PR. — Thanks @goulvenclech!

## 0.3.0 — 2025-10-27

### Minor changes

- [d1fb836](https://github.com/bruits/sampo/commit/d1fb836d02b0368f90531ab976b9fb16be6e5553) Github bot's feedback messages have been improved: when no changeset is found, explicit instructions are provided on how to create one; when changesets are present, a preview of their content and bump level is included. — Thanks @goulvenclech!

## 0.2.2

### Patch changes

- [0936318](https://github.com/bruits/sampo/commit/0936318b145d1265bf4a2e9128ce333336a0f7ff) Refactor error handling to improve context and consistency. — Thanks @goulvenclech!


## 0.2.1

### Patch changes

- [6062083](https://github.com/bruits/sampo/commit/6062083ae20e3bcea6c1f4f00d6b58cf790cd9f1) Fix deploys and publishing. — Thanks @goulvenclech!


## 0.2.0

### Minor changes

- [`a3015e7`](https://github.com/bruits/sampo/commit/a3015e7c06ac24394f018b8ec2aed4e971ae7f4b) Initial release of sampo-github-bot, a GitHub App server to inspect pull requests and automatically request Sampo changesets when needed. Includes GitHub App auth, sticky automatic comments, and deployment on Fly.io. — Thanks @goulvenclech!

### Patch changes

- [`c91b1e9`](https://github.com/bruits/sampo/commit/c91b1e9b494476a806108a3f7878b511ace9995c) Sampo's bot now ignores Sampo Action's release pull requests. — Thanks @goulvenclech!
- [`1c9cd1b`](https://github.com/bruits/sampo/commit/1c9cd1bccd779b377517012f25479d0b0885a66b) Fix deploys by adding openssl-libs-static package. Resolves linker errors when building statically linked binaries with SSL dependencies on Alpine Linux. — Thanks @goulvenclech!


## 0.1.0

### Minor changes

- Initial release of sampo-github-bot, a GitHub App server to inspect pull requests and automatically request Sampo changesets when needed. Includes GitHub App auth, sticky automatic comments, and deployment on Fly.io.

