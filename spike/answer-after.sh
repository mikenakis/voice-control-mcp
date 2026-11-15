#!/bin/bash
# answer-after.sh DIR SECONDS ANSWER...  : waits for each pending.json, then answers after SECONDS
dir=$1; secs=$2; shift 2
for a in "$@"; do
  until [ -f "$dir/pending.json" ]; do sleep 0.5; done
  echo "$(date +%T) pending: $(tr -d '\n' < "$dir/pending.json" | cut -c1-200)"
  sleep "$secs"; echo "$a" > "$dir/answer"; echo "$(date +%T) answered $a"
  while [ -f "$dir/pending.json" ]; do sleep 0.5; done
done
