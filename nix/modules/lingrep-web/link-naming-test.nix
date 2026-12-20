# Pure-evaluation check for corpus symlink naming in the generated `ExecStart`.
#
# `nix/modules/lingrep-web/test.nix` requires KVM to boot the VM, so CI builds
# only its driver; this check evaluates the module and verifies the corpus
# arguments directly. `lingrep-web` infers a source's format from its path
# extension (`lingrep_core::corpus::resolve_input_format`), so a StateDirectory
# symlink must preserve the source extension instead of using the attrset key
# alone.

{ pkgs, package, ... }:

let
  lib = pkgs.lib;

  system = pkgs.nixos (
    { ... }:
    {
      imports = [
        ./options.nix
        ./nixos.nix
      ];

      # Minimal NixOS config required for module evaluation without building or booting.
      boot.loader.grub.enable = false;
      fileSystems."/" = {
        device = "/dev/null";
        fsType = "ext4";
      };
      system.stateVersion = lib.trivial.release;

      services.lingrep-web = {
        enable = true;
        package = package;
        dictionary = "/etc/lingrep-web/dummy.dic";
        corpora = {
          default = {
            path = "/srv/corpora/papers-corpus.jsonl";
          };
          notes = {
            path = "/srv/corpora/notes";
          };
          bccwj = {
            path = "/srv/corpora/bccwj.g1.a1.deadbeef.locally-executed.lingcorpus";
          };
        };
        patterns.catalogs = [ ];
      };
    }
  );

  # `lib.escapeShellArgs` single-quotes `--corpus NAME=PATH` tokens (because of `=`)
  # but leaves `--input PATH` unquoted; strip single quotes to match paths uniformly.
  execStart = lib.replaceStrings [ "'" ] [ "" ] (
    toString system.config.systemd.services.lingrep-web.serviceConfig.ExecStart
  );

  expectations = [
    {
      name = "source with extension preserves its extension in the StateDirectory symlink";
      needle = "--input /var/lib/lingrep-web/corpora/default.jsonl";
    }
    {
      name = "extensionless source is linked under the attrset key";
      needle = "--corpus notes=/var/lib/lingrep-web/corpora/notes";
    }
    {
      name = "prepared artifact preserves its .lingcorpus extension in the StateDirectory symlink";
      needle = "--corpus bccwj=/var/lib/lingrep-web/corpora/bccwj.lingcorpus";
    }
  ];

  failures = lib.filter (expectation: !(lib.hasInfix expectation.needle execStart)) expectations;
in
assert
  failures == [ ]
  || throw ''
    lingrep-web ExecStart does not carry the expected corpus links.

    Missing:
    ${lib.concatMapStringsSep "\n" (
      expectation: "  - ${expectation.name}\n      expected to find: ${expectation.needle}"
    ) failures}

    ExecStart was:
    ${execStart}
  '';
pkgs.runCommand "lingrep-web-corpus-link-naming" { } ''
  touch "$out"
''
