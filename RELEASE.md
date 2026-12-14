# Releasing Party

A release is a version's tag, pushed to GitHub. The [release workflow](.github/workflows/release.yml)
builds Party from the tagged commit for Linux and macOS, and attaches the binaries to the tag's
GitHub release, whose notes are the version's changes in [CHANGELOG.md](CHANGELOG.md). Nothing is
built or uploaded by hand.

| What | Where |
|---|---|
| The changes since the last release | `.changes/unreleased/`, a file each, written by [changie](https://changie.dev) |
| A version's notes | `.changes/<version>.md`, gathered into `CHANGELOG.md` |
| Party's version | `Cargo.toml` and `Cargo.lock`; `party --version` reports it |
| The release | the version's tag, such as `v0.1.0`, and its GitHub release |

## Recording a change

Every change that users would notice gets an entry in the next release's notes, committed with the
change:

```sh
make change
```

It asks for the change's kind and description, and writes `.changes/unreleased/<Kind>-<time>.yaml`.
Without the questions, as an agent does:

```sh
go run github.com/miniscruff/changie@v1.26.0 new --kind Fixed --body "party format keeps comments instead of removing them"
```

| Kind | For |
|---|---|
| Added | something new |
| Changed | something that works differently now |
| Deprecated | something that will be removed |
| Removed | something that is gone |
| Fixed | a bug fixed |
| Security | a vulnerability fixed |

[AGENTS.md](AGENTS.md#changelog) says which changes need an entry and how to write one. Internal
changes, such as a refactoring or a test, need none. Go runs the pinned changie, so there is
nothing to install.

## Versions

Versions are [semantic](https://semver.org), and their tags start with `v`: `v0.1.0`. While Party is
0.x, a minor version adds or changes behavior, and a patch version fixes it.

A version is written in four places, which must agree: its tag, its notes in `.changes`,
`CHANGELOG.md`, and `Cargo.toml` with `Cargo.lock`. `make release-prepare` writes the last three,
and the release workflow refuses a tag they don't agree with.

## Making a release

1. On `main`, up to date and with CI passing, batch the unreleased changes into the version's notes:

   ```sh
   make release-prepare VERSION=v0.1.0
   ```

   It writes `.changes/v0.1.0.md`, adds it to `CHANGELOG.md`, sets Party's version to `0.1.0` in
   `Cargo.toml` and `Cargo.lock`, and removes the batched files from `.changes/unreleased`.
   To open the notes with an introduction, write it in `.changes/unreleased/header.md` first: it goes
   under the version's heading, before the changes. Keep each of its paragraphs on one line, because
   GitHub shows release notes with the line breaks they have.
2. Read the notes as a whole. Each entry was written with its change, so drop one that a later change
   undid. To change a line, edit `.changes/v0.1.0.md`, then merge it into the changelog again:
   `go run github.com/miniscruff/changie@v1.26.0 merge`.
3. Commit it all as `Release v0.1.0`, and get the commit onto `main`:

   ```sh
   git add -A .changes CHANGELOG.md Cargo.toml Cargo.lock
   git commit -m "Release v0.1.0"
   ```

4. Tag that commit on `main`, and push the tag:

   ```sh
   git fetch origin
   git tag -a v0.1.0 -m "Party v0.1.0" origin/main
   git push origin v0.1.0
   ```

5. Follow the release workflow in Actions, or with `gh run watch`. When it is done, the release's page
   has its notes, an archive for each platform in [Installing a release](#installing-a-release), and
   `SHA256SUMS.txt`.

### Release candidates

A version can be tried before it is released, as `v0.1.0-rc.1`. This is also the way to try a change
to the release workflow:

```sh
make release-prepare VERSION=v0.1.0-rc.1
```

A candidate keeps the unreleased changes for its version. Its tag makes a GitHub release marked as a
prerelease, and its binaries report `0.1.0-rc.1`. Preparing `v0.1.0` itself then takes all the
changes, and leaves the candidates' notes out of the changelog.

## What the workflow does

| Job | What it does | Runs on |
|---|---|---|
| Check the version, lint and test | `make release-check`, then `make lint` and `make test`, as CI does | Ubuntu |
| Package for each target | `make release-package`: Party built for the target and archived | Ubuntu on x86_64 and arm64; macOS 15, which builds for Intel Macs too |
| Publish the release | `make release-publish`: the archives' checksums, and the tag's GitHub release with its notes and files | Ubuntu |

The same targets work locally, for a version prepared as above:

```sh
make release-notes VERSION=v0.1.0                                  # the release's notes
make release-package VERSION=v0.1.0 TARGET=aarch64-apple-darwin   # target/dist/party-v0.1.0-aarch64-apple-darwin.tar.gz
```

## When a release goes wrong

- **The version check fails:** the tag disagrees with the changelog or Cargo. Delete the tag, here
  and on GitHub, prepare the version and commit it, then tag again:

  ```sh
  git push --delete origin v0.1.0 && git tag -d v0.1.0
  ```

- **Lint or a test fails:** nothing was published. Delete the tag, fix `main`, and tag the fixed
  commit.
- **Packaging or publishing fails for a transient reason,** such as a download: re-run the failed
  jobs in Actions. If the failed run already created the release, the re-run uploads its files and
  notes again.
- **A published release is broken:** release a fixed patch version. Don't move a tag that people may
  already have downloaded.

## Installing a release

Download the archive for your platform from the release's page:

| Platform | Archive |
|---|---|
| Linux, x86_64 | `party-<version>-x86_64-unknown-linux-musl.tar.gz` |
| Linux, arm64 | `party-<version>-aarch64-unknown-linux-musl.tar.gz` |
| macOS, Apple silicon | `party-<version>-aarch64-apple-darwin.tar.gz` |
| macOS, Intel | `party-<version>-x86_64-apple-darwin.tar.gz` |

The Linux binaries are statically linked, so they run on any distribution. Extract the archive and
put `party` on your `PATH`:

```sh
tar -xzf party-v0.1.0-aarch64-apple-darwin.tar.gz
mv party /usr/local/bin/
```

To check a download, put `SHA256SUMS.txt` next to it and run
`shasum -a 256 -c SHA256SUMS.txt --ignore-missing`.

The macOS binaries are not notarized. If macOS refuses to open `party` after a browser download,
remove the quarantine the browser set: `xattr -d com.apple.quarantine party`. Downloads made with
`curl` or `gh release download` are not quarantined.

To build a release from source instead:
`cargo install --git https://github.com/roma-glushko/party --tag v0.1.0 --locked`.
