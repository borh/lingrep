# NixOS module for the lingrep-web systemd service.
#
# Runs lingrep-web with `ProtectSystem=strict` and `ReadOnlyPaths=` for inputs,
# staging pattern catalogs and corpus symlinks under `/var/lib/lingrep-web`.
# Binds loopback by default; pair with a local reverse proxy (`services.caddy`
# or `services.nginx`) for TLS and access control.

{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.services.lingrep-web;

  # Reject basenames containing '/' at evaluation time before activation creates symlinks.
  catalogEntries = lib.imap1 (
    index: catalog:
    let
      srcPath = toString catalog;
      base = baseNameOf srcPath;
    in
    if lib.hasInfix "/" base then
      throw "services.lingrep-web.patterns.catalogs[${toString index}] = ${srcPath} \
            \u2014 basename contains '/', rejecting ambiguous symlink target"
    else
      {
        inherit base;
        src = srcPath;
      }
  ) cfg.patterns.catalogs;

  catalogBasenames = map (entry: entry.base) catalogEntries;
  duplicateBasenames = lib.filter (
    name: lib.length (lib.filter (n: n == name) catalogBasenames) > 1
  ) (lib.unique catalogBasenames);

  # Evaluation cannot stat paths outside the Nix store, so this checks only the
  # canonical `.lingcorpus` suffix (`lingrep_corpus::canonical_artifact_path`);
  # `lingrep-web` rejects renamed artifacts with `--input-format` at startup.
  isCanonicalArtifact = entry: lib.hasSuffix ".lingcorpus" (toString entry.path);

  artifactsWithFormat = lib.filterAttrs (
    _: entry: isCanonicalArtifact entry && entry.format != null
  ) cfg.corpora;

  hasDefaultCorpus = cfg.corpora ? "default";
  defaultEntry = cfg.corpora.default or null;
  otherEntries = lib.filterAttrs (n: _: n != "default") cfg.corpora;

  nonDefaultFormatViolations = lib.filterAttrs (_: entry: entry.format != null) otherEntries;

  # Preserve the source filename extension on the StateDirectory symlink because
  # `lingrep_core::corpus::resolve_input_format` infers the reader from the path
  # extension (extensionless paths resolve to Markdown).
  corpusSuffix =
    entry:
    let
      parts = lib.splitString "." (baseNameOf (toString entry.path));
    in
    if lib.length parts > 1 then ".${lib.last parts}" else "";

  corpusStatePath = name: entry: "/var/lib/lingrep-web/corpora/${name}${corpusSuffix entry}";

  # Each branch must return a flat list of strings because `lib.escapeShellArgs`
  # folds nested lists (such as `lib.optional cond [ ... ]`) into one argv token.
  corpusArgs =
    (
      if hasDefaultCorpus then
        [
          "--input"
          (corpusStatePath "default" defaultEntry)
        ]
      else
        [ ]
    )
    ++ (
      if hasDefaultCorpus && defaultEntry.format != null then
        [
          "--input-format"
          defaultEntry.format
        ]
      else
        [ ]
    )
    ++ lib.concatLists (
      lib.mapAttrsToList (name: entry: [
        "--corpus"
        "${name}=${corpusStatePath name entry}"
      ]) otherEntries
    );

  # `lingrep-web` rejects an empty `--md-include-sections` value; omit the flag
  # when `includeSections` is empty to admit all labels (`--md-exclude-sections`
  # and `--md-self-labels` accept empty values).
  mdIncludeArgs =
    if cfg.markdown.includeSections != [ ] then
      [
        "--md-include-sections"
        (lib.concatStringsSep "," cfg.markdown.includeSections)
      ]
    else
      [ ];

  baseArgs = [
    "--dict-path"
    (toString cfg.dictionary)
    "--host"
    cfg.settings.host
    "--port"
    (toString cfg.settings.port)
    "--base-path"
    cfg.settings.basePath
    "--pattern-root"
    "/var/lib/lingrep-web/patterns"
    "--max-kwic-lines-per-pattern"
    (toString cfg.settings.maxKwicLinesPerPattern)
    "--max-active-sessions"
    (toString cfg.settings.maxActiveSessions)
    "--result-storage-mib"
    (toString cfg.settings.resultStorageMiB)
    "--max-record-bytes"
    (toString cfg.settings.maxRecordBytes)
    "--md-exclude-sections"
    (lib.concatStringsSep "," cfg.markdown.excludeSections)
    "--md-self-labels"
    (lib.concatStringsSep "," cfg.markdown.selfLabels)
  ]
  ++ mdIncludeArgs;

  countTableArgs = lib.concatMap (table: [
    "--count-table"
    (toString table)
  ]) cfg.countTables;

  readingSidecarArgs = lib.concatMap (sidecar: [
    "--reading-sidecar"
    (toString sidecar)
  ]) cfg.readingSidecars;

  metadataLabelArgs = lib.concatMap (file: [
    "--metadata-labels"
    (toString file)
  ]) cfg.metadataLabels;

  # Omit `--patterns` when `editorSeed` is empty so `lingrep-web` uses its
  # built-in fallback; resolving a catalog file at evaluation time would force
  # building the catalog.
  seedArgs =
    if cfg.patterns.editorSeed != "" then
      [
        "--patterns"
        cfg.patterns.editorSeed
      ]
    else
      [ ];
in
{
  imports = [ ./options.nix ];

  config = lib.mkIf cfg.enable {

    assertions = [
      {
        assertion = lib.all (t: builtins.isString t) (
          baseArgs ++ seedArgs ++ corpusArgs ++ countTableArgs ++ readingSidecarArgs ++ metadataLabelArgs
        );
        message =
          "services.lingrep-web: ExecStart argument lists contain nested "
          + "lists; every element must be a single shell token. Use "
          + "`if cond then [ … ] else [ ]`, not `lib.optional cond [ … ]` "
          + "(which wraps its value in a list).";
      }
      {
        assertion = lib.length (lib.attrNames cfg.corpora) >= 1;
        message = "services.lingrep-web.corpora must declare at least one corpus.";
      }
      {
        assertion = duplicateBasenames == [ ];
        message = "services.lingrep-web.patterns.catalogs has duplicate basename(s): \
                  \  ${lib.concatStringsSep ", " duplicateBasenames}. \
                  \  Rename the package or path so the basenames are unique.";
      }
      {
        assertion = nonDefaultFormatViolations == { };
        message = "services.lingrep-web.corpora: `format` applies only to the \
                  \ `default` corpus (forwarded as `--input-format`, a global \
                  \ override). Drop `format` from non-default entries: \
                  \  ${lib.concatStringsSep ", " (lib.attrNames nonDefaultFormatViolations)}.";
      }
      {
        assertion = artifactsWithFormat == { };
        message = "services.lingrep-web.corpora: `format` does not apply to a \
                  \ prepared `.lingcorpus` artifact. An artifact records the \
                  \ reader that built it, so lingrep-web rejects `--input-format` \
                  \ for it at startup. Drop `format` from: \
                  \  ${lib.concatStringsSep ", " (lib.attrNames artifactsWithFormat)}.";
      }
      {
        assertion =
          (lib.length (lib.attrNames cfg.corpora) <= 1)
          || (lib.all (c: c.format == null) (lib.attrValues cfg.corpora));
        message = "services.lingrep-web.corpora: `default.format` forwards as a \
                  \ single global `--input-format` override, which lingrep-web \
                  \ rejects when multiple corpora are declared. Drop `format` \
                  \ from `default` so lingrep-web infers each corpus format from \
                  \ its path.";
      }
    ];

    users.users = lib.mkIf (cfg.user == "lingrep-web") {
      lingrep-web = {
        isSystemUser = true;
        group = cfg.group;
        home = "/var/lib/lingrep-web";
      };
    };

    users.groups = lib.mkIf (cfg.group == "lingrep-web") { lingrep-web = { }; };

    systemd.services.lingrep-web = {
      description = "lingrep-web pattern-matching web interface";
      wantedBy = [ "multi-user.target" ];
      after = [ "network.target" ];

      serviceConfig = {
        ExecStart = lib.escapeShellArgs (
          [ (lib.getExe cfg.package) ]
          ++ baseArgs
          ++ seedArgs
          ++ corpusArgs
          ++ countTableArgs
          ++ readingSidecarArgs
          ++ metadataLabelArgs
        );
        User = cfg.user;
        Group = cfg.group;

        StateDirectory = "lingrep-web";
        StateDirectoryMode = "0750";
        WorkingDirectory = "/var/lib/lingrep-web";

        ProtectSystem = "strict";
        ProtectHome = true;
        PrivateTmp = true;
        PrivateDevices = true;
        NoNewPrivileges = true;
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectControlGroups = true;
        ProtectHostname = true;
        ProtectClock = true;
        RestrictNamespaces = true;
        LockPersonality = true;
        SystemCallArchitectures = "native";

        ReadOnlyPaths = [
          cfg.dictionary
        ]
        ++ lib.mapAttrsToList (_: entry: entry.path) cfg.corpora
        ++ map toString cfg.countTables
        ++ map toString cfg.readingSidecars
        ++ map toString cfg.metadataLabels;

        Restart = "on-failure";
        RestartSec = "5s";

        Environment = lib.mapAttrsToList (n: v: "${n}=${v}") cfg.environment;
      };
    };

    # Stage catalogs and corpora in an activation script rather than a store
    # derivation because operator sources can reside outside the Nix store.
    # Catalog directories are real directories of file symlinks because
    # `lingrep-web`'s discovery walk does not follow directory symlinks; corpus
    # entries are symlinks because `lingrep-web` writes prepared artifacts beside
    # the uncanonicalized input path, which must be writable under
    # `ProtectSystem=strict`.
    system.activationScripts.lingrep-web-patterns = {
      text = ''
        set -e
        mkdir -p /var/lib/lingrep-web/patterns
        ${lib.concatMapStringsSep "\n" (entry: ''
          rm -rf /var/lib/lingrep-web/patterns/${entry.base}
          mkdir -p /var/lib/lingrep-web/patterns/${entry.base}
          (
            cd ${entry.src}
            find . \( -type f -o -type l \) -name '*.lx' -print0 |
            while IFS= read -r -d ''' rel; do
              dest="/var/lib/lingrep-web/patterns/${entry.base}/$rel"
              mkdir -p "$(dirname "$dest")"
              ln -sf "$(pwd)/$rel" "$dest"
            done
          )
        '') catalogEntries}
        mkdir -p /var/lib/lingrep-web/corpora
        # The activation runs as root; the unit's user must create the
        # content-addressed artifact beside its corpus symlink.
        chown ${cfg.user}:${cfg.group} /var/lib/lingrep-web/corpora
        ${lib.concatStringsSep "\n" (
          lib.mapAttrsToList (name: entry: ''
            ln -sfn ${entry.path} ${corpusStatePath name entry}
          '') cfg.corpora
        )}
      '';
    };

    networking.firewall.allowedTCPPorts = lib.mkIf cfg.settings.openFirewall [ cfg.settings.port ];
  };
}
