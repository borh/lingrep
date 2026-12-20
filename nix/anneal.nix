{
  pkgs,
  anneal,
}:
let
  upstream = anneal.packages.${pkgs.stdenv.hostPlatform.system};

  # The capture driver's own tests fail in the Nix build sandbox for the same
  # reason `verify` cannot run on a NixOS host: they reject a libc loaded from
  # the store.
  rustcCapture = upstream.rustc-capture.overrideAttrs (_: {
    doCheck = false;
  });
  toolchainArchive = upstream.omnibus-archive.overrideAttrs (_: {
    inherit rustcCapture;
  });

  cargoAnneal = pkgs.rustPlatform.buildRustPackage {
    pname = "cargo-anneal";
    version = anneal.shortRev;
    src = anneal;
    cargoLock.lockFile = "${anneal}/Cargo.lock";
    cargoBuildFlags = [
      "-p"
      "cargo-anneal"
    ];
    nativeBuildInputs = [ pkgs.pkg-config ];
    buildInputs = [ pkgs.zstd ];
    doCheck = false;
  };

  # `cargo anneal verify` accepts the dynamic loader and libc only from
  # `/lib`, `/lib64`, `/usr/lib` or `/usr/lib64`, so the wrapper mounts these
  # Debian libraries there.
  debianPackage =
    path: hash:
    pkgs.fetchurl {
      url = "https://snapshot.debian.org/archive/debian/20261220T000000Z/pool/main/${path}";
      inherit hash;
    };
  hostLibraries = pkgs.runCommand "anneal-host-libraries" { nativeBuildInputs = [ pkgs.dpkg ]; } ''
    mkdir -p "$out"
    dpkg-deb -x ${debianPackage "g/glibc/libc6_2.44-6_amd64.deb" "sha256-dyB45drdNJ/bZpdsnElWVBbge4YuAnk9x2QdpEU0sFg="} "$out"
    dpkg-deb -x ${debianPackage "g/gcc-17/libgcc-s1_17-20261212-2_amd64.deb" "sha256-AxpU9QX5mg4o9xJ6vTCqAmxS+DqApxThgdSdIEqfGmI="} "$out"
    test -e "$out/usr/lib64/ld-linux-x86-64.so.2"
  '';
in
pkgs.writeShellApplication {
  name = "anneal-verify";
  runtimeInputs = [
    pkgs.bubblewrap
    pkgs.git
    cargoAnneal
  ];
  text = ''
    repo=$(git rev-parse --show-toplevel)
    cache=''${XDG_CACHE_HOME:-$HOME/.cache}/lingrep-anneal
    mkdir -p "$cache/tmp"

    anneal() {
      local directory=$1
      shift
      bwrap \
        --ro-bind /nix /nix \
        --ro-bind ${hostLibraries}/usr /usr \
        --symlink usr/lib /lib \
        --symlink usr/lib64 /lib64 \
        --proc /proc \
        --dev /dev \
        --tmpfs /tmp \
        --ro-bind "$repo" "$repo" \
        --bind "$cache" "$cache" \
        --setenv XDG_CACHE_HOME "$cache" \
        --setenv HOME "$cache" \
        --setenv TMPDIR "$cache/tmp" \
        --chdir "$directory" \
        cargo-anneal anneal "$@"
    }

    if [ "$(cat "$cache/toolchain-archive" 2>/dev/null)" != ${toolchainArchive} ]; then
      anneal "$repo" setup --local-archive ${toolchainArchive} --clear-old </dev/null
      echo ${toolchainArchive} >"$cache/toolchain-archive"
    fi

    if [ "$#" -eq 0 ]; then
      set -- "$repo"/proofs/anneal/*/
    else
      set -- "''${@/#/$repo/proofs/anneal/}"
    fi

    status=0
    for unit in "$@"; do
      anneal "$unit" verify --request request.json || status=1
    done
    exit "$status"
  '';
}
