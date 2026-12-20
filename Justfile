set shell := ["bash", "-euo", "pipefail", "-c"]

# Preview the workspace debug artifacts removed by just clean.
clean-dry-run:
    cargo clean --workspace --profile dev --dry-run

# Remove workspace debug artifacts without removing dependencies or release builds.
clean:
    cargo clean --workspace --profile dev

# Run the source-tree ling binary inside the active Nix development shell.
[positional-arguments]
ling *args:
    cargo run -q -p lingrep -- "$@"

# Run the focused ling tests, executable-launch guard, and Nix app checks.
check-ling:
    cargo test -p lingrep --tests
    scripts/check-ling-test-launches.sh
    test "$(nix eval --raw .#apps.x86_64-linux.default.program)" = "$(nix eval --raw .#apps.x86_64-linux.lingrep.program)"
    test "$(basename "$(nix eval --raw .#apps.x86_64-linux.lingrep.program)")" = ling

# After changing a catalog or matcher, regenerate per-catalog snapshots and review the diff.
repin-catalogs:
    INSTA_UPDATE=always cargo test -p lingrep-core -p lingrep-web --lib --test suite -- \
        repository_catalog_metadata_including_fragments \
        repository_catalog_published_records \
        repository_catalog_fingerprints_are_stable_across_cst_normalization \
        tracked_catalog_compiler_stats_are_pinned \
        tracked_catalog_dispatch_shape \
        tracked_catalog_spawn_group_classification \
        tracked_pattern_execution_attributes_are_pinned \
        a_regime_scoped_campaign_selects_exactly_the_catalogs_that_exercise_it \
        pinned_tree_sitter_parses_repository_catalogs \
        the_verified_example_counts_are_what_the_catalogs_contain \
        the_verified_nesting_claim_counts_are_what_the_catalogs_contain \
        every_tracked_catalog_projects_to_its_pinned_grouping
    INSTA_UPDATE=always cargo test -p lingrep-core -p lingrep-perf --features lingrep-perf/screen --lib -- \
        tracked_catalog_spawn_group_classification \
        counted_matcher_work_per_catalog_is_pinned

# Screen counted matcher work for every tracked catalog (or one with --catalog).
[positional-arguments]
perf-work *args:
    cargo run -q -p lingrep-perf --features screen -- work "$@"

[positional-arguments]
profile *args:
    python3 scripts/profile_cpu.py "$@"

# Report per-worker throughput of each tracked catalog over a prepared corpus against the performance bars.
[positional-arguments]
throughput *args:
    python3 scripts/throughput.py "$@"

# Verify the Anneal proof units under proofs/anneal (all of them, or the named ones).
[positional-arguments]
anneal *units:
    nix run .#anneal-verify -- "$@"

# Run a paired campaign (`new` initializes, `suite` measures each catalog to its tier coverage, `verdict` adjudicates).
[positional-arguments]
perf-campaign *args:
    scripts/perf_campaign.sh "$@"

# Show remaining measurements required for each catalog in a campaign.
[positional-arguments]
perf-plan dir:
    scripts/perf_campaign.sh plan --dir "$1"

# Adjudicate a campaign file and render its results document.
[positional-arguments]
perf-adjudicate campaign:
    cargo run -q -p lingrep-perf -- adjudicate --campaign "$1"
