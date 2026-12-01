# Sourced by scripts/*.sh: load AI_Audio/.env (machine-specific, gitignored) into the environment.
# A variable already set in the shell wins over the file; keys are listed in .env.example.
# Same rules as sa3lab/envfile.py (the Python side).
_envf="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/.env"
if [ -f "$_envf" ]; then
  while IFS= read -r _l || [ -n "$_l" ]; do
    _l="${_l#"${_l%%[![:space:]]*}"}"
    _k="${_l%%=*}"; [ "$_k" = "$_l" ] && continue          # no "=": blank line or junk
    [[ $_k =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]] || continue       # also skips "# comments"
    [ -n "${!_k+x}" ] && continue
    _v="${_l#*=}"; _v="${_v%"${_v##*[![:space:]]}"}"; _v="${_v#[\"\']}"; _v="${_v%[\"\']}"
    export "$_k=$_v"
  done < "$_envf"
fi
unset _envf _l _k _v
