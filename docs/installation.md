# Install ling

Use `ling` on Linux (x86-64 or arm64, glibc 2.35 or newer), macOS (Apple
silicon or Intel) or Windows with WSL. For Japanese analysis, download a
[dictionary](../DICTIONARIES.md) separately with `ling dictionary install`.

## Install script

```bash
curl --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSLO https://github.com/borh/lingrep/releases/latest/download/install.sh
sh install.sh
```

For releases 0.7.1 and later, you can use the homepage mirror.

```bash
curl --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSLo install.sh \
  https://nlp.lang.osaka-u.ac.jp/lingrep/releases/latest/download/install.sh
export LING_DOWNLOAD_BASE=https://nlp.lang.osaka-u.ac.jp/lingrep/releases/download
sh install.sh
```

Keep `LING_DOWNLOAD_BASE` exported for `ling dictionary install`,
`ling analyzer prepare` and `ling self upgrade`. Python runtimes, models
and third-party dependencies still come from their upstream sources.

The [installer](../scripts/install.sh) downloads the matching archive for
your platform and verifies its SHA-256 checksum. You can install it without
administrator privileges. `XDG_DATA_HOME` defaults to `~/.local/share`.

| File | Location |
|---|---|
| `ling` | `$XDG_BIN_HOME`, or `~/.local/bin` when `XDG_BIN_HOME` is unset |
| Manual pages | `$XDG_DATA_HOME/man/man1` |
| License and notices | `$XDG_DATA_HOME/licenses/lingrep` |
| Bash completion | `$XDG_DATA_HOME/bash-completion/completions/ling` |
| fish completion | `$XDG_DATA_HOME/fish/vendor_completions.d/ling.fish` |
| zsh completion | `$XDG_DATA_HOME/zsh/site-functions/_ling` |

If the install directory is missing from `PATH`, the installer adds it once
to your shell’s startup file. For Bash, it edits `~/.bashrc` (`~/.bash_profile`
on macOS). For zsh, it edits `$ZDOTDIR/.zshrc` or `~/.zshrc`. For fish, it
uses `$XDG_CONFIG_HOME/fish/conf.d/lingrep.fish`. For other shells, it edits
`~/.profile`. Open a new terminal to pick up the change.

| Variable | Effect |
|---|---|
| `LING_VERSION=0.3.2` | Install the specified version |
| `LING_INSTALL_DIR=/path/to/bin` | Override `XDG_BIN_HOME` with an absolute path |
| `LING_NO_MODIFY_PATH=1` | Leave shell startup files unchanged |
| `LING_DOWNLOAD_BASE=https://host/path` | Download CLI archives and adapter wheels from `https://host/path/v<version>/`, and dictionaries from `https://host/path/unidic-202512/` |
| `XDG_BIN_HOME`, `XDG_DATA_HOME`, `XDG_CONFIG_HOME` | Use absolute paths. The installer ignores relative paths, as the [XDG Base Directory Specification](https://specifications.freedesktop.org/basedir-spec/latest/) requires |

Bash and fish load completions automatically. For zsh, add the following
line to `~/.zshrc` before `compinit` runs.

```zsh
fpath=("${XDG_DATA_HOME:-$HOME/.local/share}/zsh/site-functions" $fpath)
```

## Upgrade ling

If you use prepared corpora, check the release notes before upgrading.
Rebuild any incompatible corpora after the upgrade.

If you installed `ling` through Nix, Cargo or a distribution package manager,
update it through the same tool. For a manual install, [download a new
archive](#download-an-archive).

If you used `install.sh` and your copy lacks `self upgrade`
or the `.ling-install` receipt beside the executable, rerun the
[installer](#install-script) with your original directory settings.

```bash
ling self upgrade --check
ling self upgrade
ling --version
```

`--check` reports the installed and latest stable versions without changing
files. An upgrade runs only for a newer release. It verifies the executable
against the SHA-256 digest in the receipt and updates the executable, manual
pages, completions and notices. Dictionaries and shell startup files stay
unchanged. To roll back, set `LING_VERSION` when running the installer.

Use a trusted mirror because it supplies both the archive and its checksum.
With the homepage mirror, leave `LING_DOWNLOAD_BASE` set. The upgrade reads
the version from `releases/latest/download/install.sh` and downloads both
files from `releases/download/v<version>/`.

## Download an archive

Each [release](https://github.com/borh/lingrep/releases) has one CLI archive per
platform. An archive unpacks to a single directory containing `bin/ling`, shell
completions, manual pages, the license, and third-party notices.

```bash
version=0.14.0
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
