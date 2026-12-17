PORT ?= 7860
URL  := http://127.0.0.1:$(PORT)/sa3/app
UP   := curl -s -o /dev/null http://127.0.0.1:$(PORT)/

.PHONY: start stop arranger spatial push pull help archive archive-check beast beast-logs
.DEFAULT_GOAL := help

help: ## List targets
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | awk -F':.*## ' '{printf "  make %-13s %s\n", $$1, $$2}'

# A running instance (background or another terminal) is stopped and replaced. Once the
# server answers, scripts/open-ui.sh focuses the open studio tab in Chrome (it reloads
# itself onto the new server) or opens a new one if there is none. In the background, the
# render-path code is deployed to the RTX 3090 box (scripts/beast.sh deploy: restarts its worker
# only when the code changed); a box that's off just prints one line and the studio renders here.
start: ## (Re)start SA3 Studio in the foreground, picking up code edits; Ctrl-C stops it
	@if $(UP) || pgrep -f "sa3lab/(devwatch|studio)\.py" >/dev/null; then \
	  echo "SA3 Studio already running on :$(PORT) — restarting it"; \
	  pkill -f "sa3lab/(devwatch|studio)\.py"; \
	  for i in $$(seq 1 30); do $(UP) || break; sleep 0.5; done; \
	  if $(UP); then echo "port $(PORT) is still in use by something else"; exit 1; fi; \
	fi; \
	scripts/open-ui.sh $(PORT) "$(URL)" & \
	scripts/beast.sh deploy --quiet & \
	exec sa3lab/studio --port $(PORT)

stop: ## Stop a SA3 Studio running in the background
	@pkill -f "sa3lab/(devwatch|studio)\.py" && echo "SA3 Studio stopped" || echo "SA3 Studio was not running"

# The arranger (sa3lab/arranger/) is its own server on :7861; restarting it never touches the studio.
arranger: ## (Re)start the SA3 Arranger (song-sketch mini-DAW) on :7861 in the foreground
	@pkill -f "sa3lab/arranger/server\.py" && sleep 0.5 || true; \
	(for i in $$(seq 1 40); do curl -s -o /dev/null http://127.0.0.1:7861/ && break; sleep 0.25; done; \
	 open http://127.0.0.1:7861/) & \
	exec sa3lab/arranger/arranger

# The spatial control room (spatial/control/) is its own server on :7862; it never touches the
# studio. Builds in release (cargo picks the pinned toolchain from spatial/control/); once it
# answers, scripts/open-ui.sh focuses and reloads its Chrome tab, or opens one, at
# http://127.0.0.1:7862 (page files load on reload, Rust edits need this restart).
spatial: ## (Re)start the spatial control room (speaker engine + page) on http://127.0.0.1:7862 and show it in Chrome, foreground
	@pkill -x spatial-control && sleep 0.5 || true; \
	scripts/open-ui.sh 7862 http://127.0.0.1:7862/ reload & \
	cd spatial/control && exec cargo run --release --bin spatial-control

push: ## Commit + push every submodule, then AI_Audio (make push m="message")
	@scripts/sync.sh push "$(m)"

pull: ## Pull AI_Audio and every submodule (on main), e.g. after the other machine pushed
	@scripts/sync.sh pull

archive: ## Mirror outputs/ to the RTX 3090 box's 12 TB archive now (never deletes there)
	@scripts/archive.sh push

archive-check: ## List Mac files not yet safely on the box (empty = safe to delete locally)
	@scripts/archive.sh check

beast: ## Status of the box's render worker (/health)
	@scripts/beast.sh status

beast-logs: ## Last lines of the box's render worker log
	@scripts/beast.sh logs
