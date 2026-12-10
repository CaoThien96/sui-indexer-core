#!/bin/bash
# P1 prototype: file count. Is one flat directory of ~800k checkpoint-sized files fast enough on this Mac?
# docs/plan.md "P1", docs/spec.md C2-A. Read docs/prototypes/p1-file-count/brief.md first.
#
# Safe by design: writes only under <dir>/suix-p1-<time>.noindex/ (created here), never uses sudo,
# deletes only that folder's data/ subfolder, and refuses to start without enough free space.
# Works with the macOS system bash 3.2 and /usr/bin/perl. No network.
#
# Usage: ./p1-file-count.sh [--dir PATH] [--files N] [--quick] [--keep] [--dry-run] [--yes]
#   --dir PATH   volume to test: a folder on the disk that will hold store_dir (default: $HOME/suix-p1)
#   --files N    number of files (default 800000 = about 46 GB; fewer files = scaled run, no verdict)
#   --quick      smoke run: 20000 files (about 1.2 GB), 2 minutes
#   --keep       keep data/ at the end (default: delete it, and time the delete)
#   --dry-run    print the plan and the free-space check, write nothing
#   --yes        do not ask for confirmation
set -u

DIR_BASE="$HOME/suix-p1"
FILES=800000
SIZE=57400            # bytes per file: 57.4 KB, the zstd-3 blob size since 2024-10-14 (spec F5)
MARGIN_GB=8           # free space that must remain after the full run (spec min_free_bytes is 7 GB)
ABORT_FREE_GB=4       # abort the fill if free space drops below this
STAT_SAMPLES=50000
READ_SAMPLES=20000
FSYNC_PUTS=300        # per phase: puts that mimic FsStore (write, full fsync, rename, dir fsync)
KEEP=0; DRY=0; YES=0; QUICK=0
BASE_NAME=354000000   # file names are <BASE_NAME + i>.binpb.zst, like checkpoint numbers
CHUNK=20000

while [ $# -gt 0 ]; do
  case "$1" in
    --dir) DIR_BASE="${2:-}"; shift 2 ;;
    --files) FILES="${2:-}"; shift 2 ;;
    --quick) QUICK=1; shift ;;
    --keep) KEEP=1; shift ;;
    --dry-run) DRY=1; shift ;;
    --yes) YES=1; shift ;;
    -h|--help) sed -n '2,17p' "$0"; exit 0 ;;
    *) echo "unknown option: $1 (try --help)"; exit 64 ;;
  esac
done
if [ "$QUICK" = 1 ]; then FILES=20000; STAT_SAMPLES=5000; READ_SAMPLES=2000; FSYNC_PUTS=50; fi
case "$FILES" in ''|*[!0-9]*) echo "--files needs a number"; exit 64 ;; esac
[ "$FILES" -ge 1000 ] || { echo "--files must be at least 1000"; exit 64; }
[ -n "$DIR_BASE" ] || { echo "--dir needs a path"; exit 64; }

command -v perl >/dev/null 2>&1 || { echo "perl not found (macOS ships /usr/bin/perl)"; exit 69; }
perl -MTime::HiRes=clock_gettime,CLOCK_MONOTONIC -MPOSIX=ceil -e 'exit 0' 2>/dev/null \
  || { echo "perl lacks Time::HiRes or POSIX"; exit 69; }

ALLOC=$(( (SIZE + 4095) / 4096 * 4096 ))   # bytes a file really takes (4 KiB blocks)
NEED=$(( (FILES + 2 * FSYNC_PUTS) * ALLOC + MARGIN_GB * 1000000000 ))

mkdir -p "$DIR_BASE" || { echo "cannot create $DIR_BASE"; exit 73; }
DIR_BASE=$(cd "$DIR_BASE" && pwd) || exit 73
FREE_KB=$(df -Pk "$DIR_BASE" | awk 'NR==2{print $4}')
FREE=$(( FREE_KB * 1024 ))

echo "P1 file-count prototype"
echo "  volume folder : $DIR_BASE"
echo "  files         : $FILES x $SIZE bytes ($ALLOC bytes allocated each) = $(( FILES * ALLOC / 1000000000 )) GB on disk"
echo "  free space    : $(( FREE / 1000000000 )) GB; needed incl. ${MARGIN_GB} GB margin: $(( NEED / 1000000000 )) GB"
if [ "$FILES" -lt 800000 ]; then echo "  NOTE: scaled run (fewer than 800000 files): numbers are informative, no verdict is printed."; fi
if [ "$FREE" -lt "$NEED" ]; then
  echo "REFUSING: not enough free space. Free some space, point --dir at a bigger volume, or use --files <smaller> (scaled run)."
  exit 75
fi
[ "$DRY" = 1 ] && { echo "dry run: nothing written."; exit 0; }

if [ "$YES" != 1 ]; then
  printf "Write about %s GB under %s/suix-p1-*.noindex and delete it afterwards? Type yes: " "$(( FILES * ALLOC / 1000000000 ))" "$DIR_BASE"
  read -r ANSWER; [ "$ANSWER" = "yes" ] || { echo "not started."; exit 1; }
fi

STAMP=$(date '+%Y%m%d-%H%M%S')
RUN="$DIR_BASE/suix-p1-$STAMP.noindex"     # .noindex: Spotlight skips it
DATA="$RUN/data"; OUT="$RUN/out"; HELPER="$OUT/p1.pl"; RES="$OUT/results.txt"; SUM="$OUT/summary.txt"
mkdir "$RUN" "$DATA" "$OUT" || exit 73
: > "$RUN/.suix-p1-marker"

CLEANED=0
cleanup() {
  [ "$CLEANED" = 1 ] && return
  CLEANED=1
  case "$RUN" in "$DIR_BASE"/suix-p1-*.noindex) ;; *) echo "cleanup refused: unexpected path $RUN"; return ;; esac
  if [ -f "$RUN/.suix-p1-marker" ] && [ -d "$DATA" ]; then
    if [ "$KEEP" = 1 ]; then
      echo "kept: $DATA   (remove later with: rm -rf '$DATA')"
    else
      echo "cleanup: deleting $DATA (can take a few minutes at 800k files; if interrupted run: rm -rf '$DATA')"
      T0=$SECONDS; rm -rf "$DATA"; echo "delete_seconds=$(( SECONDS - T0 ))" | tee -a "$RES"
    fi
  fi
  echo "results kept in: $OUT"
}
trap 'cleanup' EXIT
trap 'echo; echo "aborted by user/signal"; exit 130' INT TERM

cat > "$HELPER" <<'PL'
use strict; use warnings;
use Time::HiRes qw(clock_gettime CLOCK_MONOTONIC);
use POSIX qw(ceil);
use Fcntl qw(O_RDONLY O_WRONLY O_CREAT O_EXCL);
$| = 1;
sub now { clock_gettime(CLOCK_MONOTONIC) }
sub gcd { my ($a, $b) = @_; ($a, $b) = ($b, $a % $b) while $b; $a }
sub step_for { my $n = shift; my $s = 104729; $s++ while gcd($s, $n) != 1; $s }
sub pct { my ($v, $p) = @_; my @s = sort { $a <=> $b } @$v; return 0 unless @s;
          my $i = ceil($p * @s) - 1; $i = 0 if $i < 0; $s[$i] }
sub report { my ($op, $v, $err) = @_; my $n = @$v; my $sum = 0; $sum += $_ for @$v;
  printf "op=%s n=%d mean_ms=%.4f p50_ms=%.4f p99_ms=%.4f max_ms=%.4f errors=%d\n",
    $op, $n, $n ? $sum / $n : 0, pct($v, 0.50), pct($v, 0.99), pct($v, 1.0), $err; }
sub fullsync { my $fh = shift;            # macOS F_FULLFSYNC = 51 (what Rust File::sync_all uses); else fsync
  my $r = fcntl($fh, 51, 0); return 1 if defined $r; require IO::Handle; $fh->sync; return 0 }
sub pool { my $n = shift; open my $r, '<:raw', '/dev/urandom' or die "urandom: $!";
  my $p = ''; read($r, $p, $n) == $n or die "short urandom"; close $r; $p }

my $cmd = shift @ARGV;
if ($cmd eq 'fill') {                      # dir start count size base latfile
  my ($dir, $start, $count, $size, $base, $lat) = @ARGV;
  my $pool = pool(8 * 1024 * 1024); my $max = length($pool) - $size;
  open my $lf, '>>', $lat or die "lat: $!";
  for my $i ($start .. $start + $count - 1) {
    my $data = substr($pool, ($i * 4099) % $max, $size); substr($data, 0, 8) = pack('Q>', $i);
    my $final = "$dir/" . ($base + $i) . ".binpb.zst"; my $tmp = "$final.tmp-$$-$i";
    my $t0 = now();
    sysopen(my $fh, $tmp, O_WRONLY | O_CREAT | O_EXCL, 0644) or die "create $tmp: $!";
    my $w = syswrite($fh, $data); die "short write $tmp" unless defined $w && $w == $size;
    close($fh) or die "close: $!"; rename($tmp, $final) or die "rename: $!";
    printf $lf "%.4f\n", (now() - $t0) * 1000;
  }
  close $lf; exit 0;
}
if ($cmd eq 'fsyncput') {                  # dir start count size base label
  my ($dir, $start, $count, $size, $base, $label) = @ARGV;
  my $pool = pool(1024 * 1024); my $max = length($pool) - $size; my @v; my $full = 0;
  for my $i ($start .. $start + $count - 1) {
    my $data = substr($pool, ($i * 4099) % $max, $size); substr($data, 0, 8) = pack('Q>', $i);
    my $final = "$dir/" . ($base + $i) . ".binpb.zst"; my $tmp = "$final.tmp-$$-$i";
    my $t0 = now();
    sysopen(my $fh, $tmp, O_WRONLY | O_CREAT | O_EXCL, 0644) or die "create $tmp: $!";
    my $w = syswrite($fh, $data); die "short write" unless defined $w && $w == $size;
    $full = fullsync($fh); close($fh) or die "close: $!"; rename($tmp, $final) or die "rename: $!";
    sysopen(my $dh, $dir, O_RDONLY) or die "open dir: $!"; fullsync($dh); close($dh);
    push @v, (now() - $t0) * 1000;
  }
  report($label . ($full ? "(F_FULLFSYNC)" : "(fsync)"), \@v, 0); exit 0;
}
if ($cmd eq 'pctfile') {                   # label file
  my ($label, $file) = @ARGV; open my $f, '<', $file or die; my @v = map { chomp; $_ } <$f>; report($label, \@v, 0); exit 0;
}
if ($cmd eq 'stat' || $cmd eq 'read') {    # dir n samples size base
  my ($dir, $n, $samples, $size, $base) = @ARGV; my $step = step_for($n);
  my $seed = $cmd eq 'stat' ? 12345 % $n : 777 % $n; my (@v, $err, $bytes, $busy); $err = 0; $bytes = 0; $busy = 0;
  for my $k (0 .. $samples - 1) {
    my $path = "$dir/" . ($base + (($seed + $k * $step) % $n)) . ".binpb.zst"; my $t0 = now();
    if ($cmd eq 'stat') { my @st = stat($path); $err++ unless @st && $st[7] == $size; }
    else { my $got = 0; if (sysopen(my $fh, $path, O_RDONLY)) { my $buf; my $r;
             while (($r = sysread($fh, $buf, 65536)) > 0) { $got += $r } close($fh) } $err++ unless $got == $size; $bytes += $got; }
    my $ms = (now() - $t0) * 1000; push @v, $ms; $busy += $ms;
  }
  report($cmd, \@v, $err);
  printf "op=read_throughput mb_per_s=%.1f\n", $bytes / 1e6 / (($busy / 1000) || 1) if $cmd eq 'read';
  exit 0;
}
if ($cmd eq 'readdir' || $cmd eq 'scan') { # dir label
  my ($dir, $label) = @ARGV; my ($c, $tmp, $bytes) = (0, 0, 0); my $t0 = now();
  opendir(my $dh, $dir) or die "opendir: $!";
  while (defined(my $e = readdir($dh))) { next if $e eq '.' || $e eq '..';
    if ($e =~ /\.tmp-/) { $tmp++ } else { $c++ }
    if ($cmd eq 'scan') { my @st = lstat("$dir/$e"); $bytes += $st[7] if @st } }
  closedir($dh);
  printf "op=%s label=%s entries=%d temps=%d seconds=%.3f%s\n", $cmd, $label, $c, $tmp, now() - $t0,
    $cmd eq 'scan' ? " apparent_bytes=$bytes" : ""; exit 0;
}
if ($cmd eq 'timed') {                     # outfile cmd...
  my $out = shift @ARGV; open(my $old, '>&', \*STDOUT) or die; open(STDOUT, '>', $out) or die;
  my $t0 = now(); my $rc = system(@ARGV); my $t = now() - $t0; open(STDOUT, '>&', $old) or die;
  printf "op=%s seconds=%.3f rc=%d\n", $ARGV[0], $t, $rc >> 8; exit 0;
}
die "unknown helper command: $cmd\n";
PL

log() { echo "$@" | tee -a "$RES"; }
free_gb() { echo $(( $(df -Pk "$DIR_BASE" | awk 'NR==2{print $4}') / 1000000 )); }   # decimal GB

{
  echo "== P1 file-count results =="
  echo "started: $(date '+%Y-%m-%d %H:%M:%S %Z')"
  echo "files=$FILES size=$SIZE alloc=$ALLOC quick=$QUICK stat_samples=$STAT_SAMPLES read_samples=$READ_SAMPLES fsync_puts=$FSYNC_PUTS"
  echo "host: $(uname -srm); macOS $(sw_vers -productVersion 2>/dev/null || echo n/a); cpu $(sysctl -n machdep.cpu.brand_string 2>/dev/null || echo n/a); ram_bytes $(sysctl -n hw.memsize 2>/dev/null || echo n/a)"
  echo "volume: $(df -Pk "$DIR_BASE" | awk 'NR==2{print $1" "$6}')"
  diskutil info "$(df -Pk "$DIR_BASE" | awk 'NR==2{print $1}')" 2>/dev/null | grep -E 'File System Personality|Solid State|Volume Name|Protocol|Device / Media Name' | sed 's/^ *//'
  echo "power: $(pmset -g batt 2>/dev/null | head -1)"
} > "$RES"
cat "$RES"

echo "-- phase 1/7: early fsync puts (empty directory)"
perl "$HELPER" fsyncput "$DATA" 0 "$FSYNC_PUTS" "$SIZE" $(( BASE_NAME + FILES )) fsync_put_empty_dir | tee -a "$RES"

echo "-- phase 2/7: fill $FILES files in chunks of $CHUNK (write tmp, rename; no fsync)"
LAT="$OUT/lat-create.txt"; : > "$LAT"; DONE=0; T0=$SECONDS
while [ "$DONE" -lt "$FILES" ]; do
  N=$CHUNK; [ $(( FILES - DONE )) -lt "$N" ] && N=$(( FILES - DONE ))
  perl "$HELPER" fill "$DATA" "$DONE" "$N" "$SIZE" "$BASE_NAME" "$LAT" || { echo "fill failed at $DONE"; exit 1; }
  DONE=$(( DONE + N ))
  echo "   $DONE / $FILES files, $(( SECONDS - T0 )) s, free $(free_gb) GB"
  if [ "$(free_gb)" -lt "$ABORT_FREE_GB" ]; then echo "ABORT: free space below ${ABORT_FREE_GB} GB"; exit 1; fi
done
ELAPSED=$(( SECONDS - T0 )); [ "$ELAPSED" -gt 0 ] || ELAPSED=1
log "fill_seconds=$ELAPSED files_per_s=$(( FILES / ELAPSED ))"
perl "$HELPER" pctfile create "$LAT" | tee -a "$RES"

echo "-- phase 3/7: stat of $STAT_SAMPLES random files"
perl "$HELPER" stat "$DATA" "$FILES" "$STAT_SAMPLES" "$SIZE" "$BASE_NAME" | tee -a "$RES"

echo "-- phase 4/7: open+read of $READ_SAMPLES random files (cache is partly warm; no sudo purge)"
perl "$HELPER" read "$DATA" "$FILES" "$READ_SAMPLES" "$SIZE" "$BASE_NAME" | tee -a "$RES"

echo "-- phase 5/7: readdir of the whole directory (twice), then readdir + lstat of every entry"
perl "$HELPER" readdir "$DATA" first | tee -a "$RES"
perl "$HELPER" readdir "$DATA" repeat | tee -a "$RES"
perl "$HELPER" scan "$DATA" full_scan | tee -a "$RES"

echo "-- phase 6/7: du -sk (allocated size) and find count"
perl "$HELPER" timed "$OUT/du.out" du -sk "$DATA" | tee -a "$RES"
log "du_kb=$(awk '{print $1}' "$OUT/du.out")"
perl "$HELPER" timed "$OUT/find.out" find "$DATA" -type f | tee -a "$RES"
log "find_files=$(wc -l < "$OUT/find.out" | tr -d ' ')"

echo "-- phase 7/7: late fsync puts (directory now full)"
perl "$HELPER" fsyncput "$DATA" "$FSYNC_PUTS" "$FSYNC_PUTS" "$SIZE" $(( BASE_NAME + FILES )) fsync_put_full_dir | tee -a "$RES"
echo "finished: $(date '+%Y-%m-%d %H:%M:%S %Z')" | tee -a "$RES"

# ---- summary and verdict (plan.md P1 rule: keep C2-A if stat and read p99 <= 5 ms and readdir of the dir <= 60 s)
field() { grep "^op=$1 " "$RES" | head -1 | tr ' ' '\n' | sed -n "s/^$2=//p"; }
STAT_P99=$(field stat p99_ms); READ_P99=$(field read p99_ms)
RD_SEC=$(grep '^op=readdir label=first ' "$RES" | sed -n 's/.* seconds=\([0-9.]*\).*/\1/p')
STAT_ERR=$(field stat errors); READ_ERR=$(field read errors)
{
  echo "=== P1 SUMMARY (paste this block back) ==="
  grep -E '^(started|host|volume|files=|File System|Solid State|power)' "$RES"
  grep -E '^op=|^fill_seconds|^du_kb|^find_files|^finished' "$RES"
  if [ "$FILES" -ge 800000 ]; then
    V=KEEP_C2A; WHY=""
    awk -v x="$STAT_P99" 'BEGIN{exit !(x>5)}' && { V=SWITCH_C2B; WHY="$WHY stat_p99=${STAT_P99}ms>5;"; }
    awk -v x="$READ_P99" 'BEGIN{exit !(x>5)}' && { V=SWITCH_C2B; WHY="$WHY read_p99=${READ_P99}ms>5;"; }
    awk -v x="$RD_SEC" 'BEGIN{exit !(x>60)}' && { V=SWITCH_C2B; WHY="$WHY readdir=${RD_SEC}s>60;"; }
    if [ "${STAT_ERR:-1}" != 0 ] || [ "${READ_ERR:-1}" != 0 ]; then V=INVALID; WHY="$WHY sample errors stat=$STAT_ERR read=$READ_ERR;"; fi
    echo "verdict=$V $WHY (stat_p99_ms=$STAT_P99 read_p99_ms=$READ_P99 readdir_s=$RD_SEC; thresholds 5, 5, 60)"
  else
    echo "verdict=NONE (scaled run: $FILES files, needs 800000)"
  fi
  echo "=== END SUMMARY ==="
} | tee "$SUM"
echo "full results: $RES   summary: $SUM"
