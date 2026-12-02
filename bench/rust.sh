#!/usr/bin/env bash
# Rust-only wall-clock benchmark: each scene at each quality, median of RUNS.
#
#   bench/rust.sh [RUNS] [QUALITIES]        e.g. bench/rust.sh 5 "ql qh"
#
# Env: BIN_DIR (default target/release), EXTRA (extra args, e.g. "--renderer cpu").
# Prints one TSV row per scene/quality: quality, scene, median s, min s, max s, frames line.
set -euo pipefail
cd "$(dirname "$0")/.."
RUNS=${1:-5}
QUALITIES=${2:-"ql qh"}
BIN=${BIN_DIR:-target/release}
OUT=${OUT:-${TEMP:-/tmp}/manim-rust-bench}
MANIM_RS="$BIN/manim-rs"
[ -x "$MANIM_RS.exe" ] && MANIM_RS="$MANIM_RS.exe"

examples="square_to_circle showcase graphing benchmark features tables trajectory"
scripts="examples/scripts/anim_gallery.ts examples/scripts/lesson.ts"

now() { date +%s.%N; }
run_one() { # cmd...
  local t0 t1
  t0=$(now)
  "$@" >/dev/null 2>&1 || { echo "FAILED: $*" >&2; return 1; }
  t1=$(now)
  awk -v a="$t0" -v b="$t1" 'BEGIN {print b - a}'
}
stats() { sort -n | awk '{a[NR]=$1} END {printf "%.3f\t%.3f\t%.3f", a[int((NR+1)/2)], a[1], a[NR]}'; }

printf "quality\tscene\tmedian_s\tmin_s\tmax_s\n"
for q in $QUALITIES; do
  for ex in $examples; do
    exe="$BIN/examples/$ex"; [ -x "$exe.exe" ] && exe="$exe.exe"
    times=$(for _ in $(seq "$RUNS"); do run_one "$exe" "-$q" -q --media_dir "$OUT" ${EXTRA:-}; done)
    printf "%s\t%s\t%s\n" "$q" "$ex" "$(echo "$times" | stats)"
  done
  for sc in $scripts; do
    times=$(for _ in $(seq "$RUNS"); do run_one "$MANIM_RS" "$sc" "-$q" -q --media_dir "$OUT" ${EXTRA:-}; done)
    printf "%s\t%s\t%s\n" "$q" "$(basename "$sc")" "$(echo "$times" | stats)"
  done
done
