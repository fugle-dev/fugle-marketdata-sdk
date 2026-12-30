# Releasing

Every package of this SDK ships the same version and is released from one
tag, `vX.Y.Z` or `vX.Y.Z-rc.N`. `scripts/release-versions.py` is the single
source of truth for the rules below; CI runs it on every pull request.

| Package | Published as | Manifest |
|---|---|---|
| Python | PyPI `fugle-marketdata` | `py/pyproject.toml` (PEP 440 spelling) |
| Node.js | npm `@fugle/marketdata` | `js/package.json`, `[workspace.package]` in `Cargo.toml` |
| C# | NuGet `Fugle.MarketData` | `<Version>` in the `.csproj` |
| Go | `github.com/fugle-dev/fugle-marketdata-go/v3` (repository `fugle-dev/fugle-marketdata-go`) | `uniffi/Cargo.toml` |
| C++ | tarballs on the GitHub Release | `uniffi/Cargo.toml` |
| Rust | crates.io `fugle-marketdata-core`, `fugle-marketdata` | `core/Cargo.toml`, `rust/Cargo.toml`, the `marketdata-core` alias in `Cargo.toml` |
| Java | not published | the Gradle `projectVersion` default |

C#, Go and C++ are offered from 3.0: there is no 1.x or 2.x of them. The Rust
crates go from 0.9 straight to 3.0. Releases up to 3.0.0-rc.17 numbered C#,
Go and C++ `0.2.0-rc.N` (the Go module without `/v3`) and the Rust crates
`0.9.0-rc.N`, tagged `rust-v*`; those tags and versions stay as they are. A
breaking change in any one language raises the major version of all of them,
and from 4.0 the Go module path ends in `/v4`.

```bash
python3 scripts/release-versions.py check
```

`check` requires every manifest to carry the same version, and also covers the
places that *derive* it and drift silently when a bump is done by hand:

| Derived location | How it is fixed |
|---|---|
| `js/index.js` (napi embeds the version in every platform check) | `npm run build:debug` in `js/` |
| `js/package-lock.json` | `npm install --package-lock-only` in `js/` |
| `Cargo.lock` (the five workspace crates) | `cargo update --workspace` |
| `docs/INSTALL.md` (current version, `pip install`, `go get`, `VERSION=`) | `bump` rewrites it; otherwise by hand |
| `bindings/go/README.md` (`go get`, `assemble-go-module.sh`) | `bump` rewrites it; otherwise by hand |
| `rust/README.md` (`cargo add ...@=`) | `bump` rewrites it; otherwise by hand |
| `bindings/go/marketdata/go.mod` (the `/vN` suffix of the module path) | edit it and every import, on a new major version only |

Each error names the command or file that fixes it. Generated files are never
edited by the script; it only tells you which generator to run.

## Rules

- **Only stable versions (`X.Y.Z`) and release candidates (`X.Y.Z-rc.N`) may
  be published, on every registry.** Alpha and beta versions may not.
  `scripts/release-versions.py` rejects any other version before anything is
  built (`bump` refuses to write one, and also refuses a version lower than the
  current one), and each publish workflow checks again with the same pattern
  (`RELEASABLE` in the script; its tests fail if a workflow's copy drifts).
- A `v*` tag must equal the version in the manifests. The Release workflow
  rejects anything else.
- The commit a `v*` tag points to must be on `main`, release candidates
  included. On a tag push the **Resolve versions** job runs
  `scripts/check-tag-on-main.py` and fails before anything is built or
  uploaded if it is not. A rehearsal has no tag and runs from any branch. To
  check before pushing a tag:
  `git fetch origin && python3 scripts/check-tag-on-main.py <commit>`. This
  catches mistakes, not a determined pusher: a tag runs the workflow file of
  its own commit.
- Every release publishes every package, whether or not that language changed.
- Pre-releases use `-rc.N`. They are published to the real registries on
  channels users never get by default: pip needs `--pre`, npm uses the `next`
  dist-tag, NuGet needs `--prerelease`, Go needs an explicit version, Cargo
  needs the pre-release named.
- Stable versions go to the default channel of every registry: pip, NuGet and
  Cargo pick them without flags, npm puts them on `latest`, Go on `@latest`,
  and the GitHub Release is marked as the latest release.
- Release builds use one pinned Rust version (`build-*.yml`,
  `release-rust.yml`), so that a new Rust release cannot break a tag. `ci.yml`
  stays on stable, but does not link with zig: only a rehearsal shows whether
  that works with a newer Rust. Raise the pin in all of these files together,
  and rehearse before tagging.
- The npm workflow refuses to put a pre-release on `latest` or a stable
  version on `next`.
- PyPI, npm, NuGet and Go are each opt-in through a repository variable
  (Settings → Secrets and variables → Actions → Variables): `PUBLISH_PYPI`,
  `PUBLISH_NPM`, `PUBLISH_NUGET`, `PUBLISH_GO` and `PUBLISH_JAVA`, each set to
  `true`. A tag with no registry enabled fails early. Release notes and
  **Verify Release** only cover the enabled registries. The Rust crates have
  no such variable: every successful release publishes them.
- The pull requests the GitHub Release lists start at the highest published
  Release below the version (`scripts/previous-release-tag.py`): an rc lists
  what merged since the previous rc, a stable version what merged since its
  last rc. A tag whose Release was never created is skipped, so its pull
  requests appear in the next Release. The **Resolve versions** summary of a
  rehearsal shows the range. Push the next tag only after the previous tag's
  Release exists: otherwise the next Release starts from an earlier one and
  lists the previous tag's pull requests again.
- To publish a registry that was disabled when a version was tagged, enable it
  and re-run **all jobs** of that tag's **Release** run (`gh run rerun
  <run-id>`). The variables are read once, by the first job, so re-running
  only the failed jobs keeps the old setting. Publish steps skip versions that
  are already on the registry.
- Java is built but not published unless `PUBLISH_JAVA=true`.

## One-time setup

These require organization or registry admin access.

| Item | Where | Value |
|---|---|---|
| Repository visibility | GitHub settings | Public. npm provenance and anonymous `go get` need it. |
| Environment `release` | GitHub settings, Environments | Used by the PyPI job and by **Release Rust crates**. Add required reviewers if you want a manual gate. If you restrict which refs may deploy to it (recommended), allow only `v*` tags and the `main` branch; see [Rehearsing a stable release](#rehearsing-a-stable-release) for what that means for a rehearsal branch. |
| PyPI trusted publisher | pypi.org, project `fugle-marketdata`, Publishing | Owner `fugle-dev`, repository `fugle-marketdata-sdk`, workflow `release.yml`, environment `release` |
| npm trusted publisher | npmjs.com, `@fugle/marketdata` and each `@fugle/marketdata-<platform>` package | Repository `fugle-dev/fugle-marketdata-sdk`, workflow `release.yml`. Until the platform packages exist, use the `NPM_TOKEN` secret instead. A platform added to `napi.targets` (for example the musl ones in #229) is a new package, and npm only accepts a trusted publisher on a package that exists: see [Adding an npm platform](#adding-an-npm-platform). |
| `NPM_TOKEN` secret | GitHub secrets | Granular automation token with publish rights on `@fugle`. Optional once trusted publishing covers every package. |
| NuGet trusted publishing policy | nuget.org, your account → Trusted Publishing | Policy owner `Fugle` (organization), repository owner `fugle-dev`, repository `fugle-marketdata-sdk`, workflow `publish-nuget.yml`, environment blank. Its scope must allow pushing new packages until `Fugle.MarketData` exists. |
| `NUGET_USER` secret | GitHub secrets | nuget.org username (profile name, not email) of the account that created the policy above |
| `FUGLE_API_KEY` secret | GitHub settings, Environments → `smoke` | A Fugle MarketData API key from [developer.fugle.tw](https://developer.fugle.tw). A secret of the `smoke` environment, whose deployment branches are limited to `main`, not a repository secret: only `smoke-real-api.yml` as merged on `main` can read it. |
| `GO_REPO_DEPLOY_KEY` secret | GitHub secrets | Private half of a deploy key that has write access to `fugle-dev/fugle-marketdata-go` |
| crates.io trusted publisher | crates.io, each of `fugle-marketdata-core` and `fugle-marketdata`: Settings → Trusted Publishing | Owner `fugle-dev`, repository `fugle-marketdata-sdk`, workflow `release-rust.yml`, environment `release` |

npm validates the **calling** workflow, and PyPI does not accept reusable
workflows, which is why both trusted publishers point at `release.yml`.
NuGet is the opposite: it matches the `job_workflow_ref` claim, the workflow
that runs the push job, so its policy names `publish-nuget.yml`.

### Adding an npm platform

Each target in `js/package.json` `napi.targets` is published as its own
package, `@fugle/marketdata-<platform>`. The release checks the trusted
publisher of every package before it uploads anything. npm only lets you
configure one on a package that already exists, so a new target fails that
check, in a rehearsal too, until its package has been created by hand:

1. Log in with an account that can publish to `@fugle` (`npm login`).
2. Publish a placeholder under a non-default dist-tag. The main package pins
   exact platform versions, so no user ever resolves it:

   ```bash
   mkdir placeholder && cd placeholder
   npm init -y --scope=@fugle
   npm pkg set name=@fugle/marketdata-linux-x64-musl version=0.0.0 \
     description="Placeholder; installed through @fugle/marketdata"
   npm publish --access public --tag placeholder
   ```

3. On npmjs.com, open the package → Settings → Trusted publishing and add
   repository `fugle-dev/fugle-marketdata-sdk`, workflow `release.yml`.
4. Re-run the rehearsal; the OIDC check lists every package as `ok`.

## The Rust crates

A release publishes the crates last. Once the GitHub Release exists, the
**Release** run starts **Release Rust crates** (`release-rust.yml`) on the tag,
which publishes both crates with crates.io trusted publishing; no token is
stored. A crates.io upload cannot be withdrawn, so it only happens when all of
these hold, and the run fails before it can obtain a token otherwise:

- the run was dispatched with `publish=true` on a `v*` tag;
- the tag equals the version in every manifest;
- the tagged commit is on `main`;
- a **Release** run of that tag push created the GitHub Release (a rehearsal
  or a failed release never does).

The **Release** run is green once it has *started* the crates workflow, so check
the **Release Rust crates** run too before calling a release complete;
**Verify Release** waits for the crates and fails if they never arrive. There
are two ways this step fails:

- **The job that starts the crates workflow failed** (`Start the Rust crates
  release` is the only red job of the Release run). Everything else is
  published. Re-run it:

  ```bash
  gh run rerun <release-run-id> --failed
  ```

  Verify Release starts once the Release run turns green.
- **The Release Rust crates run failed.** Fix the cause, then re-run it, or
  start it again on the tag:

  ```bash
  gh run rerun <crates-run-id> --failed
  gh workflow run release-rust.yml --ref v3.0.0-rc.18 -f publish=true
  ```

  Then re-run the failed `crates.io` job of **Verify Release**. A cause that
  needs a code change ships as the next version (see
  [Finishing a partial release](#finishing-a-partial-release)).

Crates already on crates.io at that version are skipped. Tags from before
3.0.0-rc.18 (and the old `rust-v*` tags) carry an earlier workflow and cannot
publish this way.

It is not triggered with `workflow_run`, because crates.io trusted publishing
rejects tokens from that event, and `release.yml` does not call it as a
reusable workflow, because the token would then name `release.yml` while the
trusted publisher names `release-rust.yml`.

## Rehearsing a release

Run the **Release** workflow manually from the Actions tab, or:

```bash
gh workflow run release.yml --ref main
```

A manual run builds every platform and runs each publish job up to the
upload: wheel checks for PyPI, `npm publish --dry-run` for every npm package,
`dotnet pack` for NuGet plus an install-and-run smoke test of the package on
`linux-x64`, `linux-arm64` and Alpine on both, Go module assembly plus a
static-link smoke test on the same four (the Alpine ones also send one TLS
request to the Fugle API), a compile-link-run smoke test of the Linux and
Windows C++ tarballs, and an Alpine smoke test of the musl wheel and addon (install, load, one TLS
request) on x86_64 and aarch64. A real release runs every smoke test too; a failure
holds back every registry and the GitHub Release.
Nothing is published, no tag is needed, and no GitHub Release is created.
Running a `publish-*.yml` workflow by hand is likewise a rehearsal only: they
upload solely when **Release** calls them for a `v*` tag push. The
**Rehearsal summary** job fails if any step would have failed. Registry
credentials are not needed for a rehearsal.

A rehearsal resolves the version currently in the manifests, so on `main`
during the release-candidate phase it rehearses an rc.

### Rehearsing a stable release

To exercise the stable path (`channel=stable`, npm `latest`, the publish
guards with `3.0.0`) before the version PR merges, rehearse on a throwaway
branch that is never merged and never tagged:

```bash
git switch -c rehearsal/stable origin/main
python3 scripts/release-versions.py bump 3.0.0
(cd js && npm run build:debug && npm install --package-lock-only)
cargo update --workspace
python3 scripts/release-versions.py check
git commit -am "chore: stable release rehearsal (do not merge)"
git push -u origin rehearsal/stable
gh workflow run release.yml --ref rehearsal/stable
gh workflow run release-rust.yml --ref rehearsal/stable   # without publish=true
# when both are green
git push origin --delete rehearsal/stable
```

A release rehearsal does not start the crates workflow; the second command
rehearses it (`cargo publish --dry-run` and a crates.io OIDC login).

If the `release` environment is limited to `v*` tags and `main` (see
[One-time setup](#one-time-setup)), GitHub refuses the jobs that use it on a
rehearsal branch: `Publish to PyPI` in **Release** (so **Release gate** and
**Rehearsal summary** are red for PyPI, while the other jobs still run) and the
`publish` job of **Release Rust crates**. Rehearse those two parts like this
instead:

- the stable crates, locally on the rehearsal branch:
  `cargo publish --dry-run --locked -p fugle-marketdata-core -p fugle-marketdata`;
- the crates.io trusted publisher, on `main`, which rehearses whatever version
  is there: `gh workflow run release-rust.yml --ref main`;
- the PyPI trusted publisher and wheel checks, with a **Release** rehearsal on
  `main`. The stable wheel names and `twine check` are then only exercised by
  the tag itself. If the whole stable run must be green first, a repository
  admin can allow the one branch `rehearsal/stable` for the duration of the
  rehearsal and remove the rule right after.

Check the **Resolve versions** summary (`3.0.0 (stable)`, npm tag `latest`)
and that **Publish to npm** ran `npm publish --dry-run --tag latest`. A
rehearsal cannot cover what only a real release does: moving `latest`,
marking the GitHub Release as latest, publishing the crates, and Verify
Release.

To check that the release gate still holds back the GitHub Release when an
enabled registry was not published, skip one registry's publish job:

```bash
gh workflow run release.yml --ref main -f simulate_skipped_publish=npm
```

Check the **Release gate** job: it must fail with an error that names npm (in
a rehearsal every registry except Java counts as enabled). **Rehearsal
summary** is red too, but that proves nothing about the gate: it fails on any
job that did not succeed, including the skipped `Publish to npm`. The input
has no effect on a tag push.

## Releasing

1. Bump the version with the script instead of editing manifests by hand. It
   takes an explicit version or `rc` (current rc number + 1).

   ```bash
   python3 scripts/release-versions.py bump rc --dry-run  # preview
   python3 scripts/release-versions.py bump rc
   ```

   This rewrites the nine manifests plus `docs/INSTALL.md`,
   `bindings/go/README.md` and `rust/README.md`, verifies them the way `check` does, and restores
   every file if anything disagrees. Only stable and release-candidate versions
   are accepted. A full `check` fails until step 2 is done; that is expected.
   For a stable release, see
   [Releasing a stable version](#releasing-a-stable-version) first.
2. Regenerate the files the script deliberately does not touch, in the order
   it prints at the end:

   ```bash
   (cd js && npm run build:debug)             # js/index.js embeds the version 54 times
   (cd js && npm install --package-lock-only) # js/package-lock.json
   cargo update --workspace                   # Cargo.lock
   ```

3. Update `CHANGELOG.md` with the release date, then run
   `python3 scripts/release-versions.py check`; it must pass before you
   commit. Open the version PR and make sure CI is green on `main` after it
   merges. CI checks that the committed UniFFI bindings match the Rust
   interface. Rehearse the release first if the release workflow or build
   configuration changed since the last release.
4. Tag the version and push the tag:

   ```bash
   git tag v3.0.0-rc.18
   git push origin v3.0.0-rc.18
   ```

5. Watch the **Release** workflow. It builds every platform, then publishes to
   PyPI, npm, NuGet and the Go module repository, then creates the GitHub
   Release with the C++ tarballs, and finally starts **Release Rust crates**
   (see [The Rust crates](#the-rust-crates)). Two gates keep the registries in step:
   - **All builds ready to publish** waits for every build and smoke test.
     If any of them failed or was cancelled, no registry uploads anything.
   - **Release gate** requires the publish job of every enabled registry to
     have succeeded; a disabled registry's job may be skipped. Otherwise it
     fails, names the registries, and no GitHub Release is created.
6. If the run is red, see [Finishing a partial release](#finishing-a-partial-release).
7. **Verify Release** starts automatically once the Release run succeeds. It
   installs each package from its registry on Linux, macOS and Windows and
   constructs a client. It waits (up to 45 minutes per crate) for both crates
   on crates.io and builds a new project against
   `fugle-marketdata@=<version>`; tags up to 3.0.0-rc.17, whose crates had
   their own version, skip that job. It also checks the default channels: npm
   `latest`
   (stable) or `next` (release candidate, which must not be on `latest`), and
   what a plain `pip install fugle-marketdata` resolves to (the stable
   version, or for a release candidate no pre-release at all). For a stable
   version, both "is the default" checks only hold for the **latest** stable
   release: verifying an older one by hand (`-f tag=v3.0.0` after 3.0.1 is out)
   fails them, and that failure is expected.
8. Run **Smoke (real API)** against the published packages. It installs
   Python, Node.js, C#, Go and Rust from their registries and calls the real API
   with the `FUGLE_API_KEY` secret: one REST and one WebSocket check each.
   An empty input takes the newer of the npm `latest` and `next` versions.
   Paste the run summary into the next
   release PR; a stable release needs one from the rc it promotes.

   ```bash
   gh workflow run smoke-real-api.yml                     # newer of `latest` / `next`
   gh workflow run smoke-real-api.yml -f version=3.0.0-rc.21
   ```

   Outside trading hours the WebSocket check may receive no market data; it
   passes once subscribed, and the summary says whether data arrived. When
   data does arrive, C#, Go and Rust also require its symbol to be 2330. Expect
   3.0.0-rc.20 and earlier to fail: Go on that check (#437), and C# because
   its type names have changed since (#435, #443). Rust from 3.0.0-rc.17 and
   earlier (the 0.9 crates) is not expected to build.

## Releasing a stable version

The steps are the ones above, with an explicit version instead of `rc`. The
conditions for 3.0.0 are in #301.

```bash
python3 scripts/release-versions.py bump 3.0.0 --dry-run
python3 scripts/release-versions.py bump 3.0.0
```

The same version PR also changes the wording that only fits a pre-release.
None of these are version slots, so neither `bump` nor `check` touches them:

- `README.md` (repo root): the **Status** note that 3.0 is in the
  release-candidate phase and that `pip install` / `npm install` give 2.x /
  1.x.
- `py/pyproject.toml`: classifier `Development Status :: 5 - Production/Stable`.
- `py/README.md`, `js/README.md`, `bindings/csharp/README.md`,
  `rust/README.md`: the install lines and notes that need `--pre`, `@next`,
  `--prerelease` or an exact pre-release. In `rust/README.md` drop the `=` of
  `cargo add fugle-marketdata@=3.0.0` and the pre-release note.
- `docs/INSTALL.md`: the "Pre-release install" column, the paragraphs about
  pre-releases and about the numbering before the shared version, and "pip
  installs 2.x instead of 3.x" (missing `--pre`). In the Rust section, drop
  the `=` of both `cargo add fugle-marketdata@=3.0.0` lines and the paragraph
  about pinning a release candidate ("still 0.x until 3.0.0 is out"), and in
  the table write `cargo add fugle-marketdata` instead of `@=<version>`.
  `bindings/go/README.md` has the same note about the earlier numbering.
- The Alpine (Linux musl) notes that say the support comes in releases after
  3.0.0-rc.24: `bindings/csharp/README.md`, `bindings/go/README.md`,
  `docs/INSTALL.md` (C# and Go on Alpine) and note (1) of
  `docs/support-policy.md`.
- The C++ notes that say `fugle_marketdata.hpp` is in the tarballs from
  3.0.0-rc.24: `docs/INSTALL.md` (C++), the top of `bindings/cpp/README.md`
  and its "Using the generated API directly". The macOS notes about
  3.0.0-rc.20 in `docs/INSTALL.md` (C++, and Troubleshooting, which the first
  links to) can go too.
- `CHANGELOG.md`: the date of the 3.0.0 section, and drop its "Draft" note.
- `uniffi/Cargo.toml`: the `(EXPERIMENTAL)` description and the
  `[package.metadata]` alpha status. C++ stays experimental in its own docs.
- `SECURITY.md`: the supported-versions note that fixes ship in the next rc.

Rehearse on a throwaway branch before the version PR merges (see
[Rehearsing a stable release](#rehearsing-a-stable-release)). Tag `v3.0.0`
after it merges; that one tag releases every package, the crates included.

After the release, by hand: the npm `next` dist-tag still points at the last
rc, so `npm install @fugle/marketdata@next` would install something older than
`latest`. Move it to the stable version, or remove it until the next rc:

```bash
npm dist-tag add @fugle/marketdata@3.0.0 next   # or: npm dist-tag rm @fugle/marketdata next
```

### Rolling back a stable release

A published version number can never be reused on PyPI, npm or crates.io,
so a bad stable release is withdrawn from the default channel and fixed by
the next version. Do not delete or move the tag.

| Registry | Withdraw the default | Effect |
|---|---|---|
| npm | `npm dist-tag add @fugle/marketdata@1.8.0 latest` (the last 1.x; check `npm view @fugle/marketdata versions`), optionally `npm deprecate @fugle/marketdata@3.0.0 "<reason>"` | `npm install @fugle/marketdata` gets 1.x again; `@3.0.0` still installs. Only the main package needs it: the platform packages are pinned by it. |
| PyPI | pypi.org → `fugle-marketdata` → Manage → Releases → 3.0.0 → Options → Yank, with a reason | `pip install fugle-marketdata` resolves to 2.8.x again; `==3.0.0` still installs, with a warning. |
| NuGet | nuget.org → `Fugle.MarketData` → Manage → Listing → unlist 3.0.0 | No longer offered by search or a version-less `dotnet add package`; existing references still restore. |
| Go | Add a `retract` directive to **this repository's** `bindings/go/marketdata/go.mod` and release it through the pipeline as the next version (see below) | `go get .../v3@latest` skips the retracted version; the module proxy keeps serving it to anyone who pins it. |
| crates.io | `cargo yank --version 3.0.0 fugle-marketdata` and `cargo yank --version 3.0.0 fugle-marketdata-core`, always both: `fugle-marketdata` pins the core with `=`, so yanking only the core leaves that release of `fugle-marketdata` impossible to resolve | New lockfiles skip it; existing ones keep it. A requirement such as `fugle-marketdata = "3.0"` does not match the `3.0.0-rc.N` pre-releases, so until 3.0.1 is published new resolutions of it fail. Reversible with `--undo`. |
| GitHub Release | `gh release edit v3.0.0 --prerelease` | Stops showing as the latest release. Every earlier Release in this repository is a pre-release, so none can take its place: the repository has no latest release until the next stable one. |

Go needs the pipeline rather than a manual edit of `fugle-dev/fugle-marketdata-go`.
`publish-go.yml` copies `bindings/go/marketdata/go.mod` into the module
(`scripts/assemble-go-module.sh`) and syncs it with `rsync --delete`, so a
`retract` added by hand there is overwritten by the next release, and a tag
pushed by hand there collides with the version the pipeline publishes next.
The retraction is only seen once it is in a newer version, and a newer Go
version is a newer version of every package:

- **With a fix**: add `retract v3.0.0 // <reason>` to
  `bindings/go/marketdata/go.mod` in the fix PR and release it as 3.0.1
  (`3.0.1-rc.1` first if the fix is not ready to be everyone's default: `go`
  reads retractions from the highest *release* version when there is one, so
  an rc alone does not retract anything).
- **Without a fix yet**: release 3.0.1 with the self-retracting form
  `retract [v3.0.0, v3.0.1] // <reason>`. `go get .../v3@latest` then finds no
  stable version and falls back to the newest pre-release. A stable 3.0.1 also
  becomes the default on PyPI, npm, NuGet and crates.io with the same code as
  3.0.0, so it undoes the rollback there: withdraw 3.0.1 on each of them as in
  the table above.

No 1.x or 2.x of the Go module exists, and the earlier `0.2.0-rc.N`
pre-releases are under the path without `/v3`, so a retraction in `/v3` does
not concern them.

## Finishing a partial release

A release is partial when some registries have the version and others do
not, or when the Release run is red. PyPI and npm never accept the same
version number twice, even after it is deleted, so a partial release is
finished, not rolled back. Do not delete or move the tag.

1. Find what is missing. Open the Release run: **Release gate** names every
   enabled registry whose publish job did not succeed, and **All builds ready
   to publish** is skipped if a build or smoke test failed or was cancelled
   (then nothing was uploaded). Check the registries themselves if in doubt:

   ```bash
   pip index versions fugle-marketdata --pre
   npm view @fugle/marketdata dist-tags
   ```

   If only the crates are missing, see [The Rust crates](#the-rust-crates).

2. If the cause was transient (a cancelled runner, a network error, a
   registry outage), re-run the run. Which command depends on its age,
   because the build artifacts expire after 5 days (7 for the Node.js
   addons) and a re-run of only the failed jobs does not rebuild the builds
   that succeeded:

   - **Within 5 days**: re-run the failed jobs. Cancelled jobs count as
     failed, and every job downstream of them runs again, `Create GitHub
     Release` included.

     ```bash
     gh run rerun <run-id> --failed
     ```

   - **After 5 days**: re-run every job, so the artifacts are built again.
     This also reads the `PUBLISH_*` variables again.

     ```bash
     gh run rerun <run-id>
     ```

   Either way, every publish step skips versions that are already on the
   registry, so registries that succeeded the first time are not touched, and
   an existing GitHub Release is updated in place rather than duplicated. A
   run can be re-run for at most 30 days; after that, ship the next version
   as in step 3.
3. If the cause needs a code change, the tag cannot be rebuilt: the fix lands
   on `main` and ships as the next version (the next rc, or a patch release
   after a stable one). Note in `CHANGELOG.md` which registries received the
   version that could not be completed.
4. **Verify Release** starts by itself whenever an attempt of the Release run
   succeeds, re-runs included. If no Verify Release run appears after the
   re-run turns green, start it by hand:

   ```bash
   gh workflow run verify-release.yml -f tag=v3.0.0-rc.2
   ```

5. Before these gates existed (up to 3.0.0-rc.15), the GitHub Release could
   be created while an enabled registry's publish job was skipped, as
   3.0.0-rc.15 was without npm. A skipped job cannot be re-run on its own:
   re-run the run as in step 2 (within 5 days, the failed or cancelled job
   upstream of it with `--failed`; after that, every job), which runs the
   skipped publish job again. `Create GitHub Release` runs again too and
   updates the existing Release (its notes and the C++ tarballs) in place.
   Then check Verify Release as in step 4.
