{
  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";
    flake-parts.url = "github:hercules-ci/flake-parts";
    rust-overlay.url = "github:oxalica/rust-overlay";
    anneal.url = "github:google/anneal/694bbfacf0d2e21181de4801a125525951070bff";
    crane = {
      url = "github:ipetkov/crane/v0.24.0";
    };
    mecab-dic-converter-src = {
      url = "github:tomokane/mecab-dic-converter/d24dcf25ce47170ca9e661c003b5d3345e98dac9";
      flake = false;
    };
    sudachi-rs-src = {
      url = "github:WorksApplications/sudachi.rs/5de0410b6edfd428fc510cc9763440772e9619d5";
      flake = false;
    };
  };

  outputs =
    inputs:
    inputs.flake-parts.lib.mkFlake { inherit inputs; } {
      # Darwin is supported for development and Linux for development and
      # deployment. Linux-only packages throw at evaluation time if referenced on
      # darwin, so they are gated with `isLinux` below instead of `meta.platforms`.
      systems = [
        "x86_64-linux"
        "aarch64-darwin"
      ];

      flake = {
        nixosModules.lingrep-web = {
          imports = [
            ./nix/modules/lingrep-web/options.nix
            ./nix/modules/lingrep-web/nixos.nix
          ];
        };
      };

      perSystem =
        {
          config,
          self',
          pkgs,
          lib,
          system,
          ...
        }:
        let
          isLinux = pkgs.stdenv.hostPlatform.isLinux;

          runtimeDeps = [ ];
          buildDeps = with pkgs; [
            pkg-config
            openssl
            typescript
          ];
          # `util-linux` provides `flock(1)` for the `ling` test harness.
          portableDevDeps = with pkgs; [
            bash-completion
            bashInteractive
            elvish
            fish
            time
            util-linux
            nodejs_24
            jq
            duckdb
            ripgrep
            sqlx-cli
            tree-sitter
            uv
            python314
            inferno
            just
            zsh
          ];
          # Packages that throw `meta.unsupported` on darwin (perf, chromium, ROCm)
          # or lack a working macOS backend (`mold` evaluates on darwin in nixpkgs,
          # but upstream removed Mach-O support, so linking fails).
          linuxOnlyDevDeps = with pkgs; [
            gdb
            perf
            chromium
            chromedriver
            rocmPackages.clr
            rocmPackages.hipcub
            rocmPackages.rocprim
            rocmPackages.rocm-device-libs
            rocmPackages.rocthrust
            mold
            stdenv.cc.cc.lib
          ];
          darwinOnlyDevDeps = with pkgs; [
            lldb
            chromedriver
          ];

          devDeps =
            portableDevDeps
            ++ lib.optionals isLinux linuxOnlyDevDeps
            ++ lib.optionals (!isLinux) darwinOnlyDevDeps;

          craneLib = (inputs.crane.mkLib pkgs).overrideToolchain pinnedToolchain;

          src = lib.cleanSourceWith {
            name = "lingrep-src";
            src = ./.;
            filter =
              path: type:
              let
                ext = lib.last (lib.splitString "." path);
                isHtml = ext == "html";
                isSgx = ext == "pattern";
                # lingrep-core compiles the checked-in NDC9 lookup table into the
                # BCCWJ reader with include_str!.
                isNdc9Data = toString path == toString ./lingrep-core/src/corpus/bccwj/data/ndc9.tsv;
                isLabelNames = toString path == toString ./lingrep-core/src/fsm/label_names.json;
                isBrowserSource = lib.hasPrefix "${toString ./lingrep-web/browser}/" (toString path);
                isWebAsset = lib.hasPrefix "${toString ./lingrep-web/assets}/" (toString path);
                isQuestionAsset = lib.hasPrefix "${toString ./lingrep-web/question-ui}/" (toString path);
                # `lingrep-web`'s `sqlx::query_as` macros require the committed
                # `.sqlx` offline cache, which `filterCargoSources` omits.
                isSqlxCache = lib.hasPrefix "${toString ./.sqlx}/" (toString path);
                isWebLabels = lib.hasPrefix "${toString ./lingrep-web/labels}/" (toString path);
                isDictionaryLicense = lib.hasPrefix "${toString ./nix/dictionary-licenses}/" (toString path);
                # `ling analyzer` embeds these hash-locked adapter runtime
                # requirements with `include_str!`.
                isAnalyzerRequirements = lib.elem (toString path) [
                  (toString ./python/spacy-adapter/requirements-ginza.txt)
                  (toString ./python/stanza-adapter/requirements-cpu.txt)
                ];
              in
              isHtml
              || isSgx
              || isNdc9Data
              || isLabelNames
              || isBrowserSource
              || isWebAsset
              || isQuestionAsset
              || isSqlxCache
              || isWebLabels
              || isDictionaryLicense
              || (toString path == toString ./scripts/install.sh)
              || isAnalyzerRequirements
              || craneLib.filterCargoSources path type;
          };

          cargoVendorDir = craneLib.vendorCargoDeps {
            inherit src;
            overrideVendorGitCheckout =
              packages: checkout:
              if lib.any (package: package.name == "sudachi") packages then
                checkout.overrideAttrs (old: {
                  postInstall = (old.postInstall or "") + ''
                    cp -R ${inputs.sudachi-rs-src}/resources "$out/resources"
                  '';
                })
              else
                checkout;
          };

          commonArgs = {
            pname = "lingrep";
            version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package.version;
            inherit src;
            inherit cargoVendorDir;
            strictDeps = true;

            nativeBuildInputs = buildDeps;
            buildInputs = runtimeDeps ++ [ pkgs.openssl ];

            je_cv_strerror_r_returns_char_with_gnu_source = "yes";
            GIT_FETCH_WITH_CLI = "true";

            # Required by `openssl-sys` in the Nix build sandbox.
            OPENSSL_DIR = "${pkgs.openssl.dev}";
            OPENSSL_LIB_DIR = "${pkgs.openssl.out}/lib";

            doCheck = false;
          };

          cargoArtifacts = craneLib.buildDepsOnly commonArgs;

          installWebResources = ''
            mkdir -p "$out/share/lingrep-web/labels"
            cp lingrep-web/labels/*.json "$out/share/lingrep-web/labels/"
            test -s "$out/share/lingrep-web/labels/soranoha-catalog.json"
            install -m644 lingrep-web/assets/THIRD-PARTY-NOTICES.md "$out/share/lingrep-web/THIRD-PARTY-NOTICES.md"
          '';

          mkLingrepPackage =
            {
              features ? "",
              cargoExtraArgs ? "",
              postInstall ? "",
            }:
            craneLib.buildPackage (
              commonArgs
              // {
                inherit cargoArtifacts;
                cargoExtraArgs = lib.concatStringsSep " " (
                  lib.filter (argument: argument != "") [
                    cargoExtraArgs
                    (lib.optionalString (features != "") "--features ${features}")
                  ]
                );
                inherit postInstall;
              }
            );

          # Pass the toolchain via `overrideToolchain` rather than `packages`:
          # `craneLib.devShell` puts its toolchain in `nativeBuildInputs`, which
          # precedes `packages` on `PATH` and would shadow a toolchain in `packages`.
          mkDevShellWith =
            {
              rustToolchain,
              packages,
              # Gate multi-gigabyte ROCm packages and exports; CI does not use
              # them, and evaluating ROCm derivations throws on darwin.
              profilingExtras ? true,
              fullSudachiDictionaries ? true,
            }:
            (craneLib.overrideToolchain rustToolchain).devShell (
              # Omit `version` because stdenv exports it to `nix print-dev-env`,
              # which fails in fish where `$version` is read-only. Omit `src` and
              # `cargoVendorDir` so Cargo resolves from the local checkout.
              (builtins.removeAttrs commonArgs [
                "version"
                "src"
                "cargoVendorDir"
              ])
              // {
                inherit packages;

                # Default dictionary path read by `--dict-path`,
                # `lingrep_core::testing::dictionary_path()`, and benchmarks.
                LINGREP_DICTIONARY_PATH = "${vibratoDictCwj}/share/vibrato/unidic-cwj-202512.dic";
                LINGREP_SUDACHI_RESOURCES = "${sudachiRs}/share/sudachi/resources";
                LINGREP_SUDACHI_DICT_CORE = "${sudachiDictCore}/share/sudachi/system_core.dic";
                LINGREP_BASH_COMPLETION_PATH = "${pkgs.bash-completion}/share/bash-completion/bash_completion";
                LINGREP_FISH_PATH = "${pkgs.fish}/bin/fish";

                # Use `mold` on Linux and default `ld64` on darwin (upstream `mold`
                # does not support Mach-O); `scripts/check-build-env.sh` checks this split.
                RUSTFLAGS = lib.optionalString isLinux "-C link-arg=-fuse-ld=mold";

                # Clear `RUSTC_WRAPPER` and enable incremental builds locally;
                # `sccache` does not cache incremental Rust compilation.
                CARGO_INCREMENTAL = "1";
                RUSTC_WRAPPER = "";

                shellHook = ''
                  if command -v sccache > /dev/null 2>&1; then
                    # sccache creates a Unix startup-notification socket beneath TMPDIR.
                    # NIMAS session TMPDIR paths can exceed the socket-path limit.
                    export TMPDIR=/tmp
                    export TMP="$TMPDIR"
                    export TEMPDIR="$TMPDIR"
                  fi
                  # Keep rust-analyzer on the source tree that matches the
                  # shell's selected toolchain.
                  export RUST_SRC_PATH=${rustToolchain}/lib/rustlib/src/rust/library
                ''
                # Interpolate Linux-only store paths inside the `isLinux` guard
                # so darwin evaluation does not force Linux derivations.
                # `je_cv_*` targets glibc `strerror_r`, and macOS SIP strips
                # `DYLD_LIBRARY_PATH` from system binaries.
                + lib.optionalString isLinux ''
                  export je_cv_strerror_r_returns_char_with_gnu_source=yes
                  export LD_LIBRARY_PATH=${
                    lib.makeLibraryPath [
                      pkgs.stdenv.cc.cc.lib
                      pkgs.zlib
                    ]
                  }''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
                ''
                + lib.optionalString (isLinux && profilingExtras) ''
                  export HIP_PATH=${pkgs.rocmPackages.clr}
                  export ROCM_PATH=${pkgs.rocmPackages.clr}
                  export HIP_DEVICE_LIB_PATH=${pkgs.rocmPackages.rocm-device-libs}/amdgcn/bitcode
                  export CPLUS_INCLUDE_PATH=${pkgs.rocmPackages.rocthrust}/include:${pkgs.rocmPackages.rocprim}/include:${pkgs.rocmPackages.hipcub}/include''${CPLUS_INCLUDE_PATH:+:$CPLUS_INCLUDE_PATH}
                '';
              }
              // lib.optionalAttrs fullSudachiDictionaries {
                LINGREP_SUDACHI_DICT_SMALL = "${sudachiDictSmall}/share/sudachi/system_small.dic";
                LINGREP_SUDACHI_DICT_FULL = "${sudachiDictFull}/share/sudachi/system_full.dic";
              }
            );

          # The full development shell includes profiling, browser and GPU tools.
          fullDevPackages =
            buildDeps
            ++ runtimeDeps
            ++ devDeps
            ++ [ pkgs.cargo-fuzz ]
            # `valgrind` is marked broken on `aarch64-darwin` in nixpkgs.
            ++ lib.optionals isLinux [ pkgs.valgrind ];
          mkDevShell =
            rustToolchain:
            mkDevShellWith {
              inherit rustToolchain;
              packages = fullDevPackages;
            };

          # `rust-toolchain.toml` is the one toolchain for development, CI,
          # release and Nix package builds; rustup reads the same file outside Nix.
          pinnedToolchain = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;

          # Minimal CI shell omitting `sqlx-cli`, profiling extras, and extra
          # Sudachi dictionaries to reduce runner disk use.
          mkCiShell =
            extra:
            mkDevShellWith {
              rustToolchain = pinnedToolchain;
              packages =
                buildDeps
                ++ runtimeDeps
                ++ (lib.filter (package: package != pkgs.sqlx-cli) portableDevDeps)
                ++ lib.optionals isLinux [ pkgs.mold ]
                ++ extra;
              profilingExtras = false;
              fullSudachiDictionaries = false;
            };

          mecabDicConverter = pkgs.rustPlatform.buildRustPackage {
            pname = "mecab-dic-converter";
            version = "0.1.0";
            src = inputs.mecab-dic-converter-src;
            patches = [
              ./nix/patches/mecab-dic-converter-vibrato-rkyv-0.7.20.patch
              ./nix/patches/mecab-dic-converter-stream-matrix.patch
            ];
            postPatch = ''
              cp ${./nix/mecab-dic-converter/Cargo.lock} Cargo.lock
            '';
            cargoLock = {
              lockFile = ./nix/mecab-dic-converter/Cargo.lock;
              outputHashes = {
                "vibrato-rkyv-0.7.20" = "sha256-UX8v17DHb9O3FS9+hdCmEvOBEq0zC/56JMBvVjrIIoI=";
              };
            };
            # zstd-sys links the system libzstd through pkg-config; newer nixpkgs
            # Rust builds no longer fall back to the vendored copy without it.
            nativeBuildInputs = [ pkgs.pkg-config ];
            buildInputs = [ pkgs.zstd ];
            buildFeatures = [ "vibrato-export" ];
            cargoTestFlags = [
              "--features"
              "vibrato-export"
            ];
          };

          buildUnidicVibratoDict =
            {
              name,
              url,
              hash,
            }:
            let
              unidicSrc = pkgs.fetchzip {
                inherit url hash;
                name = "${name}-src";
                stripRoot = false;
              };
            in
            pkgs.runCommand "vibrato-dict-${name}-202512"
              {
                passthru.unidicSource = { inherit url hash; };
                nativeBuildInputs = [
                  mecabDicConverter
                  pkgs.zstd
                ];
              }
              ''
                mkdir -p "$out/share/vibrato"
                mkdir -p "$out/share/licenses/unidic-${lib.removePrefix "unidic-" name}-202512"
                cp -R ${./nix/dictionary-licenses + "/${lib.removePrefix "unidic-" name}"}/. \
                  "$out/share/licenses/unidic-${lib.removePrefix "unidic-" name}-202512/"
                target="$out/share/vibrato/${name}-202512.dic"

                # Ship the decompressed `.dic` directly: `vibrato-rkyv` expands
                # compressed `.dic.zst` inputs into `~/.cache/vibrato-rkyv` on
                # first use instead of memory-mapping them in place.
                mecab-dic-converter build-vibrato \
                  --dictionary-root ${unidicSrc} \
                  --output built.dic.zst

                zstd -q -d -c built.dic.zst > "$target"
                rm -f built.dic.zst

                # Fail the build if the decompressed dictionary lacks the
                # `vibrato-rkyv` magic header required by the loader.
                magic=$(head -c 24 "$target")
                if [ "$magic" != "VibratoTokenizerRkyv 0.6" ]; then
                  echo "unexpected dictionary magic: $magic" >&2
                  exit 1
                fi
              '';

          # UniDic 202512 sources, converted by `buildUnidicVibratoDict`.
          unidicSources = {
            cwj = {
              url = "https://clrd.ninjal.ac.jp/unidic_archive/2512/unidic-cwj-202512.zip";
              hash = "sha256-lNvcTlhqSWoLPF104eS7r08Dw5SQYRwzTQXy6DxdfjM=";
            };
            csj = {
              url = "https://clrd.ninjal.ac.jp/unidic_archive/2512/unidic-csj-202512.zip";
              hash = "sha256-W0toSrgD8R+KLWos1XuaR3qJhiiYLXtwyd1sUvuYFAM=";
            };
            novel = {
              url = "https://clrd.ninjal.ac.jp/unidic_archive/2512/unidic-novel-v202512.zip";
              hash = "sha256-19wqA64F2CJFYaHzZTMCxOcwYoOTd6C98GHa5b/RUH8=";
            };
            qkana = {
              url = "https://clrd.ninjal.ac.jp/unidic_archive/2512/unidic-qkana-v202512.zip";
              hash = "sha256-bzlybu2NBEFCsfTjU05LIke3wxS6Lfm4HJoS8EOrv2U=";
            };
            kindai-bungo = {
              url = "https://clrd.ninjal.ac.jp/unidic_archive/2512/unidic-kindai-bungo-v202512.zip";
              hash = "sha256-92+UbTLIuatnm65S+528yK+4A3T93ZFlOQ5+1C71D0c=";
            };
            kinsei-edo = {
              url = "https://clrd.ninjal.ac.jp/unidic_archive/2512/unidic-kinsei-edo-v202512.zip";
              hash = "sha256-5mrD9DjCadBDzC01zPpY9dkz1xOQkJsiUZCBmEaYvdQ=";
            };
            kinsei-bungo = {
              url = "https://clrd.ninjal.ac.jp/unidic_archive/2512/unidic-kinsei-bungo-v202512.zip";
              hash = "sha256-0kw9488O5+61/hI5DIPmmv+tL960e1vrs+20XT8oFjU=";
            };
          };

          # SHA-256 of each `.dic.zst` attached to the `unidic-202512` release,
          # which holds the zstd-compressed output of `buildUnidicVibratoDict`.
          unidicReleaseHashes = {
            cwj = "sha256-lBmNq0SkSZzWNC9ZyfEVoY1dLCYuFCZbbOhGmHgOL0o=";
            csj = "sha256-gJoQH3Ei+uxQ3hb9uJxLkvAXdc5Tz4NtVBzO45AZSIg=";
            novel = "sha256-q53G/z3iXHuyAA/0mdL73A/S7zwampEj7EK97JhuRPo=";
            qkana = "sha256-6CyHMaWOwCebNgzXu96uCQ+xfJdKd0qMxFT1abNKqMo=";
            kindai-bungo = "sha256-5eZOpmPRo/dffFuCke0yKaclvzVZMJ/r66LUAPQyW4A=";
            kinsei-edo = "sha256-mY7G9V2SPAFwULMW5jn6lG4ecQb0y/AZJGPaVbUNzP4=";
            kinsei-bungo = "sha256-xGNfY02brVkK4a1xot4BSCVjKxylWkR0hZWcO5RBigk=";
          };

          fetchUnidicVibratoDict =
            name: hash:
            pkgs.runCommand "vibrato-dict-unidic-${name}-202512"
              {
                nativeBuildInputs = [ pkgs.zstd ];
                archive = pkgs.fetchurl {
                  urls = [
                    "https://github.com/borh/lingrep/releases/download/unidic-202512/unidic-${name}-202512.dic.zst"
                    "https://nlp.lang.osaka-u.ac.jp/lingrep/releases/download/unidic-202512/unidic-${name}-202512.dic.zst"
                  ];
                  inherit hash;
                };
              }
              ''
                mkdir -p "$out/share/vibrato"
                mkdir -p "$out/share/licenses/unidic-${name}-202512"
                cp -R ${./nix/dictionary-licenses + "/${name}"}/. \
                  "$out/share/licenses/unidic-${name}-202512/"
                zstd -q -d "$archive" -o "$out/share/vibrato/unidic-${name}-202512.dic"
              '';

          vibratoDicts = lib.mapAttrs fetchUnidicVibratoDict unidicReleaseHashes;
          vibratoDictCwj = vibratoDicts.cwj;

          vibratoDictionariesFromSource = pkgs.symlinkJoin {
            name = "vibrato-dictionaries-from-source";
            paths = lib.mapAttrsToList (
              name: source: buildUnidicVibratoDict ({ name = "unidic-${name}"; } // source)
            ) unidicSources;
          };

          vibratoDictionaries = pkgs.symlinkJoin {
            name = "vibrato-dictionaries";
            paths = lib.attrValues vibratoDicts;
            # A dictionary's BLAKE3 is part of every Vibrato analysis identity,
            # so a converter or input change that alters these bytes makes
            # every corpus prepared with that dictionary unreadable. This test
            # checks the released files and a conversion from source against
            # the same digests; run it with
            # `nix build .#vibrato-dictionaries.tests.digests` after a
            # flake.lock update. Replace a digest only together with a new
            # release and a CHANGELOG entry stating which corpora must be rebuilt.
            passthru.tests.digests =
              pkgs.runCommand "vibrato-dictionary-digests"
                {
                  nativeBuildInputs = [ pkgs.b3sum ];
                  digests = ''
                    80aeaf4225676386368932b1f632d71e05d81b4be185e0b786c360656944abbf  unidic-cwj-202512.dic
                    80c6e211be770d4e8ee0e2443584f285818e508acea84f21ea03d5eb47afe37f  unidic-csj-202512.dic
                    20ff3deb8b988e345e78af3079a61a023ceaa974151988046931c94894d66348  unidic-novel-202512.dic
                    c15e76a03d56bceec589da2ac6b93c7491b5f01bf1be8b8b5c1ae1075490f955  unidic-qkana-202512.dic
                    a12b36972086e170e428eef56b53d8eafe8b24d16628c9edf7370a87b804bb8b  unidic-kindai-bungo-202512.dic
                    9aa4a90441d4209b2b59d9eee2609be79f3307df56083c5d618afd00d458604b  unidic-kinsei-edo-202512.dic
                    8fbb017faaff3d2ab412a6d23195b51b5adf412c1742d14c8da039623bb52ea9  unidic-kinsei-bungo-202512.dic
                  '';
                  passAsFile = [ "digests" ];
                }
                ''
                  for dictionaries in ${vibratoDictionaries} ${vibratoDictionariesFromSource}; do
                    (cd "$dictionaries/share/vibrato" && b3sum --check "$digestsPath")
                  done
                  touch "$out"
                '';
          };

          sudachiRs = pkgs.runCommand "sudachi-rs-0.7.0-resources" { } ''
            mkdir -p "$out/share/sudachi/resources"
            cp -R ${inputs.sudachi-rs-src}/resources/. "$out/share/sudachi/resources/"
            test -s "$out/share/sudachi/resources/char.def"
          '';

          buildSudachiDictionary =
            {
              edition,
              hash,
            }:
            let
              archive = pkgs.fetchurl {
                url = "https://github.com/WorksApplications/SudachiDict/releases/download/v20261015/sudachi-dictionary-20261015-${edition}.zip";
                inherit hash;
              };
            in
            pkgs.runCommand "sudachidict-${edition}-20261015"
              {
                nativeBuildInputs = [ pkgs.unzip ];
              }
              ''
                unpacked="$(mktemp -d)"
                unzip -q ${archive} -d "$unpacked"
                dictionary="$(find "$unpacked" -type f -name 'system_${edition}.dic' -print -quit)"
                test -n "$dictionary"
                test "$(head -c 16 "$dictionary")" = SudachiBinaryDic
                mkdir -p "$out/share/sudachi" "$out/share/licenses/sudachidict-${edition}"
                cp "$dictionary" "$out/share/sudachi/system_${edition}.dic"
                license="$(find "$unpacked" -type f \( -iname 'LICENSE*' -o -iname 'COPYING*' \) -print -quit)"
                test -n "$license"
                cp "$license" "$out/share/licenses/sudachidict-${edition}/"
                test -s "$out/share/sudachi/system_${edition}.dic"
              '';

          sudachiDictSmall = buildSudachiDictionary {
            edition = "small";
            hash = "sha256-kRNDc63ZJoAngoG2S9kpUvrypoXI0F235yfQ+f+9CfU=";
          };
          sudachiDictCore = buildSudachiDictionary {
            edition = "core";
            hash = "sha256-XPXLfx6pQ6mI4vtdKFqaizU4hh+u+nomBMLNGMOH9QM=";
          };
          sudachiDictFull = buildSudachiDictionary {
            edition = "full";
            hash = "sha256-s4MYyiakRM1xOlo3ejUzCO84xzPGTMC+kFEiUnUWx5M=";
          };
          sudachiDictionaries = pkgs.symlinkJoin {
            name = "sudachidictionaries-20261015";
            paths = [
              sudachiDictSmall
              sudachiDictCore
              sudachiDictFull
            ];
          };
          sudachiPackagesSmoke = pkgs.runCommand "sudachi-packages-smoke" { } ''
            test -s ${sudachiRs}/share/sudachi/resources/char.def
            test -s ${sudachiDictSmall}/share/sudachi/system_small.dic
            test -s ${sudachiDictCore}/share/sudachi/system_core.dic
            test -s ${sudachiDictFull}/share/sudachi/system_full.dic
            test -s ${sudachiDictionaries}/share/sudachi/system_small.dic
            test -s ${sudachiDictionaries}/share/sudachi/system_core.dic
            test -s ${sudachiDictionaries}/share/sudachi/system_full.dic
            ! grep -q 'sudachi-dictionary-latest' ${./flake.nix}
            touch "$out"
          '';

          spacyEnglishSource = pkgs.fetchurl {
            url = "https://github.com/explosion/spacy-models/releases/download/en_core_web_sm-3.8.0/en_core_web_sm-3.8.0.tar.gz";
            hash = "sha256-FKLzG8R2r4cBmBnqjJlI+r39RzpELt1rHLpivwwsD1U=";
          };
          spacyProfilePython = pkgs.python3.withPackages (ps: [
            ps.spacy
            ps.blake3
          ]);
          spacyModelEnCoreWebSm =
            pkgs.runCommand "spacy-model-en-core-web-sm-3.8.0"
              {
                nativeBuildInputs = [ spacyProfilePython ];
                meta.license = lib.licenses.mit;
              }
              ''
                tar xf ${spacyEnglishSource}
                model="$out/share/spacy/en_core_web_sm"
                mkdir -p "$model"
                cp -r en_core_web_sm-3.8.0/en_core_web_sm/en_core_web_sm-3.8.0/. "$model/"
                cp en_core_web_sm-3.8.0/LICENSE "$model/"
                PYTHONPATH=${./python/spacy-adapter/src}:${./python/adapter-protocol/src} python -m lingrep_spacy_adapter \
                  --model-root "$model" --backend cpu --prepare \
                  --boundary-component parser --probe-text "I was speaking. They listened." \
                  --morphology-key feat.Aspect --morphology-key feat.Case \
                  --morphology-key feat.Degree --morphology-key feat.Mood \
                  --morphology-key feat.Number --morphology-key feat.Person \
                  --morphology-key feat.Poss --morphology-key feat.PronType \
                  --morphology-key feat.PunctType --morphology-key feat.Tense \
                  --morphology-key feat.VerbForm
              '';

          spacyEnglishAnalyzer = pkgs.runCommand "spacy-analyzer-en-core-web-sm" { } ''
            project="$out/lib/lingrep-spacy-adapter"
            protocol="$out/lib/adapter-protocol"
            mkdir -p "$project" "$protocol" "$out/share/lingrep"
            cp -r ${./python/adapter-protocol/src} "$protocol/src"
            cp ${./python/adapter-protocol/pyproject.toml} "$protocol/pyproject.toml"
            cp ${./LICENSE} "$protocol/LICENSE"
            cp -r ${./python/spacy-adapter/src} "$project/src"
            cp -r ${./python/spacy-adapter/bin} "$project/bin"
            cp ${./python/spacy-adapter/pyproject.toml} "$project/pyproject.toml"
            cp ${./python/spacy-adapter/uv.lock} "$project/uv.lock"
            cp ${./LICENSE} "$project/LICENSE"
            cat > "$out/share/lingrep/english.toml" <<EOF
            version = 1
            kind = "spacy"
            python = "${spacyProfilePython}/bin/python"
            entrypoint = "$project/bin/lingrep-spacy-adapter"
            model = "${spacyModelEnCoreWebSm}/share/spacy/en_core_web_sm"
            backend = "cpu"
            EOF
          '';

          spacyEnglishSmoke =
            pkgs.runCommand "spacy-model-en-core-web-sm-smoke"
              {
                nativeBuildInputs = [ spacyProfilePython ];
              }
              ''
                for project in adapter-protocol lingrep-spacy-adapter; do
                  test -e ${spacyEnglishAnalyzer}/lib/"$project"/LICENSE
                  cmp ${./LICENSE} ${spacyEnglishAnalyzer}/lib/"$project"/LICENSE
                done
                export LINGREP_SPACY_ENGLISH_MODEL=${spacyModelEnCoreWebSm}/share/spacy/en_core_web_sm
                export PYTHONPATH=${./python/spacy-adapter/src}:${./python/adapter-protocol/src}
                export PYTHONDONTWRITEBYTECODE=1
                python -m unittest discover -s ${./python/spacy-adapter/tests} -k packaged_model
                touch "$out"
              '';

          stanzaModelVersion = "1.15.0";
          stanzaResources = pkgs.fetchurl {
            url = "https://raw.githubusercontent.com/stanfordnlp/stanza-resources/bc9e4f548a8d0c4cfc1b4ec72cf8c08943fbeeb3/resources_${stanzaModelVersion}.json";
            hash = "sha256-oJ3Ug0xjHhDdWpHWjIx9MRKnzV1Dp7ZWpVdUX+sHgBs=";
          };
          stanzaProfilePython = pkgs.python314.withPackages (pythonPackages: [
            pythonPackages.blake3
          ]);
          stanzaModel =
            language: models:
            let
              files = lib.mapAttrs (
                processor:
                { package, hash }:
                pkgs.fetchurl {
                  url = "https://huggingface.co/stanfordnlp/stanza-${language}/resolve/v${stanzaModelVersion}/models/${processor}/${package}.pt";
                  inherit hash;
                }
              ) models;
              packages = lib.mapAttrs (_: model: model.package) (builtins.removeAttrs models [ "pretrain" ]);
            in
            pkgs.runCommand "stanza-model-${language}-gsd-morphology-${stanzaModelVersion}"
              {
                nativeBuildInputs = [ stanzaProfilePython ];
              }
              ''
                model="$out/share/stanza/${language}-gsd-morphology"
                mkdir -p "$model"
                cp ${stanzaResources} "$model/resources.json"
                ${lib.concatMapAttrsStringSep "\n" (
                  processor: file:
                  ''install -Dm644 ${file} "$model/${language}/${processor}/${models.${processor}.package}.pt"''
                ) files}
                PYTHONPATH=${./python/stanza-adapter/src}:${./python/adapter-protocol/src} python - "$model" ${lib.escapeShellArg language} ${lib.escapeShellArg (builtins.toJSON packages)} <<'PYTHON'
                import json
                import sys
                from pathlib import Path
                from lingrep_stanza_adapter.bundle import canonical_json, declared_model_profile

                model, language, packages = sys.argv[1:]
                profile = declared_model_profile(language=language, packages=json.loads(packages))
                (Path(model) / "lingrep-stanza-model.json").write_bytes(
                    canonical_json(profile) + b"\n"
                )
                PYTHON
              '';
          stanzaModelFrGsdMorphology = stanzaModel "fr" {
            tokenize = {
              package = "gsd_nocharlm";
              hash = "sha256-XlsY3Z+yDMzjh9S395YU9e5/aQD0Am8CoSsytuChDF0=";
            };
            mwt = {
              package = "gsd";
              hash = "sha256-7ynoUj3RZfAW5X+CnKvTcrZyYiqMGo/FHw0gLJuajyE=";
            };
            pos = {
              package = "gsd_nocharlm";
              hash = "sha256-taRQyMBaWxL0wHQ6pExJNYPjiv8gUu+2541/8dgbFN4=";
            };
            lemma = {
              package = "gsd_nocharlm";
              hash = "sha256-NJ728Dahhc4is+L6VqxVbdF9N7XNXiLA0f9xoqAY6ss=";
            };
            pretrain = {
              package = "conll17";
              hash = "sha256-yMRWwaSPujLUq4J659P+xARX9Y6tfhl3tiZ6/DdHSjw=";
            };
          };
          stanzaModelJaGsdMorphology = stanzaModel "ja" {
            tokenize = {
              package = "gsd_nocharlm";
              hash = "sha256-ppUEb35psJS9JGHZFjkPg5lds5MQT76G8qStqFKS+As=";
            };
            pos = {
              package = "gsd_nocharlm";
              hash = "sha256-4fAuz1Wp8fNMv/ETrIozv+cbFHufdbj7g8GNBXdENy0=";
            };
            lemma = {
              package = "gsd_nocharlm";
              hash = "sha256-Mj0zBuGJ/YgY/AfZqPZQPSS4hCddaqtPkAkyjzhzvx0=";
            };
            pretrain = {
              package = "conll17";
              hash = "sha256-6w/4g9jGJLU8u5DqAE3ZM+ShcAr+Hu6jlZCQpO8FWgo=";
            };
          };
          stanzaModelSmoke = pkgs.runCommand "stanza-model-fr-gsd-morphology-smoke" { } ''
            model=${stanzaModelFrGsdMorphology}/share/stanza/fr-gsd-morphology
            test -s "$model/resources.json"
            test -s "$model/lingrep-stanza-model.json"
            test -s "$model/fr/tokenize/gsd_nocharlm.pt"
            test -s "$model/fr/mwt/gsd.pt"
            test -s "$model/fr/pos/gsd_nocharlm.pt"
            test -s "$model/fr/lemma/gsd_nocharlm.pt"
            test -s "$model/fr/pretrain/conll17.pt"
            touch "$out"
          '';

          lingrepApp = {
            type = "app";
            program = lib.getExe self'.packages.lingrep;
          };
          lingrepWebApp = {
            type = "app";
            program = lib.getExe self'.packages.lingrep-web;
          };
          spacyAdapterCheck = pkgs.writeShellApplication {
            name = "check-spacy-adapter";
            runtimeInputs = [
              pkgs.python314
              pkgs.uv
            ];
            text = ''
              export LINGREP_REPO_ROOT=${./.}
              exec ${pkgs.bash}/bin/bash ${./scripts/check-spacy-adapter.sh} static
            '';
          };
          stanzaAdapterCheck = pkgs.writeShellApplication {
            name = "check-stanza-adapter";
            runtimeInputs = [
              pkgs.python314
              pkgs.uv
            ];
            text = ''
              export LINGREP_REPO_ROOT=${./.}
              exec ${pkgs.bash}/bin/bash ${./scripts/check-stanza-adapter.sh} static
            '';
          };
        in
        {
          _module.args.pkgs = import inputs.nixpkgs {
            inherit system;
            overlays = [ (import inputs.rust-overlay) ];
          };

          apps = {
            default = lingrepApp;
            lingrep = lingrepApp;
            ling = lingrepApp;
            lingrep-web = lingrepWebApp;
            dependency-audit = {
              type = "app";
              program = lib.getExe (
                pkgs.writeShellApplication {
                  name = "lingrep-dependency-audit";
                  runtimeInputs = [
                    pinnedToolchain
                    pkgs.cargo-deny
                  ];
                  text = ''
                    export RUSTC_WRAPPER="" RUSTC_WORKSPACE_WRAPPER=""
                    exec cargo deny --locked check advisories sources
                  '';
                }
              );
            };
            check-spacy-adapter = {
              type = "app";
              program = lib.getExe spacyAdapterCheck;
            };
            check-stanza-adapter = {
              type = "app";
              program = lib.getExe stanzaAdapterCheck;
            };
          }
          // lib.optionalAttrs (!isLinux) {
            darwin-release = {
              type = "app";
              program = lib.getExe (
                pkgs.writeShellApplication {
                  name = "lingrep-darwin-release";
                  runtimeInputs = [
                    pinnedToolchain
                    pkgs.typescript
                    pkgs.cmake
                    pkgs.git
                    pkgs.pkg-config
                    pkgs.python314
                  ];
                  text = ''
                    cd "$(git rev-parse --show-toplevel)"
                    unset DEVELOPER_DIR SDKROOT
                    unset NIX_CFLAGS_COMPILE NIX_CFLAGS_COMPILE_FOR_BUILD NIX_LDFLAGS NIX_LDFLAGS_FOR_BUILD
                    unset CPATH LIBRARY_PATH PKG_CONFIG_PATH RUSTFLAGS CARGO_ENCODED_RUSTFLAGS RUSTC_WRAPPER CARGO_INCREMENTAL
                    export CC=/usr/bin/clang CXX=/usr/bin/clang++
                    export CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER=/usr/bin/clang
                    export SDKROOT
                    SDKROOT="$(/usr/bin/xcrun --show-sdk-path)"
                    export MACOSX_DEPLOYMENT_TARGET=14.0
                    export CARGO_TARGET_DIR="$PWD/target/native-darwin"
                    export CARGO_PROFILE_RELEASE_STRIP=symbols

                    target=aarch64-apple-darwin
                    cargo build --release --locked --target "$target" -p lingrep --bin ling
                    profile_dir="$CARGO_TARGET_DIR/$target/release"
                    scripts/check-release-linkage.sh "$profile_dir/ling"
                    PROFILE_DIR="$profile_dir" DIST_DIR="$PWD/target/darwin-package" \
                      scripts/package-release.sh "$target"
                  '';
                }
              );
            };
          };

          formatter = pkgs.nixfmt;

          # Merge Linux-only attributes with `lib.optionalAttrs` rather than
          # `lib.mkIf`, which leaves flake-parts attributes declared but
          # undefined on darwin.
          packages = {
            default = self'.packages.lingrep;

            # Install only the `ling` CLI; other workspace binaries are internal development targets.
            lingrep =
              (mkLingrepPackage {
                cargoExtraArgs = "--package lingrep";
                postInstall = ''
                  mkdir -p \
                    "$out/share/bash-completion/completions" \
                    "$out/share/zsh/site-functions" \
                    "$out/share/fish/vendor_completions.d"
                  "$out/bin/ling" completions bash > "$out/share/bash-completion/completions/ling"
                  "$out/bin/ling" completions zsh > "$out/share/zsh/site-functions/_ling"
                  "$out/bin/ling" completions fish > "$out/share/fish/vendor_completions.d/ling.fish"
                  test -s "$out/share/bash-completion/completions/ling"
                  test -s "$out/share/zsh/site-functions/_ling"
                  test -s "$out/share/fish/vendor_completions.d/ling.fish"
                  man_stage="$(mktemp -d)/pages"
                  "$out/bin/ling" manpages --output "$man_stage" > /dev/null
                  mkdir -p "$out/share/man/man1"
                  cp "$man_stage"/*.1 "$out/share/man/man1/"
                  test -s "$out/share/man/man1/ling.1"
                  test -s "$out/share/man/man1/ling-matches.1"
                  test -s "$out/share/man/man1/ling-corpus-build.1"
                  test -s "$out/share/man/man1/ling-serve.1"
                ''
                + installWebResources;
              }).overrideAttrs
                (old: {
                  meta = (old.meta or { }) // {
                    mainProgram = "ling";
                  };
                });

            lingrep-web =
              (mkLingrepPackage {
                cargoExtraArgs = "--package lingrep-web";
                postInstall = installWebResources + ''
                  ln -s ${self'.packages.lingrep}/bin/ling "$out/bin/ling"
                '';
              }).overrideAttrs
                (old: {
                  meta = (old.meta or { }) // {
                    mainProgram = "lingrep-web";
                  };
                });

            mecab-dic-converter = mecabDicConverter;
            vibrato-dict-cwj = vibratoDicts.cwj;
            vibrato-dict-csj = vibratoDicts.csj;
            vibrato-dict-novel = vibratoDicts.novel;
            vibrato-dict-qkana = vibratoDicts.qkana;
            vibrato-dict-kindai-bungo = vibratoDicts.kindai-bungo;
            vibrato-dict-kinsei-edo = vibratoDicts.kinsei-edo;
            vibrato-dict-kinsei-bungo = vibratoDicts.kinsei-bungo;
            vibrato-dictionaries = vibratoDictionaries;
            vibrato-dictionaries-from-source = vibratoDictionariesFromSource;
            sudachi-rs = sudachiRs;
            sudachidict-small = sudachiDictSmall;
            sudachidict-core = sudachiDictCore;
            sudachidict-full = sudachiDictFull;
            sudachidictionaries = sudachiDictionaries;
            spacy-analyzer-en-core-web-sm = spacyEnglishAnalyzer;
            spacy-model-en-core-web-sm = spacyModelEnCoreWebSm;
            stanza-model-fr-gsd-morphology = stanzaModelFrGsdMorphology;
            stanza-model-ja-gsd-morphology = stanzaModelJaGsdMorphology;
          }
          // lib.optionalAttrs isLinux {
            anneal-verify = import ./nix/anneal.nix {
              inherit pkgs;
              inherit (inputs) anneal;
            };
          };

          devShells = {
            default = mkDevShell pinnedToolchain;

            # The full shell plus the packaged `ling` and `lingrep-web`, built
            # from the git-tracked source as it stood when the shell was entered.
            # Kept out of `default` so direnv does not rebuild the workspace on
            # every source change.
            packaged = mkDevShellWith {
              rustToolchain = pinnedToolchain;
              packages = fullDevPackages ++ [
                self'.packages.lingrep
                self'.packages.lingrep-web
              ];
            };

            ci = mkCiShell [ ];
            ci-browser = mkCiShell ([ pkgs.chromedriver ] ++ lib.optionals isLinux [ pkgs.chromium ]);

            nightly = mkDevShell (
              pkgs.rust-bin.nightly.latest.default.override { extensions = [ "rust-src" ]; }
            );
            stable = mkDevShell (pkgs.rust-bin.stable.latest.default.override { extensions = [ "rust-src" ]; });
          }
          // lib.optionalAttrs (system == "x86_64-linux") {
            verification = import ./nix/verification.nix { inherit pkgs buildDeps; };
          };

          # Merged for the same reason `packages` is: the two Linux-only checks
          # must be absent on darwin, not present-and-undefined.
          checks = {
            clippy = craneLib.cargoClippy (
              commonArgs
              // {
                inherit cargoArtifacts;
                # `hegeltest-c` invokes Cargo metadata from its build script and cannot
                # resolve its nested dependency graph from Crane's vendor directory.
                # CI retains `cargo clippy --all-targets`; this flake check covers the
                # production library and binaries in the sandbox.
                cargoClippyExtraArgs = "--lib --bins -- -D warnings";
                doCheck = false;
              }
            );

            mecab-dic-converter = mecabDicConverter;
            sudachi-packages = sudachiPackagesSmoke;
            spacy-model-en-core-web-sm = spacyEnglishSmoke;
            stanza-model-fr-gsd-morphology = stanzaModelSmoke;
          }
          // lib.optionalAttrs isLinux {
            # NixOS module smoke test. Building the driver works in any Linux
            # sandbox, while booting the VM requires KVM (`nix build
            # .#checks.x86_64-linux.lingrep-web-nixos-smoke.driver &&
            # ./result/bin/nixos-test-driver`). Gated with `isLinux` because
            # `nixosTest` evaluates on darwin and `meta.platforms` in `test.nix`
            # does not exclude it from `nix flake check`.
            lingrep-web-nixos-smoke = import ./nix/modules/lingrep-web/test.nix {
              inherit pkgs;
              package = self'.packages.lingrep-web;
              ling = self'.packages.lingrep;
              dictionary = vibratoDictCwj;
            };

            # Pure-evaluation corpus symlink naming check; runs under
            # `nix flake check --no-build` without KVM.
            lingrep-web-corpus-link-naming = import ./nix/modules/lingrep-web/link-naming-test.nix {
              inherit pkgs;
              package = self'.packages.lingrep-web;
            };
          };
        };
    };
}
