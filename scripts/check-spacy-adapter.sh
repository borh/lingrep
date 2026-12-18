#!/usr/bin/env bash
set -euo pipefail

repo_root=${LINGREP_REPO_ROOT:-$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)}
project="$repo_root/python/spacy-adapter"
mode=${1:-full}
run_rocm=${LINGREP_SPACY_RUN_ROCM:-0}
run_cuda=${LINGREP_SPACY_RUN_CUDA:-0}
run_mps=${LINGREP_SPACY_RUN_MPS:-0}
python_cache=$(mktemp -d)
trap 'rm -rf -- "$python_cache"' EXIT
export PYTHONPYCACHEPREFIX=$python_cache

uv lock --project "$project" --check

case "$mode" in
  static)
    uv run --project "$project" --frozen python -m compileall -q \
      "$project/src" "$repo_root/python/adapter-protocol/src" "$project/tests"
    uv run --project "$project" --frozen python -m unittest discover \
      -s "$project/tests" -v
    ;;
  full)
    LINGREP_SPACY_TEST_REAL=1 LINGREP_SPACY_RUN_ROCM=0 \
      LINGREP_SPACY_RUN_CUDA=0 LINGREP_SPACY_GINZA_MODEL= \
      uv run --project "$project" --frozen \
      --extra cpu --extra spacy \
      pytest "$project/tests"
    adapter_python=$(uv run --project "$project" --frozen \
      --extra cpu --extra spacy python -c 'import sys; print(sys.executable)')
    english=$(nix build "$repo_root#spacy-model-en-core-web-sm" --no-link --print-out-paths)
    LINGREP_SPACY_ADAPTER_PYTHON=$adapter_python \
      LINGREP_SPACY_ENGLISH_MODEL="$english/share/spacy/en_core_web_sm" \
      "$repo_root/scripts/cargo-test-selected.py" --locked -p lingrep-core --test external_process_contract \
      -- --ignored --exact locked_spacy_adapter_runs_through_the_verified_rust_process_owner \
      packaged_english_model_preserves_matches_across_process_runs
    uv run --project "$project" --frozen --extra cpu --extra spacy ruff check \
      "$project/src" "$repo_root/python/adapter-protocol/src" "$project/tests" \
      "$project/bin/lingrep-spacy-adapter" "$project/bin/ginza-gpu"

    ginza_model=${LINGREP_SPACY_GINZA_MODEL:-ja_ginza}
    model_extra=${LINGREP_SPACY_MODEL_EXTRA:-ginza}
    if [[ -n $ginza_model ]]; then
      case "$model_extra" in
        ginza|electra|bert-large) ;;
        *)
          echo "LINGREP_SPACY_MODEL_EXTRA must be ginza, electra or bert-large" >&2
          exit 2
          ;;
      esac
      LINGREP_SPACY_GINZA_MODEL=$ginza_model \
        uv run --project "$project" --frozen --extra cpu --extra spacy \
        --extra "$model_extra" pytest "$project/tests" \
        -k 'real_ginza_model or default_profiles_match_ginza_cli_conllu'
      adapter_python=$(uv run --project "$project" --frozen \
        --extra cpu --extra spacy --extra "$model_extra" \
        python -c 'import sys; print(sys.executable)')
      LINGREP_SPACY_GINZA_MODEL=$ginza_model LINGREP_SPACY_ADAPTER_PYTHON=$adapter_python \
        "$repo_root/scripts/cargo-test-selected.py" -p lingrep-core --test external_process_contract \
        locked_ginza_model_runs_through_rust_with_validated_identity_and_provenance \
        -- --exact --ignored
      if [[ -n ${LINGREP_WORKFLOW_BINARY:-} ]]; then
        python3 "$repo_root/scripts/check-external-workflow.py" \
          "$LINGREP_WORKFLOW_BINARY" spacy "$adapter_python" "$ginza_model"
      fi
    fi

    if [[ $run_rocm == 1 ]]; then
      if [[ -z ${LINGREP_SPACY_GINZA_MODEL:-} ]]; then
        echo "LINGREP_SPACY_RUN_ROCM=1 requires LINGREP_SPACY_GINZA_MODEL" >&2
        exit 2
      fi
      LINGREP_SPACY_RUN_CUDA=0 \
        uv run --project "$project" --frozen --extra rocm --extra spacy \
        --extra "${LINGREP_SPACY_MODEL_EXTRA:-ginza}" pytest "$project/tests" \
        -k 'cpu_and_rocm_processes_emit_identical_ginza_sentences or ginza_gpu_launcher'
    fi

    if [[ $run_cuda == 1 ]]; then
      LINGREP_SPACY_RUN_ROCM=0 \
        uv run --project "$project" --frozen --extra cuda --extra spacy \
        --extra "$model_extra" pytest "$project/tests" -k ginza_gpu_launcher
    fi

    if [[ $run_mps == 1 ]]; then
      if [[ -z ${LINGREP_SPACY_GINZA_MODEL:-} ]]; then
        echo "LINGREP_SPACY_RUN_MPS=1 requires LINGREP_SPACY_GINZA_MODEL" >&2
        exit 2
      fi
      LINGREP_SPACY_RUN_ROCM=0 LINGREP_SPACY_RUN_CUDA=0 \
        uv run --project "$project" --frozen --extra cpu --extra spacy \
        --extra "$model_extra" pytest "$project/tests" \
        -k mps_process_analyzes_ginza_sentences
    fi
    ;;
  *)
    echo "usage: $0 [static|full]" >&2
    exit 2
    ;;
esac
