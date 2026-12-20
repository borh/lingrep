#!/bin/bash
# Run a command under GNU time and print its maximum RSS.

TIME_BIN=$(nix-shell -p time --command 'which time' 2>/dev/null | tr -d '\n')

if [ -z "$TIME_BIN" ]; then
    echo "Error: Could not find GNU time"
    exit 1
fi

CMD_STR=""
for arg in "$@"; do
    if [[ "$arg" =~ \  ]]; then
        CMD_STR="$CMD_STR \"$arg\""
    else
        CMD_STR="$CMD_STR $arg"
    fi
done

eval "\"$TIME_BIN\" -f \"Max RSS: %M KB\" $CMD_STR"
