# nara

A modern, safe, and comfortable AUR helper for Arch Linux, written in Rust.

Nara aims to be as convenient as `paru` or `yay` while making the dangerous parts
of building AUR packages explicit. It uses **libalpm directly** for package
queries and dependency resolution, builds packages as your normal user, and
delegates the final transaction to `pacman`.

## Why another AUR helper?

AUR helpers tend to fall into two camps: fast but trusting, or safe but awkward.
Nara tries to keep the ergonomics of `paru`/`yay` and add safety by default:

- **PKGBUILD review with a trust database.** The first time a package base is
  built, its full PKGBUILD is shown. Afterwards Nara shows a diff against the
  last reviewed snapshot. Accepting a build records the source-tree hash.
- **Static PKGBUILD warnings.** Nara flags common red flags such as `curl | sh`,
  plain-HTTP sources, unpinned VCS sources, `sha256sums=('SKIP')`, writes to
  sensitive paths, and more.
- **Builds are sandboxed by default.** When `bwrap` is available, `makepkg`
  runs inside a bubblewrap sandbox with a read-only root, a private `/home`,
  and a writable build/cache area. If bubblewrap is unavailable, Nara warns and
  falls back to a normal build (configurable).
- **Never builds as root.** Builds run as the invoking user; only the final
  `pacman` call is escalated with `sudo`/`doas`.
- **No telemetry, no shelling out to other AUR helpers.** Metadata comes from
  the AUR RPC v5 API. Package queries use libalpm.

## Status

This is an MVP covering the AUR install path end to end:

- AUR metadata (info + search) with batching, retries, and caching
- recursive AUR dependency resolution with repo/AUR classification
- deterministic dependency-first build order and cycle detection
- PKGBUILD review, snapshots, unified diffs, and static analysis
- bubblewrap isolation with automatic fallback
- install, search, info, upgrade, remove, clean, outdated, fetch, review,
  list, sync, doctor, and config commands
- pacman/yay-style short-flag translation (`-S`, `-Syu`, `-Ss`, `-Rns`, ...)

Not implemented yet: repository-mode builds, split-package selection, parallel
build logs, a TUI, completions/man pages, and AUR provider lookup by
`provides` (dependencies are currently resolved by package name).

## Requirements

- Arch Linux (or an Arch-based distribution)
- `pacman` and a populated sync database (`sudo pacman -Sy`)
- `git`
- `base-devel` (`makepkg` and friends)
- `fakeroot`
- optional: `bubblewrap` for sandboxed builds
- optional: `sudo` or `doas`

Check your system with:

```sh
nara doctor
```

## Build and install

```sh
cargo build --release
install -Dm755 target/release/nara ~/.local/bin/nara
```

Nara is licensed under GPL-3.0-or-later because it links against libalpm.

## Usage

Modern subcommands:

```sh
nara search <query>          # search repository + AUR
nara info <package>          # show metadata
nara install <package>...    # install repo and AUR packages
nara upgrade                 # upgrade repo + AUR packages
nara remove <package>...     # remove through pacman
nara outdated                # list outdated packages
nara review <package>...     # show PKGBUILD/diff without building
nara fetch <package>...      # clone/update AUR sources only
nara list --foreign          # list installed AUR/foreign packages
nara clean --build           # remove Nara's build cache
nara sync                    # refresh pacman databases
nara config --init           # write the default configuration
nara config --path           # print the config path
nara doctor                  # check tools, database, network, sandbox
```

Pacman/yay-style shortcuts are translated automatically:

```sh
nara -S <package>            # install
nara -Syu                    # upgrade repository + AUR packages
nara -Ss <query>             # search
nara -Si <package>           # info
nara -Rns <package>          # remove recursively without saving config
nara -Qu                     # outdated
nara -Qm                     # list foreign packages
nara -Qdt                    # list orphaned dependencies
nara -Sc / -Scc              # clean package cache
nara -G <package>            # fetch AUR sources
nara -U <file.pkg.tar.zst>   # install local package archives
```

Useful install flags:

```sh
nara install --aur <pkg>          # force AUR resolution
nara install --review always <pkg> # always show the PKGBUILD
nara install --rebuild <pkg>      # rebuild even if up to date
nara install --download-only <pkg> # fetch sources/packages only
nara install --no-confirm <pkg>   # assume yes (use with care)
nara install --isolation none <pkg> # disable the sandbox for this build
```

## Configuration

Run `nara config --init` to write `~/.config/nara/config.toml`. A minimal
example:

```toml
[general]
review = "changed"     # always | changed | never
confirm = true
isolation = "auto"      # auto | bwrap | none
color = "auto"          # auto | always | never
aur_url = "https://aur.archlinux.org"

[build]
makepkg_flags = ["--skippgpcheck"]
extra_bwrap_binds = []
unshare_net = false
jobs = 8

[rpc]
timeout_secs = 20
batch_size = 100
retries = 3

[privilege]
escalate = "auto"       # auto | sudo | doas | none
flags = []
```

Directories follow the XDG base directory specification:

- config: `$XDG_CONFIG_HOME/nara/config.toml`
- state: `$XDG_STATE_HOME/nara/` (trust database, PKGBUILD snapshots, logs)
- build cache: `$XDG_CACHE_HOME/nara/build/`

The build cache keeps checkouts, downloaded sources, makepkg work directories,
and built packages in separate subdirectories. Sources are reused between
retries, so a failed install does not download them again. Remove everything
with `nara clean --build`.

Set `NARA_CONFIG` to use a different configuration file. Paths can be overridden
with `general.build_dir` and `general.state_dir`.

## How an install works

1. Classify each target as a repository package or an AUR package.
2. Fetch AUR metadata and resolve the dependency graph recursively.
3. Split repository dependencies from AUR packages and compute a deterministic
   build order (dependencies first, split packages share one build).
4. Show the full transaction plan and ask for confirmation.
5. Install repository dependencies with `pacman -S --asdeps`.
6. For each AUR package base, in order:
   - clone or update the AUR git repository;
   - review the PKGBUILD (full file or diff against the trusted snapshot);
   - run `makepkg --nodeps` inside the sandbox;
   - install the resulting archives with `pacman -U --asdeps`.
7. Mark the packages you explicitly requested with `pacman -D --asexplicit`.

The final `pacman` calls are the only operations that require root. Builds never
run as root.

## Sandbox details

The bubblewrap sandbox:

- bind-mounts `/` read-only
- replaces `/home`, `/run`, and `/tmp` with private tmpfs mounts
- binds the package checkout to `/tmp/build` (writable)
- binds Nara's build cache to `/tmp/cache` (writable)
- uses `/tmp/cache/.sandbox-home` as `HOME`
- exposes the host `~/.gnupg` read-only when it exists
- optionally shares or unshares the network (`build.unshare_net`)

Remember that `makepkg` executes the PKGBUILD as your user. A sandbox limits
filesystem and environment exposure; it is not a substitute for reading what you
build.

## Safety notes

- Review PKGBUILDs, especially the first time you install a package base.
- `--no-confirm` and `review = "never"` remove the main safety barriers.
- Signature verification relies on the keyring available to the build. Nara
  mounts the host keyring read-only; packages that need to import a new key may
  fail until the key is present.
- Nara delegates conflict handling and transaction validation to pacman.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
