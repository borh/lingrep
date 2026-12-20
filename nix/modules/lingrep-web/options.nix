# Option declarations for `services.lingrep-web`. Service configuration and
# activation live in `nixos.nix`.

{ lib, ... }:

{
  options.services.lingrep-web = {
    enable = lib.mkEnableOption "lingrep-web pattern-matching web interface";

    package = lib.mkOption {
      type = lib.types.package;
      description = ''
        Package providing the `lingrep-web` binary. The flake's
        `packages.<system>.lingrep-web` is the supported choice; pass it as
        `inputs.lingrep.packages.<nix system>.lingrep-web` (where the
        system string comes from `pkgs.stdenv.hostPlatform.system`) in
        `configuration.nix`.
      '';
    };

    user = lib.mkOption {
      type = lib.types.str;
      default = "lingrep-web";
      description = "System user that runs the lingrep-web process.";
    };

    group = lib.mkOption {
      type = lib.types.str;
      default = "lingrep-web";
      description = "System group for the lingrep-web process.";
    };

    dictionary = lib.mkOption {
      type = lib.types.path;
      description = ''
        Path to the Vibrato dictionary (`*.dic.zst` or `*.dic`). The flake's
        `vibrato-dict-cwj` (and other `vibrato-dict-*` outputs) provide
        uncompressed dictionaries; pass the result of `nix build
        .#vibrato-dict-cwj --no-link --print-out-paths` joined with
        `/share/vibrato/unidic-cwj-202512.dic`.
      '';
    };

    corpora = lib.mkOption {
      type = lib.types.attrsOf (
        lib.types.submodule {
          options = {
            path = lib.mkOption {
              type = lib.types.path;
              description = ''
                Filesystem path to the corpus: either a source file or
                directory that `lingrep-web` reads and prepares, or a prepared
                V1 artifact directory containing `manifest.json`
                (`lingrep_corpus::is_prepared_artifact` distinguishes them
                structurally).

                A prepared artifact records the reader that built it, is read
                in place, and is neither modified nor deleted. Prepared
                artifacts are the supported route for formats without a
                `lingrep-web` reader, such as BCCWJ (whose C-XML reader is in
                `ling`). Passing a BCCWJ distribution root is rejected at
                startup; prepare it first with
                `ling corpus build --input-format bccwj <root>` and point
                `path` to the resulting `*.lingcorpus` directory.

                Write this value as a Nix string rather than a path literal;
                an unquoted `/data/...` path copies the corpus into the Nix
                store.
              '';
            };
            format = lib.mkOption {
              type = lib.types.nullOr (
                lib.types.enum [
                  "plain"
                  "jsonl"
                  "markdown"
                ]
              );
              default = null;
              description = ''
                Override the inferred corpus format. Valid only on the
                `default` corpus when no other corpus is declared: the module
                forwards this option as `--input-format`, a single global
                override that `lingrep-web` rejects when multiple corpora are
                configured. Setting `format` on a non-default entry fails
                module evaluation; omit `format` so `lingrep-web` infers each
                corpus format from its path.

                The enum omits `bccwj` because `lingrep-web` rejects
                `--input-format bccwj`; serve a BCCWJ corpus as a prepared
                artifact instead (see `path`).

                Because reader configuration affects artifact identity,
                `lingrep-web` rejects `--input-format` on a prepared artifact
                at startup. `nixos.nix` checks for a `.lingcorpus` suffix at
                evaluation time.
              '';
            };
          };
        }
      );
      description = ''
        Declared corpora, keyed by `[A-Za-z0-9_-]{1,64}` name. The optional
        entry named `default` becomes the `--input` corpus and the others
        become repeated `--corpus NAME=PATH`; at least one entry is
        required, but a server with only named corpora is valid because
        `--input` is optional in lingrep-web. The reserved `default` key is an
        operator-side convention; lingrep-web rejects `--corpus default=PATH`
        while still serving `k=default` in permalinks.
      '';
      example = lib.literalExpression ''
        {
          default = { path = "/var/lib/lingrep-web/corpora/main.jsonl"; };
          sci = { path = "/var/lib/lingrep-web/corpora/science/"; format = "markdown"; };
        }
      '';
    };

    countTables = lib.mkOption {
      type = lib.types.listOf lib.types.path;
      default = [ ];
      example = [ "/var/lib/lingrep-tables/main-collexeme.lingtable" ];
      description = ''
        Count tables written by `ling summarize --write-table`, each passed
        as `--count-table`. A non-empty list adds the Frequencies view.
        Each table must have been written over a prepared `.lingcorpus`
        artifact declared in `corpora` and a catalog with the same source in
        `patterns.catalogs`. Its matcher revision must match this package;
        use `ling` from the same release. A mismatch stops startup with an
        error naming the table.
      '';
    };

    readingSidecars = lib.mkOption {
      type = lib.types.listOf lib.types.path;
      default = [ ];
      example = [ "/var/lib/lingrep-tables/papers.reading" ];
      description = ''
        Reading sidecars written by `ling corpus render`, each passed as
        `--reading-sidecar`. Each sidecar enables rendered Markdown display
        for the prepared Markdown `.lingcorpus` artifact in `corpora` from
        which it was rendered; a corpus without a sidecar uses the sentence
        reader. A sidecar that matches no declared artifact, or was written
        by another renderer revision, stops startup with an error naming the
        sidecar.
      '';
    };

    metadataLabels = lib.mkOption {
      type = lib.types.listOf lib.types.path;
      default = [ ];
      example = lib.literalExpression ''
        [ "''${pkgs.lingrep-web}/share/lingrep-web/labels/soranoha-catalog.json" ]
      '';
      description = ''
        Display-label files for document-metadata keys, each passed as
        `--metadata-labels`. The Frequencies view names its conditions by
        these labels in English and Japanese; clauses, commands and
        addresses keep the keys. The `lingrep-web` package installs the
        Soranoha catalog labels as
        `share/lingrep-web/labels/soranoha-catalog.json`. A file that is
        not a valid label file stops the unit at startup with an error
        naming it.
      '';
    };

    patterns = {
      catalogs = lib.mkOption {
        type = lib.types.listOf (lib.types.either lib.types.path lib.types.package);
        default = [ ];
        example = lib.literalExpression ''
          [ (inputs.lingrep.outPath + "/patterns") ]
        '';
        description = ''
          Pattern catalogs. Each entry must be a directory containing
          `*.lx` files (recursively). The module symlinks them under
          `<stateDirectory>/patterns/<name>/` and passes that root as
          `--pattern-root`, so the catalog list is also the discoverable
          catalog list inside the UI.
        '';
      };

      editorSeed = lib.mkOption {
        type = lib.types.str;
        default = "";
        example = "patterns/patterns/discourse/sentence-final.lx";
        description = ''
          Path to the editor seed file, forwarded verbatim as `--patterns`
          and resolved against the unit's working directory
          (`/var/lib/lingrep-web`), not against `--pattern-root`.

          The assembled root is `<state>/patterns/`, and the activation
          script puts each catalog under its own basename inside it, so a
          catalog whose directory is itself named `patterns` is reached at
          `patterns/patterns/<file>.lx`. The doubled component is real.

          Empty (the default) means "no `--patterns` argument"; lingrep-web then
          uses its built-in default (`patterns/discourse/sentence-final.lx`, also
          working-directory-relative), which resolves inside the assembled
          root only by coincidence of naming and otherwise produces an
          "empty editor" warning at startup. Set this explicitly.
        '';
      };
    };

    markdown = {
      includeSections = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ ];
        description =
          ""
          + "Comma-separated list of section labels to admit (`--md-include-sections`). "
          + "When empty (the default), the module omits the flag to admit every label "
          + "because `lingrep-web` rejects an empty `--md-include-sections` value.";
      };
      excludeSections = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ "references" ];
        description = "Comma-separated list of section labels to exclude (`--md-exclude-sections`).";
      };
      selfLabels = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ "title" ];
        description = "Heading classes that label only their own heading (`--md-self-labels`).";
      };
    };

    settings = {
      host = lib.mkOption {
        type = lib.types.str;
        default = "127.0.0.1";
        description = ''
          Address to bind (`--host`). Defaults to loopback (`127.0.0.1`).
          `lingrep-web` binds any configured address, but deploying on
          loopback behind a reverse proxy keeps TLS and access control outside
          `lingrep-web`.
        '';
      };
      port = lib.mkOption {
        type = lib.types.port;
        default = 3000;
        description = "TCP port to bind (`--port`).";
      };
      basePath = lib.mkOption {
        type = lib.types.str;
        default = "/";
        example = "/research/lingrep-web";
        description = ''
          Absolute path prefix at which lingrep-web serves its routes
          (`--base-path`). The root default serves directly at `/`; a nested
          prefix lets a reverse proxy preserve a public subpath. lingrep-web
          validates that the value is an unambiguous path.
        '';
      };
      openFirewall = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = ''
          Open `settings.port` in the system firewall. Off by default because
          the recommended deployment is "loopback + reverse proxy on the same
          host"; enabling this is appropriate when the operator runs lingrep-web
          directly on a routable interface.
        '';
      };
      maxKwicLinesPerPattern = lib.mkOption {
        type = lib.types.ints.positive;
        default = 1000;
        description = "Maximum KWIC lines retained per pattern (`--max-kwic-lines-per-pattern`).";
      };
      maxActiveSessions = lib.mkOption {
        type = lib.types.ints.positive;
        default = 256;
        description = "Maximum number of Analysis tools page sessions retained at once (`--max-active-sessions`).";
      };
      resultStorageMiB = lib.mkOption {
        type = lib.types.ints.between 1 4294967295;
        default = 2048;
        description = "Shared disk budget in MiB for temporary result and sort indexes (`--result-storage-mib`).";
      };
      maxRecordBytes = lib.mkOption {
        type = lib.types.ints.positive;
        default = 1024 * 1024;
        defaultText = lib.literalExpression "1024 * 1024";
        description = ''
          Maximum bytes accepted for one physical input record
          (`--max-record-bytes`). The default mirrors
          `lingrep_core::execution::DEFAULT_MAX_INPUT_RECORD_BYTES` (1 MiB); raise
          it when reading Markdown or JSONL documents that exceed the default.
        '';
      };
    };

    environment = lib.mkOption {
      type = lib.types.attrsOf lib.types.str;
      default = {
        RUST_LOG = "info";
      };
      description = "Extra environment variables for the lingrep-web process.";
    };
  };
}
