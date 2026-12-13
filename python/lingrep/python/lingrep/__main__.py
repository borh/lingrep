import argparse
import json
import sys

from . import Ling, Query, Tokenizer


def main() -> int:
    parser = argparse.ArgumentParser(
        prog="lingrep", description="Tokenize Japanese or export corpus observations."
    )
    commands = parser.add_subparsers(dest="command", required=True)
    tokenize = commands.add_parser("tokenize", help="Print one JSON array of token surfaces per sentence.")
    tokenize.add_argument(
        "text", nargs="?", help="A sentence. Omit to read one sentence per line from stdin."
    )
    tokenize.add_argument("-d", "--dict-path", help="Path to a Vibrato dictionary.")
    tokenize.add_argument("--workers", type=int, default=1, help="Number of tokenizer workers.")
    observation = commands.add_parser("observations", help="Count contained feature spans in each unit.")
    observation.add_argument("--patterns", required=True)
    observation.add_argument("--corpus", required=True)
    observation.add_argument("--unit", required=True)
    observation.add_argument("--feature", action="append", required=True)
    observation.add_argument("--raw-matches", action="store_true")
    observation.add_argument("--candidates", action="store_true")
    observation.add_argument("--ling", default="ling")
    args = parser.parse_args()
    if args.command == "observations":
        from .ling import SearchError

        try:
            with Ling(args.ling).search(
                Query.from_file(args.patterns),
                corpus=args.corpus,
                raw_matches=args.raw_matches,
                candidates=args.candidates,
            ) as results:
                for row in results.observations(args.unit, args.feature):
                    identity = results.identity
                    row.update(
                        source_identity=identity.source,
                        analysis_identity=identity.analysis,
                        catalog_fingerprint=(results.run or {}).get("catalog_fingerprint"),
                        selection=(results.run or {}).get("selection"),
                    )
                    print(json.dumps(row, ensure_ascii=False))
            return 0
        except (OSError, ValueError, SearchError) as error:
            parser.exit(1, f"lingrep: {error}\n")
    if not 1 <= args.workers <= sys.maxsize:
        tokenize.error(f"--workers must be between 1 and {sys.maxsize}")
    try:
        tokenizer = Tokenizer(dict_path=args.dict_path, workers=args.workers)
        sentences = (line.removesuffix("\n") for line in sys.stdin) if args.text is None else [args.text]
        for surfaces in tokenizer.pipe(sentences):
            print(json.dumps(surfaces, ensure_ascii=False))
    except (OSError, ValueError) as error:
        parser.exit(1, f"lingrep: {error}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
