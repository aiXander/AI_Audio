#!/usr/bin/env bash
# Fetch a render batch that ran detached on the GPU box (sa3lab/anarchy/headless.py as a script)
# into outputs/<name>/ on this machine, and say how far the batch is.
#   scripts/pull_batch.sh <name> [--mp3] [--status]
# The box keeps the batch in its archive drive (~/$BEAST_ARCHIVE_MOUNT/AI_Audio/outputs/<name>/),
# the folder the outputs/ mirror (archive.sh) also writes, so labels made here flow back there.
# Resumable: rsync skips what is already here; run it again while the batch is still rendering.
# Disk: if the FLACs don't fit with $KEEP_FREE_GB (default 8) to spare, or with --mp3, the box
# encodes V0 MP3 listening copies and only those come down, each with its sidecar renamed to match
# (<clip>.mp3.json); the FLAC masters stay on the box. --status only counts.
# Config from AI_Audio/.env (keys in .env.example): BEAST_SSH, BEAST_ARCHIVE_MOUNT.
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/.." && pwd)"
. "$HERE/env.sh"
NAME="${1:-}"; MODE="${2:-}"
[ -n "$NAME" ] || { sed -n '2,11p' "$0"; exit 1; }
[ -n "${BEAST_SSH:-}" ] && [ -n "${BEAST_ARCHIVE_MOUNT:-}" ] || { echo "pull: no GPU box set (BEAST_SSH, BEAST_ARCHIVE_MOUNT in .env)" >&2; exit 2; }
SRC="$BEAST_ARCHIVE_MOUNT/AI_Audio/outputs/$NAME"
DST="$ROOT/outputs/$NAME"
SSH_OPTS=(-o ConnectTimeout=8 -o BatchMode=yes)
on_box() { ssh "${SSH_OPTS[@]}" "$BEAST_SSH" "$1"; }

# one round trip: renders done / jobs planned / FLAC size in MB / is the batch still running
read -r DONE TOTAL MB RUNNING < <(on_box "cd ~/'$SRC' 2>/dev/null || exit 3
  done=\$(ls *.flac.json 2>/dev/null | wc -l)
  total=\$(python3 -c 'import json; print(len(json.load(open(\"jobs.json\"))))' 2>/dev/null || echo '?')
  mb=\$(du -cm *.flac 2>/dev/null | tail -1 | cut -f1)
  run=\$(systemctl --user is-active 'batch-$NAME' 2>/dev/null)
  echo \$done \$total \${mb:-0} \${run:-unknown}") || true
[ -n "${DONE:-}" ] || { echo "pull: can't reach the box or ~/$SRC is missing" >&2; exit 2; }
echo "$NAME: $DONE of $TOTAL rendered on the box ($MB MB of FLAC), batch process: $RUNNING"
echo "  box log: ~/$SRC/batch.log"
[ "$MODE" = "--status" ] && exit 0

FREE_MB=$(df -m "$ROOT" | awk 'NR==2 {print $4}')
NEED_MB=$(( MB + ${KEEP_FREE_GB:-8} * 1024 ))
mkdir -p "$DST"
if [ "$MODE" != "--mp3" ] && [ "$FREE_MB" -gt "$NEED_MB" ]; then
  rsync -a --partial -e "ssh ${SSH_OPTS[*]}" --exclude _mp3/ "$BEAST_SSH:$SRC/" "$DST/" || { echo "pull: rsync failed, run it again" >&2; exit 1; }
  echo "pulled FLAC + sidecars → $DST"
else
  echo "MP3 listening copies ($(( FREE_MB / 1024 )) GB free here; FLAC masters stay on the box)"
  on_box "cd ~/'$SRC' && mkdir -p _mp3 && for f in *.flac; do
      [ -s \"_mp3/\${f%.flac}.mp3\" ] || ffmpeg -v error -y -i \"\$f\" -q:a 0 \"_mp3/\${f%.flac}.mp3\" </dev/null
      cp -p \"\$f.json\" \"_mp3/\${f%.flac}.mp3.json\"; done" || { echo "pull: mp3 encode failed on the box" >&2; exit 1; }
  rsync -a --partial -e "ssh ${SSH_OPTS[*]}" --exclude '*.flac' --exclude '*.flac.json' --exclude _mp3/ "$BEAST_SSH:$SRC/" "$DST/" \
    && rsync -a --partial --ignore-existing -e "ssh ${SSH_OPTS[*]}" "$BEAST_SSH:$SRC/_mp3/" "$DST/" \
    || { echo "pull: rsync failed, run it again" >&2; exit 1; }
  echo "pulled MP3 + sidecars → $DST   (labels live in the .mp3.json files here)"
fi
echo "here now: $(ls "$DST" | grep -c -E '\.(flac|mp3)$') clips. Label them in the studio: folder menu → $NAME"
