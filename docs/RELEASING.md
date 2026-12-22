# Releasing

This repository ships three independently versioned tracks.
`scripts/release-versions.py` is the single source of truth for the rules
below; CI runs it on every pull request.

| Track | Manifests (must agree) | Published as | Tag |
|---|---|---|---|
| Bindings | `js/package.json`, `[workspace.package]` in `Cargo.toml`, `py/pyproject.toml` (PEP 440 spelling) | PyPI `fugle-marketdata`, npm `@fugle/marketdata` | `vX.Y.Z` or `vX.Y.Z-rc.N` |
| UniFFI | `uniffi/Cargo.toml`, `<Version>` in the `.csproj`, the Gradle `projectVersion` default | NuGet `Fugle.MarketData`, Go `github.com/fugle-dev/fugle-marketdata-go`, C++ tarballs | none of its own |
| Rust crates | `core/Cargo.toml`, `rust/Cargo.toml`, the `marketdata-core` alias in `Cargo.toml` | crates.io `fugle-marketdata-core`, `fugle-marketdata` | `rust-vX.Y.Z` or `rust-vX.Y.Z-rc.N` |

```bash
python3 scripts/release-versions.py check
```

`check` also covers the places that *derive* their version from those
manifests and drift silently when a bump is done by hand:

| Derived location | Follows | How it is fixed |
|---|---|---|
| `js/index.js` (napi embeds the bindings version in every platform check) | bindings | `npm run build:debug` in `js/` |
| `js/package-lock.json` | bindings | `npm install --package-lock-only` in `js/` |
| `Cargo.lock` (the five workspace crates) | all three | `cargo update --workspace` |
| `docs/INSTALL.md` (track table, `pip install`, `go get`, `VERSION=`, `TAG=`) | all three | `bump` rewrites it; otherwise by hand |
| `MIGRATION-0.9.md` title, line 1 only | bindings, uniffi | `bump` rewrites it; otherwise by hand |
| `bindings/go/README.md` (`go get`, `assemble-go-module.sh`) | uniffi | `bump` rewrites it; otherwise by hand |

Each error names the command or file that fixes it. Generated files are never
edited by the script; it only tells you which generator to run.

## Rules

- **Only stable versions (`X.Y.Z`) and release candidates (`X.Y.Z-rc.N`) may
  be published, on every registry.** Alpha and beta versions may not.
  `scripts/release-versions.py` rejects any other bindings, UniFFI or Rust
  version before anything is built (`bump` refuses to write one, and also
  refuses a version lower than the current one), and each publish workflow
  checks again with the same pattern (`RELEASABLE` in the script; its tests
  fail if a workflow's copy drifts).

- A `v*` tag releases the **bindings** track and must equal the bindings
  version. The Release workflow rejects anything else.
- Every bindings release also builds and publishes the current UniFFI version.
  Bump the UniFFI version whenever C#, Go or C++ users would see a change,
  including core fixes they inherit. An unchanged UniFFI version is skipped by
  NuGet (`--skip-duplicate`).
- Pre-releases use `-rc.N`. They are published to the real registries on
  channels users never get by default: pip needs `--pre`, npm uses the `next`
  dist-tag, NuGet needs `--prerelease`, Go needs an explicit version.
- Stable versions go to the default channel of every registry: pip and NuGet
  pick them without flags, npm puts them on `latest`, Go on `@latest`, and
  the GitHub Release is marked as the latest release.
- The npm workflow refuses to put a pre-release on `latest` or a stable
  version on `next`. The channel follows the **bindings** version; the UniFFI
  version may be stable while the bindings version is an rc, or the reverse.
- Each registry is opt-in through a repository variable (Settings → Secrets
  and variables → Actions → Variables): `PUBLISH_PYPI`, `PUBLISH_NPM`,
  `PUBLISH_NUGET`, `PUBLISH_GO` and `PUBLISH_JAVA`, each set to `true`. A tag
  with no registry enabled fails early. Release notes and **Verify Release**
  only cover the enabled registries.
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
| Environment `release` | GitHub settings, Environments | Used by the PyPI job. Add required reviewers if you want a manual gate. |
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

## Releasing the Rust crates

The **Release Rust crates** workflow publishes both crates with crates.io
trusted publishing; no token is stored. Rehearse it first with
`gh workflow run release-rust.yml --ref main`, which runs
`cargo publish --dry-run` and a crates.io OIDC login (to check the trusted
publisher configuration) but publishes nothing. Then tag the core version:

```bash
python3 scripts/release-versions.py bump --rust rc   # then `cargo update --workspace`, CHANGELOG.md, commit
python3 scripts/release-versions.py check
git tag rust-v0.9.0-rc.1
git push origin rust-v0.9.0-rc.1
```

The tag must equal the version in `core/Cargo.toml`. Crates that are already
on crates.io at that version are skipped, so a failed run can be re-run.

## Rehearsing a release

Run the **Release** workflow manually from the Actions tab, or:

```bash
gh workflow run release.yml --ref main
```

A manual run builds every platform and runs each publish job up to the
upload: wheel checks for PyPI, `npm publish --dry-run` for every npm package,
`dotnet pack` for NuGet plus an install-and-run smoke test of the package on
`linux-x64` and `linux-arm64`, Go module assembly plus a static-link smoke test
on both, a compile-link-run smoke test of both Linux C++ tarballs, and an
Alpine smoke test of the musl wheel and addon (install, load, one TLS request)
on x86_64 and aarch64. A real release runs every smoke test too; a failure
holds back every registry and the GitHub Release.
Nothing is published, no tag is needed, and no GitHub Release is created. The
**Rehearsal summary** job fails if any step would have failed. Registry
credentials are not needed for a rehearsal.

A rehearsal resolves the version currently in the manifests, so on `main`
during the release-candidate phase it rehearses an rc.

### Rehearsing a stable release

To exercise the stable path (`channel=stable`, npm `latest`, the publish
guards with `3.0.0` / `1.0.0`, `require-releasable` for the crates) before
the version PR merges, rehearse on a throwaway branch that is never merged
and never tagged:

```bash
git switch -c rehearsal/stable origin/main
python3 scripts/release-versions.py bump --bindings 3.0.0 --uniffi 1.0.0 --rust 0.9.0
(cd js && npm run build:debug && npm install --package-lock-only)
cargo update --workspace
python3 scripts/release-versions.py check
git commit -am "chore: stable release rehearsal (do not merge)"
git push -u origin rehearsal/stable
gh workflow run release.yml --ref rehearsal/stable
gh workflow run release-rust.yml --ref rehearsal/stable
# when both are green
git push origin --delete rehearsal/stable
```

Check the **Resolve versions** summary (`3.0.0 (stable)`, npm tag `latest`)
and that **Publish to npm** ran `npm publish --dry-run --tag latest`. A
rehearsal cannot cover what only a real release does: moving `latest`,
marking the GitHub Release as latest, and Verify Release.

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

## Releasing the bindings

1. Bump the versions with the script instead of editing manifests by hand.
   Each flag takes an explicit version or `rc` (current rc number + 1); tracks
   you leave out are untouched. Bump UniFFI whenever C#, Go or C++ users would
   see a change; bump the Rust crates only if you are releasing them too.

   ```bash
   python3 scripts/release-versions.py bump --bindings rc --uniffi rc --dry-run  # preview
   python3 scripts/release-versions.py bump --bindings rc --uniffi rc
   ```

   This rewrites the nine manifests plus `docs/INSTALL.md`,
   `bindings/go/README.md` and the title line of `MIGRATION-0.9.md`, verifies
   them the way `check` does, and restores every file if anything disagrees.
   Only stable and release-candidate versions are accepted. A full `check`
   fails until step 2 is done; that is expected. For a stable release, see
   [Releasing a stable version](#releasing-a-stable-version) first.
2. Regenerate the files the script deliberately does not touch, in the order
   it prints at the end:

   ```bash
   (cd js && npm run build:debug)             # js/index.js embeds the bindings version 54 times
   (cd js && npm install --package-lock-only) # js/package-lock.json
   cargo update --workspace                   # Cargo.lock
   ```

3. Update `CHANGELOG.md` with the release date, then run
   `python3 scripts/release-versions.py check`; it must pass before you
   commit. Open the version PR and make sure CI is green on `main` after it
   merges. CI checks that the committed UniFFI bindings match the Rust
   interface. Rehearse the release first if the release workflow or build
   configuration changed since the last release.
4. Tag the bindings version and push the tag:

   ```bash
   git tag v3.0.0-rc.2
   git push origin v3.0.0-rc.2
   ```

5. Watch the **Release** workflow. It builds every platform, then publishes to
   PyPI, npm, NuGet and the Go module repository, then creates the GitHub
   Release with the C++ tarballs. Two gates keep the registries in step:
   - **All builds ready to publish** waits for every build and smoke test.
     If any of them failed or was cancelled, no registry uploads anything.
   - **Release gate** requires the publish job of every enabled registry to
     have succeeded; a disabled registry's job may be skipped. Otherwise it
     fails, names the registries, and no GitHub Release is created.
6. If the run is red, see [Finishing a partial release](#finishing-a-partial-release).
7. **Verify Release** starts automatically once the Release run succeeds. It
   installs each package from its registry on Linux, macOS and Windows and
   constructs a client. It also checks the default channels: npm `latest`
   (stable) or `next` (release candidate, which must not be on `latest`), and
   what a plain `pip install fugle-marketdata` resolves to (the stable
   version, or for a release candidate no pre-release at all). For a stable
   version, both "is the default" checks only hold for the **latest** stable
   release: verifying an older one by hand (`-f tag=v3.0.0` after 3.0.1 is out)
   fails them, and that failure is expected.
8. Run **Smoke (real API)** against the published packages. It installs
   Python, Node.js, C# and Go from their registries and calls the real API
   with the `FUGLE_API_KEY` secret: one REST and one WebSocket check each.
   Empty inputs take the newer of the npm `latest` and `next` versions and
   the UniFFI version released with it. Paste the run summary into the next
   release PR; a stable release needs one from the rc it promotes.

   ```bash
   gh workflow run smoke-real-api.yml                     # newer of `latest` / `next`
   gh workflow run smoke-real-api.yml -f bindings_version=3.0.0-rc.16
   ```

   Outside trading hours the WebSocket check may receive no market data; it
   passes once subscribed, and the summary says whether data arrived.

## Releasing a stable version

The steps are the ones above, with explicit versions instead of `rc`. For
3.0 (decided in #301) that is:

```bash
python3 scripts/release-versions.py bump --bindings 3.0.0 --uniffi 1.0.0 --rust 0.9.0 --dry-run
python3 scripts/release-versions.py bump --bindings 3.0.0 --uniffi 1.0.0 --rust 0.9.0
```

The same version PR also changes the wording that only fits a pre-release.
None of these are version slots, so neither `bump` nor `check` touches them:

- `README.md` (repo root): the **Status** note that 3.0 is in the
  release-candidate phase and that `pip install` / `npm install` give 2.x /
  1.x.
- `py/pyproject.toml`: classifier `Development Status :: 5 - Production/Stable`.
- `py/README.md`, `js/README.md`, `bindings/csharp/README.md`: the install
  lines that need `--pre`, `@next` or `--prerelease`.
- `docs/INSTALL.md`: the "Pre-release install" column, the paragraphs about
  pre-releases, and "pip installs 2.x instead of 3.x" (missing `--pre`).
- `uniffi/Cargo.toml`: the `(EXPERIMENTAL)` description and the
  `[package.metadata]` alpha status, and the comment about its 0.x track.
  C++ stays experimental in its own docs.
- `SECURITY.md`: the supported-versions note that fixes ship in the next rc.

Rehearse on a throwaway branch before the version PR merges (see
[Rehearsing a stable release](#rehearsing-a-stable-release)). Tag `v3.0.0`
after it merges, and `rust-v0.9.0` for the crates.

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
| NuGet | nuget.org → `Fugle.MarketData` → Manage → Listing → unlist 1.0.0 | No longer offered by search or a version-less `dotnet add package`; existing references still restore. |
| Go | Add a `retract` directive to **this repository's** `bindings/go/marketdata/go.mod` and release it through the pipeline as the next UniFFI version (see below) | `go get ...@latest` skips the retracted version; the module proxy keeps serving it to anyone who pins it. |
| crates.io | `cargo yank --version 0.9.0 fugle-marketdata` (and `fugle-marketdata-core`) | New lockfiles skip it; existing ones keep it. A requirement such as `fugle-marketdata = "0.9"` does not match the `0.9.0-rc.N` pre-releases, so new resolutions fail until 0.9.1 is published. Reversible with `--undo`. |
| GitHub Release | `gh release edit v3.0.0 --prerelease` | Stops showing as the latest release. Every other Release in this repository is a pre-release, so none can take its place: the repository has no latest release until the next stable one. |

Go needs the pipeline rather than a manual edit of `fugle-dev/fugle-marketdata-go`.
`publish-go.yml` copies `bindings/go/marketdata/go.mod` into the module
(`scripts/assemble-go-module.sh`) and syncs it with `rsync --delete`, so a
`retract` added by hand there is overwritten by the next release, and a tag
pushed by hand there collides with the version the pipeline publishes next.
The retraction is only seen once it is in a newer version, and a UniFFI
version is only released by a `v*` bindings tag that equals the bindings
version. `v3.0.0` already exists, so the bindings track has to move too:

- **With a fix**: add `retract v1.0.0 // <reason>` to
  `bindings/go/marketdata/go.mod` in the fix PR, which bumps UniFFI to 1.0.1
  and the bindings to the next version (3.0.1 when the Python and Node.js
  fix is ready to be the default again, otherwise `3.0.1-rc.1`); the release
  publishes the fix and the retraction together.
- **Without a fix yet**: bump UniFFI to 1.0.1 anyway, add the
  self-retracting form `retract [v1.0.0, v1.0.1] // <reason>`, and bump the
  bindings to a **release candidate** such as `3.0.1-rc.1`, then tag
  `v3.0.1-rc.1` and release through the pipeline as usual. Do not bump the
  bindings to a stable 3.0.1: it would go to npm `latest` and the PyPI
  default and undo the npm and PyPI rollback above. A stable UniFFI version
  with a bindings rc is allowed (see [Rules](#rules)). `@latest` then resolves
  to the last Go version before 1.0.0. NuGet and the C++ tarballs receive
  1.0.1 as well (same code as 1.0.0); unlist it on NuGet too.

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
