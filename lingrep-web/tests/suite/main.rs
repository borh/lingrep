//! Consolidated in-process integration test suite for `lingrep-web`.
//!
//! Tests that observe process-global state or require external tooling (such as
//! `cli.rs`, `compound_derivation_bounds.rs`, and `tests/browser/`) remain separate
//! test binaries.

mod cache_reader_test;
mod capture_handler_test;
mod capture_protocol_test;
mod capture_snapshot_test;
mod catalog_index_test;
mod catalog_projection_baseline;
mod cli_shape;
mod cold_corpus_start_test;
mod coordinator_integration_test;
mod corpus_context_mapping_test;
mod corpus_context_test;
mod corpus_query_e2e_test;
mod corpus_runtime_test;
mod corpus_set_test;
mod corpus_source_test;
mod dependency_exploration_test;
mod detail_revision_test;
mod editor_api_test;
mod editor_asset_test;
mod export_endpoint_test;
mod frequency_entry_offsets_test;
mod handlers_test;
mod hit_provenance_render_test;
mod inspect_corruption_teardown_test;
mod inspection_projector_test;
mod integration_test;
mod local_boundary_test;
mod multi_corpus_handlers_test;
mod page_projection_test;
mod pattern_detail_chains_test;
mod pattern_detail_chip_render_test;
mod pattern_detail_definition_test;
mod pattern_detail_section_render_test;
mod permalink_endpoint_test;
mod policy_projection_test;
mod provenance_runtime_test;
mod publish_cleanup_test;
mod question_runs_test;
mod reading_test;
mod render_security_support;
mod results_workspace_characterization;
mod revision_state_test;
mod revision_status_test;
mod sample_analysis_test;
mod sample_endpoint_test;
mod sample_render_test;
mod section_span_stream_test;
mod server_context_test;
mod snapshot_catalog_test;
mod snapshot_inspector_test;
mod snapshot_lookup_test;
mod static_asset_test;
mod support;
mod token_inspection_characterization;
mod token_inspection_handler_test;
mod tokenizer_access_test;
mod v6_support;
