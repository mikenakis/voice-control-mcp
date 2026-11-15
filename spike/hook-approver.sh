#!/bin/bash
# PermissionRequest hook: writes request to $SPIKE_DIR/pending.json, waits for answer file.
dir=${SPIKE_DIR:?}
cat > "$dir/pending.json"
t0=$(date +%s)
until [ -f "$dir/answer" ]; do sleep 0.5; done
ans=$(cat "$dir/answer"); rm -f "$dir/answer"
cp "$dir/pending.json" "$dir/last-request.json"; rm -f "$dir/pending.json"
echo "$(date +%T) answered $ans after $(( $(date +%s) - t0 ))s" >> "$dir/hook.log"
if [ "$ans" = yes ]; then
  echo '{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"}}}'
else
  echo '{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"deny","message":"Alex said no."}}}'
fi
