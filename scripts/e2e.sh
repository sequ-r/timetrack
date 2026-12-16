#!/usr/bin/env bash
# End-to-end check for the manual time-tracking service.
#
# Runs a real service on a private socket (no session bus at all, #129)
# and drives it with the real CLI, so this exercises the same path a user takes.
#
# Two design choices keep this from being flaky:
#
#  - Totals are asserted as *deltas* after a known operation, not as absolute
#    sums. A week total depends on where "now" falls relative to the ISO week
#    boundary, so an absolute week assertion would fail every Sunday night and
#    pass every Tuesday. The all-time total has no such edge.
#  - Entry ids are extracted from the parenthesised UUID the CLI prints
#    rather than by grepping loosely, which also matches hex inside other
#    words and turns a one-id result into several.
set -uo pipefail

# Resolve the repository from the script's own location, so the script works
# from a clone anywhere rather than one hardcoded home directory.
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
SVC=$ROOT/target/release/timetrack-service
CLI=$ROOT/target/release/timetrack
WORK=$(mktemp -d "${TMPDIR:-/tmp}/tt-e2e.XXXXXX")
STORE=$WORK/store.json

pass=0; fail=0
ok()   { pass=$((pass+1)); printf '  ok   %s\n' "$1"; return 0; }
bad()  { fail=$((fail+1)); printf '  FAIL %s\n' "$1"; [ $# -gt 1 ] && printf '       %s\n' "$2"; return 0; }
check(){ # check <desc> <expected> <actual>
  if [ -z "$2" ] && [ -n "$3" ]; then
    bad "$1" "expected empty got [$3]"
  elif [ "$2" = "$3" ]; then ok "$1"; else bad "$1" "expected [$2] got [$3]"; fi
}
contains(){ # contains <desc> <needle> <haystack>
  if [ -z "$2" ]; then
    bad "$1" "test bug: an empty needle would pass vacuously"
    return 0
  fi
  case "$3" in *"$2"*) ok "$1";; *) bad "$1" "expected [$2] in [$(printf '%s' "$3" | head -3)]";; esac
}
refuses_with() { # refuses_with <desc> <needle> <output> <exit-code>
  if [ "$4" -eq 0 ]; then
    bad "$1" "exit 0 (expected refusal naming [$2]): $3"
  elif [ -z "$2" ]; then
    bad "$1" "test bug: an empty needle would pass vacuously"
  else
    case "$3" in *"$2"*) ok "$1";; *) bad "$1" "exit $4 but expected [$2] in [$3]";; esac
  fi
}
refuses() { # refuses <desc> <needle> <command...>
  local desc="$1" needle="$2"; shift 2
  local out rc
  out=$("$@" 2>&1); rc=$?
  refuses_with "$desc" "$needle" "$out" "$rc"
}

# Entries created and removed so far, so the final counts can be asserted
# exactly instead of against a magic floor that a change could silently break.
created=0; removed=0

# A UUID, for matching the ids the CLI prints (#148).
UUID='[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}'

# The entry id the CLI printed in parentheses.
id_of() {
  local id
  id=$(printf '%s' "$1" | grep -oE "\($UUID\)" | tr -d '()' | head -1)
  printf '%s' "${id:-missing-uuid}"
}

# The duration of a named entry. Matches the id as a whole field.
duration_of() {
  local out
  if ! out=$("$CLI" list 2>&1); then printf 'list-failed'; return; fi
  if [ -z "${1:-}" ]; then printf 'missing-id'; return; fi
  printf '%s\n' "$out" | sed -nE "s/^.[[:space:]]+([0-9:]+)[[:space:]]+$1[[:space:]].*/\1/p"
}

# How many entries are listed: one UUID per entry line. A failed list is
# reported loudly instead of looking like an empty store ("0").
listed() {
  local out
  if ! out=$("$CLI" list 2>&1); then printf 'list-failed'; return; fi
  printf '%s\n' "$out" | grep -cE "$UUID"
}

# Total entries in the store, independent of the list page limit.
total_entries() {
  local out
  if ! out=$("$CLI" snapshot 2>&1); then printf 'snapshot-failed'; return; fi
  printf '%s\n' "$out" | sed -nE 's/.*"total_entries":([0-9]+).*/\1/p'
}

# The all-time total, as HH:MM:SS. A failed status is reported loudly rather
# than becoming an empty string that could pass an equality check.
total() {
  local out
  if ! out=$("$CLI" status 2>&1); then printf 'status-failed'; return; fi
  printf '%s\n' "$out" | sed -nE 's/^all time:[[:space:]]+//p'
}

cleanup() {
  [ -n "${SVC_PID:-}" ] && kill "$SVC_PID" 2>/dev/null
  wait 2>/dev/null
  rm -rf "$WORK"
}
trap cleanup EXIT

echo "== starting the service on a private socket =="
# §16 hermeticity: the service socket is pointed into the rig, so the
# service binds it and every CLI below speaks only to the rig. Without
# this the rig could reach (and mutate) a real running service. No
# session bus is involved at all any more (#129) -- explicitly unsetting
# its address proves the point on every run.
unset DBUS_SESSION_BUS_ADDRESS
export TIMETRACK_SOCKET="$WORK/tt.sock"

# TZ pins the service's offset, so day bucketing is deterministic.
TZ=UTC "$SVC" "$STORE" >"$WORK/svc.log" 2>&1 &
SVC_PID=$!

# Poll through the CLI rather than grepping the log: a successful call is the
# real readiness signal, and it works identically after a restart.
wait_for_service() {
  for _ in $(seq 1 60); do
    "$CLI" status >/dev/null 2>&1 && return 0
    sleep 0.1
  done
  return 1
}

wait_for_service || { echo "service never became ready:"; cat "$WORK/svc.log"; exit 1; }
echo "  service up: $(head -1 "$WORK/svc.log")"

# A fresh install must be usable immediately: the service seeds a project, so
# the very first command works with no setup. This replaced the old
# "with no projects, nothing can be added" check, which is no longer the
# behaviour -- and which never tested anything anyway, since it ran after a
# project already existed.
echo
echo "== a fresh store is usable with no setup =="
# The service seeds a "General" project, so the first command works with no
# prior setup. This replaced the old "with no projects, nothing can be added"
# check, which is no longer the behaviour and never tested anything anyway --
# it ran after a project already existed.
out=$("$CLI" quick -m 5)
contains "quick add works with no setup" "added 00:05:00" "$out"
FIRST=$(id_of "$out")
created=$((created+1))
# Prove the seed is really there by naming it, then undo the probe entry so the
# exact total assertions further down start from zero.
out=$("$CLI" add -p General -S -30 -E 0 -d "probe")
contains "the seeded project is selectable by name" "added 00:30:00" "$out"
created=$((created+1))
PROBE=$(id_of "$out")
"$CLI" delete "$FIRST" >/dev/null; removed=$((removed+1))
"$CLI" delete "$PROBE" >/dev/null; removed=$((removed+1))
check "both probe entries removed" "0" "$(listed)"

echo
echo "== CLI-only surface: bare is status, --json, no tui =="
# §18/ADR 0016: bare `timetrack` is the between-commands glance -- the same
# first line as `status` (week total first, the hero rule in text) -- and it
# exits at once instead of opening a UI.
check "bare timetrack prints the status" "$("$CLI" status)" "$("$CLI")"
case "$("$CLI" | head -1)" in "this week:"*) ok "bare output starts with the week total";; *) bad "bare output starts with the week total" "$("$CLI" | head -1)";; esac
out=$("$CLI" status --json)
contains "status --json carries the week total" '"total_ms":0' "$out"
contains "status --json names the week" '"week"' "$out"
out=$("$CLI" list --json)
check "list --json of an empty store is an empty array" "[]" "$out"
"$CLI" tui >/dev/null 2>&1 \
  && bad "the tui subcommand is gone" "exit 0" || ok "the tui subcommand is gone"

echo
echo "== the last project cannot be deleted =="
# The service seeds one project, so right now it is the last one and the core
# refuses to delete it. This runs before any other project exists, so the
# refusal needs no cleanup and leaves the ids the later sections use untouched.
out=$("$CLI" delete-project "General" 2>&1); delete_rc=$?
refuses_with "the last project cannot be deleted" "cannot delete the last project" "$out" "$delete_rc"

echo
echo "== projects =="
out=$("$CLI" project "Work"); contains "create Work" "created project" "$out"
WORK_ID=$(id_of "$out")
refuses "duplicate name refused" "already exists" "$CLI" project "General"
out=$("$CLI" project "Home"); contains "create Home" "created project" "$out"
HOME_ID=$(id_of "$out")
# Ids are UUIDs (#148): every section below names projects through these
# captured ids (or by name), never by position.

echo
echo "== projects rename and recolour =="
# A fourth project, so the renames below never disturb Work/Home/General
# and no later absolute total moves.
out=$("$CLI" project "RenameMe"); contains "create RenameMe" "created project" "$out"
RENAME_ID=$(id_of "$out")
out=$("$CLI" rename "$RENAME_ID" Renamed)
contains "rename reports old and new" "renamed RenameMe to Renamed ($RENAME_ID)" "$out"
out=$("$CLI" recolour "$RENAME_ID" 2ea043)
contains "recolour reports the colour" "recoloured Renamed ($RENAME_ID) to #2ea043" "$out"
# An unambiguous id prefix renames just like the full id (#148): all but
# the last character still names exactly this project.
out=$("$CLI" rename "${RENAME_ID%?}" "RenamedAgain")
contains "rename by id prefix" "renamed Renamed to RenamedAgain ($RENAME_ID)" "$out"
out=$("$CLI" rename "$RENAME_ID" "Renamed")
contains "rename back by full id" "renamed RenamedAgain to Renamed ($RENAME_ID)" "$out"
SNAP_JSON=$("$CLI" snapshot)
if AGREE=$(printf '%s' "$SNAP_JSON" | python3 -c '
import json, sys
snap = json.load(sys.stdin)
probs = []
ps = {p["name"]: p for p in snap["projects"]}
if "Renamed" not in ps:
    probs.append("Renamed missing")
if ps.get("Renamed", {}).get("colour") != 0x2EA043:
    probs.append("Renamed not recoloured")
print("ok" if not probs else ";".join(probs))
'); then
  check "rename and recolour reached the snapshot" "ok" "$AGREE"
else
  bad "rename and recolour reached the snapshot" "could not parse the snapshot"
fi
refuses "rename of an unknown id fails" "no project with id" "$CLI" rename p99 X
refuses "blank rename refused" "cannot be blank" "$CLI" rename "$RENAME_ID" ""
refuses "duplicate rename refused" "already exists" "$CLI" rename "$RENAME_ID" Work
refuses "bad hex refused" "RRGGBB" "$CLI" recolour "$RENAME_ID" zzzzzz
refuses "recolour of an unknown id fails" "no project with id" "$CLI" recolour p99 2ea043

echo
echo "== deleting a project =="
# A scratch project, created and deleted inside this section, leaving the
# ids the later sections use untouched.
out=$("$CLI" project "Scratch"); contains "create Scratch" "created project" "$out"
out=$("$CLI" add -p Scratch -S -30 -E 0 -d "scratch"); SC=$(id_of "$out"); created=$((created+1))
# A project that still has entries cannot be deleted, and the refusal says
# why. The project survives it.
out=$("$CLI" delete-project "Scratch" 2>&1); scratch_rc=$?
refuses_with "a project with entries is refused" "still has entries" "$out" "$scratch_rc"
# The project survived the refusal: once its entry is gone the same command
# deletes it.
"$CLI" delete "$SC" >/dev/null; removed=$((removed+1))
out=$("$CLI" delete-project "Scratch")
contains "the scratch project is deleted" "deleted project Scratch" "$out"
# And it is really gone.
refuses "the deleted project is gone" "no project with id" "$CLI" delete-project "Scratch"
check "the scratch entry left nothing behind" "0" "$(listed)"

echo
echo "== set-text, set-project and unarchive =="
# One scratch entry for the editing commands: added and removed here, so
# no later absolute total moves.
out=$("$CLI" add -p Work -S -60 -E -30 -d "editable")
EE=$(id_of "$out"); created=$((created+1))
out=$("$CLI" set-text "$EE" "edited")
contains "text rewritten" "set text on $EE to \"edited\"" "$out"
if "$CLI" list | grep -E " $EE " | grep -q "edited"; then
  ok "new text reads back in the list"
else
  bad "new text reads back in the list" "edited missing"
fi
out=$("$CLI" set-project "$EE" Home)
contains "entry moved projects" "moved $EE to Home ($HOME_ID)" "$out"
contains "export shows the new project" "$EE,Home," "$("$CLI" export --scope all | grep -E "^$EE,")"
refuses "set-text of an unknown id fails" "no entry with id" "$CLI" set-text e9999 "x"
refuses "set-project of an unknown entry fails" "no entry with id" "$CLI" set-project e9999 Work
refuses "set-project onto an unknown project fails" "no project with id" "$CLI" set-project "$EE" Nope
"$CLI" delete "$EE" >/dev/null; removed=$((removed+1))
check "scratch entry removed" "0" "$(listed)"
# Archive by id, unarchive by name: the snapshot must show both
# transitions, and the last one leaves history untouched.
out=$("$CLI" archive "$HOME_ID")
contains "archived" "archived" "$out"
out=$("$CLI" unarchive "Home")
contains "unarchived" "unarchived Home ($HOME_ID)" "$out"
SNAP_JSON=$("$CLI" snapshot)
if AGREE=$(printf '%s' "$SNAP_JSON" | python3 -c '
import json, sys
snap = json.load(sys.stdin)
probs = []
ps = {p["name"]: p for p in snap["projects"]}
if ps.get("Home", {}).get("archived", True) is not False:
    probs.append("Home not unarchived")
print("ok" if not probs else ";".join(probs))
'); then
  check "unarchive restored the project" "ok" "$AGREE"
else
  bad "unarchive restored the project" "could not parse the snapshot"
fi
refuses "unarchive of an unknown id fails" "no project with id" "$CLI" unarchive p99

echo
echo "== unambiguous id prefixes work like full ids (#148) =="
# A scratch entry addressed only by prefix: created with a project
# prefix, edited by entry prefix, deleted by entry prefix. All but the
# last character still names exactly one id.
out=$("$CLI" add -p "${WORK_ID%?}" -S -60 -E -30 -d "prefixed")
PE=$(id_of "$out"); created=$((created+1))
PSHORT="${PE%?}"
out=$("$CLI" set-text "$PSHORT" "prefixed-again")
contains "set-text by prefix" "set text on $PE to \"prefixed-again\"" "$out"
out=$("$CLI" shorten "$PSHORT" -E -45)
contains "shorten by prefix" "shortened to 00:15:00" "$out"
"$CLI" delete "$PSHORT" >/dev/null; removed=$((removed+1))
"$CLI" list | grep -qE " $PE " && bad "prefix-deleted entry is gone" "still listed" || ok "prefix-deleted entry is gone"
check "scratch entry removed" "0" "$(listed)"

echo
echo "== method 1: explicit start and end =="
out=$("$CLI" add -p Work -S -120 -E -60 -d "writing")
contains "explicit interval added" "added 01:00:00" "$out"
E1=$(id_of "$out"); created=$((created+1))
check "duration reads back as 1h" "01:00:00" "$(duration_of "$E1")"
check "all-time is 1h" "01:00:00" "$(total)"

echo
echo "== a backwards interval is refused and stores nothing =="
before=$(listed)
refuses "backwards refused" "must not end before" "$CLI" add -p Work -S -60 -E -300 -d "backwards"
check "nothing was written" "$before" "$(listed)"

echo
echo "== method 2: duration ending now =="
out=$("$CLI" duration -p Work -f 30m -d "review")
contains "30m added" "added 00:30:00" "$out"
created=$((created+1))
check "all-time is 1h30m" "01:30:00" "$(total)"

echo
echo "== method 3: duration ending in the past =="
out=$("$CLI" past -p Work -f 90m -E -120 -d "meeting")
contains "90m in the past added" "added 01:30:00" "$out"
created=$((created+1))
check "all-time is 3h" "03:00:00" "$(total)"

echo
echo "== method 4: quick add, and its undo =="
out=$("$CLI" quick -p Work -m 15)   # `-m` is the short flag for --minutes
contains "quick add 15m" "added 00:15:00" "$out"
contains "undo hint printed" "undo with" "$out"
Q=$(id_of "$out"); created=$((created+1))
check "quick-add is marked with +" "1" "$("$CLI" list | grep -cE "^\+ .* $Q ")"

refuses "bad bucket refused" "quick add takes one of" "$CLI" quick -p Work -m 7

out=$("$CLI" undo "$Q")
contains "undo removed it" "undid quick add" "$out"
removed=$((removed+1))
check "undo removed exactly the 15m it added" "03:00:00" "$(total)"
"$CLI" list | grep -qE " $Q " && bad "undone entry is gone" "still listed" || ok "undone entry is gone"

echo
echo "== undo refuses a hand-entered entry =="
refuses "undo guard" "not created by a quick add" "$CLI" undo "$E1"
"$CLI" list | grep -qE " $E1 " && ok "hand-entered entry survived undo" || bad "hand-entered entry survived undo" "it was deleted"

echo
echo "== shortening keeps the entry =="
out=$("$CLI" shorten "$E1" -E -90)
contains "shortened" "shortened to" "$out"
check "shortened to 30m" "00:30:00" "$(duration_of "$E1")"
check "shortening removed exactly 30m" "02:30:00" "$(total)"
"$CLI" list | grep -qE " $E1 " && ok "entry still present after shortening" || bad "entry still present" "it was deleted"

echo
echo "== delete is explicit =="
out=$("$CLI" quick -p Home -m 5)
E3=$(id_of "$out"); created=$((created+1))
out=$("$CLI" delete "$E3")
contains "deleted" "deleted" "$out"
removed=$((removed+1))
"$CLI" list | grep -qE " $E3 " && bad "deleted entry is gone" "still listed" || ok "deleted entry is gone"
refuses "deleting an unknown id fails" "no entry with id" "$CLI" delete "e9999"

echo
echo "== overlap is counted twice, by design =="
"$CLI" add -p Work -S -240 -E -120 -d "a" >/dev/null; created=$((created+1))
"$CLI" add -p Work -S -180 -E -60  -d "b" >/dev/null; created=$((created+1))
# Two 2h entries overlapping by an hour sum to 4h. A wall-clock union would
# give 3h, and the requirement is explicitly the sum.
check "overlapping entries both counted" "06:30:00" "$(total)"

echo
echo "== the week total is reported and never exceeds the all-time total =="
out=$("$CLI" status)
contains "status reports the week" "this week:" "$out"
contains "status reports the month" "this month:" "$out"
week=$(printf '%s' "$out" | sed -nE 's/^this week:[[:space:]]+([0-9:]+).*/\1/p')
all=$(total)
[ -n "$week" ] && ok "week total present ($week)" || bad "week total present" "empty"
if printf '%s' "$week" | grep -qE '^[0-9]+:[0-5][0-9]:[0-5][0-9]$' \
  && printf '%s' "$all" | grep -qE '^[0-9]+:[0-5][0-9]:[0-5][0-9]$'; then
  :
else
  bad "totals are HH:MM:SS" "week=$week all=$all"
fi
# A week is a subset of all time, so it can only be smaller or equal. Compare
# seconds numerically, not strings, so crossing 100h cannot invert the order.
hms_to_s() { printf '%s\n' "$1" | awk -F: '{print ($1*3600)+($2*60)+$3}'; }
if [ -n "$week" ] && [ -n "$all" ] && [ "$(hms_to_s "$week")" -le "$(hms_to_s "$all")" ]; then
  ok "week total is within the all-time total"
else
  bad "week total within all-time" "week=$week all=$all"
fi
# The month is a subset of all time, so the same relationship holds one
# level up. (Week vs month has no fixed order -- a week straddling the 1st
# holds days from last month -- so only the all-time bound is asserted.)
month=$(printf '%s' "$out" | sed -nE 's/^this month:[[:space:]]+([0-9:]+).*/\1/p')
[ -n "$month" ] && ok "month total present ($month)" || bad "month total present" "empty"
if printf '%s' "$month" | grep -qE '^[0-9]+:[0-5][0-9]:[0-5][0-9]$' \
  && [ -n "$all" ] && [ "$(hms_to_s "$month")" -le "$(hms_to_s "$all")" ]; then
  ok "month total is within the all-time total"
else
  bad "month total within all-time" "month=$month all=$all"
fi

echo
echo "== a day over 24h is flagged, not refused =="
for i in 1 2 3; do
  "$CLI" add -p Work -S -900 -E -60 -d "long $i" >/dev/null; created=$((created+1))
done
contains "24h warning shown" "more than 24h" "$("$CLI" status)"
# The point of the requirement: the data is kept even though it is implausible.
check "all three long entries were stored" "$((created-removed))" "$(listed)"

echo
echo "== split divides one entry in two, total unchanged =="
# Wall-clock moments, so every boundary is exact: relative moments drift by
# the seconds between two CLI calls, which would turn 00:30:00 into 00:29:59.
out=$("$CLI" add -p Work -S 09:00 -E 10:00 -d "splittable")
E_SPLIT=$(id_of "$out"); created=$((created+1))
out=$("$CLI" split "$E_SPLIT" --at 09:30)
contains "split reports both halves" "00:30:00" "$out"
H1=$(printf '%s' "$out" | grep -oE "\($UUID\)" | tr -d '()' | sed -n '1p')
H2=$(printf '%s' "$out" | grep -oE "\($UUID\)" | tr -d '()' | sed -n '2p')
created=$((created+1))
check "first half is 30m" "00:30:00" "$(duration_of "$H1")"
check "second half is 30m" "00:30:00" "$(duration_of "$H2")"
check "splitting changed nothing in the total" "49:30:00" "$(total)"

echo
echo "== merge fuses entries and states the delta =="
# The halves touch at exactly 09:30, so joining them is lossless.
out=$("$CLI" merge "$H1" "$H2" --yes)
contains "touching merge is lossless" "total unchanged" "$out"
removed=$((removed+1))
check "merged back to one hour" "01:00:00" "$(duration_of "$H1")"
check "total still 49:30" "49:30:00" "$(total)"
# Two overlapping hours: the union is 90 minutes, so merging states the
# 30-minute shrink up front (REQUIREMENTS §8) and the total drops by it.
out=$("$CLI" add -p Work -S 09:00 -E 10:00 -d "ov1"); OV1=$(id_of "$out"); created=$((created+1))
out=$("$CLI" add -p Work -S 09:30 -E 10:30 -d "ov2"); OV2=$(id_of "$out"); created=$((created+1))
check "two overlapping hours added" "51:30:00" "$(total)"
out=$("$CLI" merge "$OV1" "$OV2" --yes)
contains "merge states the shrink" "total shrinks by 00:30:00" "$out"
MOV=$(id_of "$out"); removed=$((removed+1))
check "overlapping merge dropped the 30m overlap" "51:00:00" "$(total)"

echo
echo "== split and merge refuse bad input without changing anything =="
before=$(listed)
refuses "split outside the entry refused" "split point is outside" "$CLI" split "$E_SPLIT" --at 11:00
refuses "split of an unknown id fails" "no entry with id" "$CLI" split e9999 --at -90
refuses "merge needs two entries" "need two" "$CLI" merge "$E_SPLIT" --yes
out=$("$CLI" merge "$E_SPLIT" "$MOV" </dev/null 2>&1); merge_rc=$?
refuses_with "merge without --yes refuses off-terminal" "re-run with --yes" "$out" "$merge_rc"
out=$("$CLI" quick -p Home -m 5); HX=$(id_of "$out"); created=$((created+1))
refuses "merge across projects refused" "different projects" "$CLI" merge "$E_SPLIT" "$HX" --yes
"$CLI" delete "$HX" >/dev/null; removed=$((removed+1))
check "refusals stored nothing" "$before" "$(listed)"
check "counts still balance" "$((created-removed))" "$(listed)"

echo
echo "== persistence across a service restart =="
before_all=$(total)
before_n=$(listed)
kill "$SVC_PID"; wait "$SVC_PID" 2>/dev/null
TZ=UTC "$SVC" "$STORE" >>"$WORK/svc.log" 2>&1 &
SVC_PID=$!
wait_for_service || { echo "service did not come back"; cat "$WORK/svc.log"; exit 1; }
check "all-time total survived the restart" "$before_all" "$(total)"
check "every entry survived the restart" "$before_n" "$(listed)"

echo
echo "== ids do not collide after a restart =="
out=$("$CLI" add -p Work -S -30 -E 0 -d "after restart")
NEW=$(id_of "$out"); created=$((created+1))
# Whole-field match on the full UUID.
check "new id appears exactly once" "1" "$("$CLI" list | grep -cE " $NEW ")"
# And the id is a fresh UUID (#148), not a restarted counter.
check "new id is a UUID ($NEW)" "1" "$(printf '%s' "$NEW" | grep -cE "^$UUID$")"

echo
echo "== a named timezone restarts cleanly and keeps every total =="
# A process's TZ is fixed at launch, hence the restart; a named zone must
# bucket through the tz database rather than falling back to UTC, without
# moving any total. (The *system* zone is re-read live — #102.)
before_all=$(total)
before_n=$(listed)
kill "$SVC_PID"; wait "$SVC_PID" 2>/dev/null
TZ=Europe/Rome "$SVC" "$STORE" >>"$WORK/svc.log" 2>&1 &
SVC_PID=$!
wait_for_service || { echo "service did not come back on Europe/Rome"; cat "$WORK/svc.log"; exit 1; }
check "all-time total survived the timezone restart" "$before_all" "$(total)"
check "every entry survived the timezone restart" "$before_n" "$(listed)"
SNAP_JSON=$("$CLI" snapshot)
if AGREE=$(printf '%s' "$SNAP_JSON" | python3 -c '
import json, sys
snap = json.load(sys.stdin)
probs = []
if snap.get("tz") != "Europe/Rome":
    probs.append("tz is %r, not Europe/Rome" % snap.get("tz"))
if snap.get("local_offset_ms") not in (3_600_000, 7_200_000):
    probs.append("offset %r is not a Rome offset" % snap.get("local_offset_ms"))
if snap["all"]["total_ms"] != snap["total_ms"]:
    probs.append("aggregates disagree after the restart")
if snap["total_ms"] <= 0:
    probs.append("restart lost the totals")
print("ok" if not probs else ";".join(probs))
'); then
  check "the snapshot names its zone and agrees with itself" "ok" "$AGREE"
else
  bad "the snapshot names its zone and agrees with itself" "could not parse the snapshot"
fi
out=$("$CLI" status)
contains "status still reports the week on a named zone" "this week:" "$out"
contains "status still reports the month on a named zone" "this month:" "$out"
# Back to UTC for the remaining sections, so wall-clock assertions below
# run in the same zone as the entries were written in.
kill "$SVC_PID"; wait "$SVC_PID" 2>/dev/null
TZ=UTC "$SVC" "$STORE" >>"$WORK/svc.log" 2>&1 &
SVC_PID=$!
wait_for_service || { echo "service did not come back on UTC"; cat "$WORK/svc.log"; exit 1; }
check "all-time total survived the return to UTC" "$before_all" "$(total)"

echo
echo "== an unusable timezone refuses to start (#102) =="
# Strict resolution: a typo'd TZ must stop the service with a message
# naming it, never silently run in UTC. This is a second throwaway
# process (it exits before ever asking for the bus name), so the live
# service above is untouched.
if badtz_out=$(TZ=Europe/Romeo timeout 5 "$SVC" "$WORK/badtz.json" 2>&1); then
  bad "service with TZ=Europe/Romeo exits" "it started anyway: $badtz_out"
else
  ok "service with TZ=Europe/Romeo exits"
fi
contains "the refusal names the bad zone" "Europe/Romeo" "$badtz_out"

echo
echo "== archiving keeps history in the totals =="
before_all=$(total)
out=$("$CLI" archive "General")
contains "archived" "archived" "$out"
contains "history is preserved in the message" "stay in historical totals" "$out"
check "all-time unchanged by archiving" "$before_all" "$(total)"

echo
echo "== the store is authoritative and versioned =="
# §17: the service arg still names store.json, but the data lives in the
# SQLite database beside it -- and a fresh rig never creates a JSON store.
# (Schema versioning itself is pinned by timetrack-store's unit tests.)
[ -f "$WORK/store.db" ] && ok "the SQLite database sits beside the store path" || bad "the SQLite database sits beside the store path" "no $WORK/store.db"
check "the database is a SQLite file" "SQLite format 3" "$(head -c 15 "$WORK/store.db")"
[ ! -e "$STORE" ] && ok "no JSON store is created any more" || bad "no JSON store is created any more" "$STORE exists"

echo
echo "== CSV export writes a file with the spec columns =="
"$CLI" export --scope all --out "$WORK/export.csv" >/dev/null
check "export header" "id,project,description,started_at,ended_at,duration_hms,duration_minutes,source,note" "$(head -1 "$WORK/export.csv")"
contains "export has a data row" "manual" "$(cat "$WORK/export.csv")"
if AGREE=$(python3 - "$WORK/export.csv" <<'PY'
import csv, datetime, re, sys
problems = []
with open(sys.argv[1], newline="") as f:
    rows = list(csv.DictReader(f))
if not rows:
    problems.append("no data rows")
stamp = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}$")
for idx, row in enumerate(rows, start=2):
    for field in ("started_at", "ended_at"):
        if not stamp.fullmatch(row.get(field, "")):
            problems.append("row %d %s=%r not ISO 8601" % (idx, field, row.get(field)))
    try:
        start = datetime.datetime.fromisoformat(row["started_at"])
        end = datetime.datetime.fromisoformat(row["ended_at"])
        endpoint_diff = int((end - start).total_seconds())
        m_hms = re.fullmatch(r"(\d+):([0-5]\d):([0-5]\d)", row.get("duration_hms", ""))
        if not m_hms:
            problems.append("row %d duration_hms=%r not HH:MM:SS" % (idx, row.get("duration_hms")))
            continue
        h, m, s = map(int, m_hms.groups())
        duration_secs = h * 3600 + m * 60 + s
        # Timestamps are displayed whole seconds while stored intervals keep
        # milliseconds, so truncating both endpoints can differ from the
        # floored duration by at most one second.
        if abs(duration_secs - endpoint_diff) > 1:
            problems.append(
                "row %d duration_hms %s vs endpoint difference %ds"
                % (idx, row["duration_hms"], endpoint_diff)
            )
        if row.get("duration_minutes") != str(duration_secs // 60):
            problems.append(
                "row %d duration_minutes %r != %d"
                % (idx, row.get("duration_minutes"), duration_secs // 60)
            )
    except Exception as exc:
        problems.append("row %d unparseable row: %s" % (idx, exc))
print("ok" if not problems else ";".join(problems))
PY
); then
  check "export timestamps are ISO 8601 and durations agree" "ok" "$AGREE"
else
  bad "export timestamps are ISO 8601 and durations agree" "could not parse the CSV"
fi
# Week and month scopes write the same shape, narrowed: each must hold at
# least one of the recent entries and no more than all-time. (Week vs month
# has no fixed order -- a week straddling the 1st holds days from last
# month -- so only the all-time bound is asserted.)
"$CLI" export --scope week --out "$WORK/export-week.csv" >/dev/null
contains "week export header" "id,project,description,started_at,ended_at" "$(head -1 "$WORK/export-week.csv")"
"$CLI" export --scope month --out "$WORK/export-month.csv" >/dev/null
contains "month export header" "id,project,description,started_at,ended_at" "$(head -1 "$WORK/export-month.csv")"
all_rows=$(($(wc -l <"$WORK/export.csv") - 1))
week_rows=$(($(wc -l <"$WORK/export-week.csv") - 1))
month_rows=$(($(wc -l <"$WORK/export-month.csv") - 1))
if [ "$all_rows" -gt 0 ] && [ "$week_rows" -gt 0 ] && [ "$month_rows" -gt 0 ] \
  && [ "$week_rows" -le "$all_rows" ] && [ "$month_rows" -le "$all_rows" ]; then
  ok "scoped exports narrow non-empty rows (week $week_rows, month $month_rows, all $all_rows)"
else
  bad "scoped exports narrow non-empty rows" "week=$week_rows month=$month_rows all=$all_rows"
fi
refuses "bad scope refused" "unknown export scope" "$CLI" export --scope bogus
# Chosen week/month via --at (ticket #24): 14 days back is always a different
# ISO week from today and 40 days back always a different calendar month, in
# any month, so these hold every day of the year. Kept entries, so `created`
# tracks them for the exact counts elsewhere.
"$CLI" add -p Work -S -20160 -E -20100 -d "chosen-week-old" >/dev/null; created=$((created+1))
"$CLI" add -p Work -S -60 -E -30 -d "chosen-week-new" >/dev/null; created=$((created+1))
"$CLI" add -p Work -S -57660 -E -57600 -d "chosen-month-old" >/dev/null; created=$((created+1))
OLD_WEEK_DAY=$(date -u -d '14 days ago' +%F)
NEW_DAY=$(date -u +%F)
OLD_MONTH_DAY=$(date -u -d '40 days ago' +%F)
"$CLI" export --scope week --at "$OLD_WEEK_DAY" --out "$WORK/export-chosen-week.csv" >/dev/null
contains "chosen week holds the old entry" "chosen-week-old" "$(cat "$WORK/export-chosen-week.csv")"
if grep -q "chosen-week-new" "$WORK/export-chosen-week.csv"; then
  bad "chosen week excludes this week" "chosen-week-new leaked in"
else
  ok "chosen week excludes this week"
fi
"$CLI" export --scope week --at "$NEW_DAY" --out "$WORK/export-current-week.csv" >/dev/null
contains "current week holds the new entry" "chosen-week-new" "$(cat "$WORK/export-current-week.csv")"
if grep -q "chosen-week-old" "$WORK/export-current-week.csv"; then
  bad "current week excludes the old week" "chosen-week-old leaked in"
else
  ok "current week excludes the old week"
fi
chosen_week_rows=$(($(wc -l <"$WORK/export-chosen-week.csv") - 1))
if [ "$chosen_week_rows" -gt 0 ] && [ "$chosen_week_rows" -le "$all_rows" ]; then
  ok "chosen week is non-empty and narrows all-time ($chosen_week_rows <= $all_rows)"
else
  bad "chosen week is non-empty and narrows all-time" "week=$chosen_week_rows all=$all_rows"
fi
"$CLI" export --scope month --at "$OLD_MONTH_DAY" --out "$WORK/export-chosen-month.csv" >/dev/null
contains "chosen month holds the old entry" "chosen-month-old" "$(cat "$WORK/export-chosen-month.csv")"
if grep -q "chosen-week-new" "$WORK/export-chosen-month.csv"; then
  bad "chosen month excludes this month" "chosen-week-new leaked in"
else
  ok "chosen month excludes this month"
fi
chosen_month_rows=$(($(wc -l <"$WORK/export-chosen-month.csv") - 1))
if [ "$chosen_month_rows" -gt 0 ] && [ "$chosen_month_rows" -le "$all_rows" ]; then
  ok "chosen month is non-empty and narrows all-time ($chosen_month_rows <= $all_rows)"
else
  bad "chosen month is non-empty and narrows all-time" "month=$chosen_month_rows all=$all_rows"
fi
"$CLI" export --scope all --at "$OLD_MONTH_DAY" --out "$WORK/export-all-anchored.csv" >/dev/null
"$CLI" export --scope all --out "$WORK/export-all-plain.csv" >/dev/null
if cmp -s "$WORK/export-all-anchored.csv" "$WORK/export-all-plain.csv"; then
  ok "all ignores the anchor"
else
  bad "all ignores the anchor" "anchored all-time differed"
fi
contains "stdout export carries the header" "id,project,description" "$("$CLI" export --scope all)"
out=$("$CLI" export --scope all --out "$WORK/export-said.csv")
contains "file export names the count" "exported " "$out"
contains "file export names the scope and period" "(all time) to" "$out"
contains "file export names the file" "export-said.csv" "$out"
contains "old week spelling keeps working" "id,project" "$("$CLI" export --scope this-week | head -1)"
refuses "bad anchor refused" "bogus" "$CLI" export --scope week --at bogus

echo
echo "== service aggregates agree on a large store =="
# The Projects tab reads its week and all-time columns from the snapshot's
# aggregates. If the all-time breakdown drifted from the entries, the tab
# would show disagreeing totals -- so grow the store past a handful of
# entries and compare the aggregates against the entries in the same
# snapshot. Uneven per-project durations keep the comparison honest.
for i in $(seq 1 15); do
  "$CLI" add -p Work -S -600 -E -540 -d "bulk work $i" >/dev/null; created=$((created+1))
  "$CLI" add -p Home -S -300 -E -270 -d "bulk home $i" >/dev/null; created=$((created+1))
done
SNAP_JSON=$("$CLI" snapshot)
if AGREE=$(printf '%s' "$SNAP_JSON" | python3 -c '
import json, sys
snap = json.load(sys.stdin)
probs = []
if not snap["entries"]:
    probs.append("snapshot carries no entries")
if not snap["projects"]:
    probs.append("snapshot carries no projects")
if snap["all"]["total_ms"] != snap["total_ms"]:
    probs.append("all.total_ms != total_ms")
if snap["total_ms"] <= 0:
    probs.append("all-time total is not positive")
if snap["all"]["entry_count"] != len(snap["entries"]):
    probs.append("all.entry_count != len(entries)")
sums = {}
for e in snap["entries"]:
    sums[e["project_id"]] = sums.get(e["project_id"], 0) + max(0, e["ended_at"] - e["started_at"])
if sums != snap["all"]["per_project"]:
    probs.append("per_project mismatch: %s vs %s" % (sums, snap["all"]["per_project"]))
if not sums:
    probs.append("no per-project sums were checked")
print("ok" if not probs else ";".join(probs))
'); then
  check "all-time aggregates agree with non-empty entries" "ok" "$AGREE"
else
  bad "all-time aggregates agree with non-empty entries" "could not parse the snapshot"
fi

# Every mutation above landed in the one database beside the store path.
[ -f "$WORK/store.db" ] && ok "mutations persisted to the database" || bad "mutations persisted to the database" "no $WORK/store.db"

echo
echo "== the socket transport needs no bus =="
# The dual-serve point (§16/ADR 0013): with no session bus address at
# all, the CLI still reaches the service -- over the rig socket alone.
[ -S "$WORK/tt.sock" ] && ok "the service socket sits in the rig" || bad "the service socket sits in the rig" "no $WORK/tt.sock"
out=$(env -u DBUS_SESSION_BUS_ADDRESS "$CLI" status)
contains "status answers over the socket with no bus" "this week:" "$out"
out=$(env -u DBUS_SESSION_BUS_ADDRESS "$CLI" status --json)
contains "JSON status answers over the socket with no bus" '"week"' "$out"

echo
echo "== old/new export compat =="
# Old-scope call against the new service still serves current periods (the
# compat the rig can cover: only the new binary exists here, so there is no
# old-service binary to run the new anchored call against in CI). The reverse
# — a chosen anchor against an old service refusing with a version message
# rather than serving a wrong file — is pinned at the CLI/proto seam by unit
# test (`anchored_export_against_an_old_service_refuses_as_version_mismatch`,
# `export_anchor_accepts_days_and_moments`), not gold-plated into e2e.
"$CLI" export --scope week --out "$WORK/export-compat-week.csv" >/dev/null
contains "old week call serves the current week" "id,project,description" "$(head -1 "$WORK/export-compat-week.csv")"
"$CLI" export --scope month --out "$WORK/export-compat-month.csv" >/dev/null
contains "old month call serves the current month" "id,project,description" "$(head -1 "$WORK/export-compat-month.csv")"
"$CLI" export --scope all --out "$WORK/export-compat-all.csv" >/dev/null
compat_week_rows=$(($(wc -l <"$WORK/export-compat-week.csv") - 1))
compat_month_rows=$(($(wc -l <"$WORK/export-compat-month.csv") - 1))
compat_all_rows=$(($(wc -l <"$WORK/export-compat-all.csv") - 1))
if [ "$compat_all_rows" -gt 0 ] && [ "$compat_week_rows" -gt 0 ] && [ "$compat_month_rows" -gt 0 ] \
  && [ "$compat_week_rows" -le "$compat_all_rows" ] && [ "$compat_month_rows" -le "$compat_all_rows" ]; then
  ok "old calls narrow non-empty all-time (week $compat_week_rows, month $compat_month_rows, all $compat_all_rows)"
else
  bad "old calls narrow non-empty all-time" "week=$compat_week_rows month=$compat_month_rows all=$compat_all_rows"
fi

echo
echo "== search and import (#131, #132) =="
out=$("$CLI" list --search "zzznomatch")
check "search with no match says so" "no entries match" "$out"
# Re-importing our own export must be a no-op dry run: every row is
# already present at the export's whole-second precision.
"$CLI" export --scope all --out "$WORK/reimport.csv" >/dev/null
out=$("$CLI" import "$WORK/reimport.csv" --dry-run)
contains "re-importing our own export imports nothing" "would import 0 entries" "$out"
cat >"$WORK/incoming.csv" <<'CSV'
id,project,description,started_at,ended_at,duration_hms,duration_minutes,source,note
x1,Imported,from file,2026-01-05T10:00:00,2026-01-05T11:00:00,01:00:00,60,manual,
CSV
out=$("$CLI" import "$WORK/incoming.csv")
contains "a foreign row imports" "imported 1 entries" "$out"
contains "its project was created" "1 project(s) created" "$out"
out=$("$CLI" list --search "from file")
contains "the imported entry is searchable" "from file" "$out"
out=$("$CLI" import "$WORK/incoming.csv")
contains "importing it again skips it" "imported 0 entries" "$out"
created=$((created+1))
# A semantically bad late row must import nothing at all (#132): the
# good first row (and its new project) must not be left behind when
# the second row ends before it starts.
before_count=$(listed); before_total=$(total)
cat >"$WORK/bad-import.csv" <<'CSV'
id,project,description,started_at,ended_at,duration_hms,duration_minutes,source,note
x1,PartialProj,partial bait,2026-01-05T10:00:00,2026-01-05T11:00:00,01:00:00,60,manual,
x2,PartialProj,backwards,2026-01-05T12:00:00,2026-01-05T11:00:00,-01:00:00,-60,manual,
CSV
out=$("$CLI" import "$WORK/bad-import.csv" 2>&1); rc=$?
refuses_with "a bad import file is refused" "row 3" "$out" "$rc"
contains "the refusal says why" "must not end before it starts" "$out"
check "the bad import added no entries" "$before_count" "$(listed)"
check "the bad import changed no totals" "$before_total" "$(total)"
out=$("$CLI" list --search "partial bait")
check "the good row of a bad file was not imported" "no entries match" "$out"
# The project only the bad file named was not created either: a file
# with just the good row still plans to create it.
head -2 "$WORK/bad-import.csv" >"$WORK/good-only.csv"
out=$("$CLI" import "$WORK/good-only.csv" --dry-run)
contains "the bad file created no project" "1 new project(s)" "$out"

echo
echo "== external .ics suggestions (#19) =="
# Near-term dates: refresh only suggests the recent past and near
# future, so the fixture is built around today, not a fixed date.
EV_DAY=$(date -u +%Y%m%d)
cat >"$WORK/cal.ics" <<ICS
BEGIN:VCALENDAR
BEGIN:VEVENT
UID:ev-e2e@x
SUMMARY:Calendar review
DTSTART:${EV_DAY}T100000Z
DTEND:${EV_DAY}T110000Z
END:VEVENT
BEGIN:VEVENT
UID:ev-skip@x
SUMMARY:Dismissed meet
DTSTART:${EV_DAY}T120000Z
DTEND:${EV_DAY}T123000Z
END:VEVENT
END:VCALENDAR
ICS
out=$("$CLI" source-add "$WORK/cal.ics")
contains "source registers" "added source cal.ics (ics_file)" "$out"
out=$("$CLI" refresh)
contains "refresh fetches both items" "fetched 2 item(s): 2 new suggestion(s), 0 skipped" "$out"
search_matches() { # search_matches <query>
  local out rc
  out=$("$CLI" list --json --search "$1" 2>&1); rc=$?
  if [ "$rc" -ne 0 ]; then printf 'search-failed:%s' "$out"; return; fi
  printf '%s\n' "$out" | grep -o '"id"' | wc -l | tr -d ' '
}
check "fetching created no entries" "0" "$(search_matches "Calendar review")"
out=$("$CLI" refresh)
contains "a second refresh inserts nothing" "0 new suggestion(s)" "$out"
SG1=$("$CLI" suggestions | sed -n '1p' | cut -d' ' -f1)
SG2=$("$CLI" suggestions | sed -n '2p' | cut -d' ' -f1)
out=$("$CLI" confirm "$SG1")
contains "confirm creates the entry" "confirmed 01:00:00" "$out"
created=$((created+1))
out=$("$CLI" export --scope all | grep "Calendar review")
contains "the confirmed entry exports as external" "external" "$out"
out=$("$CLI" dismiss "$SG2")
contains "dismiss answers" "dismissed $SG2" "$out"
out=$("$CLI" suggestions)
check "no suggestions remain pending" "no pending suggestions (try: timetrack refresh)" "$out"

echo
echo "== source update and remove (#153, UUID + prefix #172) =="
SRC=$("$CLI" sources | sed -n '1p' | cut -d' ' -f1)
check "source id is a UUID" "1" "$(printf '%s' "$SRC" | grep -cE "^$UUID$")"
SRC_PREFIX=${SRC:0:12}
out=$("$CLI" source-update "$SRC_PREFIX" --label Renamed)
contains "update relabels via unique prefix" "updated source Renamed (ics_file)" "$out"
out=$("$CLI" sources)
contains "sources shows the new label" "Renamed" "$out"
# A second source, for the duplicate check and the removal below.
# Source ids are UUIDv4 (#172): the new id is the last field.
cp "$WORK/cal.ics" "$WORK/other.ics"
SRC2=$("$CLI" source-add "$WORK/other.ics" | awk '{print $NF}')
check "second source id is a UUID" "1" "$(printf '%s' "$SRC2" | grep -cE "^$UUID$")"
out=$("$CLI" refresh "$SRC_PREFIX")
contains "refresh accepts source id prefix" "fetched 2 item(s)" "$out"
refuses "an edit onto another source refuses" "already exists" "$CLI" source-update "$SRC2" --locator "$WORK/cal.ics"
refuses "a bad kind refuses" "unknown source kind 'bogus'" "$CLI" source-update "$SRC" --kind bogus
refuses "an empty locator refuses" "a source needs a file path or URL" "$CLI" source-update "$SRC" --locator ""
refuses "a CalDAV password in the URL refuses" "do not put a password in the source URL" "$CLI" source-update "$SRC" --kind caldav --locator "https://u:p@x.invalid/c/"
out=$("$CLI" sources)
check "refusals changed nothing" "2" "$(printf '%s' "$out" | grep -c .)"
out=$("$CLI" source-remove "$SRC2")
contains "remove answers" "removed source" "$out"
out=$("$CLI" sources)
check "one source is left" "1" "$(printf '%s' "$out" | grep -c .)"
# The confirmed entry and the dismissal both predate the removal: the
# entry stays tracked time, and the pending list stays empty.
out=$("$CLI" source-remove "$SRC_PREFIX")
contains "remove answers via unique prefix" "removed source Renamed" "$out"
out=$("$CLI" sources)
contains "no sources remain" "no external sources yet" "$out"
out=$("$CLI" export --scope all | grep "Calendar review")
contains "the confirmed entry survives its source" "external" "$out"
out=$("$CLI" suggestions)
check "no suggestions remain pending" "no pending suggestions (try: timetrack refresh)" "$out"
# Pending suggestions, unlike decided ones, go with their source.
# Suggestion ids are `sg-…`: count lines, not UUIDs.
SRC3=$("$CLI" source-add "$WORK/cal.ics" | awk '{print $NF}')
out=$("$CLI" refresh)
contains "re-adding re-suggests" "2 new suggestion(s)" "$out"
check "two suggestions are pending" "2" "$("$CLI" suggestions | grep -c .)"
"$CLI" source-remove "$SRC3" >/dev/null
out=$("$CLI" suggestions)
check "removal discards the pending pair" "no pending suggestions (try: timetrack refresh)" "$out"

echo
echo "== custom date-range export (#133) =="
out=$("$CLI" export --from 2026-01-05 --to 2026-01-05)
contains "the single-day range holds its entry" "from file" "$out"
out=$("$CLI" export --from 2026-01-06 --to 2026-01-06)
check "the next day holds none of it" "id,project,description,started_at,ended_at,duration_hms,duration_minutes,source,note" "$out"
refuses "a range needs both ends" "needs both --from and --to" "$CLI" export --from 2026-01-05

echo
echo "== folder sync CLI surface (#173) =="
out=$("$CLI" sync status --json)
if AGREE=$(printf '%s' "$out" | python3 -c '
import json, re, sys
probs = []
try:
    status = json.load(sys.stdin)
except Exception as exc:
    probs.append("invalid JSON: %s" % exc)
    status = {}
if status.get("enabled") is not False:
    probs.append("enabled is %r, not false" % status.get("enabled"))
if not re.fullmatch(r"[0-9a-f]{32}", str(status.get("device_id", ""))):
    probs.append("device_id %r is not 32 lowercase hex" % status.get("device_id"))
print("ok" if not probs else ";".join(probs))
'); then
  check "sync status is disabled and carries a 32-hex device_id" "ok" "$AGREE"
else
  bad "sync status is disabled and carries a 32-hex device_id" "could not parse JSON: $out"
fi
out=$("$CLI" sync conflicts)
check "no sync conflicts initially" "no sync conflicts" "$out"
refuses "sync now before enabling gives guidance" "sync is not enabled" "$CLI" sync now
refuses "sync show-code before enabling gives guidance" "sync is not enabled" "$CLI" sync show-code

check "final entry count matches every created and removed" "$((created-removed))" "$(total_entries)"

echo
echo "======================================"
printf 'passed %d, failed %d\n' "$pass" "$fail"
[ "$fail" -eq 0 ] || { echo; echo "--- work dir ---"; ls -la "$WORK"; echo; echo "--- service log ---"; cat "$WORK/svc.log"; }
exit $((fail > 0))
