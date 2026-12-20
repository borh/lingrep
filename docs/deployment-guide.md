# lingrep-web deployment guide

Deploy the NixOS service or run `ling serve` from a release archive. Both
use the same server options. Run `ling serve --help-all` for the flags.

## Bind loopback behind a reverse proxy

Bind to loopback. Configure TLS, authentication, and rate limiting at
the reverse proxy. Anyone who can reach the server directly can read
every declared corpus, browse every catalog, and start runs.

## Minimal NixOS configuration

```nix
{ inputs, pkgs, ... }:

let
  lingrepPkgs = inputs.lingrep.packages.${pkgs.stdenv.hostPlatform.system};
in
{
  imports = [ inputs.lingrep.nixosModules.lingrep-web ];

  services.lingrep-web = {
    enable = true;
    package = lingrepPkgs.lingrep-web;
    dictionary = "${lingrepPkgs.vibrato-dict-cwj}/share/vibrato/unidic-cwj-202512.dic";
    corpora.default = {
      path = "/srv/corpora/main.jsonl";
    };
    patterns.catalogs = [
      (inputs.lingrep.outPath + "/patterns")
    ];
  };
}
```

Use Nix strings for corpus paths. Nix path literals copy input into the Nix
store. The unit runs as `lingrep-web`, mounts configured inputs read-only,
and links corpora and catalogs under `/var/lib/lingrep-web/`. The default
listener is `127.0.0.1:3000`.

On SIGTERM or SIGINT, the server stops accepting connections and gives
in-flight requests and progress streams up to 10 seconds. It then allows
up to 3 seconds for cancelled scans and up to 10 seconds for build cleanup.
A second signal bypasses those waits.

## Serving under a subpath

Set the mount path without a trailing slash. The browser starts at the
slash-terminated URL. Keep the prefix when proxying a public subpath.

```nix
services.lingrep-web.settings.basePath = "/lingrep";
```

```caddyfile
redir /lingrep /lingrep/
route /lingrep/* {
  reverse_proxy 127.0.0.1:3000
}
```

To share the process with a virtual host served at its root, rewrite
requests to the same prefix before proxying.

```caddyfile
route {
  rewrite * /lingrep{uri}
  reverse_proxy 127.0.0.1:3000
}
```

## Question documents

Saved questions store catalogs, conditions, corpus identities, and links
between investigations. Run results can expire with their session.
Reopen a saved question to rerun it explicitly. A corpus identity mismatch
stops the rerun. For a saved question that uses `near`, a word-vector
mismatch also stops the scan. Use **Search with the current word vectors**
to accept a different table. Each linked run records its own table digest.

Temporary result and sort indexes share a disk budget of 8 GiB by default.
Set `--result-storage-mib 2048` or `settings.resultStorageMiB = 2048;` on
NixOS to limit them to 2 GiB. Choose a temporary filesystem with enough space.
A memory-backed temporary directory uses RAM for these files.

Each index starts with 64 KiB and grows as needed. The server expires older
idle results to free space. Active readers and exports keep their indexes.
If the budget fills, retry after active runs or exports finish, or increase
the budget. A failed search never reports its partial counts as complete.

Analysis tools opens the full concordance by default. Choose a sample size
under **Run options** to keep a reproducible random sample per pattern.
The sampler uses the fixed seed `0x56475F5245535631`. Keep the same corpus,
catalog order and search settings to reproduce a sample.

In Question, filtering a completed concordance searches all matching lines
in the current pattern and document scope. The filter matches literal text
in the match and up to 24 tokens on either side. **Download selection (JSONL)**
follows the current sort order. The run header records the selection.
The whole-run download ignores view filters.

To reuse completed Question searches after a restart, pass
`--result-cache-dir /var/lib/lingrep-web/results`. This is off by default.
Use a dedicated private directory (mode `0700` on Unix) on a local disk.
It holds corpus evidence. Only one server can use the directory at a time.
Allow up to another `--result-storage-mib` of disk space for saved indexes.

The server uses a 30-day browser cookie to separate saved indexes. Anyone
using the same browser profile shares that cache. Each search gets a fresh
run ID. Changes to the executable, corpus, word vectors, catalog or search
options trigger a new scan. The server discards the oldest saved indexes
first. Active runs keep a separate copy. To clear saved results, stop the
server and remove the dedicated cache directory.

Use concordance pages beyond the 4 MiB preview.
An oversized preview row keeps its position and links to JSONL.
`lingrep.question-results/v2` exports all indexed matches. Export memory
depends on the largest matched sentence. A match record has the fields of a
`ling --json matches` record. Its `left_context` and `right_context` are the
tokens next to `span`, in order and without an `index`; a context token whose
`text` equals its `surface` includes only `surface`.

In Analysis tools, choose **All matches** and use **Save JSONL** beside
the concordance sort controls. The file includes every filtered row in
display order, across all pages. Each row includes the full sentence split
into `left`, `match` and `right`, section labels and the indexed match.
Add one to `pattern_ordinal` to find its original number in the concordance.

## Configure live analysis for the Sample debugger

On Unix, register the same analyzer settings used to build the corpus so
you can edit its sample sentences.

```bash
ling analyzer prepare ginza --output ./analyzers/ginza
ling corpus build --analyzer-config "$PWD/analyzers/ginza/analyzer.toml" \
  --output demo.lingcorpus samples.txt
ling serve --corpus demo=demo.lingcorpus \
  --sample-analyzer-config "$PWD/analyzers/ginza/analyzer.toml"
```

Open a match from the Analysis tools page in the Sample debugger. Edit the
pattern to test its stored tokens, then edit the sentence and check for
**Matches the corpus configuration**. **Automatic** checks analyzer version,
model, resources, profile, segmentation, and normalization. Use
`ling doctor --analyzer-config FILE --corpus ARTIFACT` when the configurations
differ.

For Sudachi or multiple analyzer bundles, see the sample flags in
`ling serve --help-all`. Without a corpus, **Automatic** selects the first
configured external analyzer, then Sudachi, then Vibrato. Named selections
use morphology and one input sentence per nonempty line.

For NixOS, set `services.lingrep-web.environment.LINGREP_WEB_SAMPLE_ANALYZER_CONFIG`
to the bundle's absolute configuration path. The Sudachi and NFC options
have corresponding environment variables listed in server help. The unit
hides home directories. Put the bundle and interpreter in a location that
the service can read and execute. Use configuration files you control.

## Frequencies view

In Question, choose **Frequencies** or **Compare** to count the current
pattern across the selected documents. Select an entry or a comparison
count to see the occurrences behind it. Tables use the catalog’s overlap
policy. A single-document run or an overlap override stays in Question.

Without a matching published table, the server runs the companion `ling`
binary to count the catalog on demand. The first request scans the whole
corpus. Document conditions apply when reading the table. The server
keeps up to four temporary tables and charges their retained files to
the result storage budget. Anyone with a temporary table link can read
its LX source while the table is available. Save the question to repeat
the analysis after eviction or restart.

To publish a table, build it with the same release as the server. Declare its artifact
and catalog. The server binds by analysis identity, catalog fingerprint,
and matcher revision. Rebuild after those inputs change.

```bash
ling summarize --patterns patterns/constructions/collexemes.lx \
  --corpus /srv/corpora/works.lingcorpus \
  --write-table /srv/tables/works.collexeme.lingtable
```

```nix
services.lingrep-web = {
  corpora.works.path = "/srv/corpora/works.lingcorpus";
  patterns.catalogs = [ (inputs.lingrep.outPath + "/patterns") ];
  countTables = [ "/srv/tables/works.collexeme.lingtable" ];
};
```

The CLI takes repeatable `--count-table` paths. A table that fails to bind
stops startup. The server reads counts from the table and reconstructs
concordance lines from the prepared corpus.

Add display labels with `--metadata-labels` or the NixOS option.

```nix
services.lingrep-web.metadataLabels = [
  "${pkgs.lingrep-web}/share/lingrep-web/labels/soranoha-catalog.json"
];
```

A label file has nonempty `vocabulary`, `edition`, `source`, and `licence`
strings. In `keys`, use an `@document` key with English or Japanese labels
for the key, its exact stored string values, or both.

```json
{
  "vocabulary": "corpus-labels",
  "edition": "1",
  "source": "Corpus metadata",
  "licence": "MIT",
  "keys": {
    "@document.genre": {
      "labels": { "en": "Genre", "ja": "ジャンル" },
      "values": { "lit": { "labels": { "en": "Literature", "ja": "文学" } } }
    }
  }
}
```

Use one file per key and distinct key labels within each locale. Invalid
files stop startup. Display labels affect the UI only; conditions and
shareable URLs retain the original keys and values.
[Packaged labels](../lingrep-web/labels/soranoha-catalog.json)

The capture-key picker of the Analysis tools page uses a companion `ling`
from the same release. For summaries above the web limits, run
`ling summarize` directly.

## Rendered documents

Render with the source and Markdown settings used to build the corpus. Use
the same release as the server. Declare one sidecar per prepared corpus
through `--reading-sidecar` or the NixOS option.

```bash
ling corpus render /srv/corpora/papers.lingcorpus --source-root /srv/papers \
  --md-recover-conversion-artifacts --output /srv/reading/papers.reading
```

```nix
services.lingrep-web = {
  corpora.papers.path = "/srv/corpora/papers.lingcorpus";
  readingSidecars = [ "/srv/reading/papers.reading" ];
};
```

Startup fails on an unbound or unreadable sidecar. Without one, the app
uses the sentence reader. The reader exposes documents by ordinal with
either configuration, so apply the corpus's access policy at the proxy.

## Caddy vhost

```caddyfile
lingrep.example.com {
  encode zstd gzip
  request_body {
    max_size 4194304
  }
  reverse_proxy 127.0.0.1:3000
  basic_auth {
    alice $2a$14$…  # Replace with the output of `caddy hash-password`.
  }
}
```

Leave `flush_interval` unset for server-sent events and preserve
client-abort propagation through each proxy. A run on the Analysis tools
page without a progress stream is cancelled after 30 seconds. Reconnecting
and disconnecting restarts the grace period. Check cancellation after
proxy changes. The 4 MiB body cap matches the API.
[Caddy streaming settings](https://caddyserver.com/docs/caddyfile/directives/reverse_proxy#streaming)

## Nginx equivalent

```nginx
server {
  server_name lingrep.example.com;
  listen 443 ssl http2;
  ssl_certificate /var/lib/acme/lingrep.example.com/fullchain.pem;
  ssl_certificate_key /var/lib/acme/lingrep.example.com/key.pem;

  location / {
    proxy_pass http://127.0.0.1:3000;
    proxy_http_version 1.1;
    proxy_buffering off;        # SSE flushes
    proxy_read_timeout 1h;       # long-lived SSE connections
    client_max_body_size 4m;     # matches lingrep-web's API body cap
  }

  auth_basic "lingrep-web";
  auth_basic_user_file /etc/nginx/.lingrep-web.htpasswd;
}
```

## Multiple corpora

```bash
ling serve --corpus news=/srv/corpora/news.lingcorpus \
  --corpus papers=/srv/corpora/papers.lingcorpus --pattern-root patterns
```

```nix
services.lingrep-web.corpora = {
  default = { path = "/var/lib/lingrep-web/corpora/main.jsonl"; };
  works = { path = "/var/lib/lingrep-web/corpora/works/"; format = "markdown"; };
};
```

In NixOS, `default` becomes `--input`. With only named corpora, attribute-set
order determines the initial corpus. The server prepares the initial corpus at
startup and prepares the others when selected. Set `format` only on a
single `default` source. With several sources the server infers each format.

## Prepared artifacts

A prepared corpus is a directory with a manifest. The server reads
declared artifacts in place. It leaves artifacts that fail to open at
startup, including incomplete copies beside a source, in place and marks
the corpus failed. Publish complete directories with an atomic rename.
Use `ling corpus inspect --verify` to check component contents.

If the server detects corruption after opening an artifact that it
prepared beside a declared source, it deletes and rebuilds it once.
If the replacement is also corrupt, the server marks the corpus failed until
restart. Correct permission errors, unsupported versions, and incomplete copies
before restarting.

Prepare a public Soranoha archive with `ling`, then declare the artifact in
`corpora`. The BCCWJ importer is also available for a separately supplied
distribution.

```sh
ling corpus build --input-format soranoha --output /srv/corpora/works.lingcorpus /data/soranoha-plaintext.zip
```

```nix
services.lingrep-web.corpora.works.path = "/srv/corpora/works.lingcorpus";
```

With a new analysis identity, deploy the new artifact and rebuild the
corresponding count tables. Check the cleanup preview before pruning an
artifact that other processes may still use.

## Interrupted corpus builds

An interrupted build can leave a sibling `.NAME.staging-PID-N` and a lock
`.NAME.stagelock-PID-N`. A later build of the same artifact can reclaim
a lock from its own host when it can acquire that lock. On Unix it can
reclaim lockless staging after confirming the recorded PID is absent
locally. A failed cleanup can leave lockless staging.

Keep builders with distinct PID namespaces that omit staging locks in
separate directories. If builders share a directory across hosts, use
distinct host names and a filesystem that propagates `flock` across hosts.

For manual cleanup, stop all builders using the directory. Inspect the
listed paths and remove only the confirmed staging directory and lock
of a stopped build. Preserve published artifacts.

```sh
sudo systemctl stop lingrep-web
sudo find /var/lib/lingrep-web/corpora -maxdepth 1 \( -name '.*.staging-*' -o -name '.*.stagelock-*' \) -print
sudo rm -r -- /var/lib/lingrep-web/corpora/.news.lingcorpus.staging-12345-0
sudo rm -f -- /var/lib/lingrep-web/corpora/.news.lingcorpus.stagelock-12345-0
sudo systemctl start lingrep-web
```

## Pattern catalogs

The module links catalog directories by basename below
`/var/lib/lingrep-web/patterns/`. Use distinct basenames. `editorSeed`
resolves relative to `/var/lib/lingrep-web`, so include the leading
`patterns/`. For this repository's own directory, that gives
`patterns/patterns/discourse/sentence-final-experimental.lx`.

```nix
services.lingrep-web.patterns.editorSeed = "patterns/patterns/discourse/sentence-final-experimental.lx";
```

Without a custom seed, Analysis tools uses `patterns/discourse/sentence-final.lx` and
Sample uses its starter pattern. Check the log if the editor opens empty.

## Dictionary preparation

Choose the packaged dictionary for the source's domain. A server with only
prepared artifacts can start without a dictionary. Configure one for live
Vibrato samples.
[Dictionary locations and editions](../DICTIONARIES.md)

## Markdown corpus dialect

Section filters are part of the reader identity. The NixOS module
excludes `references` by default. Standalone serving uses the reader's
broader default exclusion list. Match the admission settings and use
`--md-recover-conversion-artifacts` when building an artifact to match one that
the server prepares from the same Markdown source.
[Markdown admission rules](markdown-corpus-dialect.md)

## Tuning

Use `ling serve --help-all` for session, record, and KWIC limits. Increase
the record limit only for inputs that require it.

## Authentication, rate limiting, and state

Apply access controls and request limits at the proxy. Retain the source
and configuration used to build each artifact. A server restart expires
sessions.

## Logs and observability

Use `journalctl -u lingrep-web -f` and set `RUST_LOG=info,lingrep_web=debug`
to inspect preparation. Set `LINGREP_VECTORS_PATH` in the service
environment for catalogs with `near` tests. Use an absolute path to an
immutable bundle and restart to select a new revision.
[Vector bundles](cli-usage-guide.md#sets-of-similar-words-ling-neighbors)
