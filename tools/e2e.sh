#!/usr/bin/env bash
# In-game check for InControl: `spawn.json` deny rules and `loot.json` drops.
#
# One launch in The End (an empty level on a stone floor at y=63), then:
#   1. rules `[]`                  -> `/summon zombie` appears (no rule, no veto)
#   2. onjoin zombie deny          -> the NBT-summoned and the plain zombie are
#      gone (the join hook cancels the join), a cow still spawns
#   3. edit back to `[]` + reload  -> the zombie appears again (reload works)
#   4. pig deny in the_nether      -> allowed in the End, denied in the Nether
#   5. sheep deny minheight 70..80 -> denied at y=75, allowed at y=64
#   6. default (position) zombie deny -> a `/summon` is NOT denied (upstream
#      checks `position` only on natural spawn attempts; `onjoin` covers commands)
#   7. a broken file leaves the last good rules in force
#   8. `maxlight: 0` deny -> a zombie in a dark box is denied, one in a lit box
#      (glowstone) is allowed; removing the rule keeps the dark-box zombie
#   9. `minlight: 1` deny -> the inverse: dark box allowed, lit box denied;
#      removing the rule keeps the lit-box zombie
#  9b. spawn checks (a spawner) -> `maxlight: 0` denies the dark attempt,
#      `minlight: 1` allows it, no rule allows it; `maxheight: 66` denies,
#      `minheight: 67` allows: `when: position` rules answer BOTH
#      mob_spawn_placement_check (first, before the mob is created) and
#      mob_spawn_position_check, which a /summon never reaches.
#      `/incontrol status` counts the denies per hook, so each row asserts
#      WHICH one answered: a plain spawner reads N placement / 0 position,
#      the same rule with custom spawn rules (which skip the placement
#      check) reads 0 placement / M position, and an unknown-key rule or
#      no rule reads 0 / 0.
#  10. no loot rule          -> breaking stone drops cobblestone
#  11. loot `replace`        -> a killed zombie drops exactly a diamond, no
#      rotten flesh
#  12. loot `add`            -> a killed sheep drops its wool and mutton plus a
#      diamond
#  13. loot `remove: true`   -> a killed sheep drops nothing at all
#  14. edited loot + reload  -> stone drops an emerald; rule removed -> stone
#      drops cobblestone again
#  15. despawn `when` rules -> deny keeps a zombie, allow discards it, the
#      same rule at the onjoin moment is ignored, no rule stays vanilla
#  16. finalize `when` rules -> a summoned zombie gets a diamond helmet, a
#      custom name, a tag and max health 40; a 30 hit leaves it alive. The
#      pin raises the ceiling only, so the hit leg tops the mob up to its own
#      maximum first (the merge sticks at 40 under the rule, the control is
#      clamped to 20) and the no-rule control then dies to the same hit
#  17. phases -> `/incontrol setphase|clearphase|phases` manage a named set;
#      a rule carrying `phase` (a string, a number or a list) applies only
#      while every named phase is active, on spawns and on loot rules, and
#      `/incontrol status` reads the set back
#  18. numbers -> `/incontrol setnumber|numbers` manage named integers; a rule
#      carrying `number` (an object {name, expression}) applies only while the
#      named counter passes the expression (upstream's Tools.parseExpression
#      grammar, plus the comparison operators as this port's extension), on
#      spawns and on loot rules, and `/incontrol status` reads the map back
#  19. changenumber -> a matching rule runs its `changenumber` action
#      ("<name>=<expr>", + - * / % with a leading digit meaning set; the space
#      spelling is this port's extension) and the map gates later rules; a
#      plain deny runs none, and the map survives a reload
#  23. phases.json -> PhaseRules are re-evaluated every 10 ticks from the
#      world clock: a time window (`mintime`/`maxtime`, and the `time`
#      expression form) adds its phase by day and REMOVES it by night, the
#      day-count bounds follow the day/night edge counter (the cap is strict),
#      a phase-gated deny flips with the automatic phase, and with no phase
#      rule a manually set phase stays
#  25. weather -> a rule's `weather` key ("rain…" asks Level.isRaining,
#      "thunder…" Level.isThundering, upstream's prefix read) and the same
#      condition in phases.json: in the Overworld (the End and the Nether
#      have no weather) a clear sky allows the summon, `/weather rain`
#      denies it, `/weather clear` allows it again, and a phases.json
#      weather rule adds and removes its phase with the same commands
#  26. difficulty -> a rule's `difficulty` key (`easy`, `normal`, `hard`,
#      `peaceful`: the level's Level.getDifficulty, upstream's exact match)
#      and the same condition in phases.json: the summon stays at
#      `/difficulty normal`, is denied at `/difficulty hard`, stays after the
#      return to normal, and a phases.json difficulty rule adds and removes
#      its phase with the same commands
#  27. mindifficulty/maxdifficulty -> the local effective difficulty at the
#      rule's position (upstream's getCurrentDifficultyAt(pos)
#      .getEffectiveDifficulty(), >= for the minimum and <= for the
#      maximum). A zombie probe (the mob every other row counts; no row at
#      peaceful, where vanilla removes monsters) reads the bound pairs at
#      easy (~0.75), normal (~1.5) and hard (~2.25): 0.5 splits the low end,
#      2.0 splits normal from hard, and the 1000 pair is always/never; a
#      phases.json entry naming either key is reported and skipped
#      (upstream's PhaseRule registers neither and has no position)
#  29. counts -> a rule's `mincount`/`maxcount` compares the level's mob
#      count with its bound (>= for the minimum, a strict < for the
#      maximum) and counts the rule's own mob type when the count spec
#      names none; the object form's mob list and the hostile/passive
#      class counters follow. The 3/100 bounds are pinned rows (a min
#      denies at 3 and allows at 100; a max allows at 3 and denies at
#      100), and exactly one of the exact-bound pair (mincount N+1,
#      maxcount N+1) must deny.
#  30. distance -> a rule's `mindist`/`maxdist` compares the squared block
#      distance from the spawn to the nearest player (>= v*v for the
#      minimum, <= v*v for the maximum; no player passes the minimum and
#      fails the maximum). maxdist 3 denies a zombie summoned 2 blocks from
#      the player and allows one at 10; mindist 3 flips both; the exact
#      bound matches both ways; minspawndist/maxspawndist are inert (no
#      shared spawn position read at this pin) and a phases.json entry
#      naming a distance key is skipped.
#
# Every phase reloads the files with `/incontrol reload` (the player chat path:
# `ctl command` bypasses the native `run_mod_command` hook).
# COUNTERFACTUAL=1 (alias SELFTEST=1) keeps spawn.json at `[]` in phase 2 and
# asserts the zombie is NOT denied, so the phase-2 assertion can fail. The run
# must then exit 1 early: the inverted expectation is the fail-capable check,
# and the hosted inverted leg requires a non-zero verdict.
#
# SDK layout (0.2.0): GAME must be a **launcher-built** horizon-client carrying
# this package (`horizon-launcher native-build <port> … --trust-native-code`),
# because the mod's code is compiled into the game; no `--dev-mod` is needed and
# the package carries no content of its own. `CONTROL_GAME=` optionally names a
# game **without** the package for a "the mod is what does it" leg: there the
# commands are unknown and a summoned zombie stays.
#
# The rule files are the mod's own config folder (`Host::config_files`), i.e.
# `<instance>/config/incontrol/{spawn,loot}.json`. The instance root differs
# between builds, so both known spellings are written unless CONFIG_ROOT pins
# one; each write goes to every root so the leg does not depend on the guess.
set -euo pipefail

# The port root is this script's parent (tools/), in both layouts: in the
# campaign tree it is ports/incontrol, in the hosted workspace the repo root
# IS the port, so a campaign-relative path would point above the repo there.
PORT=${PORT:-$(cd "$(dirname "$0")/.." && pwd)}
CLONE=${CAMPAIGN_ROOT:-$(cd "$PORT/../.." && pwd)}
# The control binary is shared at the campaign pin (hosted runs pass CTL).
CTL=${CTL:-$CLONE/ports/_shared/bin/horizon-7ec3f5b/horizon-ctl}
GAME=${GAME:-}
CONTROL_GAME=${CONTROL_GAME:-}
RES=${RES:-${HORIZON_RES:-$HOME/.local/horizon-client/26.3}}
SOCK=${SOCK:-/tmp/opencode/incontrol-e2e.sock}
SHOT_DIR=${SHOT_DIR:-/tmp/opencode/incontrol-shots}
COUNTERFACTUAL=${COUNTERFACTUAL:-${SELFTEST:-0}}

[ -n "$GAME" ] || {
    echo "set GAME to the launcher-built horizon-client carrying incontrol.hmod" >&2
    echo "(horizon-launcher native-build $PORT --instance <i> --trust-native-code)" >&2
    exit 1
}
[ -x "$CTL" ] || { echo "missing horizon-ctl: $CTL" >&2; exit 1; }
[ -x "$GAME" ] || { echo "missing horizon-client: $GAME" >&2; exit 1; }
[ -d "$RES/assets" ] || { echo "missing prepared resources: $RES" >&2; exit 1; }
[ -f "$PORT/horizon-mod.toml" ] || { echo "missing package manifest" >&2; exit 1; }

SCRATCH=$(mktemp -d /tmp/opencode/incontrol-home.XXXXXX)
# The game folder is the working directory and holds `config/`; XDG_CONFIG_HOME
# is the other spelling a build may use for the same folder.
CONFIG_ROOTS=${CONFIG_ROOT:-"$SCRATCH/game/config $SCRATCH/config"}
CFG=$SCRATCH/spawn.json
LOOT=$SCRATCH/loot.json
PH=$SCRATCH/phases.json
export HORIZON_HOME=$SCRATCH/game
export HORIZON_LAUNCHER_HOME=$SCRATCH/launcher
export XDG_DATA_HOME=$SCRATCH/data
export XDG_CONFIG_HOME=$SCRATCH/config
export HORIZON_NO_AUDIO=1
for root in $CONFIG_ROOTS; do
    mkdir -p "$root/incontrol"
done
mkdir -p "$(dirname "$SOCK")" "$SHOT_DIR"
rm -f "$SOCK"

ctl() { "$CTL" --socket "$SOCK" "$@"; }
fail() { echo "FAIL: $*" >&2; exit 1; }
# Mob commands and mod commands both arrive through the player's chat path.
say() { ctl chat "/$1"; }
# `ctl entities` filters by type already; mobs report kind "mob", so count the
# filtered reply instead of matching a kind. The client entity list
# intermittently reads 0 while the entity exists (recorded since 0.2.4, not
# root-caused), so a zero reading is cross-checked against the server's own
# selector count and re-read a few ticks later; a non-zero reading is never
# retried, so a true absence stays 0 and a stale non-zero after a removal is
# not prolonged.
count() {
    local name=$1 id=$1 n server tries=0
    case $name in *:*) ;; *) id=minecraft:$name ;; esac
    # The entity list can read 0 for several ticks while the entity exists
    # (recorded since 0.2.4, not root-caused), so a zero reading is given five
    # reads over ~50 ticks - each cross-checked against the server's own
    # selector count - before it stands. A non-zero reading is never retried,
    # so a true absence stays 0 and a stale non-zero after a removal is not
    # prolonged.
    while [ "$tries" -lt 5 ]; do
        tries=$((tries + 1))
        n=$(ctl entities 16 "$name" | jq '.entities | length')
        n=${n:-0}
        [ "$n" -ne 0 ] && break
        server=$(ctl command "execute if entity @e[type=$id,distance=..16]" | jq -r '.chat[0] // ""')
        case $server in *"Count: "*) n=${server##*Count: } ;; esac
        [ "$n" -ne 0 ] && break
        ctl wait 10 >/dev/null 2>&1
    done
    printf '%s' "$n"
}
# Writes a rule file to every config root the build may read, then reloads.
publish_rules() {
    local file=$1 text=$2 root
    printf '%s\n' "$text" > "$file"
    for root in $CONFIG_ROOTS; do
        cp "$file" "$root/incontrol/$(basename "$file")"
    done
    say "incontrol reload"
    ctl wait 5
}
rules() { publish_rules "$CFG" "$1"; }
loot() { publish_rules "$LOOT" "$1"; }
phase_rules() { publish_rules "$PH" "$1"; }
expect() {
    local type=$1 want=$2 label=$3 got
    got=$(count "$type")
    echo "$label: $type = $got (expected $want)"
    printf '%s\t%s\t%s\n' "$label" "$type" "$got" >> "$SCRATCH/spawn-table.tsv"
    [ "$got" -eq "$want" ] || fail "$label: expected $want $type, got $got"
}
# Dropped item entities, summed per item id (`minecraft:item` entities).
item_count() {
    ctl entities 16 minecraft:item \
        | jq -r --arg i "$1" '[.entities[] | select(.item.item == $i) | .item.count] | add // 0'
}
wool_count() {
    ctl entities 16 minecraft:item \
        | jq -r '[.entities[] | select(.item.item | endswith("_wool")) | .item.count] | add // 0'
}
# `ctl break` can lose one request while the server is busy - measured on a
# hosted run: no reply, no error, and `set -e` ended the run. Retry with a
# short wait; the reply's own block_before/drops keep a double break honest.
break_block() {
    local tries=0 reply
    while :; do
        tries=$((tries + 1))
        if reply=$(ctl break "$@" 2>&1) && [ -n "$reply" ]; then
            printf '%s\n' "$reply"
            return 0
        fi
        echo "ctl break $* attempt $tries produced no reply: ${reply:-<empty>}" >&2
        # A dead player breaks nothing: hand the refusal back so the caller
        # respawns instead of retrying into the same answer.
        case $reply in
            *"player is dead"* | *"player died"*)
                printf '%s\n' "$reply"
                return 1
                ;;
        esac
        [ "$tries" -lt 3 ] || {
            printf '%s\n' "$reply"
            return 1
        }
        ctl wait 20
    done
}
# A sheep's wool colour is random, so assert whether any wool dropped.
check_item() {
    local label=$1 item=$2 want=$3 got
    got=$(item_count "$item")
    echo "$label: $item = $got (expected $want)"
    printf '%s\t%s\t%s\n' "$label" "$item" "$got" >> "$SCRATCH/loot-table.tsv"
    [ "$got" -eq "$want" ] || fail "$label: expected $want $item, got $got"
}
check_wool() {
    local label=$1 want=$2 got
    got=$(wool_count)
    echo "$label: wool = $got (expected $want)"
    printf '%s\t%s\t%s\n' "$label" "wool" "$got" >> "$SCRATCH/loot-table.tsv"
    [ "$got" -eq "$want" ] || fail "$label: expected $want wool, got $got"
}
clear_items() { ctl command "kill @e[type=item]"; ctl wait 5; }

cleanup() {
    local rc=$?
    ctl quit >/dev/null 2>&1 || true
    # The game can still be flushing its world when quit returns; the scratch
    # dir is disposable, so a failed removal is never the run's verdict.
    rm -rf "$SCRATCH" 2>/dev/null || true
    # Last line of every run: `check-e2e-logs.py` reads it as the verdict.
    echo "EXIT:$rc"
}
trap cleanup EXIT

echo "== launch =="
printf '[]\n' > "$CFG"
printf '[]\n' > "$LOOT"
printf '[]\n' > "$PH"
for root in $CONFIG_ROOTS; do
    cp "$CFG" "$root/incontrol/spawn.json"
    cp "$LOOT" "$root/incontrol/loot.json"
    cp "$PH" "$root/incontrol/phases.json"
done
cd "$SCRATCH"

# The "the mod is what does it" leg: a game without the package knows neither
# command and leaves a summoned zombie alone. Optional; it costs one launch.
if [ -n "$CONTROL_GAME" ]; then
    echo "== control: a game without the package =="
    rm -f "$SOCK"
    "$CTL" --socket "$SOCK" launch \
        --game "$CONTROL_GAME" --world InControlControl --seed 20261104 --creative --headless --wait \
        --resources "$RES"
    ctl wait-ready 120
    ctl command "difficulty normal"
    ctl command "execute in minecraft:the_end run tp @s 0 100 0"
    ctl wait 40
    ctl command "fill -4 63 -4 8 63 4 minecraft:stone"
    ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
    ctl wait 20
    ctl chat "/incontrol reload"
    ctl wait 5
    if ctl messages 10 | jq -r '.chat[]' | grep -q "Reloaded InControl rules"; then
        fail "the control game answered /incontrol reload: the mod is installed there"
    fi
    ctl command "summon minecraft:zombie 2 64 0"
    ctl wait 20
    got=$(count zombie)
    echo "control (no mod): zombie = $got (expected 1)"
    [ "$got" -eq 1 ] || fail "control: expected the zombie to stay, got $got"
    ctl quit >/dev/null 2>&1 || true
    rm -f "$SOCK"
fi

"$CTL" --socket "$SOCK" launch \
    --game "$GAME" --world InControlE2E --seed 20261104 --creative --offscreen --wait \
    --resources "$RES"
ctl wait-ready 120
ctl command "time set noon"
ctl command "difficulty normal"
# The persistent e2e world once ran with natural spawning off (an abandoned
# experiment); restore the default. Explosions must not eat the arena floor:
# the End's dragon-respawn sequence places end crystals beside the exit
# portal, right under this arena, and a crystal's blast removed the block the
# loot rows break (a hosted run read "there is no block at [0, 63, 2]").
ctl command "gamerule spawn_mobs true"
ctl command "gamerule mob_griefing false"
echo "gamerules: $(ctl command 'gamerule mob_griefing' | jq -c .chat) $(ctl command 'gamerule spawn_mobs' | jq -c .chat)"
ctl command "kill @e[type=!player]"

# Kills every mob but the ender dragon: /kill on the dragon runs
# place_podium (EndPodiumFeature), which rewrites the whole exit-portal
# volume - it cleared this arena's floor and turned it into the portal a
# zombie fell through (hosted runs read the zombie at the Overworld spawn).
clear_mobs() {
    local type
    for type in enderman zombie skeleton creeper spider cave_spider witch \
        pillager vindicator evoker ravager phantom slime magma_cube blaze \
        ghast silverfish endermite shulker wither_skeleton piglin hoglin \
        zombified_piglin stray husk drowned vex guardian iron_golem; do
        ctl command "kill @e[type=$type]" >/dev/null
    done
}

echo "== The End: an empty level with a floor =="
ctl command "execute in minecraft:the_end run tp @s 0 100 0"
ctl wait 40
dim=$(ctl status | jq -r '.dimension')
echo "dimension: $dim"
[ "$dim" = "minecraft:the_end" ] || fail "expected the_end, got $dim"
ctl command "fill -4 63 -4 8 63 4 minecraft:stone"
# The End island's own terrain can stand above the floor; a mob summoned or
# spawned into it suffocates (hosted runs read a fresh zombie at 12.6 health,
# then 0, and a spawner that never landed one). Clear the working volume.
ctl command "fill -4 64 -4 8 68 4 minecraft:air"
echo "arena column 0,0: $(ctl blocks 0 55 0 0 70 0 | jq -c .blocks)"
echo "arena column 2,0: $(ctl blocks 2 55 0 2 70 0 | jq -c .blocks)"
echo "arena column 0,3: $(ctl blocks 0 55 3 0 70 3 | jq -c .blocks)"
# The exit portal's podium rewrite can strip the floor; a mob with no floor
# under it falls into the portal. Re-lay the cells the scenario stands on and
# assert them before anything else runs.
for cell in "0 63 3" "2 63 0" "4 63 0" "6 63 0" "0 63 0"; do
    set -- $cell
    floor=$(ctl block "$1" "$2" "$3" | jq -r '.block')
    if [ "$floor" != "minecraft:stone" ]; then
        echo "floor missing at $cell ($floor); placing it"
        ctl command "setblock $1 $2 $3 minecraft:stone"
    fi
    floor=$(ctl block "$1" "$2" "$3" | jq -r '.block')
    [ "$floor" = "minecraft:stone" ] || fail "arena floor at $cell is $floor, not stone"
done
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 20
# Chunks generated on arrival can carry their own mobs; the arena is empty.
clear_mobs
ctl wait 10

echo "== phase 1: no rule, /summon zombie appears =="
echo "phase1 player: $(ctl status | jq -c '{client_dim: .dimension, server_dim: .server.dimension, pos: .player.position, hp: .player.health, mode: .server.game_mode}')"
rules '[]'
ctl messages 10 | jq -r '.chat[]' | grep -q "Reloaded InControl rules: 0 spawn rules" \
    || fail "the empty rule file did not load"
ctl command "kill @e[type=zombie]"
ctl command "summon minecraft:zombie 2 64 0"
ctl wait 1
echo "phase1 right after the summon: $(ctl entities 16 | jq -c '[.entities[] | .kind]') zombiepos=$(ctl command 'data get entity @e[type=zombie,limit=1] Pos' | jq -c .chat) block64=$(ctl block 2 64 0 | jq -c .) block63=$(ctl block 2 63 0 | jq -c .)"
ctl wait 9
echo "phase1 at 10 ticks: player=$(ctl status | jq -c '{dim: .dimension, pos: .player.position, hp: .player.health}') all=$(ctl entities 16 | jq -c '[.entities[] | .kind]') zombie=$(ctl entities 16 zombie | jq -c .entities | head -c 200) mc=$(ctl entities 16 minecraft:zombie | jq -c .entities | head -c 200) health=$(ctl command 'data get entity @e[type=zombie,limit=1] Health' | jq -c .chat)"
echo "phase1 zombie pos: $(ctl command 'data get entity @e[type=zombie,limit=1] Pos' | jq -c .chat)"
echo "phase1 server selector near player: $(ctl command 'execute if entity @e[type=zombie,distance=..16]' | jq -c .chat)"
ctl wait 10
expect zombie 1 "phase1 no rule"

echo "== phase 2: onjoin deny for minecraft:zombie =="
ctl command "kill @e[type=zombie]"
ctl command "kill @e[type=cow]"
if [ "$COUNTERFACTUAL" = 1 ]; then
    # Counterfactual: the same setup, but no rule at all.
    rules '[]'
else
    rules '[{"mob": "minecraft:zombie", "when": "onjoin", "result": "deny"}]'
fi
# The NBT form skips finalization, so the retired mob_spawned route never heard
# it; the join hook does. A refused /summon answers an error (exit 1): the veto.
ctl command "summon minecraft:zombie 2 64 0 {IsBaby:0b}" || true
ctl wait 20
if [ "$COUNTERFACTUAL" = 1 ]; then
    expect zombie 1 "phase2 counterfactual nbt (no rule)"
else
    expect zombie 0 "phase2 deny nbt summon"
fi
ctl command "summon minecraft:zombie 2 64 0" || true
ctl wait 20
if [ "$COUNTERFACTUAL" = 1 ]; then
    expect zombie 2 "phase2 counterfactual (no rule)"
else
    expect zombie 0 "phase2 deny"
fi
ctl command "summon minecraft:cow 4 64 0"
ctl wait 20
expect cow 1 "phase2 control"

if [ "$COUNTERFACTUAL" = 1 ]; then
    echo "spawn table ($SCRATCH):" >&2
    cat "$SCRATCH/spawn-table.tsv"
    # The inverted leg is required to FAIL: a passing SELFTEST run is a
    # harness error. The inverted expectation held, which IS the failure this
    # leg asserts, so it goes through fail() and the trap prints EXIT:1.
    fail "SELFTEST inverted expectation held (selftest, must fail): without the deny rule the summoned zombie stays (the phase-2 assertion can fail)"
fi

echo "== phase 3: edit back to [] and reload -> the zombie appears =="
ctl command "kill @e[type=zombie]"
rules '[]'
ctl command "summon minecraft:zombie 2 64 0"
ctl wait 20
expect zombie 1 "phase3 reload to empty"

echo "== phase 4: dimension scope (pig denied in the_nether only) =="
rules '[{"mob": "minecraft:pig", "dimension": "minecraft:the_nether", "when": "onjoin", "result": "deny"}]'
ctl command "kill @e[type=pig]"
ctl command "summon minecraft:pig 2 64 0"
ctl wait 20
expect pig 1 "phase4 end allows"
ctl command "execute in minecraft:the_nether run tp @s 0 70 0"
ctl wait 40
dim=$(ctl status | jq -r '.dimension')
[ "$dim" = "minecraft:the_nether" ] || fail "expected the_nether, got $dim"
# A floor at the counting height, so the player does not fall out of range.
ctl command "fill -4 69 -4 8 69 4 minecraft:netherrack"
ctl command "execute in minecraft:the_nether run tp @s 0.5 70 3.5"
ctl wait 20
ctl command "kill @e[type=pig]"
ctl command "kill @e[type=cow]"
ctl command "summon minecraft:pig 2 70 0" || true
ctl command "summon minecraft:cow 4 70 0"
ctl wait 20
expect pig 0 "phase4 nether denies"
expect cow 1 "phase4 nether control"
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 40

echo "== phase 5: height box (sheep denied 70..80) =="
rules '[{"mob": "minecraft:sheep", "minheight": 70, "maxheight": 80, "when": "onjoin", "result": "deny"}]'
ctl command "kill @e[type=sheep]"
ctl command "summon minecraft:sheep 2 75 0" || true
ctl wait 20
expect sheep 0 "phase5 inside box"
ctl command "summon minecraft:sheep 2 64 0"
ctl wait 20
expect sheep 1 "phase5 outside box"
# Differential: the same y=75 spot with no rule keeps the sheep.
rules '[]'
ctl command "summon minecraft:sheep -2 75 0"
ctl wait 20
expect sheep 2 "phase5 box removed"

echo "== phase 6: a default (position) rule does not veto /summon =="
rules '[{"mob": "minecraft:zombie", "result": "deny"}]'
ctl command "kill @e[type=zombie]"
ctl command "summon minecraft:zombie 2 64 0"
ctl wait 20
expect zombie 1 "phase6 position rule skips a command spawn"

echo "== phase 7: a bad file keeps the rules in force =="
rules '[{"mob": "minecraft:cow", "when": "onjoin", "result": "deny"}]'
ctl command "kill @e[type=cow]"
ctl command "summon minecraft:cow 2 64 0" || true
ctl wait 20
expect cow 0 "phase7 good cow deny"
rules '[{"mob": "minecraft:cow", "when": "onjoin", "result": "deny"},]'
feedback=$(ctl messages 10 | jq -r '.chat[]' | grep -m1 "InControl reload failed" || true)
echo "feedback: $feedback"
case "$feedback" in
    "InControl reload failed:"*) ;;
    *) fail "a broken file did not report the failure" ;;
esac
ctl command "kill @e[type=cow]"
ctl command "summon minecraft:cow 2 64 0" || true
ctl wait 20
# The broken file was refused, so the cow deny from the last good file still holds.
expect cow 0 "phase7 broken file keeps the rules"

echo "== phase 8: maxlight 0 denies a dark spawn and allows a lit one =="
# Two sealed 3x3x3 boxes on the floor: one unlit, one lit by glowstone in the
# ceiling. Block light is 0 in the dark box and about 14 at the lit box floor.
ctl command "fill 4 64 -2 8 67 2 minecraft:stone"
ctl command "fill 5 64 -1 7 66 1 minecraft:air"
ctl command "fill -5 64 -2 -1 67 2 minecraft:stone"
ctl command "fill -4 64 -1 -2 66 1 minecraft:air"
ctl command "setblock -3 66 0 minecraft:glowstone"
rules '[{"mob": "minecraft:zombie", "maxlight": 0, "when": "onjoin", "result": "deny"}]'
ctl command "kill @e[type=zombie]"
ctl command "summon minecraft:zombie 6 64 0" || true
ctl wait 20
expect zombie 0 "phase8 dark box denied"
ctl command "summon minecraft:zombie -3 64 0"
ctl wait 20
expect zombie 1 "phase8 lit box allowed"
# Differential: the same dark box with no rule keeps the zombie.
rules '[]'
ctl command "kill @e[type=zombie]"
ctl command "summon minecraft:zombie 6 64 0"
ctl wait 20
expect zombie 1 "phase8 dark box without rule"

echo "== phase 9: minlight 1 is the inverse (dark allowed, lit denied) =="
rules '[{"mob": "minecraft:zombie", "minlight": 1, "when": "onjoin", "result": "deny"}]'
ctl command "kill @e[type=zombie]"
ctl command "summon minecraft:zombie 6 64 0"
ctl wait 20
expect zombie 1 "phase9 dark box allowed"
ctl command "kill @e[type=zombie]"
ctl command "summon minecraft:zombie -3 64 0" || true
ctl wait 20
expect zombie 0 "phase9 lit box denied"
# Differential: the same lit box with no rule keeps the zombie.
rules '[]'
ctl command "summon minecraft:zombie -3 64 0"
ctl wait 20
expect zombie 1 "phase9 lit box without rule"

echo "== spawn checks: when: position rules answer both halves =="
# A spawner drives the genuine spawn checks (a /summon never reaches them).
# The phase-8 dark box has block light 0, so `maxlight: 0` matches there and
# `minlight: 1` does not: the same box under both bounds is the differential,
# and the no-rule row is the control. The attempt's own position (the mob
# stands at y=64..=66) decides the height rows.
#
# The placement check (MobSpawnEvent.SpawnPlacementCheck) runs after vanilla's
# spawn predicate and before the mob is created, so it runs BEFORE the
# position check: a deny rule is answered there first. `/incontrol status`
# counts the denies each hook answered since the last reload
# (`denied: N placement, M position`), which is how a row proves WHICH hook
# refused. A spawner whose spawn data carries custom spawn rules skips the
# placement check at this pin (the game's own routing, spawner.rs), so the
# same rule is answered by the position check there - the readout
# discriminates the two hooks.
ctl command "kill @e[type=zombie]"
# Every row re-creates the spawner: a denied attempt leaves the spawner's own
# delay untouched (it retries every tick), and a row must not inherit any of
# that from the row before it. The optional second argument is extra SpawnData
# NBT (the custom-spawn-rules routing row).
spawner_reset() {
    ctl command "kill @e[type=zombie]"
    # A stray End mob (an enderman) attacking the spawned zombie is what made
    # rows read 0 or 12.6 health on hosted runs; the arena is swept per row.
    clear_mobs
    # Air first: a setblock over an identical spawner is refused ("Could not set
    # the block"), so only this order really re-creates the block entity.
    ctl command "setblock 6 65 0 minecraft:air"
    ctl command "setblock 6 65 0 minecraft:spawner"
    ctl command "data merge block 6 65 0 {SpawnData:{entity:{id:\"minecraft:zombie\",Invulnerable:1b}${1:-}},Delay:0s,MinSpawnDelay:1s,MaxSpawnDelay:2s,SpawnCount:1s,MaxNearbyEntities:1s,RequiredPlayerRange:16s,SpawnRange:2s}"
}
position_attempt() {
    # Reset the spawner BEFORE the reload: the reload zeroes the deny counters,
    # and the old spawner's last attempts under the new rule would otherwise be
    # counted (a hosted run read 2 placement denies on a custom-rules spawner
    # that skips the placement check). The reload can leave one mob the old
    # rule allowed, so sweep again after it.
    spawner_reset "${2:-}"
    rules "$1"
    ctl command "kill @e[type=zombie]"
    ctl wait 100
}
# An allow row only proves something once the spawner actually lands a mob at
# a random position vanilla accepts, so it waits for one (up to 960 ticks).
# If it never lands, print what the checks saw: the deny counters say whether
# our rules refused the attempts (a rule bug) or vanilla never accepted one
# (a harness/setup condition), and the spawner's own NBT says it still exists.
position_allow() {
    spawner_reset "${2:-}"
    rules "$1"
    ctl command "kill @e[type=zombie]"
    local tries=0
    while [ "$(count zombie)" -eq 0 ] && [ "$tries" -lt 24 ]; do
        ctl wait 40
        tries=$((tries + 1))
    done
    if [ "$(count zombie)" -eq 0 ]; then
        deny_counts || true
        echo "allow diagnostic: $DENY_LINE after $tries windows (480-tick steps)"
        echo "allow diagnostic: zombie within 8 = $(ctl command 'execute if entity @e[type=zombie,distance=..8]' | jq -c .chat) all within 32 = $(ctl entities 32 | jq -c '[.entities[] | .kind]')"
        ctl command "data get block 6 65 0"
    fi
}
# The deny readout: the status reply is the newest block of chat lines, so its
# deny line is the first match, newest-first. (The old before/after count of a
# rolling 40-message window failed once enough chat had accumulated for the old
# line to age out exactly as the new one arrived.)
deny_counts() {
    say "incontrol status"
    ctl wait 5
    DENY_LINE=$(ctl messages 8 | jq -r '.chat[]' | grep -o 'denied: [0-9]* placement, [0-9]* position' | head -1)
    [ -n "$DENY_LINE" ] || fail "/incontrol status printed no deny counter line"
    DENIED_PLACEMENT=$(printf '%s' "$DENY_LINE" | sed -E 's/denied: ([0-9]+) placement, ([0-9]+) position/\1/')
    DENIED_POSITION=$(printf '%s' "$DENY_LINE" | sed -E 's/denied: ([0-9]+) placement, ([0-9]+) position/\2/')
}
# The placement check answered a deny; the position check never ran.
expect_placement_deny() {
    deny_counts
    echo "$1: $DENY_LINE (expected >= 1 placement, 0 position)"
    [ "$DENIED_PLACEMENT" -ge 1 ] || fail "$1: the placement check answered no deny ($DENY_LINE)"
    [ "$DENIED_POSITION" -eq 0 ] || fail "$1: the position check answered a deny too ($DENY_LINE)"
}
# The placement check was routed past; the position check answered a deny.
expect_position_deny() {
    deny_counts
    echo "$1: $DENY_LINE (expected 0 placement, >= 1 position)"
    [ "$DENIED_PLACEMENT" -eq 0 ] || fail "$1: the placement check answered a deny ($DENY_LINE)"
    [ "$DENIED_POSITION" -ge 1 ] || fail "$1: the position check answered no deny ($DENY_LINE)"
}
# Neither hook denied (a rule that did not match, or an inert one).
expect_no_deny() {
    deny_counts
    echo "$1: $DENY_LINE (expected 0 placement, 0 position)"
    [ "$DENIED_PLACEMENT" -eq 0 ] || fail "$1: the placement check answered a deny ($DENY_LINE)"
    [ "$DENIED_POSITION" -eq 0 ] || fail "$1: the position check answered a deny ($DENY_LINE)"
}
position_attempt '[{"mob": "minecraft:zombie", "maxlight": 0, "result": "deny"}]'
expect zombie 0 "position dark box denied"
expect_placement_deny "position dark box denied"
position_allow '[{"mob": "minecraft:zombie", "minlight": 1, "result": "deny"}]'
expect zombie 1 "position dark box inverse bound allows"
expect_no_deny "position dark box inverse bound"
position_allow '[]'
expect zombie 1 "position dark box no rule"
expect_no_deny "position dark box no rule"
# The spawner picks y in 64..=66 (its y-1..y+1 window); print what it chose.
echo "position spawn pos: $(ctl command "data get entity @e[type=zombie,limit=1] Pos")"
# Every rule below names the zombie: a rule without a mob filter also matches
# the End's natural spawn attempts, and the counter would then measure the
# whole world instead of this spawner (measured: 1805 placement denies).
position_attempt '[{"mob": "minecraft:zombie", "maxheight": 66, "result": "deny"}]'
expect zombie 0 "position height box denies"
expect_placement_deny "position height box denies"
position_allow '[{"mob": "minecraft:zombie", "minheight": 67, "result": "deny"}]'
expect zombie 1 "position above the box allows"
expect_no_deny "position above the box"
# An unreadable key makes the rule inert: the default answer stands and no
# hook counts a deny. The counters are printed before the mob assertion, so a
# failing run says whether a hook denied or the spawner stalled.
position_allow '[{"mob": "minecraft:zombie", "some_unknown_key": true, "result": "deny"}]'
deny_counts
echo "unknown key: $DENY_LINE (expected 0 placement, 0 position)"
echo "unknown key last messages: $(ctl messages 8 | jq -c '.chat')"
expect zombie 1 "unknown key leaves default"
[ "$DENIED_PLACEMENT" -eq 0 ] || fail "unknown key: the placement check answered a deny ($DENY_LINE)"
[ "$DENIED_POSITION" -eq 0 ] || fail "unknown key: the position check answered a deny ($DENY_LINE)"
# The pin's routing differential: custom spawn rules skip the spawn predicate,
# so the placement check never runs and the position check answers the deny.
position_attempt '[{"mob": "minecraft:zombie", "maxheight": 66, "result": "deny"}]' ',custom_spawn_rules:{block_light_limit:{min_inclusive:0,max_inclusive:15},sky_light_limit:{min_inclusive:0,max_inclusive:15}}'
expect zombie 0 "custom-rules spawner denied"
expect_position_deny "custom spawn rules answer at position"
ctl command "setblock 6 65 0 minecraft:air"
ctl command "kill @e[type=zombie]"
rules '[]'
ctl wait 5

echo "== despawn: when: despawn rules answer the mob's despawn check =="
# MobDespawnEvent: Deny keeps the mob, Allow discards it immediately, and no
# rule leaves vanilla's slow idle despawn alone. The routing differential runs
# first, before any despawn rule is loaded, and again after the allow row; each
# row can fail (without the despawn hook the allow row reads 1).
ctl command "kill @e[type=zombie]"
rules '[{"mob": "minecraft:zombie", "when": "onjoin", "result": "allow"}]'
ctl command "summon minecraft:zombie 6 64 0"
ctl wait 5
echo "despawn-ignores-onjoin (fresh) at 5 ticks: $(ctl entities 16 minecraft:zombie | jq -c '[.entities[] | {id, kind}]')"
ctl wait 15
expect zombie 1 "despawn ignores onjoin (fresh)"
ctl command "kill @e[type=zombie]"
rules '[{"mob": "minecraft:zombie", "when": "despawn", "result": "deny"}]'
ctl command "summon minecraft:zombie 6 64 0"
ctl wait 20
expect zombie 1 "despawn deny keeps"
rules '[{"mob": "minecraft:zombie", "when": "despawn", "result": "allow"}]'
ctl wait 20
expect zombie 0 "despawn allow discards"
# The same onjoin rule after the allow row: if a reload ever failed silently,
# this row would read 0 again.
rules '[{"mob": "minecraft:zombie", "when": "onjoin", "result": "allow"}]'
ctl messages 5 | jq -r '.chat[]' | tail -2
ctl command "summon minecraft:zombie 6 64 0"
ctl wait 5
echo "despawn-ignores-onjoin (after allow) at 5 ticks: $(ctl entities 16 minecraft:zombie | jq -c '[.entities[] | {id, kind}]')"
ctl wait 15
expect zombie 1 "despawn ignores onjoin (after allow)"
rules '[]'
# A fresh summon under the emptied rule set: if a despawn rule were still in
# force it would discard this mob too; the 5-tick echo shows when it vanishes.
ctl command "kill @e[type=zombie]"
ctl command "summon minecraft:zombie 6 64 0"
ctl wait 5
echo "despawn-no-rule at 5 ticks: $(ctl entities 16 minecraft:zombie | jq -c '[.entities[] | {id, kind}]')"
ctl wait 15
expect zombie 1 "despawn no rule stays vanilla"
ctl command "kill @e[type=zombie]"
ctl wait 5

echo "== finalize: when: finalize rules edit a made mob =="
# FinalizeSpawnEvent: the rule edits the unspawned mob through the hook's
# scoped editor (equipment, attribute base, tags, custom name) and `allow`
# skips the mob's own finalization so its rolls cannot overwrite the edits.
# Every row is read back from the game and has its no-rule control below.
ctl command "kill @e[type=zombie]"
rules '[{"when": "finalize", "mob": "minecraft:zombie", "result": "allow", "armorhelmet": ["minecraft:diamond_helmet"], "healthadd": 20, "customname": "RuleZombie", "addscoreboardtags": ["incontrol-rule"]}]'
# A stray End mob (an enderman near the arena) attacking the fresh zombie is
# what made its health read 12.6 before the top-up on a hosted run; clear the
# dimension of everything but the player before the two summons below.
clear_mobs
ctl wait 10
ctl command "summon minecraft:zombie 2 64 0"
ctl wait 20
equipment=$(ctl command "data get entity @e[type=zombie,limit=1] equipment")
echo "finalize equipment: $equipment"
case "$equipment" in
    *minecraft:diamond_helmet*) ;;
    *) fail "the finalize rule gave no diamond helmet: $equipment" ;;
esac
name=$(ctl command "data get entity @e[type=zombie,limit=1] CustomName")
echo "finalize custom name: $name"
case "$name" in
    *RuleZombie*) ;;
    *) fail "the finalize rule gave no custom name: $name" ;;
esac
tags=$(ctl command "data get entity @e[type=zombie,limit=1] Tags")
echo "finalize tags: $tags"
case "$tags" in
    *incontrol-rule*) ;;
    *) fail "the finalize rule gave no tag: $tags" ;;
esac
maxhp=$(ctl command "attribute @e[type=zombie,limit=1] minecraft:max_health get")
echo "finalize max health: $maxhp"
case "$maxhp" in
    *"is 40"*) ;;
    *) fail "the finalize rule did not raise max health to 40: $maxhp" ;;
esac
# The pin can raise the ceiling but not the current health, so the hit leg
# tops the mob up to its own maximum first. The exact post-merge value is the
# pin's clamp, not this port's write (a hosted run read 31.199999 with the
# ceiling at 40), so the assertion is the honest one: the top-up moved the mob
# above the vanilla 20 ceiling. If it did not stick at all the 30 hit below
# would kill the rule zombie and the row would fail.
before=$(ctl command "data get entity @e[type=zombie,limit=1] Health")
echo "finalize health before the top-up: $before"
ctl command "data merge entity @e[type=zombie,limit=1] {Health:40f}"
ctl wait 5
health=$(ctl command "data get entity @e[type=zombie,limit=1] Health")
echo "finalize health after the top-up: $health"
value=$(printf '%s' "$health" | sed -n 's/.*entity data: \([0-9.]*\)f.*/\1/p')
awk -v v="${value:-0}" 'BEGIN { exit !(v > 20) }' \
    || fail "the top-up did not stick above the vanilla ceiling: $health"
ctl command "damage @e[type=zombie,limit=1] 30 minecraft:player_attack"
ctl wait 40
expect zombie 1 "finalize rule survives a 30 hit"

echo "== finalize control: no rule, the same mob and hit =="
ctl command "kill @e[type=zombie]"
rules '[]'
clear_mobs
ctl wait 10
ctl command "summon minecraft:zombie 4 64 0"
ctl wait 20
equipment=$(ctl command "data get entity @e[type=zombie,limit=1] equipment")
echo "control equipment: $equipment"
case "$equipment" in
    *minecraft:diamond_helmet*) fail "the control zombie has a helmet: $equipment" ;;
    *) ;;
esac
maxhp=$(ctl command "attribute @e[type=zombie,limit=1] minecraft:max_health get")
echo "control max health: $maxhp"
case "$maxhp" in
    *"is 40"*) fail "the control zombie has max health 40: $maxhp" ;;
    *) ;;
esac
ctl command "data merge entity @e[type=zombie,limit=1] {Health:40f}"
ctl wait 5
health=$(ctl command "data get entity @e[type=zombie,limit=1] Health")
echo "control health after the top-up: $health"
# A leader zombie's random max-health bonus could put its clamp a little
# above 20; what must never happen is the merge sticking at 40.
case "$health" in
    *"entity data: 40"*) fail "the control's top-up was not clamped by its own maximum: $health" ;;
    *) ;;
esac
ctl command "damage @e[type=zombie,limit=1] 30 minecraft:player_attack"
ctl wait 40
expect zombie 0 "control dies to the 30 hit"
ctl command "kill @e[type=zombie]"
ctl wait 5

echo "== phase 18: phases gate rules, and the commands manage them =="
# Upstream phases are a set of names kept in the world data: a rule carrying
# `phase` applies only while every named phase is active (RulesManager filters
# its rule lists by the set). The commands are `/incontrol phases` (list),
# `/incontrol setphase <name>` and `/incontrol clearphase <name>` (level 2).
# A phase survives a reload, like upstream's saved set.
summon_zombie() {
    # The entity list is intermittently stale after a removal (a hosted run
    # counted a zombie 5 ticks after "Killed Zombie"), so clear until it
    # really reads 0 before summoning.
    local tries=0
    ctl command "kill @e[type=zombie]" || true
    ctl wait 5
    while [ "$(count zombie)" -ne 0 ] && [ "$tries" -lt 3 ]; do
        tries=$((tries + 1))
        ctl command "kill @e[type=zombie]" || true
        ctl wait 10
    done
    # Invulnerable: the persistent End world can throw stray damage at the
    # zombie (dragon-respawn crystal blasts near the portal under the arena),
    # which killed summons between the summon and the count. /kill still
    # removes it (the next row's reset proves that in the same run).
    #
    # A summon right after a denied one at the same spot intermittently does
    # not establish (a hosted run lost the next allow row - "outside range" -
    # to it; recorded, not root-caused). Each attempt re-runs the rule, so a
    # deny row still reads 0: the retry only helps a row whose rule allows.
    tries=0
    while [ "$tries" -lt 3 ]; do
        tries=$((tries + 1))
        ctl command "summon minecraft:zombie 2 64 0 {Invulnerable:1b}" || true
        ctl wait 20
        local got
        got=$(count zombie)
        echo "summon_zombie attempt $tries: zombie = $got"
        [ "$got" -eq 0 ] || break
    done
}
ctl command "kill @e[type=zombie]"
rules '[]'
# A stray End mob must not kill the zombies the phase rows count.
clear_mobs
ctl wait 10
say "incontrol clearphase 1"
say "incontrol clearphase 2"
ctl wait 5
# No phase active: a phase-gated deny does not apply, the zombie stays.
rules '[{"mob": "minecraft:zombie", "phase": "2", "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 1 "phase not active"
# Set it: the same rule now denies the summon.
say "incontrol setphase 2"
ctl wait 5
summon_zombie
expect zombie 0 "phase active"
# The phases command and the status readout both read the set back.
say "incontrol phases"
ctl wait 5
phases_line=$(ctl messages 10 | jq -r '.chat[]' | grep -m1 "Current phases:" || true)
echo "phases command: $phases_line"
case "$phases_line" in
    *2*) ;;
    *) fail "the phases command did not read phase 2 back: $phases_line" ;;
esac
say "incontrol status"
ctl wait 5
status_phases=$(ctl messages 10 | jq -r '.chat[]' | grep -m1 "phases:" || true)
echo "status phases: $status_phases"
case "$status_phases" in
    *"phases: 2"*) ;;
    *) fail "the status readout did not read phase 2 back: $status_phases" ;;
esac
# The numeric form: upstream reads every phase with Gson's getAsString, so the
# number 2 names the phase "2".
rules '[{"mob": "minecraft:zombie", "phase": 2, "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 0 "numeric phase active"
# A two-name rule needs every name.
rules '[{"mob": "minecraft:zombie", "phase": ["1", "2"], "when": "onjoin", "result": "deny"}]'
say "incontrol clearphase 2"
say "incontrol setphase 1"
ctl wait 5
summon_zombie
expect zombie 1 "one of two phases"
say "incontrol setphase 2"
ctl wait 5
summon_zombie
expect zombie 0 "both phases"
# Clearing both returns the rule to inert.
say "incontrol clearphase 1"
say "incontrol clearphase 2"
ctl wait 5
summon_zombie
expect zombie 1 "phases cleared"
rules '[]'
ctl command "kill @e[type=zombie]"
ctl wait 5

echo "== phase 20: numbers gate rules, and the commands manage them =="
# Upstream keeps a map of named integers in the world data
# (`DataStorage.numbers`); the rule key `number` is an object
# {"name": ..., "expression": ...} whose expression is Tools.parseExpression
# (the comparison operators are this port's documented extension). A name that
# was never set reads 0 (`getNumber` is `getOrDefault(name, 0)`).
say "incontrol setnumber wave 1"
ctl wait 5
rules '[{"mob": "minecraft:zombie", "number": {"name": "wave", "expression": ">=2"}, "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 1 "number below the bound"
say "incontrol setnumber wave 2"
ctl wait 5
summon_zombie
expect zombie 0 "number at the bound"
# The numbers command and the status readout both read the map back.
say "incontrol numbers"
ctl wait 5
numbers_line=$(ctl messages 20 | jq -r '.chat[]' | grep -m1 "Current numbers:" || true)
echo "numbers command: $numbers_line"
case "$numbers_line" in
    *"{wave=2}"*) ;;
    *) fail "the numbers command did not read wave=2 back: $numbers_line" ;;
esac
say "incontrol status"
ctl wait 5
status_numbers=$(ctl messages 20 | jq -r '.chat[]' | grep -m1 "numbers:" || true)
echo "status numbers: $status_numbers"
case "$status_numbers" in
    *"numbers: {wave=2}"*) ;;
    *) fail "the status readout did not read wave=2 back: $status_numbers" ;;
esac
# Upstream's own grammar: ge(2) is the same comparison as >=2.
rules '[{"mob": "minecraft:zombie", "number": {"name": "wave", "expression": "ge(2)"}, "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 0 "ge expression"
# An unset name reads 0 (upstream's getOrDefault): eq(0) matches it.
rules '[{"mob": "minecraft:zombie", "number": {"name": "absent", "expression": "eq(0)"}, "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 0 "absent number reads 0"
# range includes 2; outsideRange does not.
rules '[{"mob": "minecraft:zombie", "number": {"name": "wave", "expression": "range(2,3)"}, "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 0 "range includes 2"
rules '[{"mob": "minecraft:zombie", "number": {"name": "wave", "expression": "outsideRange(2,3)"}, "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 1 "outside range"
rules '[]'
ctl command "kill @e[type=zombie]"
ctl wait 5

echo "== phase 22: changenumber actions update the counters =="
# Upstream's `changenumber` is a spawn-rule action string, "<name>=<expr>"
# (`RuleBase.addChangeNumberAction`): the expression is [<operator><number>]+
# with + - * / % and a leading digit meaning set (`*30+2`, `60-1`). The action
# runs when a matching rule's actions run - allow/default, never a plain deny -
# and the port updates the map inside the rule walk. The space spelling
# "wave +1" is this port's extension; upstream's own form is "wave=+1".
current_numbers() {
    say "incontrol numbers"
    ctl wait 5
    ctl messages 20 | jq -r '.chat[]' | grep -m1 "Current numbers:" || true
}
# A summon right after a cancelled one at the same spot did not establish on
# two hosted runs (the denied entity's bookkeeping eats the next one); a
# reload between, as phase 9 does, plus a bounded retry that still fails when
# a rule wrongly denies every attempt, is the honest shape.
establish_zombie() {
    local tries=0 reply
    while [ "$tries" -lt 3 ]; do
        tries=$((tries + 1))
        ctl command "summon minecraft:zombie 2 64 0" || true
        ctl wait 5
        reply=$(ctl command "data merge entity @e[type=zombie,limit=1] {Invulnerable:1b}" || true)
        ctl wait 15
        local got
        got=$(count zombie)
        echo "establish_zombie attempt $tries: zombie = $got"
        [ "$got" -eq 0 ] || break
        # The count is intermittently blind while the zombie exists (recorded
        # since 0.2.4, not root-caused): the merge reply is the authoritative
        # existence read, so an existing zombie stops the retry instead of a
        # second summon running the rule's action again.
        case "$reply" in
            *"No entity was found"*) ;;
            *) break ;;
        esac
    done
}
summon_zombie_plain() {
    ctl command "kill @e[type=zombie]"
    ctl wait 5
    establish_zombie
}
say "incontrol setnumber wave 0"
ctl wait 5
rules '[{"mob": "minecraft:zombie", "when": "onjoin", "result": "allow", "changenumber": "wave +1"}]'
summon_zombie_plain
numbers_line=$(current_numbers)
echo "changenumber after one summon: $numbers_line"
case "$numbers_line" in
    *"{wave=1}"*) ;;
    *) fail "the changenumber action did not move wave to 1: $numbers_line" ;;
esac
summon_zombie_plain
numbers_line=$(current_numbers)
echo "changenumber after two summons: $numbers_line"
case "$numbers_line" in
    *"{wave=2}"*) ;;
    *) fail "the changenumber action did not move wave to 2: $numbers_line" ;;
esac
# The changed counter gates a deny rule: at wave 2 the summon is refused.
rules '[{"mob": "minecraft:zombie", "number": {"name": "wave", "expression": "ge(2)"}, "when": "onjoin", "result": "deny"}]'
ctl command "kill @e[type=zombie]"
ctl wait 5
ctl command "summon minecraft:zombie 2 64 0" || true
ctl wait 20
expect zombie 0 "changenumber reached the bound"
echo "after the deny: zombies $(ctl entities 16 zombie | jq -c '[.entities[] | .id]') $(ctl command 'data get entity @e[type=zombie,limit=1] Pos' | jq -c .chat)"
# ...and the same summon at wave 1 stays with the same rule in force (the
# differential), after a reload of that rule.
rules '[{"mob": "minecraft:zombie", "number": {"name": "wave", "expression": "ge(2)"}, "when": "onjoin", "result": "deny"}]'
say "incontrol setnumber wave 1"
ctl wait 5
numbers_line=$(current_numbers)
echo "numbers after the reset: $numbers_line"
case "$numbers_line" in
    *"{wave=1}"*) ;;
    *) fail "setnumber did not reset wave to 1: $numbers_line" ;;
esac
summon_zombie_plain
expect zombie 1 "below the bound after the reset"
# No rule at wave 2: the deny was the rule, not the counter.
say "incontrol setnumber wave 2"
ctl wait 5
rules '[]'
summon_zombie_plain
expect zombie 1 "no rule at the bound"
# Upstream's operator grammar: *2+1 from 1 is 3 (wave stays 2).
say "incontrol setnumber hp 1"
ctl wait 5
rules '[{"mob": "minecraft:zombie", "when": "onjoin", "result": "allow", "changenumber": "hp=*2+1"}]'
summon_zombie_plain
numbers_line=$(current_numbers)
echo "changenumber operator grammar: $numbers_line"
case "$numbers_line" in
    *"{hp=3, wave=2}"*) ;;
    *) fail "the operator grammar did not read hp=3 with wave=2 kept: $numbers_line" ;;
esac
rules '[]'
ctl command "kill @e[type=zombie]"
ctl wait 5

echo "== phase 23: phases.json adds and removes phases from the world clock =="
# Upstream reads phases.json as PhaseRules ({"name": ..., "conditions": {...}})
# and re-evaluates them every 10 ticks from the Overworld's tick: a matching
# rule ADDS its phase, a non-matching one REMOVES it - even a manually set one -
# from the same set the `phase` condition reads (DataStorage.tickPhases).
phase_line() {
    say "incontrol phases"
    ctl wait 5
    PHASE_LINE=$(ctl messages 10 | jq -r '.chat[]' | grep -m1 "Current phases:" || true)
    [ -n "$PHASE_LINE" ] || fail "/incontrol phases printed no line"
}
# The padded line makes a name a whole word: "Current phases: a b" has " a ".
expect_phase() {
    local name=$1 want=$2 label=$3 got
    phase_line
    echo "$label: $PHASE_LINE (expected $name $([ "$want" = 1 ] && echo present || echo absent))"
    case " $PHASE_LINE " in
        *" $name "*) got=1 ;;
        *) got=0 ;;
    esac
    [ "$got" -eq "$want" ] || fail "$label: expected phase $name $([ "$want" = 1 ] && echo present || echo absent): $PHASE_LINE"
}
time_set() { ctl command "execute in minecraft:overworld run time set $1"; }
say "incontrol clearphase dayge"
say "incontrol clearphase daylt"
say "incontrol clearphase timewin"
say "incontrol clearphase texpr"
ctl wait 5
# The day counter starts at 0 in a session and moves only when the clock is
# seen to go night -> day (upstream's tickTime), so three driven edges from an
# unknown-but-small start are asserted with a floor of 3: below it before the
# edges, at it after, and the cap (a strict `<`) flips the other way.
phase_rules '[{"name": "dayge", "conditions": {"mindaycount": 3}}, {"name": "daylt", "conditions": {"maxdaycount": 3}}]'
ctl wait 30
expect_phase dayge 0 "auto day count below the floor"
expect_phase daylt 1 "auto day count under the cap"
for _ in 1 2 3; do
    time_set 18000
    ctl wait 10
    time_set 6000
    ctl wait 10
done
ctl wait 20
expect_phase dayge 1 "auto day count at the floor"
expect_phase daylt 0 "auto day count at the cap (strict)"
# A time window adds its phase inside it and removes it outside.
time_set 1000
phase_rules '[{"name": "timewin", "conditions": {"mintime": 0, "maxtime": 12000}}]'
ctl wait 30
expect_phase timewin 1 "auto time window at day"
rules '[{"mob": "minecraft:zombie", "phase": "timewin", "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 0 "auto phase gates the deny"
time_set 13000
ctl wait 30
expect_phase timewin 0 "auto time window at night"
summon_zombie
expect zombie 1 "auto phase removed, the deny is inert"
# The removal came from the rule, not from the clock: with an empty rule file
# a manually set phase survives the night. (The empty file is loaded BEFORE the
# manual set: the old removing rule would otherwise clear it again within its
# ten-tick pass.)
phase_rules '[]'
say "incontrol setphase timewin"
ctl wait 30
expect_phase timewin 1 "no phase rule leaves the manual phase"
say "incontrol clearphase timewin"
ctl wait 5
# `time` is the shared expression grammar over the time of day.
phase_rules '[{"name": "texpr", "conditions": {"time": "ge(12000)"}}]'
ctl wait 30
expect_phase texpr 1 "auto time expression at night"
time_set 1000
ctl wait 30
expect_phase texpr 0 "auto time expression at day"
phase_rules '[]'
say "incontrol clearphase dayge"
say "incontrol clearphase daylt"
say "incontrol clearphase texpr"
rules '[]'
ctl command "kill @e[type=zombie]"
ctl wait 5

echo "== phase 24: phase actions update the phase set =="
# Upstream's `setphase`/`clearphase`/`togglephase` are spawn-rule actions
# (`RuleBase.addSetPhaseAction` and friends): a matching rule writes the
# world's phase set (DataStorage.setPhase/togglePhase) and a later rule in the
# same walk reads the changed set, because the port updates it inside the loop
# as upstream's shared DataStorage does.
summon_once() {
    ctl command "kill @e[type=zombie]" || true
    ctl wait 5
    ctl command "summon minecraft:zombie 2 64 0 {Invulnerable:1b}" || true
    ctl wait 20
}
say "incontrol clearphase hard"
ctl wait 5
# The deny rule alone: with `hard` inactive the same summon stays.
rules '[{"mob": "minecraft:zombie", "phase": "hard", "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 1 "phase action not run yet"
# setphase runs first (allow + continue), so the deny rule after it applies to
# the same summon.
rules '[{"mob": "minecraft:zombie", "when": "onjoin", "result": "allow", "continue": true, "setphase": "hard"}, {"mob": "minecraft:zombie", "phase": "hard", "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 0 "setphase action denies the same summon"
expect_phase hard 1 "setphase action sets the phase"
# clearphase flips it back: the deny rule no longer applies.
rules '[{"mob": "minecraft:zombie", "when": "onjoin", "result": "allow", "continue": true, "clearphase": "hard"}, {"mob": "minecraft:zombie", "phase": "hard", "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 1 "clearphase action removes the phase"
expect_phase hard 0 "clearphase action clears the phase"
# toggle: one summon each way and no retry (a retried summon would toggle
# twice); the phase readout is the assertion.
rules '[{"mob": "minecraft:zombie", "when": "onjoin", "result": "allow", "togglephase": "hard"}]'
summon_once
expect_phase hard 1 "togglephase action adds an absent phase"
summon_once
expect_phase hard 0 "togglephase action removes a present phase"
rules '[]'
ctl command "kill @e[type=zombie]"
ctl wait 5

echo "== loot: survival gear for block breaks =="
# The crystals of a dragon-respawn attempt can explode beside the portal and
# take the floor with them; re-lay and assert the cells the breaks target.
ctl command "fill -4 63 -4 8 63 4 minecraft:stone"
for cell in "0 63 2" "1 63 2"; do
    set -- $cell
    floor=$(ctl block "$1" "$2" "$3" | jq -r '.block')
    [ "$floor" = "minecraft:stone" ] || fail "loot arena floor at $cell is $floor, not stone"
done
# Creative breaks roll no loot at this pin, and stone needs the right tool:
# survival for the break itself only, so a summoned mob cannot kill the player
# during the mob phases in between.
ctl command "give @s minecraft:diamond_pickaxe"
ctl wait 10
ctl select minecraft:diamond_pickaxe
break_as_player() {
    local reply health
    # A zombie's knockback (or a respawn) can leave the player out of reach of
    # the target block; every break in this script happens in the End arena,
    # so return to it first (measured: "block [1, 63, 2] is 6.1 blocks away,
    # out of reach (5.0)" on a hosted run).
    ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5" >/dev/null
    ctl wait 5
    health=$(ctl status | jq -r '.player.health // 0')
    if [ "${health%.*}" -le 0 ] 2>/dev/null; then
        # A dead player refuses every action (measured: "the player is dead;
        # use: respawn"). Recover, return to the arena, and restore the tool:
        # a death drops the inventory, and a stone break without a pickaxe
        # rolls no drops (a hosted run failed phase 14 exactly this way).
        echo "player is dead before the break (health $health); respawning, returning to the arena and restoring the pickaxe" >&2
        ctl respawn || true
        ctl wait 20
        ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
        ctl wait 20
        ctl command "kill @e[type=zombie]"
        ctl command "give @s minecraft:diamond_pickaxe"
        ctl wait 5
        ctl select minecraft:diamond_pickaxe
        ctl wait 5
    fi
    ctl command "gamemode survival" >/dev/null
    # Full resistance for the survival window: an End mob (or a leftover
    # summon) hit the player mid-break on a hosted run and every retry then
    # answered "the player is dead". The duration covers the break's own
    # 600-tick timeout (a break that ran to the timeout outlived a 30 s
    # effect and the player died before the retry). Cleared before creative
    # returns.
    ctl command "effect give @s minecraft:resistance 120 4 true" >/dev/null || true
    reply=$(break_block "$@" || true)
    ctl command "effect clear @s minecraft:resistance" >/dev/null || true
    ctl command "gamemode creative" >/dev/null
    if printf '%s\n' "$reply" | jq -e 'select(.error) | .error | test("player (died|is dead)")' >/dev/null 2>&1; then
        # The resistance did not save it (or the pin ignored the effect):
        # respawn, return to the arena, restore the tool and try once more.
        echo "player died during the break; respawning and retrying" >&2
        ctl respawn || true
        ctl wait 20
        ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
        ctl wait 20
        ctl command "give @s minecraft:diamond_pickaxe"
        ctl wait 5
        ctl select minecraft:diamond_pickaxe
        ctl wait 5
        ctl command "gamemode survival" >/dev/null
        reply=$(break_block "$@" || true)
        ctl command "gamemode creative" >/dev/null
    fi
    # A retried request can leave several replies (null-object refusals then
    # the accepted break); return the accepted one only.
    printf '%s\n' "$reply" | jq -c 'select(.block_before != null)' | tail -1
}
reset_drops() {
    ctl command "kill @e[type=zombie]"
    ctl command "kill @e[type=sheep]"
    ctl wait 10
    clear_items
}

echo "== phase 10: no loot rule, stone drops cobblestone =="
loot '[]'
reply=$(break_as_player 0 63 2)
echo "$reply" | jq -c '{block_before,block,drops}'
got=$(printf '%s\n' "$reply" | tail -1 | jq -r '.drops["minecraft:cobblestone"] // 0')
echo "phase10 stone no rule: minecraft:cobblestone = $got (expected 1)"
[ "$got" -eq 1 ] || fail "phase10: expected the break to roll 1 cobblestone, got $got"
got=$(printf '%s\n' "$reply" | tail -1 | jq -r '.drops["minecraft:diamond"] // 0')
echo "phase10 no diamond: minecraft:diamond = $got (expected 0)"
[ "$got" -eq 0 ] || fail "phase10: expected no diamond, got $got"
clear_items

echo "== phase 11: a replace rule denies the mob drops it replaces =="
loot '[{"mob": "minecraft:zombie", "replace": true, "drops": [{"item": "minecraft:diamond"}]}]'
reset_drops
ctl command "summon minecraft:zombie 4 64 0"
ctl wait 20
ctl command "kill @e[type=zombie]"
ctl wait 20
check_item "phase11 zombie replace diamond" minecraft:diamond 1
check_item "phase11 no rotten flesh" minecraft:rotten_flesh 0
clear_items

echo "== phase 12: an add rule keeps the normal drops =="
loot '[{"mob": "minecraft:sheep", "drops": [{"item": "minecraft:diamond"}]}]'
reset_drops
ctl command "summon minecraft:sheep 4 64 0"
ctl wait 20
ctl command "kill @e[type=sheep]"
ctl wait 20
check_item "phase12 sheep add diamond" minecraft:diamond 1
check_wool "phase12 normal wool kept" 1
clear_items

echo "== phase 13: remove true denies every drop =="
loot '[{"mob": "minecraft:sheep", "remove": true}]'
reset_drops
ctl command "summon minecraft:sheep 4 64 0"
ctl wait 20
ctl command "kill @e[type=sheep]"
ctl wait 20
check_wool "phase13 remove wool" 0
check_item "phase13 remove mutton" minecraft:mutton 0
check_item "phase13 remove diamond" minecraft:diamond 0

echo "== phase 14: an edited loot file applies on reload =="
# The block-break reply is the assertion: it carries the rolled drops, so a
# rule that did not apply shows vanilla's cobblestone instead of the emerald.
# (The item entity can be picked up before the count reads it; the reply cannot.)
loot '[{"block": "minecraft:stone", "replace": true, "drops": [{"item": "minecraft:emerald"}]}]'
reply=$(break_as_player 1 63 2)
echo "$reply" | jq -c '{block_before,block,drops}'
got=$(printf '%s\n' "$reply" | tail -1 | jq -r '.drops["minecraft:emerald"] // 0')
echo "phase14 edited replace emerald: minecraft:emerald = $got (expected 1)"
[ "$got" -eq 1 ] || fail "phase14: expected the break to roll 1 emerald, got $got"
clear_items
# Differential: the same block with no rule drops its vanilla cobblestone.
loot '[]'
ctl command "setblock 1 63 2 minecraft:stone"
ctl wait 10
reply=$(break_as_player 1 63 2)
echo "$reply" | jq -c '{block_before,block,drops}'
got=$(printf '%s\n' "$reply" | tail -1 | jq -r '.drops["minecraft:cobblestone"] // 0')
echo "phase14 rule removed cobblestone: minecraft:cobblestone = $got (expected 1)"
[ "$got" -eq 1 ] || fail "phase14 differential: expected 1 cobblestone, got $got"
clear_items

echo "== phase 15: itemcount tiers at Looting 0 =="
# A command kill has no player, so the engine sees Looting 0 and takes the
# first tier: 5.
loot '[{"mob": "minecraft:zombie", "item": "minecraft:diamond", "itemcount": "5/9-10"}]'
reset_drops
ctl command "summon minecraft:zombie 4 64 0"
ctl wait 20
ctl command "kill @e[type=zombie]"
ctl wait 20
check_item "phase15 itemcount looting0" minecraft:diamond 5
clear_items

echo "== phase 16: itemcount tiers at Looting III =="
# The player must be the killer for the loot context to carry a player; the
# support then reads the held sword's Looting level.
loot '[{"mob": "minecraft:zombie", "item": "minecraft:diamond", "itemcount": "5/9-10"}]'
reset_drops
ctl command "item replace entity @s weapon.mainhand with minecraft:diamond_sword"
ctl wait 5
ctl command "enchant @s minecraft:looting 3"
ctl wait 5
ctl command "summon minecraft:zombie 4 64 0"
ctl wait 20
ctl command "damage @e[type=zombie,limit=1] 100 minecraft:player_attack by @s"
ctl wait 20
got=$(item_count minecraft:diamond)
echo "phase16 itemcount looting3: minecraft:diamond = $got (expected 9..10)"
[ "$got" -ge 9 ] && [ "$got" -le 10 ] || fail "phase16: expected 9..10 diamonds, got $got"
clear_items

echo "== phase 17: item nbt rides on the added drop =="
loot '[{"mob": "minecraft:zombie", "replace": true, "item": "minecraft:diamond", "nbt": {"display": {"Name": "Gem"}}}]'
reset_drops
ctl command "summon minecraft:zombie 4 64 0"
ctl wait 20
ctl command "kill @e[type=zombie]"
ctl wait 20
nbt=$(ctl command "data get entity @e[type=minecraft:item,limit=1] Item")
echo "$nbt"
case "$nbt" in
    *Gem*) ;;
    *) fail "phase17: the added diamond has no Gem custom_data: $nbt" ;;
esac
clear_items

echo "== phase 19: a phase gates a loot rule too =="
# Phase 16 leaves a diamond sword in the main hand; stone needs a pickaxe.
ctl command "give @s minecraft:diamond_pickaxe"
ctl wait 5
ctl select minecraft:diamond_pickaxe
ctl wait 5
say "incontrol clearphase 2"
ctl wait 5
loot '[{"block": "minecraft:stone", "phase": "2", "replace": true, "drops": [{"item": "minecraft:emerald"}]}]'
ctl command "setblock 1 63 2 minecraft:stone"
ctl wait 10
reply=$(break_as_player 1 63 2)
echo "$reply" | jq -c '{block_before,block,drops}'
got=$(printf '%s\n' "$reply" | tail -1 | jq -r '.drops["minecraft:cobblestone"] // 0')
echo "phase19 loot without the phase: cobblestone = $got (expected 1)"
[ "$got" -eq 1 ] || fail "phase19: the phase-gated loot rule applied without its phase (got $got cobblestone)"
clear_items
say "incontrol setphase 2"
ctl wait 5
ctl command "setblock 1 63 2 minecraft:stone"
ctl wait 10
reply=$(break_as_player 1 63 2)
echo "$reply" | jq -c '{block_before,block,drops}'
got=$(printf '%s\n' "$reply" | tail -1 | jq -r '.drops["minecraft:emerald"] // 0')
echo "phase19 loot with the phase: emerald = $got (expected 1)"
[ "$got" -eq 1 ] || fail "phase19: the phase-gated loot rule did not apply with its phase (got $got emerald)"
clear_items
say "incontrol clearphase 2"
ctl wait 5
loot '[]'

echo "== phase 21: a number gates a loot rule too =="
# The same shared condition factory applies to loot rules.
ctl command "give @s minecraft:diamond_pickaxe"
ctl wait 5
ctl select minecraft:diamond_pickaxe
ctl wait 5
say "incontrol setnumber wave 2"
ctl wait 5
loot '[{"block": "minecraft:stone", "number": {"name": "wave", "expression": "ge(2)"}, "replace": true, "drops": [{"item": "minecraft:emerald"}]}]'
ctl command "setblock 1 63 2 minecraft:stone"
ctl wait 10
reply=$(break_as_player 1 63 2)
echo "$reply" | jq -c '{block_before,block,drops}'
got=$(printf '%s\n' "$reply" | tail -1 | jq -r '.drops["minecraft:emerald"] // 0')
echo "phase21 loot with the number: emerald = $got (expected 1)"
[ "$got" -eq 1 ] || fail "phase21: the number-gated loot rule did not apply with wave 2 (got $got emerald)"
clear_items
say "incontrol setnumber wave 1"
ctl wait 5
ctl command "setblock 1 63 2 minecraft:stone"
ctl wait 10
reply=$(break_as_player 1 63 2)
echo "$reply" | jq -c '{block_before,block,drops}'
got=$(printf '%s\n' "$reply" | tail -1 | jq -r '.drops["minecraft:cobblestone"] // 0')
echo "phase21 loot below the number: cobblestone = $got (expected 1)"
[ "$got" -eq 1 ] || fail "phase21: the number-gated loot rule applied below its bound (got $got cobblestone)"
clear_items
loot '[]'

echo "== phase 25: the weather condition (rain and thunder) =="
# Weather belongs to a level, and the End and the Nether have none (the pin
# zeroes the levels outside a sky-light, ceiling-less level), so this block
# runs in the Overworld. The rain and thunder levels fade 0.01 per tick, so
# the isRaining (> 0.2) edge is ~21 ticks after `/weather rain` and ~80 after
# `/weather clear`; the waits below pass both.
ctl command "execute in minecraft:overworld run tp @s 0 100 0"
ctl wait 40
dim=$(ctl status | jq -r '.dimension')
[ "$dim" = "minecraft:overworld" ] || fail "expected overworld, got $dim"
ctl command "fill -4 99 -4 8 99 4 minecraft:stone"
ctl command "fill -4 100 -4 8 104 4 minecraft:air"
# A roof keeps a thunderstorm's lightning off the player and the counted mobs.
ctl command "fill -4 105 -4 8 105 4 minecraft:stone"
ctl command "execute in minecraft:overworld run tp @s 0.5 100 3.5"
ctl wait 20
clear_mobs
# No natural spawn pollutes the counts while this block runs.
ctl command "gamerule spawn_mobs false"
ctl command "weather clear"
ctl wait 120
summon_weather_zombie() {
    ctl command "kill @e[type=zombie]" || true
    ctl wait 5
    ctl command "summon minecraft:zombie 2 100 0 {Invulnerable:1b}" || true
    ctl wait 20
}
rules '[{"mob": "minecraft:zombie", "weather": "rain", "when": "onjoin", "result": "deny"}]'
summon_weather_zombie
expect zombie 1 "weather clear allows the summon"
ctl command "weather rain"
ctl wait 40
summon_weather_zombie
expect zombie 0 "weather rain denies the summon"
# Upstream matches by prefix, so `raining` asks for the same state.
rules '[{"mob": "minecraft:zombie", "weather": "raining", "when": "onjoin", "result": "deny"}]'
summon_weather_zombie
expect zombie 0 "weather raining is the same condition"
ctl command "weather clear"
ctl wait 120
summon_weather_zombie
expect zombie 1 "weather cleared allows again"
# phases.json reads the same weather: a rain rule keeps `wet` only while raining.
phase_rules '[{"name": "wet", "conditions": {"weather": "rain"}}]'
ctl wait 30
expect_phase wet 0 "auto weather clear leaves wet absent"
ctl command "weather rain"
ctl wait 40
expect_phase wet 1 "auto weather rain adds wet"
ctl command "weather clear"
ctl wait 120
expect_phase wet 0 "auto weather cleared removes wet"
# The thunder branch reads its own level (isThundering is a > 0.9 read).
phase_rules '[{"name": "storm", "conditions": {"weather": "thunder"}}]'
ctl wait 30
ctl command "weather thunder"
ctl wait 120
expect_phase storm 1 "auto thunder adds storm"
ctl command "weather clear"
ctl wait 120
expect_phase storm 0 "auto weather cleared removes storm"
rules '[]'
phase_rules '[]'
ctl command "weather clear"
ctl command "gamerule spawn_mobs true"

echo "== phase 26: the difficulty condition (spawn rules and phases.json) =="
# The difficulty is the level's (`Level.getDifficulty`, the pin's
# level_difficulty), read at the rule's moment as upstream's
# addDifficultyCheck does. The arena from the weather block is reused (the
# player in the Overworld over the stone floor).
ctl command "gamerule spawn_mobs false"
ctl command "difficulty normal"
ctl wait 5
rules '[{"mob": "minecraft:zombie", "difficulty": "hard", "when": "onjoin", "result": "deny"}]'
summon_weather_zombie
expect zombie 1 "difficulty normal allows the summon"
ctl command "difficulty hard"
ctl wait 5
summon_weather_zombie
expect zombie 0 "difficulty hard denies the summon"
ctl command "difficulty normal"
ctl wait 5
summon_weather_zombie
expect zombie 1 "difficulty normal allows again"
# phases.json reads the same level read: a hard rule keeps `brutal` only on hard.
phase_rules '[{"name": "brutal", "conditions": {"difficulty": "hard"}}]'
ctl wait 30
expect_phase brutal 0 "auto difficulty normal leaves brutal absent"
ctl command "difficulty hard"
ctl wait 30
expect_phase brutal 1 "auto difficulty hard adds brutal"
ctl command "difficulty normal"
ctl wait 30
expect_phase brutal 0 "auto difficulty normal removes brutal"
rules '[]'
phase_rules '[]'
ctl command "difficulty normal"
ctl command "kill @e[type=zombie]" || true
ctl command "gamerule spawn_mobs true"

echo "== phase 27: the local difficulty bounds (mindifficulty/maxdifficulty) =="
# Upstream reads getCurrentDifficultyAt(pos).getEffectiveDifficulty() and
# compares >= for mindifficulty and <= for maxdifficulty
# (GenericRuleEvaluator.java:912-918). In a fresh world the effective value
# is 0 at peaceful, >= 0.75 at easy, >= 1.5 at normal and >= 2.25 at hard,
# so 0.5 splits peaceful from the rest and 2.0 splits normal from hard. The
# probe is a zombie, the mob every other row counts: vanilla removes monsters
# at peaceful, so no mob row runs there, and the 1000 bounds are the
# always/never pair from the slice text.
ctl command "gamerule spawn_mobs false"
ctl command "kill @e[type=zombie]" || true
ctl wait 5
ctl command "difficulty easy"
ctl wait 5
rules '[{"mob": "minecraft:zombie", "mindifficulty": 0.5, "when": "onjoin", "result": "deny"}]'
summon_weather_zombie
expect zombie 0 "mindifficulty 0.5 at easy denies"
rules '[{"mob": "minecraft:zombie", "maxdifficulty": 0.5, "when": "onjoin", "result": "deny"}]'
summon_weather_zombie
expect zombie 1 "maxdifficulty 0.5 at easy allows"
ctl command "difficulty normal"
ctl wait 5
rules '[{"mob": "minecraft:zombie", "mindifficulty": 2.0, "when": "onjoin", "result": "deny"}]'
summon_weather_zombie
expect zombie 1 "mindifficulty 2.0 at normal allows"
rules '[{"mob": "minecraft:zombie", "maxdifficulty": 2.0, "when": "onjoin", "result": "deny"}]'
summon_weather_zombie
expect zombie 0 "maxdifficulty 2.0 at normal denies"
ctl command "difficulty hard"
ctl wait 5
rules '[{"mob": "minecraft:zombie", "mindifficulty": 0.5, "when": "onjoin", "result": "deny"}]'
summon_weather_zombie
expect zombie 0 "mindifficulty 0.5 at hard denies"
rules '[{"mob": "minecraft:zombie", "maxdifficulty": 0.5, "when": "onjoin", "result": "deny"}]'
summon_weather_zombie
expect zombie 1 "maxdifficulty 0.5 at hard allows"
rules '[{"mob": "minecraft:zombie", "mindifficulty": 1000, "when": "onjoin", "result": "deny"}]'
summon_weather_zombie
expect zombie 1 "mindifficulty 1000 at hard allows (unreachable)"
rules '[{"mob": "minecraft:zombie", "maxdifficulty": 1000, "when": "onjoin", "result": "deny"}]'
summon_weather_zombie
expect zombie 0 "maxdifficulty 1000 at hard denies (always reached)"
# The phases.json half: upstream's PhaseRule registers neither key and its
# query has no position, so the entry is skipped with a warning and the set
# is left alone.
phase_rules '[{"name": "locald", "conditions": {"mindifficulty": 1.0}}]'
ctl wait 30
expect_phase locald 0 "a phases.json local difficulty rule is skipped"
rules '[]'
phase_rules '[]'
ctl command "difficulty normal"
ctl command "kill @e[type=zombie]" || true
ctl wait 5

echo "== phase 28: the random condition =="
# Upstream's addRandomCheck is `rnd.nextFloat() < r`
# (GenericRuleEvaluator.java:448-450): a 0 bound can never pass (the draw is
# in [0, 1)) and a 1 bound always does, so the pair discriminates the draw
# without depending on its value.
ctl command "gamerule spawn_mobs false"
ctl command "kill @e[type=zombie]" || true
ctl wait 5
rules '[{"mob": "minecraft:zombie", "random": 0.0, "when": "onjoin", "result": "deny"}]'
summon_weather_zombie
expect zombie 1 "random 0.0 never denies"
rules '[{"mob": "minecraft:zombie", "random": 1.0, "when": "onjoin", "result": "deny"}]'
summon_weather_zombie
expect zombie 0 "random 1.0 always denies"
rules '[]'
summon_weather_zombie
expect zombie 1 "no rule allows the summon"
# PhaseRule registers no RANDOM key (PhaseRule.java:76-88): the entry is
# skipped with a warning and the set is left alone.
phase_rules '[{"name": "rnd", "conditions": {"random": 0.5}}]'
ctl wait 30
expect_phase rnd 0 "a phases.json random rule is skipped"
rules '[]'
phase_rules '[]'
ctl command "kill @e[type=zombie]" || true
ctl command "gamerule spawn_mobs true"

echo "== phase 29: the counts family (mincount/maxcount) =="
# Upstream's mincount is `count >= amount` and maxcount `count < amount`
# (GenericRuleEvaluator.java:1233-1264). The counter counts the rule's own
# mob type when it names none (CountInfo.java:58-64), and the port counts the
# level's mob list at the event (the whole level, like upstream's cache).
# Back in the End: an empty level, so the class counters see only the rows.
ctl command "gamerule spawn_mobs false"
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 40
dim=$(ctl status | jq -r '.dimension')
[ "$dim" = "minecraft:the_end" ] || fail "expected the_end, got $dim"
ctl command "fill -4 63 -4 8 63 4 minecraft:stone"
ctl command "fill -4 64 -4 8 68 4 minecraft:air"
clear_mobs
ctl wait 10
# Exactly `want` zombies at the arena, made with no rule loaded; one at a
# time, since the entity count is the flaky part.
set_zombies() {
    local want=$1 tries=0 got
    rules '[]'
    ctl command "kill @e[type=zombie]" || true
    ctl wait 5
    while [ "$(count zombie)" -ne 0 ] && [ "$tries" -lt 3 ]; do
        tries=$((tries + 1))
        ctl command "kill @e[type=zombie]" || true
        ctl wait 10
    done
    got=$(count zombie)
    while [ "$got" -lt "$want" ]; do
        ctl command "summon minecraft:zombie 2 64 0 {Invulnerable:1b,NoAI:1b}" || true
        ctl wait 10
        got=$(count zombie)
    done
    echo "set_zombies $want: zombie = $got"
    [ "$got" -eq "$want" ] || fail "could not establish $want zombies (read $got)"
}
# The row's own summon: one more zombie, then the count the rule left.
summon_counted() {
    ctl command "summon minecraft:zombie 2 64 0 {Invulnerable:1b,NoAI:1b}" || true
    ctl wait 20
}
set_zombies 3
rules '[{"mob": "minecraft:zombie", "mincount": 3, "when": "onjoin", "result": "deny"}]'
summon_counted
expect zombie 3 "mincount 3 at three zombies denies"
set_zombies 3
rules '[{"mob": "minecraft:zombie", "mincount": 100, "when": "onjoin", "result": "deny"}]'
summon_counted
expect zombie 4 "mincount 100 allows"
set_zombies 3
rules '[{"mob": "minecraft:zombie", "maxcount": 3, "when": "onjoin", "result": "deny"}]'
summon_counted
expect zombie 4 "maxcount 3 at three zombies allows (not below it)"
set_zombies 3
rules '[{"mob": "minecraft:zombie", "maxcount": 100, "when": "onjoin", "result": "deny"}]'
summon_counted
expect zombie 3 "maxcount 100 denies"
# The exact-bound pair: mincount N+1 denies exactly when the joining mob is
# counted, maxcount N+1 exactly when it is not, so exactly one of the two rows
# must deny. Which one is the pin's fact, printed for the record.
set_zombies 3
rules '[{"mob": "minecraft:zombie", "mincount": 4, "when": "onjoin", "result": "deny"}]'
summon_counted
at_min=$(count zombie)
echo "mincount 4: zombie = $at_min (3 = the joining mob was counted, 4 = it was not)"
set_zombies 3
rules '[{"mob": "minecraft:zombie", "maxcount": 4, "when": "onjoin", "result": "deny"}]'
summon_counted
at_max=$(count zombie)
echo "maxcount 4: zombie = $at_max (3 = the joining mob was not counted, 4 = it was)"
[ "$at_min" != "$at_max" ] || fail "mincount 4 and maxcount 4 read the same count, both $at_min"
[ $((at_min + at_max)) -eq 7 ] || fail "the exact-bound rows did not split 3/4: $at_min and $at_max"
# The object form names its own mobs; the class forms select by type class.
set_zombies 3
rules '[{"mincount": {"amount": 3, "mob": ["minecraft:zombie", "minecraft:cow"]}, "when": "onjoin", "result": "deny"}]'
summon_counted
expect zombie 3 "mob list 3 counts the zombies"
set_zombies 3
rules '[{"mincount": {"amount": 100, "mob": ["minecraft:zombie", "minecraft:cow"]}, "when": "onjoin", "result": "deny"}]'
summon_counted
expect zombie 4 "mob list 100 allows"
set_zombies 3
rules '[{"mincount": {"amount": 3, "hostile": true}, "when": "onjoin", "result": "deny"}]'
summon_counted
expect zombie 3 "hostile 3 counts the zombies"
set_zombies 3
rules '[{"mincount": {"amount": 3, "passive": true}, "when": "onjoin", "result": "deny"}]'
summon_counted
expect zombie 4 "passive 3 allows (zombies are no animals)"
# PhaseRule registers no count key: the entry is skipped with a warning.
phase_rules '[{"name": "many", "conditions": {"mincount": 2}}]'
ctl wait 30
expect_phase many 0 "a phases.json count rule is skipped"
rules '[]'
phase_rules '[]'
ctl command "kill @e[type=zombie]" || true
ctl command "gamerule spawn_mobs true"

echo "== phase 30: the distance family (mindist/maxdist) =="
# Upstream's addMinDistCheck/addMaxDistCheck compare the spawn's block
# position with the nearest player's block position
# (GenericRuleEvaluator.java:800-825): `pos.distSqr(player.blockPosition())
# >= v*v` for the minimum and `<= v*v` for the maximum - so a maxdist rule
# denies a close spawn and a mindist rule denies a far one - and no player
# passes the minimum while failing the maximum. The nearest player is chosen
# within upstream's perPlayerRadius (100 by default). Back in the End arena,
# the player at 0.5 64 0.5 (block 0 64 0): a zombie at x=2 is 2 blocks away
# (squared 4), one at x=10 is 10 blocks away (squared 100).
ctl command "gamerule spawn_mobs false"
ctl command "execute in minecraft:the_end run tp @s 0.5 64 0.5"
ctl wait 40
dim=$(ctl status | jq -r '.dimension')
[ "$dim" = "minecraft:the_end" ] || fail "expected the_end, got $dim"
ctl command "fill -4 63 -4 8 63 4 minecraft:stone"
ctl command "fill -4 64 -4 8 68 4 minecraft:air"
ctl command "kill @e[type=zombie]" || true
ctl wait 10
# One zombie at block x, made with the rule loaded; the count is what the
# rule left. The entity list is intermittently stale after a removal, so the
# clear retries until it reads 0, and a summon that does not establish (the
# recorded transient) is retried - harmless for a deny row, which reads 0
# either way.
distance_summon() {
    local x=$1 tries=0 got reply
    ctl command "kill @e[type=zombie]" || true
    ctl wait 5
    while [ "$(count zombie)" -ne 0 ] && [ "$tries" -lt 3 ]; do
        tries=$((tries + 1))
        ctl command "kill @e[type=zombie]" || true
        ctl wait 10
    done
    tries=0
    while [ "$tries" -lt 4 ]; do
        tries=$((tries + 1))
        ctl command "summon minecraft:zombie $x 64 0 {Invulnerable:1b,NoAI:1b}" || true
        ctl wait 20
        got=$(count zombie)
        echo "distance_summon $x attempt $tries: zombie = $got"
        [ "$got" -ne 0 ] && break
        # The count is intermittently blind while the entity exists: only a
        # truly absent zombie is summoned again.
        reply=$(ctl command "data get entity @e[type=zombie,limit=1] Pos" | jq -r '.chat[0] // ""' || true)
        case "$reply" in
            *"No entity was found"*) ;;
            *) break ;;
        esac
    done
}
rules '[{"mob": "minecraft:zombie", "maxdist": 3, "when": "onjoin", "result": "deny"}]'
distance_summon 2
expect zombie 0 "maxdist 3 denies at 2 blocks"
distance_summon 10
expect zombie 1 "maxdist 3 allows at 10 blocks"
rules '[{"mob": "minecraft:zombie", "mindist": 3, "when": "onjoin", "result": "deny"}]'
distance_summon 2
expect zombie 1 "mindist 3 allows at 2 blocks"
distance_summon 10
expect zombie 0 "mindist 3 denies at 10 blocks"
# Both bounds are inclusive: at exactly the bound each one matches.
rules '[{"mob": "minecraft:zombie", "maxdist": 2, "when": "onjoin", "result": "deny"}]'
distance_summon 2
expect zombie 0 "maxdist 2 denies at the bound (inclusive)"
rules '[{"mob": "minecraft:zombie", "mindist": 2, "when": "onjoin", "result": "deny"}]'
distance_summon 2
expect zombie 0 "mindist 2 denies at the bound (inclusive)"
rules '[]'
distance_summon 2
expect zombie 1 "no rule allows the summon"
# PhaseRule registers neither distance key (PhaseRule.java:70-88): skipped.
phase_rules '[{"name": "far", "conditions": {"mindist": 3}}]'
ctl wait 30
expect_phase far 0 "a phases.json distance rule is skipped"
rules '[]'
phase_rules '[]'
ctl command "kill @e[type=zombie]" || true
ctl command "gamerule spawn_mobs true"

# One frame for the vision record, in the same default leg: the End arena
# with a zombie two blocks in front of the player, the situation the distance
# rows assert. The player faces east (yaw 270) toward x+2.
ctl command "execute in minecraft:the_end run tp @s 0.5 64 0.5 270 0"
ctl wait 20
ctl command "summon minecraft:zombie 2 64 0"
ctl wait 20
ctl screenshot "$SHOT_DIR/distance-arena.png" || true
echo "  screenshot: distance-arena.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/distance-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/distance-arena.png"
ctl command "kill @e[type=zombie]" || true

echo "== spawn table =="
cat "$SCRATCH/spawn-table.tsv"
echo "== loot table =="
cat "$SCRATCH/loot-table.tsv"
ctl quit >/dev/null 2>&1 || true
trap - EXIT
# The game can still be flushing its world when quit returns; the scratch dir
# is disposable, so a failed removal is never the run's verdict (a hosted red
# run once died here with `Directory not empty` after every assertion passed).
rm -rf "$SCRATCH" 2>/dev/null || true
echo "PASS: the join hook vetoes onjoin mobs by id, dimension, height box and block light (an NBT summon included); position rules answer the placement check first and the position check where the pin routes past it; despawn rules keep or discard; finalize rules equip, attribute, name and tag a made mob; phase rules apply only while every named phase is active (the commands set, clear and read the set back) on spawns and loot; phases.json adds and removes phases from the world clock (time window, time expression, day-count bounds) and gates rules the same way; number rules apply only while the named counter passes its expression (the commands set and read the map back) on spawns and loot; the weather condition follows the level's rain and thunder in rules and phases.json; the difficulty condition follows the level's difficulty in rules and phases.json; the local difficulty bounds follow the effective difficulty across easy/normal/hard (a phases.json entry naming one is skipped); the random condition follows upstream's draw direction (a 0 bound never denies, a 1 bound always does; a phases.json entry naming it is skipped); count rules apply only while the level's mob count passes the bound (the minimum at or above it, the maximum strictly below, the rule's own mob type by default, a mob list and the hostile/passive class counters in the object form; a phases.json entry naming one is skipped); loot rules deny, replace and add drops for a mob and a block; reload applies edits"
echo "EXIT:0"
