#!/usr/bin/env bash
# Wait for a local UI server to answer, then show it in Chrome: focus an existing tab
# on that port if one is open, otherwise open a new one. Used by `make start` (the studio
# tab reloads itself onto the new server, keeping the unsent prompt) and `make spatial`
# (passes `reload`: its page only reconnects, so new page code needs a reload).
#   scripts/open-ui.sh <port> <url> [reload]
port=$1 url=$2 reload=${3:-}
for _ in $(seq 1 300); do
  curl -s -o /dev/null "http://127.0.0.1:$port/" && break
  sleep 1
done

found=$(osascript - "127.0.0.1:$port" "$reload" 2>/dev/null <<'APPLESCRIPT'
on run argv
  set needle to item 1 of argv
  set doReload to (item 2 of argv is "reload")
  tell application "Google Chrome"
    if not running then return "no"
    repeat with w in windows
      set i to 0
      repeat with t in tabs of w
        set i to i + 1
        if URL of t contains needle then
          set active tab index of w to i
          set index of w to 1
          if doReload then reload t
          activate
          return "yes"
        end if
      end repeat
    end repeat
  end tell
  return "no"
end run
APPLESCRIPT
)
[ "$found" = yes ] || open -a "Google Chrome" "$url"
