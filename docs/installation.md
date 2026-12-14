# Install ling

`ling` is published for Linux (x86-64 and arm64, glibc 2.35 or newer) and
macOS (Apple silicon and Intel). On Windows, install it in WSL. Release
archives contain no dictionary; `ling dictionary install` downloads one (see
[DICTIONARIES.md](../DICTIONARIES.md)).

## Install script

```bash
curl --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSLO https://github.com/borh/lingrep/releases/latest/download/install.sh
sh install.sh
```

The homepage mirror supports releases 0.7.1 and later:

```bash
curl --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSLo install.sh \
  https://nlp.lang.osaka-u.ac.jp/lingrep/releases/latest/download/install.sh
export LING_DOWNLOAD_BASE=https://nlp.lang.osaka-u.ac.jp/lingrep/releases/download
sh install.sh
```

Keep `LING_DOWNLOAD_BASE` exported for subsequent `ling dictionary install`
and `ling analyzer prepare` commands. `LING_DOWNLOAD_BASE` selects `ling`'s
release assets; Python runtimes, models, and third-party dependencies use their
upstream sources.

The script downloads the archive for the host platform from the release that
published it, checks the archive against the release's SHA-256 checksum, and
installs these files for the current user without administrator rights
(see [scripts/install.sh](../scripts/install.sh)):

| File | Location |
|---|---|
| `ling` | `$XDG_BIN_HOME`, or `~/.local/bin` when `XDG_BIN_HOME` is unset |
| Manual pages | `$XDG_DATA_HOME/man/man1`, or `~/.local/share/man/man1` |
| Bash completion | `$XDG_DATA_HOME/bash-completion/completions/ling` |
| fish completion | `$XDG_DATA_HOME/fish/vendor_completions.d/ling.fish` |
| zsh completion | `$XDG_DATA_HOME/zsh/site-functions/_ling` |

When the directory holding `ling` is not on `PATH`, the script appends a
marked line to the shell's startup file: `~/.bashrc` (`~/.bash_profile` on
macOS), `~/.zshrc` (`$ZDOTDIR/.zshrc` when set),
`$XDG_CONFIG_HOME/fish/conf.d/lingrep.fish`, or `~/.profile` for other shells.
Running the script again replaces the installed files without adding a second
line.

| Variable | Effect |
|---|---|
| `LING_VERSION=0.3.2` | Install that release instead of the script's own |
| `LING_INSTALL_DIR=/path/to/bin` | Install `ling` there; takes precedence over `XDG_BIN_HOME` |
| `LING_NO_MODIFY_PATH=1` | Leave shell startup files unchanged |
| `LING_DOWNLOAD_BASE=https://host/path` | Download CLI archives and adapter wheels from `https://host/path/v<version>/`, and dictionaries from `https://host/path/unidic-202512/` |
| `XDG_BIN_HOME`, `XDG_DATA_HOME`, `XDG_CONFIG_HOME` | Move the locations above; a relative path is ignored, as the [XDG Base Directory Specification](https://specifications.freedesktop.org/basedir-spec/latest/) requires |

Bash and fish load the completions from these locations without further
setup. zsh does not search `$XDG_DATA_HOME/zsh/site-functions`; to use the zsh
completion, add this line to `~/.zshrc` before `compinit` runs:

```zsh
fpath=("${XDG_DATA_HOME:-$HOME/.local/share}/zsh/site-functions" $fpath)
```

## Upgrade ling

```bash
ling self upgrade --check
ling self upgrade
ling --version
```

The check reports the installed and latest stable versions without changing
the installation. To upgrade in place, `ling` checks the executable against
the SHA-256 digest that `install.sh` saved in `.ling-install` beside it.
It refreshes manual pages, completions and notices in the recorded data
directory. It leaves shell startup files and dictionaries alone and skips
equal or older releases. Check the release notes before upgrading if you use
prepared corpora. Incompatible artifacts need rebuilding.

If your version lacks this command or the receipt, rerun the latest
`install.sh` with your original directory settings. For a rollback, set
`LING_VERSION` when running the installer. Update Nix, Cargo and distribution
packages through the original package manager.

For the homepage mirror, keep `LING_DOWNLOAD_BASE` exported. The command
reads the version line in `releases/latest/download/install.sh` and downloads
the matching archive and checksum from `releases/download/v<version>/`.
Use a trusted mirror because it supplies both files.

## Download an archive

Each [release](https://github.com/borh/lingrep/releases) has one CLI archive per
platform. An archive unpacks to a single directory containing `bin/ling`, shell
completions, manual pages, the license, and third-party notices.

```bash
version=0.13.1
target=aarch64-apple-darwin  # or x86_64-apple-darwin, x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu
base=https://github.com/borh/lingrep/releases/download/v$version
curl -LO "$base/ling-$version-$target.tar.gz"
curl -LO "$base/ling-$version-$target.tar.gz.sha256"
shasum -a 256 -c "ling-$version-$target.tar.gz.sha256"
tar xzf "ling-$version-$target.tar.gz"
export PATH="$PWD/ling-$version-$target/bin:$PATH"
ling --version
```

Python adapter wheels use the release's `SHA256SUMS`. See
[external analyzer setup](cli-usage-guide.md#use-an-external-protocol-adapter)
for GiNZA and Stanza.

## Nix

```bash
nix run github:borh/lingrep#ling -- --help
```

Nix dictionary packages use GitHub and the homepage as alternative sources
for the same pinned archive bytes.
