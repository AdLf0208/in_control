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
#      bound matches both ways; minspawndist/maxspawndist read the shared
#      world spawn (phase 49) and a phases.json entry naming a distance
#      key is skipped.
#  31. seesky -> a rule's `seesky` key (upstream's
#      Level.canSeeSkyFromBelowWater at the rule position): on a platform
#      above the arena an open-sky cell and a sealed stone box flip the same
#      rule both ways; a phases.json entry naming it is skipped (PhaseRule
#      registers no SEESKY key).
#  32. block/blocktest -> a rule's `block` key reads the block BELOW the
#      position (upstream's getValidBlockPos) by id, by `tag:` (or the
#      object's tag), or by {block, properties} as a whole state (a named
#      property plus every other property at its default); `blocktest`
#      scans the same position by distbelow/distabove (0 skipped) and can
#      stop at a non-air block with onlyair. A phases.json entry naming
#      either key is skipped (PhaseRule registers neither).
#  34. slime -> a rule's `slime` key (upstream's TestingTools.isSlimeChunk:
#      vanilla's slime-chunk formula on the chunk of the rule position, the
#      chunk read at the pin): in one chunk the `true` and `false` rules are
#      run in turn and exactly one must deny, whatever the seed (the rows do
#      it in two chunks); a phases.json entry naming it is skipped
#      (PhaseRule registers no SLIME key).
#  35. structure -> a rule's `structure` key (upstream's addStructureCheck:
#      the position's chunk references must reach any one of the named
#      structures, a raw-string id compare): the arena refers to none so the
#      rule allows there; an end city is located, its chunk force-loaded, and
#      a height of its start box is probed with the pair end_city -> deny,
#      stronghold -> allow (the id-specific read); the no-rule differential
#      stays at the found height, and a phases.json entry naming it is
#      skipped (PhaseRule registers no STRUCTURE key). `hasstructure` (the
#      boolean sibling, upstream's StructureCache.isInAnyStructure == c)
#      reads the same reaching list: in the arena `false` denies and `true`
#      allows, at the end city the pair flips, and a phases.json entry
#      naming it is skipped too.
#  36. area -> a rule's `area` key names an entry in
#      config/incontrol/areas.json (dimension, name, type box|sphere|cylinder,
#      center x/y/z, half-extents dimx/dimy/dimz): the event's dimension must
#      be the area's and the position inside its shape (upstream's
#      addAreaCheck). The box around the arena denies a summon inside and
#      allows one 20 blocks away; the same box in another dimension never
#      matches; an unknown area name leaves the rule inert (upstream would
#      drop the check and match everything); a phases.json entry naming it
#      is skipped (PhaseRule registers no AREA key).
#  37. structuretags -> a rule's `structuretags` key (upstream's
#      addStructureTagsCheck: the chunk's non-empty structure references, any
#      of which being in ANY one of the named structure tags - any-of, not
#      all-of): at the located end city (not in eye_of_ender_located) the rule
#      allows, and at a located stronghold in the Overworld the same rule denies
#      while `minecraft:village` at the same spot allows (the tag membership,
#      not the position, decides); a list matches any of its entries; a
#      phases.json entry naming it is skipped (PhaseRule registers no
#      STRUCTURETAGS key).
#  38. helditem/offhanditem/bothhandsitem/lackhelditem/lackoffhanditem -> a
#      rule's hand keys read the NEAREST PLAYER's hands (upstream's
#      getClosestPlayer within perPlayerRadius 100, never the spawn's own
#      entity): with the ctl player's hands set by /item replace, a helditem
#      diamond rule denies only while the main hand holds it, the off hand
#      does not count, offhanditem follows the off hand, bothhandsitem
#      matches either, and the lack forms invert (a matching item allows,
#      another item denies).
#  40. /incontrol area -> the area command reads the player's block position
#      and prints "Current area: <name>" or "Not in any area" (upstream's
#      CmdArea / AreaSystem.isInArea, which ignores the level it is handed):
#      inside a box around the arena it names the box, 20 blocks away it names
#      nothing, a box in another dimension names nothing at the same
#      coordinates, and in the Overworld only an Overworld box names it;
#      overlapping areas answer the first file entry, and reordering the file
#      changes the answer (upstream iterates a HashMap).
#  41. /incontrol days -> the day command reads and writes the day counter the
#      day-count conditions share (upstream's CmdDays over
#      DataStorage.daycounter): `days` prints "Current day is <n>", an integer
#      argument sets it with no feedback, and a phases.json rule
#      {"mindaycount": N} adds its phase only while the set value passes -
#      setting it back removes the phase again.
#  42. /incontrol list -> the list command counts the Mob instances of the
#      player's own dimension by entity type (upstream's CmdList over a
#      ServerLevel's entities) and prints "Mob <id>: <count>" per type: two
#      zombies are one row of 2, the cow its own row, the player is an entity
#      but not a Mob, a pig summoned in the Nether is not listed from the End,
#      and after killing the zombies their row is gone while the cow stays.
#      Upstream iterates a HashMap; this port sorts by id.
#  43. /incontrol kill -> the kill command removes the entities of the player's
#      own dimension a filter takes (upstream's CmdKillMobs): `all` everything
#      but the player, `hostile` an Enemy, `passive` an Animal that is not an
#      Enemy, `entity` a non-animal non-player, any other word the exact type
#      id; it prints "Removed N entities!" and a removed type leaves
#      /incontrol list while a kept one stays.
#  44. /incontrol info -> the info command (upstream's CmdInfo, level 0) prints
#      the light at the player's block position, the day counter and the day
#      time: a sealed stone box reads "Light: 0, sky: 0", a glowstone beside
#      the feet "Light: 14, sky: 0", the day line matches /incontrol days (and
#      a set value reads back), and the time line is the Overworld clock with
#      its daytime (t % 24000). The structure-reference counts and the `full`
#      light are blocked at this pin and are not printed (recorded in
#      notes.md, never faked).
#  45. passive/hostile/baby -> the mob-class conditions (upstream's
#      addPassiveCheck/addHostileCheck/addBabyCheck): passive is an Animal
#      that is not an Enemy, hostile an Enemy, and baby is
#      LivingEntity.isBaby() == the value. One rule is loaded and a zombie and
#      a cow are summoned: passive:true denies the cow and keeps the zombie,
#      its negation the reverse; hostile:true denies the zombie and keeps the
#      cow, its negation the reverse; baby:true denies an {IsBaby:1b} zombie
#      and leaves an adult, its negation the reverse. A phases.json entry
#      naming any of them is skipped (PhaseRule registers none).
#  46. helmet/chestplate/leggings/boots (+ lack forms) -> the nearest player's
#      armor slots (upstream's addArmorCheck through addHelmetCheck and its
#      family: getItemBySlot, and a null player, an empty slot or no match
#      answers `lacking`): with the ctl player's slots set by /item replace,
#      a helmet rule denies only while the head holds it, the other slots do
#      not count, each key follows its own slot, and the lack forms invert
#      (an empty slot and a non-matching item pass them).
#  47. time/mintime/maxtime -> a rule's day-time conditions (upstream's
#      addTimeCheck/addMinTimeCheck/addMaxTimeCheck): the level clock modulo
#      24000 is tested by the `time` expression (the same Tools.parseExpression
#      grammar as `number`) and compared inclusively with `mintime`/`maxtime`.
#      The same rule is asserted at a day time and a night time, so it flips.
#  48. blockoffset -> the `block` condition's optional position offset
#      (upstream's TestingBlockTools.parseOffset): x/y/z (or an `offset` object)
#      shift the valid position, `look` starts from the block the nearest
#      player's view ray hits (5 blocks, collider shapes), and a miss falls
#      back to the valid position. A zombie on glass over stone is denied only
#      with the y -1 offset; a phases.json entry naming it is skipped.
#  49. minspawndist/maxspawndist -> the shared-spawn distance pair (upstream's
#      addMinSpawnDistCheck/addMaxSpawnDistCheck): the squared block distance
#      from the spawn to the world's shared spawn (read at the pin as
#      LevelRef::respawn_data) compared >= v*v / <= v*v, both inclusive. The
#      world spawn is set to a known Overworld point first: from the End arena
#      (36 blocks away) maxspawndist 10 allows (36 > 10) and minspawndist 10
#      denies (36 >= 10); at the spawn itself the pair flips (0 <= 10 denies,
#      0 >= 10 allows); ten blocks east matches both exactly.
#      A phases.json entry naming either key is skipped.
#  50. loot conditions at the roll origin -> a loot rule reads the same
#      position keys the spawn rule does (upstream's LootRule registers the
#      shared factory): minheight/maxheight bound the origin's block y and
#      minspawndist/maxspawndist compare its block distance with the shared
#      world spawn. A replace-with-5-diamonds rule is the readout: the
#      distance pair flips between the End arena and the spawn, both bounds
#      match exactly at the bound, and the height pair splits at y 64. A
#      phases.json entry naming a distance key is skipped.
#  52. loot time conditions -> a loot rule reads the same day-time keys the
#      spawn rule does (upstream's LootRule registers the shared factory):
#      mintime/maxtime bound `dayTime % 24000` inclusively and the `time`
#      expression tests it with the `number` grammar. Each rule is asserted
#      at noon and at midnight, so it must flip; a no-rule control follows.
#      PhaseRule DOES register the time keys, so a phases.json entry naming
#      one is a real automatic phase (present by day, removed by night).
#  53. loot difficulty conditions -> a loot rule reads the difficulty keys
#      too: `difficulty` is the level's exact difficulty and mindifficulty/
#      maxdifficulty bound the local effective difficulty at the roll origin
#      (>= / <=). The exact key follows /difficulty, at hard the 1000 pair is
#      always/never reached, and the 2.0 pair flips as the effective value
#      crosses it between normal (~1.5) and hard (~2.25). A phases.json
#      difficulty entry is a real phase rule; a local-bound entry is skipped.
#  55. loot held-item conditions -> a loot rule reads the hand keys too
#      (helditem/playerhelditem, offhanditem, bothhandsitem; the lack forms
#      are this port's extension because upstream's loot factory registers
#      none of them). Upstream's loot query answers the ATTACKING player
#      (LootRule.EVENT_QUERY.getPlayer), so the ctl player kills with a
#      player_attack damage source and its /item replace'd hands are read: a
#      helditem sword rule replaces the drops with 5 diamonds only while the
#      main hand holds it, the off hand flips only offhanditem,
#      bothhandsitem matches either hand, and the lack forms invert. A
#      phases.json entry naming a hand key is skipped (PhaseRule registers
#      none).
#  57. loot biome conditions -> a loot rule reads the biome at the roll
#      origin too (upstream's LootRule registers BIOME and BIOMETAGS): a
#      `biome` list matches any listed biome id and `biometags` any listed
#      biome tag the biome is in. The End arena is minecraft:the_end, in the
#      vanilla minecraft:is_end tag and not in is_overworld. A replace-with-5-
#      diamonds rule is the readout; a phases.json entry naming either key is
#      skipped (PhaseRule registers neither).
#  58. loot structure conditions -> a loot rule reads the structures reaching
#      the roll origin too (upstream's LootRule registers STRUCTURE and
#      HASSTRUCTURE): `structure` is an any-of id list and `hasstructure` the
#      boolean over the same reaching list (LevelRef::structures_at). A fresh
#      end city is located far away, generated in this phase and probed with
#      the spawn rule pair (a saved chunk's starts are dropped when the view
#      settles), then the loot rows run there; the arena reaches nothing. A
#      replace-with-5-diamonds rule is the readout; a phases.json entry naming
#      either key is skipped (PhaseRule registers neither).
#  59. loot structuretags -> a loot rule reads a structure's tag membership too
#      (upstream's LootRule registers STRUCTURETAGS): a fresh stronghold is
#      located far away, generated in this phase and probed (a saved chunk's
#      starts are dropped when the view settles), then `structuretags:
#      minecraft:eye_of_ender_located` replaces the drops there while
#      `minecraft:village` does not and a list matches its second entry; at a
#      second fresh end city the eye tag leaves the drops alone while
#      `hasstructure: true` still reads the city at the same origin. A
#      phases.json entry naming the key is skipped (PhaseRule registers it not).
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
CTL=${CTL:-$CLONE/ports/_shared/bin/horizon-ee172b7/horizon-ctl}
GAME=${GAME:-}
CONTROL_GAME=${CONTROL_GAME:-}
RES=${RES:-${HORIZON_RES:-$HOME/.local/horizon-client/26.4.1}}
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
AREAS=$SCRATCH/areas.json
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
    local name=$1 id=$1 n server tries=0 exists cap=5
    case $name in *:*) ;; *) id=minecraft:$name ;; esac
    # The entity list can read 0 for several ticks while the entity exists
    # (recorded since 0.2.4, not root-caused), so a zero reading is given five
    # reads over ~50 ticks - each cross-checked against the server's own
    # selector count - before it stands. A non-zero reading is never retried,
    # so a true absence stays 0 and a stale non-zero after a removal is not
    # prolonged. When both count reads are blind, the entity read decides: a
    # proven entity extends the retries (up to ~150 ticks), an absent one ends
    # them at once.
    while [ "$tries" -lt "$cap" ]; do
        tries=$((tries + 1))
        n=$(ctl entities 16 "$name" | jq '.entities | length')
        n=${n:-0}
        [ "$n" -ne 0 ] && break
        server=$(ctl command "execute if entity @e[type=$id,distance=..16]" | jq -r '.chat[0] // ""')
        case $server in *"Count: "*) n=${server##*Count: } ;; esac
        [ "$n" -ne 0 ] && break
        exists=$(ctl command "data get entity @e[type=$id,limit=1] Pos" | jq -r '.chat[0] // ""')
        case $exists in
            *"entity data:"*) cap=15 ;;
            *) break ;;
        esac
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
areas() { publish_rules "$AREAS" "$1"; }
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
        # A knockback or a stray mob can move the player between attempts (a
        # hosted run's third attempt read "9.9 blocks away, out of reach" and
        # its second "no face ... is in the way"): every loot break happens in
        # the End arena, so return there before each attempt.
        ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5" >/dev/null || true
        ctl wait 5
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
# One damage command, retried while the freshly summoned mob is briefly
# invisible to the command's selector (the entity-registration transient
# recorded since 0.2.4: the summon replies, the selector reads no entity).
# Returns the first landed reply; fails (non-zero) after a bounded wait with
# the last reply and the level's own zombie count echoed for diagnosis.
damage_retry() { # <full damage command line>
    local line=$1 tries=0 reply
    while [ "$tries" -lt 12 ]; do
        tries=$((tries + 1))
        reply=$(ctl command "$line")
        case $reply in
            *Applied*|*Killed*) echo "$reply"; return 0 ;;
        esac
        echo "  damage attempt $tries: $reply"
        ctl wait 5
    done
    echo "  zombies in the level: $(ctl entities 16 minecraft:zombie | jq -r '.entities | length' 2>/dev/null || echo '?')" >&2
    echo "$reply"
    return 1
}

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
printf '[]\n' > "$AREAS"
for root in $CONFIG_ROOTS; do
    cp "$CFG" "$root/incontrol/spawn.json"
    cp "$LOOT" "$root/incontrol/loot.json"
    cp "$PH" "$root/incontrol/phases.json"
    cp "$AREAS" "$root/incontrol/areas.json"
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
# Natural spawning is off for the block: a stray End mob attacking the fresh
# zombie during the hit leg is the recorded transient (max health read 40 and
# the 30 hit still removed it).
ctl command "gamerule spawn_mobs false"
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
# The entity read is authoritative where the count oracle is the recorded
# flaky part (it can read 0 while the entity exists): a survivor answers its
# health, a dead one "No entity was found".
after_hit=$(ctl command "data get entity @e[type=zombie,limit=1] Health" | jq -r '.chat[0] // ""')
echo "finalize health after the 30 hit: $after_hit"
case "$after_hit" in
    *"entity data:"*) ;;
    *) fail "the finalize rule zombie did not survive the 30 hit: $after_hit" ;;
esac
echo "finalize rule survives a 30 hit: zombie = $(count zombie) (the health read above is the assertion)"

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
ctl command "gamerule spawn_mobs true"

echo "== phase 18: phases gate rules, and the commands manage them =="
# Upstream phases are a set of names kept in the world data: a rule carrying
# `phase` applies only while every named phase is active (RulesManager filters
# its rule lists by the set). The commands are `/incontrol phases` (list),
# `/incontrol setphase <name>` and `/incontrol clearphase <name>` (level 2).
# A phase survives a reload, like upstream's saved set.
summon_zombie_at() {
    # The entity list is intermittently stale after a removal (a hosted run
    # counted a zombie 5 ticks after "Killed Zombie"), so clear until it
    # really reads 0 before summoning.
    local x=$1 y=$2 z=$3 tries=0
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
        # NoAI: the arena stands over the End exit portal, and an AI zombie
        # walks onto it and is teleported out of the level - which reads as a
        # vanished mob (the counts family's frozen form records the same).
        # Every row here only counts the mob, so freezing it loses nothing.
        ctl command "summon minecraft:zombie $x $y $z {Invulnerable:1b,NoAI:1b}" || true
        ctl wait 20
        local got
        got=$(count zombie)
        echo "summon_zombie attempt $tries: zombie = $got"
        [ "$got" -eq 0 ] || break
    done
}
summon_zombie() { summon_zombie_at 2 64 0; }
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
        # NoAI as in summon_zombie_at: over the exit portal an AI zombie can
        # be teleported out of the level between the summon and the count.
        reply=$(ctl command "data merge entity @e[type=zombie,limit=1] {Invulnerable:1b,NoAI:1b}" || true)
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
ctl command "setblock 4 64 0 air"
ctl command "setblock 4 65 0 air"
ctl command "summon minecraft:zombie 4 64 0 {NoAI:1b,PersistenceRequired:1b}"
ctl wait 20
# The damage selector can miss a just-summoned mob for a few ticks (the
# entity-registration transient recorded since 0.2.4); retry until it lands.
# The summon cell is cleared first so a mob summoned into solid rock cannot
# suffocate before the damage lands.
damage_retry "damage @e[type=zombie,limit=1] 100 minecraft:player_attack by @s" || fail "phase16: the damage command never found the zombie"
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
        ctl command "summon minecraft:zombie 2 64 0 {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" || true
        ctl wait 10
        got=$(count zombie)
    done
    echo "set_zombies $want: zombie = $got"
    [ "$got" -eq "$want" ] || fail "could not establish $want zombies (read $got)"
}
# The row's own summon: one more zombie, then the count the rule left.
summon_counted() {
    ctl command "summon minecraft:zombie 2 64 0 {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" || true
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
        ctl command "summon minecraft:zombie $x 64 0 {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" || true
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

echo "== phase 31: the seesky condition (open sky vs a sealed roof) =="
# Upstream's addSeeSkyCheck reads Level.canSeeSkyFromBelowWater(pos)
# (GenericRuleEvaluator.java:486-505), the read the pin exposes as
# LevelRef::can_see_sky_from_below_water. The End has skylight and no ceiling,
# but the arena sits on the exit-portal island (bedrock at 0,64), so both
# cells are built on a platform at y=100: open sky over one, a sealed stone
# box over the other. The true/false rules flip the same two cells.
ctl command "gamerule spawn_mobs false"
# The platform first, THEN stand on it: a teleport into mid-air before the
# floor exists drops the player ~36 blocks during the wait, out of every
# count's radius (the first two attempts of this row failed exactly so).
ctl command "fill -2 99 -2 8 99 2 minecraft:stone"
ctl command "fill -2 100 -2 8 104 2 minecraft:air"
ctl command "execute in minecraft:the_end run tp @s 0.5 100 0.5"
ctl wait 40
dim=$(ctl status | jq -r '.dimension')
[ "$dim" = "minecraft:the_end" ] || fail "expected the_end, got $dim"
ctl status | jq -e '.player.position[1] >= 99' >/dev/null \
    || fail "the seesky platform did not hold the player: $(ctl status | jq -c '.player.position')"
# The sealed cell: a stone shell with a 3x3x3 air inside (the phase-8 shape).
ctl command "fill 4 99 -2 8 103 2 minecraft:stone"
ctl command "fill 5 100 -1 7 102 1 minecraft:air"
ctl command "kill @e[type=zombie]" || true
ctl wait 10
# One zombie at block x, made with the rule loaded; the count is what the rule
# left. Same retry shape as phase 30: the entity list is intermittently stale,
# and a deny row reads 0 either way.
seesky_summon() {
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
        ctl command "summon minecraft:zombie $x 100 0 {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" || true
        ctl wait 20
        got=$(count zombie)
        echo "seesky_summon $x attempt $tries: zombie = $got"
        [ "$got" -ne 0 ] && break
        reply=$(ctl command "data get entity @e[type=zombie,limit=1] Pos" | jq -r '.chat[0] // ""' || true)
        case "$reply" in
            *"No entity was found"*) ;;
            *) break ;;
        esac
    done
}
rules '[{"mob": "minecraft:zombie", "seesky": true, "when": "onjoin", "result": "deny"}]'
seesky_summon 2
expect zombie 0 "seesky true denies under open sky"
seesky_summon 6
expect zombie 1 "seesky true allows under the sealed roof"
rules '[{"mob": "minecraft:zombie", "seesky": false, "when": "onjoin", "result": "deny"}]'
seesky_summon 2
expect zombie 1 "seesky false allows under open sky"
seesky_summon 6
expect zombie 0 "seesky false denies under the sealed roof"
rules '[]'
seesky_summon 2
expect zombie 1 "no rule allows the open-sky summon"
# PhaseRule registers no SEESKY key (PhaseRule.java:70-88): skipped.
phase_rules '[{"name": "skylt", "conditions": {"seesky": true}}]'
ctl wait 30
expect_phase skylt 0 "a phases.json seesky rule is skipped"
rules '[]'
phase_rules '[]'
ctl command "kill @e[type=zombie]" || true
ctl command "gamerule spawn_mobs true"

# One frame for the vision record, in the same default leg: the open-sky cell
# with a zombie in it, the situation the seesky rows assert.
ctl command "execute in minecraft:the_end run tp @s -1 100 0.5 270 10"
ctl wait 20
ctl command "summon minecraft:zombie 2 100 0"
ctl wait 20
ctl screenshot "$SHOT_DIR/seesky-arena.png" || true
echo "  screenshot: seesky-arena.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/seesky-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/seesky-arena.png"
ctl command "kill @e[type=zombie]" || true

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

echo "== phase 32: the cave condition (sealed box vs open sky, cave tag vs no tag) =="
# Upstream's addCaveCheck reads checkCave (GenericRuleEvaluator.java:452-484):
# an open-sky position is never a cave; otherwise each of the six cardinal
# rays scans 50 blocks through air/water/lava for a block in the
# incontrol:cave_block tag (this port carries the tag as data/incontrol/tags/
# block/cave_block.json, mapped to 26.3's vanilla tags). The seesky arena is
# reused: a platform with open sky, and a 5x5x5 stone shell around a 3x3x3 air
# inside. The glass shell is the scan's own differential: sealed (no sky) but
# no ray meets the cave tag.
ctl command "gamerule spawn_mobs false"
ctl command "fill -2 99 -2 8 99 2 minecraft:stone"
ctl command "fill -2 100 -2 8 104 2 minecraft:air"
ctl command "fill 4 99 -2 8 103 2 minecraft:stone"
ctl command "fill 5 100 -1 7 102 1 minecraft:air"
ctl command "execute in minecraft:the_end run tp @s 0.5 100 0.5"
ctl wait 40
cave_summon() {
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
        ctl command "summon minecraft:zombie $x 100 0 {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" || true
        ctl wait 20
        got=$(count zombie)
        echo "cave_summon $x attempt $tries: zombie = $got"
        [ "$got" -ne 0 ] && break
        reply=$(ctl command "data get entity @e[type=zombie,limit=1] Pos" | jq -r '.chat[0] // ""' || true)
        case "$reply" in
            *"No entity was found"*) ;;
            *) break ;;
        esac
    done
}
rules '[{"mob": "minecraft:zombie", "cave": true, "when": "onjoin", "result": "deny"}]'
cave_summon 6
expect zombie 0 "cave true denies in the sealed stone box"
cave_summon 2
expect zombie 1 "cave true allows under open sky"
ctl command "fill 4 99 -2 8 103 2 minecraft:glass"
ctl command "fill 5 100 -1 7 102 1 minecraft:air"
cave_summon 6
expect zombie 1 "a sealed glass box is not a cave (no cave-tag ray hit)"
ctl command "fill 4 99 -2 8 103 2 minecraft:stone"
ctl command "fill 5 100 -1 7 102 1 minecraft:air"
rules '[{"mob": "minecraft:zombie", "cave": false, "when": "onjoin", "result": "deny"}]'
cave_summon 2
expect zombie 0 "cave false denies under open sky"
cave_summon 6
expect zombie 1 "cave false allows in the sealed stone box"
rules '[]'
cave_summon 2
expect zombie 1 "no rule allows the open-sky summon"
# Upstream's PhaseRule factory registers no CAVE key (PhaseRule.java:70-88).
phase_rules '[{"name": "cavelt", "conditions": {"cave": true}}]'
ctl wait 30
expect_phase cavelt 0 "a phases.json cave rule is skipped"
rules '[]'
phase_rules '[]'
ctl command "kill @e[type=zombie]" || true
ctl command "gamerule spawn_mobs true"
# One frame for the vision record, in the same default leg: the sealed stone
# box on the platform, the cell the cave rows assert.
ctl command "execute in minecraft:the_end run tp @s 2.5 100 0.5 270 10"
ctl wait 20
ctl screenshot "$SHOT_DIR/cave-arena.png" || true
echo "  screenshot: cave-arena.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/cave-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/cave-arena.png"

echo "== phase 33: the block/blocktest conditions (the block below the position) =="
# Upstream's addBlocksCheck/addBlockTestCheck read the block at
# getValidBlockPos, which is the position BELOW the mob in every spawn query
# (SpawnRule.java: `blockPosition().below()` at the join, `(int) y - 1`
# elsewhere, GenericRuleEvaluator.java:681-760). The matcher forms are a
# block id, `tag:<id>`, {tag}, {block, properties} (the whole state) and a
# `mod` namespace filter; `blocktest` scans distbelow (default 1) to
# distabove (default 0), skipping offset 0, with onlyair stopping the scan.
ctl command "gamerule spawn_mobs false"
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 20
ctl command "setblock 2 63 0 minecraft:stone"
ctl command "setblock 2 62 0 minecraft:air"
rules '[{"mob": "minecraft:zombie", "block": "minecraft:stone", "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 0 "block stone denies over the stone floor"
ctl command "setblock 2 63 0 minecraft:glass"
summon_zombie
expect zombie 1 "block stone allows over glass"
ctl command "setblock 2 63 0 minecraft:stone"
rules '[{"mob": "minecraft:zombie", "block": "tag:minecraft:base_stone_overworld", "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 0 "block tag denies on stone"
ctl command "setblock 2 63 0 minecraft:glass"
summon_zombie
expect zombie 1 "block tag allows on glass"
ctl command "setblock 2 63 0 minecraft:oak_stairs[facing=east]"
rules '[{"mob": "minecraft:zombie", "block": {"block": "minecraft:oak_stairs", "properties": [{"name": "facing", "value": "east"}]}, "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 0 "block state matches the exact state"
ctl command "setblock 2 63 0 minecraft:oak_stairs[facing=east,half=top]"
summon_zombie
expect zombie 1 "block state needs the whole state (half=top is not the default)"
ctl command "setblock 2 63 0 minecraft:oak_stairs[facing=west]"
summon_zombie
expect zombie 1 "block state needs the named property (facing=west)"
ctl command "setblock 2 63 0 minecraft:stone"
ctl command "setblock 2 62 0 minecraft:stone"
rules '[{"mob": "minecraft:zombie", "blocktest": [{"block": "minecraft:stone", "distbelow": 1}], "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 0 "blocktest distbelow 1 matches the stone one below the valid position"
ctl command "setblock 2 62 0 minecraft:air"
summon_zombie
expect zombie 1 "blocktest allows when the scanned block is air"
rules '[]'
summon_zombie
expect zombie 1 "no rule allows the summon"
# PhaseRule registers neither BLOCK nor BLOCKTEST (PhaseRule.java:70-88).
phase_rules '[{"name": "blklt", "conditions": {"block": "minecraft:stone"}}, {"name": "bttlt", "conditions": {"blocktest": [{"block": "minecraft:stone"}]}}]'
ctl wait 30
expect_phase blklt 0 "a phases.json block rule is skipped"
expect_phase bttlt 0 "a phases.json blocktest rule is skipped"
rules '[]'
phase_rules '[]'
ctl command "kill @e[type=zombie]" || true
ctl command "gamerule spawn_mobs true"
# One frame for the vision record, in the same default leg: a zombie standing
# on the stone floor the block rows read.
ctl command "execute in minecraft:the_end run tp @s -1 64 0.5 270 10"
ctl wait 20
ctl command "summon minecraft:zombie 2 64 0"
ctl wait 20
ctl screenshot "$SHOT_DIR/block-arena.png" || true
echo "  screenshot: block-arena.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/block-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/block-arena.png"
ctl command "kill @e[type=zombie]" || true

echo "== phase 34: the slime condition (the chunk test) =="
# Upstream's addSlimeChunkCheck (GenericRuleEvaluator.java:504-510) compares
# TestingTools.isSlimeChunk(new ChunkPos(pos), world) with the rule's boolean;
# isSlimeChunk is vanilla's seedSlimeChunk(cp.x, cp.z, seed, 987234911)
# .nextInt(10) == 0 (TestingTools.java:389-395). The pin exposes the same read
# as ChunkRef::is_slime_chunk over Host::chunk(level, [x >> 4, z >> 4]).
# Which chunk is a slime chunk depends on the seed, so each row set runs the
# two opposite rules in the SAME chunk: exactly one of them must deny,
# whatever the seed - a read that was ignored gives 2 (both stay) or 0
# (both denied), never 1.
ctl command "gamerule spawn_mobs false"
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 20
slime_pair() {
    local x=$1 z=$2 label=$3 a b
    rules '[{"mob": "minecraft:zombie", "slime": true, "when": "onjoin", "result": "deny"}]'
    summon_zombie_at "$x" 64 "$z"
    a=$(count zombie)
    rules '[{"mob": "minecraft:zombie", "slime": false, "when": "onjoin", "result": "deny"}]'
    summon_zombie_at "$x" 64 "$z"
    b=$(count zombie)
    echo "slime pair $label: slime true -> zombie = $a, slime false -> zombie = $b (exactly one denies)"
    [ $((a + b)) -eq 1 ] || fail "the slime pair did not split in $label: slime true=$a slime false=$b"
}
# Chunk (0,0) - the arena chunk - and chunk (-1,0) - the neighbouring one.
slime_pair 2 0 "(0,0)"
slime_pair -2 0 "(-1,0)"
rules '[]'
ctl command "kill @e[type=zombie]" || true
ctl command "gamerule spawn_mobs true"
# One frame for the vision record, in the same default leg: a zombie standing
# in the arena chunk the slime rows read.
ctl command "execute in minecraft:the_end run tp @s -1 64 0.5 270 10"
ctl wait 20
ctl command "summon minecraft:zombie 2 64 0"
ctl wait 20
ctl screenshot "$SHOT_DIR/slime-arena.png" || true
echo "  screenshot: slime-arena.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/slime-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/slime-arena.png"
ctl command "kill @e[type=zombie]" || true

echo "== phase 35: the structure condition (a real structure's start box) =="
# Upstream's addStructureCheck (GenericRuleEvaluator.java:617-632) asks
# StructureCache.isInStructure for every named structure: the position's
# chunk structure references must reach one of them (a raw-string id compare,
# any of a list). The pin exposes the position read instead
# (LevelRef::structures_at: a structure whose start's box or one of whose
# placed pieces holds the position), so the rows prove the id-specific read
# where a structure really reaches the position and the plain read in the
# arena, which refers to none.
ctl command "gamerule spawn_mobs false"
ctl command "kill @e[type=zombie]" || true
ctl wait 5
# A server-wide count: the probe mobs live at the located structure, far from
# the player, so `ctl entities N` (a radius around the player) cannot see them.
global_count() {
    local name=$1 id=$1 server
    case $name in *:*) ;; *) id=minecraft:$name ;; esac
    server=$(ctl command "execute if entity @e[type=$id]" | jq -r '.chat[0] // ""')
    case $server in *"Count: "*) printf '%s' "${server##*Count: }" ;; *) printf 0 ;; esac
}
# The arena chunk refers to no structure: the rule can never match there.
rules '[{"mob": "minecraft:zombie", "structure": "minecraft:end_city", "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 1 "structure end_city allows in the arena (no structure)"
# Locate a real end city and force-load its chunk: the player stays in the
# arena, the probe mob is summoned at the structure and counted server-wide.
locate_line=$(ctl command "locate structure minecraft:end_city" | jq -r '.chat[0] // ""')
echo "locate end_city -> $locate_line"
SX=""; SZ=""
read -r SX SZ <<<"$(sed -n 's/.*is at \[\([-0-9]*\), ~, \([-0-9]*\)\].*/\1 \2/p' <<<"$locate_line")" || true
[ -n "${SX:-}" ] && [ -n "${SZ:-}" ] || fail "could not read the end city position: $locate_line"
echo "end city at $SX $SZ"
ctl command "forceload add $((SX - 32)) $((SZ - 32)) $((SX + 32)) $((SZ + 32))" >/dev/null
ctl wait 200
# The start box's height is not known, so heights of the city are probed: at
# each one the right id must deny and another id must allow - the pair proves
# the read matched THAT structure, not that the summon vanished (an unloaded
# chunk would read 0 for both). The probe mobs carry PersistenceRequired: the
# city is ~1255 blocks from the player, and vanilla removes a mob that far from
# every player on its first despawn check (a hosted run summoned one and read 0
# ten ticks later).
inside_y=""
for y in 40 50 60 70 80 90 100 110 120 130 140 150; do
    rules '[{"mob": "minecraft:zombie", "structure": "minecraft:end_city", "when": "onjoin", "result": "deny"}]'
    ctl command "kill @e[type=zombie]" || true
    ctl wait 5
    ctl command "summon minecraft:zombie $SX $y $SZ {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" || true
    ctl wait 10
    right=$(global_count zombie)
    rules '[{"mob": "minecraft:zombie", "structure": "minecraft:stronghold", "when": "onjoin", "result": "deny"}]'
    ctl command "kill @e[type=zombie]" || true
    ctl wait 5
    ctl command "summon minecraft:zombie $SX $y $SZ {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" || true
    ctl wait 10
    wrong=$(global_count zombie)
    echo "structure probe y=$y: end_city -> $right, stronghold -> $wrong"
    if [ "$right" -eq 0 ] && [ "$wrong" -eq 1 ]; then inside_y=$y; break; fi
done
[ -n "$inside_y" ] || fail "no probed height read as inside the located end city"
# The named rule denies at the found height, and the no-rule differential at
# the same spot keeps the mob.
rules '[{"mob": "minecraft:zombie", "structure": "minecraft:end_city", "when": "onjoin", "result": "deny"}]'
ctl command "kill @e[type=zombie]" || true
ctl wait 5
ctl command "summon minecraft:zombie $SX $inside_y $SZ {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" || true
ctl wait 10
got=$(global_count zombie)
echo "structure inside the end city: zombie = $got (expected 0)"
[ "$got" -eq 0 ] || fail "the end_city rule did not deny inside the end city at y=$inside_y"
rules '[]'
ctl command "kill @e[type=zombie]" || true
ctl wait 5
ctl command "summon minecraft:zombie $SX $inside_y $SZ {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" || true
ctl wait 10
got=$(global_count zombie)
echo "structure no rule inside the end city: zombie = $got (expected 1)"
[ "$got" -eq 1 ] || fail "no rule still denied inside the end city at y=$inside_y"
# hasstructure is the boolean sibling (upstream's addHasStructureCheck is
# `StructureCache.isInAnyStructure(...) == c`). The arena chunk refers to no
# structure, so `false` denies there and `true` allows; at the located end
# city the pair flips. The city rows probe at the found start-box height.
has_city_probe() {
    ctl command "kill @e[type=zombie]" >/dev/null || true
    ctl wait 5 >/dev/null
    ctl command "summon minecraft:zombie $SX $inside_y $SZ {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" >/dev/null || true
    ctl wait 10 >/dev/null
    global_count zombie
}
rules '[{"mob": "minecraft:zombie", "hasstructure": true, "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 1 "hasstructure true allows in the arena (no structure)"
rules '[{"mob": "minecraft:zombie", "hasstructure": false, "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 0 "hasstructure false denies in the arena (no structure)"
rules '[{"mob": "minecraft:zombie", "hasstructure": true, "when": "onjoin", "result": "deny"}]'
got=$(has_city_probe)
echo "hasstructure true inside the end city: zombie = $got (expected 0)"
[ "$got" -eq 0 ] || fail "the hasstructure true rule did not deny inside the end city at y=$inside_y"
rules '[{"mob": "minecraft:zombie", "hasstructure": false, "when": "onjoin", "result": "deny"}]'
got=$(has_city_probe)
echo "hasstructure false inside the end city: zombie = $got (expected 1)"
[ "$got" -eq 1 ] || fail "the hasstructure false rule denied inside the end city at y=$inside_y"
# One frame for the hasstructure rows, in the same default leg: the arena
# cell that reaches no structure (where the false rule denies).
ctl command "execute in minecraft:the_end run tp @s -1 64 0.5 270 10" >/dev/null || true
ctl wait 20
ctl command "summon minecraft:zombie 2 64 0" || true
ctl wait 20
ctl screenshot "$SHOT_DIR/hasstructure-arena.png" || true
echo "  screenshot: hasstructure-arena.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/hasstructure-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/hasstructure-arena.png"
ctl command "kill @e[type=zombie]" || true
# Upstream's PhaseRule factory registers no STRUCTURE key (PhaseRule.java:70-88).
phase_rules '[{"name": "stlt", "conditions": {"structure": "minecraft:end_city"}}]'
ctl wait 30
expect_phase stlt 0 "a phases.json structure rule is skipped"
# ...and no HASSTRUCTURE key either.
phase_rules '[{"name": "hslt", "conditions": {"hasstructure": true}}]'
ctl wait 30
expect_phase hslt 0 "a phases.json hasstructure rule is skipped"
rules '[]'
phase_rules '[]'
# One frame for the vision record, in the same default leg: the located end
# city, the structure the rows read.
ctl command "execute in minecraft:the_end run tp @s $SX $inside_y $SZ" >/dev/null || true
ctl wait 10
ctl screenshot "$SHOT_DIR/structure-city.png" || true
echo "  screenshot: structure-city.png (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/structure-city.png" ] || fail "no screenshot was captured at $SHOT_DIR/structure-city.png"
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5" >/dev/null || true
ctl wait 10
ctl command "forceload remove all" >/dev/null || true
ctl command "kill @e[type=zombie]" || true
ctl command "gamerule spawn_mobs true"

echo "== phase 36: the area condition (areas.json) =="
# Upstream's addAreaCheck (GenericRuleEvaluator.java:1385-1398): a rule names
# an area from config/incontrol/areas.json; the event's dimension must be the
# area's and the position inside its shape (BOX: every axis within its
# half-extent; SPHERE/CYLINDER: normalised squared offsets, Java integer math).
# The arena sits at the End's 0,0, so the box below is centred on it.
ctl command "gamerule spawn_mobs false"
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl command "kill @e[type=zombie]" || true
ctl wait 20
# A server-wide count: the 20-blocks-away probe is outside `ctl entities 16`.
area_probe() { # x y z
    ctl command "kill @e[type=zombie]" >/dev/null || true
    ctl wait 5 >/dev/null
    ctl command "summon minecraft:zombie $1 $2 $3" >/dev/null || true
    ctl wait 20 >/dev/null
    global_count zombie
}
areas '[{"dimension": "minecraft:the_end", "name": "spawn", "type": "box", "x": 0, "y": 64, "z": 0, "dimx": 5, "dimy": 5, "dimz": 5}]'
rules '[{"mob": "minecraft:zombie", "area": "spawn", "when": "onjoin", "result": "deny"}]'
got=$(area_probe 2 64 0)
echo "area spawn inside the box: zombie = $got (expected 0)"
[ "$got" -eq 0 ] || fail "the area rule did not deny inside the box"
got=$(area_probe 22 64 0)
echo "area spawn 20 blocks away: zombie = $got (expected 1)"
[ "$got" -eq 1 ] || fail "the area rule denied 20 blocks away"
# The dimension half: the same box in the Nether never matches in the End.
areas '[{"dimension": "minecraft:the_nether", "name": "spawn", "type": "box", "x": 0, "y": 64, "z": 0, "dimx": 5, "dimy": 5, "dimz": 5}]'
got=$(area_probe 2 64 0)
echo "area in another dimension: zombie = $got (expected 1)"
[ "$got" -eq 1 ] || fail "the area matched in another dimension"
# An unknown area name leaves the rule inert (upstream drops the check and
# then matches everything; this port's conservative policy is recorded).
areas '[]'
rules '[{"mob": "minecraft:zombie", "area": "nosuch", "when": "onjoin", "result": "deny"}]'
got=$(area_probe 2 64 0)
echo "unknown area leaves the rule inert: zombie = $got (expected 1)"
[ "$got" -eq 1 ] || fail "an unknown area name denied the summon"
# Upstream's PhaseRule factory registers no AREA key (PhaseRule.java:70-88).
phase_rules '[{"name": "arealt", "conditions": {"area": "spawn"}}]'
ctl wait 30
expect_phase arealt 0 "a phases.json area rule is skipped"
phase_rules '[]'
rules '[]'
# One frame for the vision record, in the same default leg: the arena cell
# inside the `spawn` box with a zombie standing in it.
areas '[{"dimension": "minecraft:the_end", "name": "spawn", "type": "box", "x": 0, "y": 64, "z": 0, "dimx": 5, "dimy": 5, "dimz": 5}]'
ctl command "execute in minecraft:the_end run tp @s -1 64 0.5 270 10" >/dev/null || true
ctl wait 20
ctl command "summon minecraft:zombie 2 64 0" || true
ctl wait 20
ctl screenshot "$SHOT_DIR/area-arena.png" || true
echo "  screenshot: area-arena.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/area-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/area-arena.png"
ctl command "kill @e[type=zombie]" || true
ctl command "gamerule spawn_mobs true"

echo "== phase 37: the structuretags condition (structure tag membership) =="
# Upstream's addStructureTagsCheck (GenericRuleEvaluator.java:634-657): the
# chunk's non-empty structure references are each resolved in the structure
# registry, and the check passes when ANY referenced structure's holder is in
# ANY one of the rule's tags (any-of, not all-of). The port reads the reaching
# structure ids (structures_at) and resolves each through
# Host::registry_entry + registry_entry_in_tag.
ctl command "gamerule spawn_mobs false"
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl command "kill @e[type=zombie]" || true
ctl wait 20
# A server-wide count (an `@e` with no distance limit is not bound to one
# dimension): every probe first kills the zombies everywhere, summons exactly
# one in the target dimension, and reads the total - 0 means the rule denied
# the join, 1 that it allowed it.
server_count() { # name
    local name=$1 id=$1 server
    case $name in *:*) ;; *) id=minecraft:$name ;; esac
    server=$(ctl command "execute if entity @e[type=$id]" | jq -r '.chat[0] // ""')
    case $server in *"Count: "*) printf '%s' "${server##*Count: }" ;; *) printf 0 ;; esac
}
probe_at() { # dimension x y z
    ctl command "kill @e[type=zombie]" >/dev/null || true
    ctl wait 5 >/dev/null
    ctl command "execute in $1 run summon minecraft:zombie $2 $3 $4 {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" >/dev/null || true
    ctl wait 10 >/dev/null
    server_count zombie
}
# The end city is the structure block's (its chunk was unloaded afterwards;
# the coordinates and the probed start-box height are reused). The end city is
# in no eye_of_ender_located tag, so the rule allows there.
[ -n "${SX:-}" ] && [ -n "${inside_y:-}" ] || fail "the structure block's end city probe did not run"
ctl command "forceload add $((SX - 32)) $((SZ - 32)) $((SX + 32)) $((SZ + 32))" >/dev/null
ctl wait 100
city_tag_probe() { # rule text
    rules "$1" >/dev/null
    probe_at minecraft:the_end "$SX" "$inside_y" "$SZ"
}
got=$(city_tag_probe '[{"mob": "minecraft:zombie", "structuretags": "minecraft:eye_of_ender_located", "when": "onjoin", "result": "deny"}]')
echo "structuretags eye_of_ender_located at the end city: zombie = $got (expected 1)"
[ "$got" -eq 1 ] || fail "the structuretags rule denied at the end city, which is not in the tag"
# A stronghold in the Overworld: the stronghold IS in eye_of_ender_located
# and is NOT in village, so the same rule denies there and the village rule
# allows at the very same spot - the tag membership decides, not the position.
locate_line=$(ctl command "execute in minecraft:overworld run locate structure minecraft:stronghold" | jq -r '.chat[0] // ""')
echo "locate stronghold -> $locate_line"
WX=""; WZ=""
read -r WX WZ <<<"$(sed -n 's/.*is at \[\([-0-9]*\), [^,]*, \([-0-9]*\)\].*/\1 \2/p' <<<"$locate_line")" || true
[ -n "${WX:-}" ] && [ -n "${WZ:-}" ] || fail "could not read the stronghold position: $locate_line"
echo "stronghold at $WX $WZ"
ctl command "execute in minecraft:overworld run forceload add $((WX - 32)) $((WZ - 32)) $((WX + 32)) $((WZ + 32))" >/dev/null
ctl wait 200
stronghold_probe() { # y
    probe_at minecraft:overworld "$WX" "$1" "$WZ"
}
inside_wy=""
for y in 0 10 20 30 40 50 60 70 80 90 100; do
    rules '[{"mob": "minecraft:zombie", "structure": "minecraft:stronghold", "when": "onjoin", "result": "deny"}]'
    right=$(stronghold_probe "$y")
    rules '[{"mob": "minecraft:zombie", "structure": "minecraft:end_city", "when": "onjoin", "result": "deny"}]'
    wrong=$(stronghold_probe "$y")
    echo "stronghold probe y=$y: stronghold -> $right, end_city -> $wrong"
    if [ "$right" -eq 0 ] && [ "$wrong" -eq 1 ]; then inside_wy=$y; break; fi
done
[ -n "$inside_wy" ] || fail "no probed height read as inside the located stronghold"
stronghold_tag_probe() { # rule text
    rules "$1" >/dev/null
    stronghold_probe "$inside_wy"
}
got=$(stronghold_tag_probe '[{"mob": "minecraft:zombie", "structuretags": "minecraft:eye_of_ender_located", "when": "onjoin", "result": "deny"}]')
echo "structuretags eye_of_ender_located at the stronghold: zombie = $got (expected 0)"
[ "$got" -eq 0 ] || fail "the structuretags eye rule did not deny at the stronghold"
got=$(stronghold_tag_probe '[{"mob": "minecraft:zombie", "structuretags": "minecraft:village", "when": "onjoin", "result": "deny"}]')
echo "structuretags village at the stronghold: zombie = $got (expected 1)"
[ "$got" -eq 1 ] || fail "the structuretags village rule denied at the stronghold"
got=$(stronghold_tag_probe '[{"mob": "minecraft:zombie", "structuretags": ["minecraft:village", "minecraft:eye_of_ender_located"], "when": "onjoin", "result": "deny"}]')
echo "structuretags list at the stronghold: zombie = $got (expected 0)"
[ "$got" -eq 0 ] || fail "the structuretags list did not match its second entry"
rules '[]'
got=$(stronghold_probe "$inside_wy")
echo "structuretags no rule at the stronghold: zombie = $got (expected 1)"
[ "$got" -eq 1 ] || fail "no rule still denied at the stronghold"
# Upstream's PhaseRule factory registers no STRUCTURETAGS key.
phase_rules '[{"name": "sttlt", "conditions": {"structuretags": "minecraft:eye_of_ender_located"}}]'
ctl wait 30
expect_phase sttlt 0 "a phases.json structuretags rule is skipped"
phase_rules '[]'
rules '[]'
# One frame for the vision record, in the same default leg: the located end
# city, the structure the tag read resolves at.
ctl command "execute in minecraft:the_end run tp @s $SX $inside_y $SZ" >/dev/null || true
ctl wait 10
ctl screenshot "$SHOT_DIR/structuretags-city.png" || true
echo "  screenshot: structuretags-city.png (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/structuretags-city.png" ] || fail "no screenshot was captured at $SHOT_DIR/structuretags-city.png"
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5" >/dev/null || true
ctl wait 10
ctl command "forceload remove all" >/dev/null || true
ctl command "execute in minecraft:overworld run forceload remove all" >/dev/null || true
ctl command "kill @e[type=zombie]" || true
ctl command "gamerule spawn_mobs true"

echo "== phase 38: the held-item conditions (the nearest player's hands) =="
# Upstream reads the closest player's hands (SpawnRule.java:229,
# perPlayerRadius 100), so the ctl player's hands are set exactly; /item
# replace writes each slot.
hands() { # main off
    ctl command "item replace entity @s weapon.mainhand with $1" >/dev/null
    ctl command "item replace entity @s weapon.offhand with $2" >/dev/null
    ctl wait 2
}
held_row() { # label expected
    ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true
    ctl command "summon minecraft:zombie 2 64 0" || true
    ctl wait 20
    expect zombie "$2" "$1"
}
hands minecraft:stick minecraft:apple
rules '[]'
held_row "helditem no rule" 1
rules '[{"mob": "minecraft:zombie", "helditem": "minecraft:diamond", "when": "onjoin", "result": "deny"}]'
hands minecraft:diamond minecraft:apple
held_row "helditem diamond in the main hand" 0
hands minecraft:stick minecraft:apple
held_row "helditem stick does not match" 1
hands minecraft:stick minecraft:diamond
held_row "helditem ignores the off hand" 1
rules '[{"mob": "minecraft:zombie", "offhanditem": "minecraft:diamond", "when": "onjoin", "result": "deny"}]'
held_row "offhanditem matches the off hand" 0
hands minecraft:diamond minecraft:apple
held_row "offhanditem ignores the main hand" 1
rules '[{"mob": "minecraft:zombie", "bothhandsitem": "minecraft:diamond", "when": "onjoin", "result": "deny"}]'
hands minecraft:diamond minecraft:apple
held_row "bothhandsitem matches the main hand" 0
hands minecraft:stick minecraft:diamond
held_row "bothhandsitem matches the off hand" 0
hands minecraft:stick minecraft:apple
held_row "bothhandsitem with neither hand" 1
rules '[{"mob": "minecraft:zombie", "lackhelditem": "minecraft:diamond", "when": "onjoin", "result": "deny"}]'
hands minecraft:diamond minecraft:apple
held_row "lackhelditem with the diamond held" 1
hands minecraft:stick minecraft:apple
held_row "lackhelditem with a stick" 0
rules '[{"mob": "minecraft:zombie", "lackoffhanditem": "minecraft:diamond", "when": "onjoin", "result": "deny"}]'
hands minecraft:stick minecraft:diamond
held_row "lackoffhanditem with the diamond off hand" 1
hands minecraft:stick minecraft:apple
held_row "lackoffhanditem with another off hand" 0
rules '[]'
hands minecraft:stick minecraft:apple
ctl screenshot "$SHOT_DIR/helditem-arena.png" || true
echo "  screenshot: helditem-arena.png (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/helditem-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/helditem-arena.png"
ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true

echo "== phase 39: the scoreboardtags conditions (the entity's own tags, all/any) =="
# Upstream reads the event entity's own scoreboard tags
# (GenericRuleEvaluator.addAllScoreboardTagsCheck is
# living.getTags().containsAll, addAnyScoreboardTagsCheck is anyMatch, and a
# non-living entity answers false), so the tags ride the summoned zombie's NBT.
tagged_row() { # label expected tags-json
    ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true
    ctl wait 2
    ctl command "summon minecraft:zombie 2 64 0 {Tags:$3}" || true
    ctl wait 20
    expect zombie "$2" "$1"
}
rules '[]'
tagged_row "scoreboardtags no rule" 1 '["incontrol-a","incontrol-b"]'
rules '[{"mob": "minecraft:zombie", "scoreboardtags_all": ["incontrol-a", "incontrol-b"], "when": "onjoin", "result": "deny"}]'
tagged_row "scoreboardtags_all with both tags" 0 '["incontrol-a","incontrol-b"]'
tagged_row "scoreboardtags_all with one tag" 1 '["incontrol-a"]'
tagged_row "scoreboardtags_all with an extra tag" 0 '["incontrol-a","incontrol-b","incontrol-c"]'
rules '[{"mob": "minecraft:zombie", "scoreboardtags_any": ["incontrol-a", "incontrol-b"], "when": "onjoin", "result": "deny"}]'
tagged_row "scoreboardtags_any with the first tag" 0 '["incontrol-a"]'
tagged_row "scoreboardtags_any with the second tag" 0 '["incontrol-b"]'
tagged_row "scoreboardtags_any with another tag" 1 '["incontrol-c"]'
# Upstream requires a LivingEntity (`instanceof LivingEntity`, else false): a
# tagged item entity passes no tag check, so a tag-only deny leaves it.
rules '[{"scoreboardtags_all": ["incontrol-item-tag"], "when": "onjoin", "result": "deny"}]'
ctl command "summon minecraft:item 10 64 10 {Tags:[\"incontrol-item-tag\"],Item:{id:\"minecraft:stone\",count:1}}" || true
ctl wait 10
item_tags=$(ctl command "data get entity @e[type=item,tag=incontrol-item-tag,limit=1] Tags" | jq -r '.chat[0] // ""')
echo "scoreboardtags on a non-living entity: $item_tags"
grep -q 'incontrol-item-tag' <<<"$item_tags" || fail "the tagged item entity was denied: upstream's LivingEntity guard did not hold"
ctl command "kill @e[type=item,tag=incontrol-item-tag]" >/dev/null 2>&1 || true
rules '[]'
phase_rules '[{"name": "sblt", "conditions": {"scoreboardtags_all": ["incontrol-a"]}}]'
ctl wait 30
expect_phase sblt 0 "a phases.json scoreboardtags rule is skipped"
phase_rules '[]'
ctl screenshot "$SHOT_DIR/scoreboardtags-arena.png" || true
echo "  screenshot: scoreboardtags-arena.png (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/scoreboardtags-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/scoreboardtags-arena.png"
ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true

echo "== phase 40: the /incontrol area command (areas.json) =="
# Upstream's CmdArea (/incontrol area, level 2): it reads the player's block
# position and prints "Current area: <name>" or "Not in any area" from
# AreaSystem.isInArea. The system ignores the level it is handed and scans a
# HashMap; this port matches the player's dimension and scans the loaded areas
# in file order, so the answer is deterministic (a recorded deviation).
area_reply() { # the newest area-command reply (chat is newest first)
    local lines
    lines=$(ctl messages 50 | jq -r '.chat[]' | grep -E '^(Current area: |Not in any area$)' || true)
    printf '%s\n' "$lines" | head -1
}
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 20
areas '[{"dimension": "minecraft:the_end", "name": "spawn", "type": "box", "x": 0, "y": 64, "z": 0, "dimx": 5, "dimy": 5, "dimz": 5}]'
say "incontrol area"
ctl wait 5
got=$(area_reply)
echo "area command inside the box: $got (expected Current area: spawn)"
[ "$got" = "Current area: spawn" ] || fail "/incontrol area did not name spawn inside the box: $got"
ctl command "execute in minecraft:the_end run tp @s 20 64 0"
ctl wait 20
say "incontrol area"
ctl wait 5
got=$(area_reply)
echo "area command 20 blocks away: $got (expected Not in any area)"
[ "$got" = "Not in any area" ] || fail "/incontrol area named an area 20 blocks away: $got"
# The dimension half: the same box in another dimension names nothing even at
# the same coordinates (upstream's isInArea ignores the level it is handed).
areas '[{"dimension": "minecraft:the_nether", "name": "spawn", "type": "box", "x": 0, "y": 64, "z": 0, "dimx": 5, "dimy": 5, "dimz": 5}]'
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 20
say "incontrol area"
ctl wait 5
got=$(area_reply)
echo "area command with the box in another dimension: $got (expected Not in any area)"
[ "$got" = "Not in any area" ] || fail "/incontrol area matched a box from another dimension: $got"
# ...and the player's own dimension is read: the same box names the area only
# while the player stands in its dimension. The Overworld platform is the
# weather phase's.
ctl command "execute in minecraft:overworld run tp @s 0.5 100 3.5"
ctl wait 40
dim=$(ctl status | jq -r '.dimension')
[ "$dim" = "minecraft:overworld" ] || fail "expected overworld, got $dim"
areas '[{"dimension": "minecraft:overworld", "name": "ow", "type": "box", "x": 0, "y": 100, "z": 0, "dimx": 5, "dimy": 5, "dimz": 5}]'
say "incontrol area"
ctl wait 5
got=$(area_reply)
echo "area command in the overworld: $got (expected Current area: ow)"
[ "$got" = "Current area: ow" ] || fail "/incontrol area did not name the overworld box: $got"
areas '[{"dimension": "minecraft:the_end", "name": "ow", "type": "box", "x": 0, "y": 100, "z": 0, "dimx": 5, "dimy": 5, "dimz": 5}]'
say "incontrol area"
ctl wait 5
got=$(area_reply)
echo "area command with the same box back in the End: $got (expected Not in any area)"
[ "$got" = "Not in any area" ] || fail "/incontrol area kept the End box in the overworld: $got"
ctl command "execute in minecraft:the_end run tp @s 0.5 64 0.5"
ctl wait 20
# Deterministic among overlapping areas: the first entry in file order wins,
# and reordering the file changes the answer (upstream iterates a HashMap).
areas '[{"dimension": "minecraft:the_end", "name": "inner", "type": "box", "x": 0, "y": 64, "z": 0, "dimx": 2, "dimy": 2, "dimz": 2}, {"dimension": "minecraft:the_end", "name": "outer", "type": "box", "x": 0, "y": 64, "z": 0, "dimx": 10, "dimy": 10, "dimz": 10}]'
say "incontrol area"
ctl wait 5
got=$(area_reply)
echo "area command with two overlapping areas: $got (expected Current area: inner)"
[ "$got" = "Current area: inner" ] || fail "the first area in file order did not win: $got"
areas '[{"dimension": "minecraft:the_end", "name": "outer", "type": "box", "x": 0, "y": 64, "z": 0, "dimx": 10, "dimy": 10, "dimz": 10}, {"dimension": "minecraft:the_end", "name": "inner", "type": "box", "x": 0, "y": 64, "z": 0, "dimx": 2, "dimy": 2, "dimz": 2}]'
say "incontrol area"
ctl wait 5
got=$(area_reply)
echo "area command after reordering the file: $got (expected Current area: outer)"
[ "$got" = "Current area: outer" ] || fail "the reordered file did not change the answer: $got"
# One frame for the vision record, in the same default leg: the arena cell
# inside the `spawn` box, the chat line of the command just above it.
areas '[{"dimension": "minecraft:the_end", "name": "spawn", "type": "box", "x": 0, "y": 64, "z": 0, "dimx": 5, "dimy": 5, "dimz": 5}]'
say "incontrol area"
ctl wait 5
ctl screenshot "$SHOT_DIR/area-command.png" || true
echo "  screenshot: area-command.png (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/area-command.png" ] || fail "no screenshot was captured at $SHOT_DIR/area-command.png"
areas '[]'

echo "== phase 41: the /incontrol days command (CmdDays) =="
# Upstream's CmdDays (/incontrol days, level 2): with no argument it prints
# "Current day is <DataStorage.daycounter>"; an integer argument sets that
# counter with no feedback. The counter is the one phase 23 drives across day
# edges and phases.json's daycount/mindaycount/maxdaycount conditions read, so
# a phases.json rule is the differential that proves the set reaches rules.
days_reply() { # the newest days-command reply (chat is newest first)
    local lines
    lines=$(ctl messages 50 | jq -r '.chat[]' | grep -E '^Current day is -?[0-9]+$' || true)
    printf '%s\n' "$lines" | head -1
}
phase_rules '[{"name": "dc", "conditions": {"mindaycount": 5}}]'
ctl wait 30
# The first read answers a counter; the exact value is not pinned because the
# clock has crossed day edges since phase 23 drove three.
say "incontrol days"
ctl wait 5
got=$(days_reply)
echo "days command: $got (expected Current day is <n>)"
case "$got" in
    "Current day is "*) ;;
    *) fail "/incontrol days printed no counter: $got" ;;
esac
# The brief's zero row, pinned by a set: 0 reads back and the mindaycount: 5
# rule stays out.
say "incontrol days 0"
ctl wait 5
say "incontrol days"
ctl wait 5
got=$(days_reply)
echo "days command after setting 0: $got (expected Current day is 0)"
[ "$got" = "Current day is 0" ] || fail "/incontrol days did not read 0 back: $got"
expect_phase dc 0 "day-count phase below the bound"
# The set is silent: the newest days reply is still the previous one.
before=$(days_reply)
say "incontrol days 5"
ctl wait 5
after=$(days_reply)
echo "days command setting 5: newest reply '$after' (expected unchanged '$before')"
[ "$before" = "$after" ] || fail "/incontrol days 5 printed feedback: $after"
say "incontrol days"
ctl wait 5
got=$(days_reply)
echo "days command after setting 5: $got (expected Current day is 5)"
[ "$got" = "Current day is 5" ] || fail "/incontrol days did not read 5 back: $got"
ctl wait 30
expect_phase dc 1 "day-count phase at the bound"
ctl screenshot "$SHOT_DIR/days-command.png" || true
echo "  screenshot: days-command.png (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/days-command.png" ] || fail "no screenshot was captured at $SHOT_DIR/days-command.png"
# Setting it back removes the phase: the rule reads the counter every pass,
# not just once.
say "incontrol days 0"
ctl wait 30
expect_phase dc 0 "day-count phase removed after setting back"
phase_rules '[]'
say "incontrol clearphase dc"
ctl wait 5

echo "== phase 42: the /incontrol list command (CmdList) =="
# Upstream's CmdList (/incontrol list, level 2): it takes the player's own
# dimension, walks that level's entities and counts the Mob instances by
# entity type, printing "Mob <id>: <count>" per type. The Counter iterates a
# HashMap upstream; this port sorts by id, so the readout is deterministic (a
# recorded deviation). The command only names mobs: the player is an entity
# but not a Mob, and a mob of another dimension is not in the read level.
list_rows() { # the Mob rows of the newest /incontrol list (chat is newest first)
    ctl messages 80 | jq -r '.chat[]' | awk '/^InControl: /{exit} /^Mob /{print}'
}
list_run() { # a status marker separates this run's rows from the previous one's
    say "incontrol status"
    ctl wait 5
    say "incontrol list"
    ctl wait 10
    list_rows
}
# No rule may veto the summons below (an earlier family's file could linger):
# this phase reads the level, it does not test spawn rules.
rules '[]'
ctl command "kill @e[type=!player]"
ctl wait 10
# Frozen summons (the counts family's proven form): with AI a zombie can walk
# into the End exit portal, which teleports it out of this level.
ctl command "summon minecraft:zombie 2 64 0 {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}"
ctl command "summon minecraft:zombie 2 64 0 {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}"
ctl command "summon minecraft:cow 6 64 0 {NoAI:1b,PersistenceRequired:1b}"
ctl command "execute in minecraft:the_nether run summon minecraft:pig 0 70 1"
ctl wait 20
echo "server zombies: $(ctl command 'execute if entity @e[type=zombie]' | jq -r '.chat[0] // ""')"
dim=$(ctl status | jq -r '.dimension')
[ "$dim" = "minecraft:the_end" ] || fail "expected the_end, got $dim"
nether=$(ctl command "execute in minecraft:the_nether run execute if entity @e[type=pig]" | jq -r '.chat[0] // ""')
echo "nether pig check: $nether (expected a count of at least 1)"
case $nether in *"Count: "*) ;; *) fail "the nether pig was not placed: $nether" ;; esac
got=$(list_run)
echo "list command: $(printf '%s' "$got" | tr '\n' '|') (expected Mob minecraft:cow: 1 and Mob minecraft:zombie: 2)"
printf '%s\n' "$got" | grep -qx 'Mob minecraft:zombie: 2' || fail "/incontrol list did not group the two zombies: $got"
printf '%s\n' "$got" | grep -qx 'Mob minecraft:cow: 1' || fail "/incontrol list did not count the cow: $got"
printf '%s\n' "$got" | grep -q '^Mob minecraft:player' && fail "/incontrol list counted the player, which is not a Mob: $got"
printf '%s\n' "$got" | grep -q '^Mob minecraft:pig' && fail "/incontrol list counted a mob of another dimension: $got"
ctl command "kill @e[type=zombie]"
ctl wait 20
got=$(list_run)
echo "list command after killing the zombies: $(printf '%s' "$got" | tr '\n' '|') (expected no zombie row, Mob minecraft:cow: 1)"
printf '%s\n' "$got" | grep -q '^Mob minecraft:zombie' && fail "/incontrol list kept the killed zombies: $got"
printf '%s\n' "$got" | grep -qx 'Mob minecraft:cow: 1' || fail "/incontrol list lost the cow after the kill: $got"
ctl screenshot "$SHOT_DIR/list-command.png" || true
echo "  screenshot: list-command.png (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/list-command.png" ] || fail "no screenshot was captured at $SHOT_DIR/list-command.png"

echo "== phase 43: the /incontrol kill command (CmdKillMobs) =="
# Upstream's CmdKillMobs (/incontrol kill <type>, level 2): it walks every
# entity of the player's own dimension and removes the ones the filter takes -
# `all` everything but a player, `hostile` an Enemy, `passive` an Animal that is
# not an Enemy, `entity` a non-animal that is not the player, any other word the
# exact entity type id - with setRemoved(KILLED), then prints
# "Removed N entities!" (yellow).
#
# Upstream registers the argument as Brigadier's `word`, which stops at the
# first `:` (the pin's CommandArgumentKind::Word doc says a value with `:` needs
# greedy text), so its own type branch can never match a namespaced id. The port
# fixes that defect by registering the last argument as greedy text
# (`<type:text>`); `all`/`passive`/`hostile`/`entity` read the same.
#
# The End's ambient endermen are entities of the dimension too, exactly as
# upstream's worldServer.getEntities reads them, so every row that can also
# match them asserts a lower bound on the reply and the exact per-type outcome;
# the rows they cannot match (animals, one named type, a bare word) assert the
# exact count.
kill_reply() { # the newest "Removed N entities!" reply after this run's status marker
    ctl messages 80 | jq -r '.chat[]' | awk '/^InControl: /{exit} /^Removed [0-9]+ entities!$/{print; exit}'
}
kill_run() { # run one filter: KILL_REPLY is the newest reply, KILL_COUNT its N
    # The status reply is a marker between runs: chat is newest first, so a
    # reply left over from the previous filter sits BELOW it and is never read
    # (the same trick /incontrol list uses). A command the game refuses then
    # reads as no reply instead of the previous count.
    say "incontrol status"
    ctl wait 5
    say "incontrol kill $1"
    ctl wait 5
    KILL_REPLY=$(kill_reply)
    KILL_COUNT=$(printf '%s' "$KILL_REPLY" | awk '{print $2}')
    echo "kill $1: ${KILL_REPLY:-<no reply>}"
}
kill_exact() { # <filter> <N> <label>
    kill_run "$1"
    [ "${KILL_COUNT:-x}" = "$2" ] || fail "$3: expected Removed $2 entities!, got '${KILL_REPLY:-<no reply>}'"
}
kill_at_least() { # <filter> <N> <label>
    kill_run "$1"
    [ -n "$KILL_COUNT" ] && [ "$KILL_COUNT" -ge "$2" ] \
        || fail "$3: expected at least $2 removed, got '${KILL_REPLY:-<no reply>}'"
}
# An empty arena first: the ambient mobs of the End would pad every
# `all`/`hostile`/`entity` reply. /kill rolls loot at this pin, so the drops and
# the orbs are cleared too, and the dragon's removal can rewrite the exit
# portal under the arena (the launch block above records that), so the cells
# are re-laid after it.
ctl command "kill @e[type=!player]"
ctl wait 10
ctl command "kill @e[type=item]"
ctl command "kill @e[type=experience_orb]"
ctl wait 5
ctl command "kill @e[type=item]"
ctl command "kill @e[type=experience_orb]"
ctl wait 5
ctl command "fill -4 63 -4 8 63 4 minecraft:stone"
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 10
dim=$(ctl status | jq -r '.dimension')
[ "$dim" = "minecraft:the_end" ] || fail "the kill pre-clear left the arena dimension: $dim"
# `all`: the zombie, the cow and the pig.
ctl command "summon minecraft:zombie 2 64 0 {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}"
ctl command "summon minecraft:cow 6 64 0 {NoAI:1b,PersistenceRequired:1b}"
ctl command "summon minecraft:pig 4 64 0 {NoAI:1b,PersistenceRequired:1b}"
ctl wait 10
expect zombie 1 "kill all before zombie"
kill_at_least all 3 "kill all"
expect zombie 0 "kill all zombie"
expect cow 0 "kill all cow"
expect pig 0 "kill all pig"
got=$(list_run)
printf '%s\n' "$got" | grep -qE '^Mob minecraft:(zombie|cow|pig)' \
    && fail "/incontrol list kept a killed type: $got"
# `passive`: the animals only; the zombie is no animal and stays.
ctl command "summon minecraft:cow 6 64 0 {NoAI:1b,PersistenceRequired:1b}"
ctl command "summon minecraft:pig 4 64 0 {NoAI:1b,PersistenceRequired:1b}"
ctl command "summon minecraft:zombie 2 64 0 {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}"
ctl wait 10
kill_exact passive 2 "kill passive"
expect cow 0 "kill passive cow"
expect pig 0 "kill passive pig"
expect zombie 1 "kill passive keeps the zombie"
# `hostile`: the zombie; the cow stays.
ctl command "summon minecraft:cow 6 64 0 {NoAI:1b,PersistenceRequired:1b}"
ctl wait 10
kill_at_least hostile 1 "kill hostile"
expect zombie 0 "kill hostile zombie"
expect cow 1 "kill hostile keeps the cow"
# `entity`: the non-animals but the player: the zombie goes, the cow and pig stay.
ctl command "summon minecraft:pig 4 64 0 {NoAI:1b,PersistenceRequired:1b}"
ctl command "summon minecraft:zombie 2 64 0 {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}"
ctl wait 10
kill_at_least entity 1 "kill entity"
expect zombie 0 "kill entity zombie"
expect cow 1 "kill entity keeps the cow"
expect pig 1 "kill entity keeps the pig"
# One named type: the full id matches, a bare name does not, an unknown id
# removes nothing.
kill_exact minecraft:cow 1 "kill minecraft:cow"
expect cow 0 "kill type cow"
expect pig 1 "kill type keeps the pig"
kill_exact cow 0 "kill bare cow no match"
kill_exact minecraft:not_a_mob 0 "kill unknown type"
# The pin refuses to remove a player (EntityRef::remove documents false for
# one), while upstream's type compare could name the player. Recorded as a
# deviation: the reply counts only what was removed.
kill_exact minecraft:player 0 "kill the player type"
ctl screenshot "$SHOT_DIR/kill-command.png" || true
echo "  screenshot: kill-command.png (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/kill-command.png" ] || fail "no screenshot was captured at $SHOT_DIR/kill-command.png"

echo "== phase 44: the /incontrol info command (CmdInfo) =="
# Upstream's CmdInfo (/incontrol info, level 0): it prints the structure
# references of the player's chunk, "Light: <block>, sky: <sky>, full: <full>",
# "Current day is <DataStorage.daycounter>" and "Current time is <t> (daytime:
# <t % 24000>)". The structure-reference counts (no chunk-reference count read
# at this pin) and the `full` light (getMaxLocalRawBrightness subtracts
# skyDarken, which no native probe exposes) are blocked and are NOT printed -
# recorded in notes.md, never faked. The light line, the day counter and the
# day time are the readable parts.
info_block() { # the newest info block in upstream's line order, oldest first
    # The status reply is a marker: chat is newest first, so the previous info
    # block sits below it and is never read.
    say "incontrol status"
    ctl wait 5
    say "incontrol info"
    ctl wait 5
    ctl messages 100 | jq -r '.chat[]' | awk '
        /^InControl: /{exit}
        /^Light: /{print; next}
        /^Current day is /{print; next}
        /^Current time is /{print; next}
    ' | tac
}
block_line() { printf '%s\n' "$1" | grep -m1 "^$2" || true; }
clock_time() { # the Overworld clock in ticks (the day time the info line reads)
    ctl command "execute in minecraft:overworld run time query time" \
        | jq -r '.chat[0] // ""' \
        | sed -n 's/.* is at \(-\{0,1\}[0-9][0-9]*\) tick.*/\1/p'
}
# A sealed stone box floating above the arena (the floor's own working volume
# is left alone): shell 0..4 x 70..74 x 0..4, interior 3x3x3, the player's feet
# at (2,71,2) on the shell's floor.
ctl command "fill 0 70 0 4 74 4 minecraft:stone"
ctl command "fill 1 71 1 3 73 3 minecraft:air"
ctl command "tp @s 2.5 71 2.5"
ctl wait 20
block=$(info_block)
light=$(block_line "$block" 'Light: ')
echo "info dark box: $light (expected Light: 0, sky: 0)"
[ "$light" = "Light: 0, sky: 0" ] || fail "the sealed box did not read 0/0: $light"
# Glowstone beside the feet: a 15 source one block away reads 14, the sealed
# sky stays 0. (The light at a player's feet cannot be 15: the source block is
# the only block that holds 15, and the player cannot stand in it.)
ctl command "setblock 2 71 3 minecraft:glowstone"
ctl wait 20
block=$(info_block)
light=$(block_line "$block" 'Light: ')
echo "info glowstone box: $light (expected Light: 14, sky: 0)"
[ "$light" = "Light: 14, sky: 0" ] || fail "the glowstone box did not read 14/0: $light"
ctl command "fill 0 70 0 4 74 4 minecraft:air"
# The day line is the counter /incontrol days prints (phase 41 proves that
# command against a phases.json rule), and a set value reads back - so the
# line is the shared counter, not a copy.
say "incontrol days"
ctl wait 5
want=$(ctl messages 50 | jq -r '.chat[]' | grep -m1 -E '^Current day is -?[0-9]+$' || true)
[ -n "$want" ] || fail "no /incontrol days read to compare against"
block=$(info_block)
got=$(block_line "$block" 'Current day is ')
echo "info day: $got (expected $want)"
[ "$got" = "$want" ] || fail "the info day line is not the days command's: $got vs $want"
say "incontrol days 9"
ctl wait 5
block=$(info_block)
got=$(block_line "$block" 'Current day is ')
echo "info day after setting 9: $got (expected Current day is 9)"
[ "$got" = "Current day is 9" ] || fail "the info day line did not follow the set counter: $got"
say "incontrol days 0"
ctl wait 5
# The time line is the Overworld clock (shared by every level) and its
# daytime is t % 24000: the clock is read before and after the info block, so
# the ticking clock still brackets the exact value. `/time query daytime` does
# not exist at this pin; `time query time` on the Overworld is the same clock.
t0=$(clock_time)
block=$(info_block)
t1=$(clock_time)
[ -n "$t0" ] && [ -n "$t1" ] || fail "could not read the Overworld clock: '$t0' '$t1'"
time_line=$(block_line "$block" 'Current time is ')
t=$(printf '%s\n' "$time_line" | sed -n 's/^Current time is \(-\{0,1\}[0-9][0-9]*\) (daytime: \(-\{0,1\}[0-9][0-9]*\))$/\1/p')
d=$(printf '%s\n' "$time_line" | sed -n 's/^Current time is \(-\{0,1\}[0-9][0-9]*\) (daytime: \(-\{0,1\}[0-9][0-9]*\))$/\2/p')
echo "info time: $time_line (expected t in [$t0, $t1], daytime = t % 24000)"
[ -n "$t" ] && [ -n "$d" ] || fail "the info time line does not parse: $time_line"
[ "$t" -ge "$t0" ] && [ "$t" -le "$t1" ] \
    || fail "the info time $t is not the Overworld clock in [$t0, $t1]"
[ "$d" -eq $((t % 24000)) ] || fail "the daytime $d is not $t % 24000"
ctl screenshot "$SHOT_DIR/info-command.png" || true
echo "  screenshot: info-command.png (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/info-command.png" ] || fail "no screenshot was captured at $SHOT_DIR/info-command.png"

echo "== phase 45: the passive/hostile/baby mob conditions =="
# Upstream's addPassiveCheck/addHostileCheck/addBabyCheck
# (GenericRuleEvaluator.java): passive is `instanceof Animal &&
# !instanceof Enemy`, hostile is `instanceof Enemy`, and baby is
# `instanceof LivingEntity && isBaby() == <bool>`. The class flags are
# type-level reads the pin answers (Host::entity_type_is_enemy / is_animal)
# and the join moment has the entity, so its baby state is readable there.
# One rule is loaded, one zombie and one cow are summoned, and both counts
# are asserted: a condition that matched everything or nothing fails a row.
# The info phase left the player in mid-air where its box stood: back on the
# arena floor before the summons are counted around it.
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 20
mob_rule() { # <rule json> <zombie expected> <cow expected> <label>
    rules "$1"
    ctl command "kill @e[type=zombie]" >/dev/null
    ctl command "kill @e[type=cow]" >/dev/null
    ctl wait 5
    ctl command "summon minecraft:zombie 2 64 0 {NoAI:1b,PersistenceRequired:1b}" || true
    ctl command "summon minecraft:cow 4 64 0 {NoAI:1b,PersistenceRequired:1b}" || true
    ctl wait 20
    expect zombie "$2" "$4 zombie"
    expect cow "$3" "$4 cow"
}
mob_rule '[{"passive": true, "when": "onjoin", "result": "deny"}]' 1 0 "passive true"
# The brief's own rule keeps its mob filter: the zombie is not passive, so it
# stays, and the cow is no zombie, so it stays too.
mob_rule '[{"mob": "minecraft:zombie", "passive": true, "when": "onjoin", "result": "deny"}]' 1 1 "mob zombie + passive true"
# passive: false is the negation: the zombie is denied, the cow stays.
mob_rule '[{"passive": false, "when": "onjoin", "result": "deny"}]' 0 1 "passive false"
# hostile: true is an Enemy: the zombie is denied, the cow stays.
mob_rule '[{"hostile": true, "when": "onjoin", "result": "deny"}]' 0 1 "hostile true"
# hostile: false is its negation: the cow is denied, the zombie stays.
mob_rule '[{"hostile": false, "when": "onjoin", "result": "deny"}]' 1 0 "hostile false"
# baby: true denies a {IsBaby:1b} zombie and leaves an adult; baby: false
# the reverse. The two are summoned one at a time, so the count is exact.
baby_rule() { # <rule json> <baby expected> <adult expected> <label>
    rules "$1"
    ctl command "kill @e[type=zombie]" >/dev/null
    ctl wait 5
    ctl command "summon minecraft:zombie 2 64 0 {IsBaby:1b,NoAI:1b,PersistenceRequired:1b}" || true
    ctl wait 20
    expect zombie "$2" "$4 baby"
    ctl command "kill @e[type=zombie]" >/dev/null
    ctl wait 5
    ctl command "summon minecraft:zombie 2 64 0 {IsBaby:0b,NoAI:1b,PersistenceRequired:1b}" || true
    ctl wait 20
    expect zombie "$3" "$4 adult"
}
baby_rule '[{"baby": true, "when": "onjoin", "result": "deny"}]' 0 1 "baby true"
baby_rule '[{"baby": false, "when": "onjoin", "result": "deny"}]' 1 0 "baby false"
# A phases.json entry naming one of them is skipped (PhaseRule registers
# none), so its phase never activates; the same entry with a supported time
# condition does activate it, and a rule needing the phase then denies.
rules '[]'
ctl command "kill @e[type=zombie]" >/dev/null
ctl command "kill @e[type=cow]" >/dev/null
say "incontrol clearphase mobclass"
phase_rules '[{"name": "mobclass", "conditions": {"hostile": true}}]'
ctl wait 30
expect_phase mobclass 0 "a phases.json hostile rule is skipped"
phase_rules '[{"name": "mobclass", "conditions": {"mintime": 0}}]'
ctl wait 30
expect_phase mobclass 1 "a phases.json time rule activates the phase"
rules '[{"mob": "minecraft:zombie", "phase": "mobclass", "when": "onjoin", "result": "deny"}]'
ctl command "summon minecraft:zombie 2 64 0 {NoAI:1b,PersistenceRequired:1b}" || true
ctl wait 20
expect zombie 0 "the active phase gates the deny"
rules '[]'
phase_rules '[]'
ctl command "kill @e[type=zombie]" >/dev/null
ctl command "kill @e[type=cow]" >/dev/null
say "incontrol clearphase mobclass"
ctl wait 10
ctl screenshot "$SHOT_DIR/mob-conditions.png" || true
echo "  screenshot: mob-conditions.png (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/mob-conditions.png" ] || fail "no screenshot was captured at $SHOT_DIR/mob-conditions.png"

echo "== phase 46: the armor-item conditions (the nearest player's armor slots) =="
# Upstream's addHelmetCheck/addChestplateCheck/addLeggingsCheck/addBootsCheck
# and their ...Lacking forms all call addArmorCheck (GenericRuleEvaluator.java):
# the closest player's slot (getItemBySlot) is compared, and a null player, an
# empty slot or no match answers `lacking` - so a positive form fails there and
# a `lack...` form passes. Same nearest-player query as the hand rows; the
# slots are written with /item replace and cleared with /clear.
armor() { # head chest legs feet ("none" leaves the slot empty)
    ctl command "clear @s" >/dev/null || true
    [ "$1" = none ] || ctl command "item replace entity @s armor.head with $1" >/dev/null
    [ "$2" = none ] || ctl command "item replace entity @s armor.chest with $2" >/dev/null
    [ "$3" = none ] || ctl command "item replace entity @s armor.legs with $3" >/dev/null
    [ "$4" = none ] || ctl command "item replace entity @s armor.feet with $4" >/dev/null
    ctl wait 2
}
armor_row() { # label expected
    ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true
    ctl command "summon minecraft:zombie 2 64 0" || true
    ctl wait 20
    expect zombie "$2" "$1"
}
armor none none none none
rules '[]'
armor_row "armor no rule" 1
rules '[{"mob": "minecraft:zombie", "helmet": "minecraft:diamond_helmet", "when": "onjoin", "result": "deny"}]'
armor minecraft:diamond_helmet none none none
armor_row "helmet diamond on the head" 0
armor minecraft:stick none none none
armor_row "helmet stick does not match" 1
armor none minecraft:diamond_helmet none none
armor_row "helmet ignores the chest" 1
armor none none none none
armor_row "helmet with an empty head" 1
rules '[{"mob": "minecraft:zombie", "lackhelmet": "minecraft:diamond_helmet", "when": "onjoin", "result": "deny"}]'
armor minecraft:diamond_helmet none none none
armor_row "lackhelmet with the helmet worn" 1
armor minecraft:stick none none none
armor_row "lackhelmet with a stick" 0
armor none none none none
armor_row "lackhelmet with an empty head" 0
rules '[{"mob": "minecraft:zombie", "chestplate": "minecraft:diamond_chestplate", "when": "onjoin", "result": "deny"}]'
armor none minecraft:diamond_chestplate none none
armor_row "chestplate on the chest" 0
armor minecraft:diamond_chestplate none none none
armor_row "chestplate ignores the head" 1
rules '[{"mob": "minecraft:zombie", "leggings": "minecraft:diamond_leggings", "when": "onjoin", "result": "deny"}]'
armor none none minecraft:diamond_leggings none
armor_row "leggings on the legs" 0
rules '[{"mob": "minecraft:zombie", "boots": "minecraft:diamond_boots", "when": "onjoin", "result": "deny"}]'
armor none none none minecraft:diamond_boots
armor_row "boots on the feet" 0
armor none none minecraft:diamond_boots none
armor_row "boots ignores the legs" 1
# Upstream's PhaseRule factory registers no armor key.
phase_rules '[{"name": "armlt", "conditions": {"helmet": "minecraft:diamond_helmet"}}]'
ctl wait 30
expect_phase armlt 0 "a phases.json armor rule is skipped"
rules '[]'
phase_rules '[]'
armor none none none none
ctl screenshot "$SHOT_DIR/armor-arena.png" || true
echo "  screenshot: armor-arena.png (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/armor-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/armor-arena.png"

echo "== phase 47: the rule-level time conditions (time/mintime/maxtime) =="
# Upstream's addTimeCheck/addMinTimeCheck/addMaxTimeCheck
# (GenericRuleEvaluator.java:761-798): the level's day time modulo 24000 is
# tested by an expression (`time`, the same Tools.parseExpression grammar as
# `number`), compared `>=` with `mintime` and `<=` with `maxtime`. /time set
# drives the shared Overworld clock (the same clock in every dimension - these
# rows run in the End); each rule is asserted at a day time and a night time,
# so it must flip. The exact bounds (mintime/maxtime at 12000) are unit-tested:
# the ticking clock would cross an exact bound between the set and the read.
time_row() { # <rule json> <time> <expected> <label>
    rules "$1"
    time_set "$2"
    ctl wait 5
    ctl command "kill @e[type=zombie]" >/dev/null
    ctl wait 5
    ctl command "summon minecraft:zombie 2 64 0 {NoAI:1b,PersistenceRequired:1b}" || true
    ctl wait 20
    expect zombie "$3" "$4 at $2"
}
time_row '[{"mob": "minecraft:zombie", "mintime": 0, "maxtime": 12000, "when": "onjoin", "result": "deny"}]' 1000 0 "min/max window takes a day summon"
time_row '[{"mob": "minecraft:zombie", "mintime": 0, "maxtime": 12000, "when": "onjoin", "result": "deny"}]' 14000 1 "min/max window skips a night summon"
time_row '[{"mob": "minecraft:zombie", "time": "ge(12000)", "when": "onjoin", "result": "deny"}]' 1000 1 "time expression skips a day summon"
time_row '[{"mob": "minecraft:zombie", "time": "ge(12000)", "when": "onjoin", "result": "deny"}]' 14000 0 "time expression takes a night summon"
rules '[]'
time_set 1000
ctl command "kill @e[type=zombie]" >/dev/null
ctl wait 5
ctl command "summon minecraft:zombie 2 64 0 {NoAI:1b,PersistenceRequired:1b}" || true
ctl wait 20
expect zombie 1 "no time rule leaves the summon"
ctl screenshot "$SHOT_DIR/time-arena.png" || true
echo "  screenshot: time-arena.png (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/time-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/time-arena.png"

echo "== phase 48: the blockoffset position offset (offset and look forms) =="
# Upstream's addBlocksCheck consumes BLOCKOFFSET (GenericRuleEvaluator.java:714-721)
# and TestingBlockTools.parseOffset (TestingBlockTools.java:194-226) replaces the
# valid block position: the object's x/y/z (or its `offset` object's), and `look`
# starts from the block the nearest player's view ray hits (LookAtTools: 5 blocks,
# collider shapes, no fluids). The artefact's exact form is a JSON object; the
# brief's "0,-1,0" string is not something its object parser accepts (recorded).
ctl command "gamerule spawn_mobs false"
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 20
ctl command "setblock 2 63 0 minecraft:glass"
ctl command "setblock 2 62 0 minecraft:stone"
# No offset: the valid position (the glass below the mob) does not match stone.
rules '[{"mob": "minecraft:zombie", "block": "minecraft:stone", "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 1 "blockoffset absent reads the valid position (glass)"
# The offset reaches the stone one below the glass, so the same rule denies.
rules '[{"mob": "minecraft:zombie", "block": "minecraft:stone", "blockoffset": {"y": -1}, "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 0 "blockoffset y -1 reads the stone two below"
# The nested `offset` object is the same form.
rules '[{"mob": "minecraft:zombie", "block": "minecraft:stone", "blockoffset": {"offset": {"y": -1}}, "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 0 "blockoffset offset object reads the stone two below"
# The x axis: the valid position stays glass, the shifted read hits the stone beside it.
ctl command "setblock 3 63 0 minecraft:stone"
rules '[{"mob": "minecraft:zombie", "block": "minecraft:stone", "blockoffset": {"offset": {"x": 1}}, "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 0 "blockoffset x 1 reads the stone beside the valid position"
ctl command "setblock 3 63 0 minecraft:glass"
summon_zombie
expect zombie 1 "blockoffset x 1 allows when that block is glass"
# The look form: the ray from the player's eyes (aimed straight down at the floor
# under them) decides, not the valid position, which stays stone at 2 63 0.
ctl command "setblock 2 63 0 minecraft:stone"
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5 180 90"
ctl wait 20
rules '[{"mob": "minecraft:zombie", "block": "minecraft:stone", "blockoffset": {"look": true}, "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 0 "blockoffset look reads the floor the player looks at"
ctl command "setblock 0 63 3 minecraft:glass"
summon_zombie
expect zombie 1 "blockoffset look follows the aim, not the valid position"
# look + offset: the hit (glass at y=63) shifts to the stone at y=62.
ctl command "setblock 0 62 3 minecraft:stone"
rules '[{"mob": "minecraft:zombie", "block": "minecraft:stone", "blockoffset": {"look": true, "y": -1}, "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 0 "blockoffset look with y -1 reads one below the hit"
ctl command "setblock 0 62 3 minecraft:glass"
summon_zombie
expect zombie 1 "blockoffset look with y -1 allows when that block is glass"
# A miss falls back to the valid position: the author's branch, dead in 1.21
# where a miss is still a BlockHitResult (recorded as a fixed defect).
ctl command "setblock 0 63 3 minecraft:stone"
ctl command "fill 0 66 3 0 70 3 minecraft:air"
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5 180 -90"
ctl wait 20
rules '[{"mob": "minecraft:zombie", "block": "minecraft:stone", "blockoffset": {"look": true}, "when": "onjoin", "result": "deny"}]'
summon_zombie
expect zombie 0 "blockoffset look miss falls back to the valid position"
rules '[]'
# PhaseRule registers no BLOCKOFFSET (PhaseRule.java:70-88).
phase_rules '[{"name": "boff", "conditions": {"blockoffset": {"y": -1}}}]'
ctl wait 30
expect_phase boff 0 "a phases.json blockoffset rule is skipped"
phase_rules '[]'
ctl command "kill @e[type=zombie]" || true
ctl command "gamerule spawn_mobs true"
# One frame for the vision record, in the same default leg.
ctl command "execute in minecraft:the_end run tp @s -1 64 0.5 270 10"
ctl wait 20
ctl command "summon minecraft:zombie 2 64 0 {NoAI:1b}"
ctl wait 20
ctl screenshot "$SHOT_DIR/blockoffset-arena.png" || true
echo "  screenshot: blockoffset-arena.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/blockoffset-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/blockoffset-arena.png"
ctl command "kill @e[type=zombie]" || true

echo "== phase 49: the shared-spawn distance pair (minspawndist/maxspawndist) =="
# Upstream's addMinSpawnDistCheck/addMaxSpawnDistCheck compare the spawn's
# block position with the world's shared spawn
# (GenericRuleEvaluator.java:852-870): `pos.distSqr(level.getSharedSpawnPos())
# >= v*v` for the minimum and `<= v*v` for the maximum. The pin exposes the
# same world spawn as LevelRef::respawn_data (LevelData.RespawnData), the value
# /setworldspawn writes. It is set to a known Overworld point so both sides of
# the comparison are exact: the End arena at 0 64 0 is 36 blocks away
# (squared 1296), the spawn block itself 0, ten blocks east 100.
ctl command "gamerule spawn_mobs false"
ctl command "execute in minecraft:overworld run tp @s 0.5 100 0.5"
ctl wait 20
ctl command "execute in minecraft:overworld run fill -3 99 -3 3 99 3 minecraft:stone"
ctl command "execute in minecraft:overworld run tp @s 0.5 100 0.5"
ctl command "execute in minecraft:overworld run setworldspawn 0 100 0"
ctl wait 20
ctl command "execute in minecraft:the_end run tp @s 0.5 64 0.5"
ctl wait 20
# One zombie at block x y z, made with the rule loaded; the count is what the
# rule left. The clear retries until it reads 0 (the recorded stale list), and
# a summon that does not establish is retried - harmless for a deny row.
spawndist_summon() {
    local x=$1 y=$2 z=$3 tries=0 got reply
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
        ctl command "summon minecraft:zombie $x $y $z {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" || true
        ctl wait 20
        got=$(count zombie)
        echo "spawndist_summon $x $y $z attempt $tries: zombie = $got"
        [ "$got" -ne 0 ] && break
        reply=$(ctl command "data get entity @e[type=zombie,limit=1] Pos" | jq -r '.chat[0] // ""' || true)
        case "$reply" in
            *"No entity was found"*) ;;
            *) break ;;
        esac
    done
}
rules '[{"mob": "minecraft:zombie", "maxspawndist": 10, "when": "onjoin", "result": "deny"}]'
spawndist_summon 0 64 0
expect zombie 1 "maxspawndist 10 allows 36 blocks from the spawn"
rules '[{"mob": "minecraft:zombie", "minspawndist": 10, "when": "onjoin", "result": "deny"}]'
spawndist_summon 0 64 0
expect zombie 0 "minspawndist 10 denies 36 blocks from the spawn"
# At the shared spawn the same pair flips: 0 <= 100 denies, 0 >= 100 allows.
ctl command "execute in minecraft:overworld run tp @s 0.5 100 0.5"
ctl wait 20
rules '[{"mob": "minecraft:zombie", "maxspawndist": 10, "when": "onjoin", "result": "deny"}]'
spawndist_summon 0 100 0
expect zombie 0 "maxspawndist 10 denies at the shared spawn"
rules '[{"mob": "minecraft:zombie", "minspawndist": 10, "when": "onjoin", "result": "deny"}]'
spawndist_summon 0 100 0
expect zombie 1 "minspawndist 10 allows at the shared spawn"
# Both bounds are inclusive: ten blocks east is exactly v*v.
rules '[{"mob": "minecraft:zombie", "maxspawndist": 10, "when": "onjoin", "result": "deny"}]'
spawndist_summon 10 100 0
expect zombie 0 "maxspawndist 10 denies at the bound (inclusive)"
rules '[{"mob": "minecraft:zombie", "minspawndist": 10, "when": "onjoin", "result": "deny"}]'
spawndist_summon 10 100 0
expect zombie 0 "minspawndist 10 denies at the bound (inclusive)"
rules '[]'
spawndist_summon 10 100 0
expect zombie 1 "no rule allows the summon"
# PhaseRule registers neither key (PhaseRule.java:70-88): skipped.
phase_rules '[{"name": "spdist", "conditions": {"minspawndist": 10, "maxspawndist": 50}}]'
ctl wait 30
expect_phase spdist 0 "a phases.json spawn-distance rule is skipped"
rules '[]'
phase_rules '[]'
ctl command "kill @e[type=zombie]" || true
ctl command "gamerule spawn_mobs true"
# One frame for the vision record, in the same default leg.
ctl command "execute in minecraft:overworld run tp @s -1 100 0.5 270 10"
ctl wait 20
ctl command "summon minecraft:zombie 2 100 0 {NoAI:1b}"
ctl wait 20
ctl screenshot "$SHOT_DIR/spawndist-arena.png" || true
echo "  screenshot: spawndist-arena.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/spawndist-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/spawndist-arena.png"
ctl command "kill @e[type=zombie]" || true

echo "== phase 50: the loot conditions carried by the roll origin =="
# Upstream's LootRule registers the same condition factory as the spawn rule
# (RuleKeys.MINHEIGHT/MAXHEIGHT, MINSPAWNDIST/MAXSPAWNDIST): the height bounds
# compare the event position's block y inclusively, and the distance pair
# compares its block position with the shared world spawn the phase above
# pinned at 0 100 0. The End arena at 0 64 0 is 36 blocks away (squared 1296).
ctl command "execute in minecraft:the_end run fill -4 63 -4 12 63 4 minecraft:stone"
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 20
lootdist_kill() {
    local x=$1 y=$2 z=$3
    ctl command "kill @e[type=zombie]" || true
    ctl wait 5
    clear_items
    ctl command "summon minecraft:zombie $x $y $z {NoAI:1b,PersistenceRequired:1b}"
    ctl wait 20
    ctl command "kill @e[type=zombie]"
    ctl wait 20
}
lootdist_rule() { loot "[{\"mob\": \"minecraft:zombie\", \"$1\": $2, \"replace\": true, \"drops\": [{\"item\": \"minecraft:diamond\", \"min\": 5, \"max\": 5}]}]"; }
# 36 blocks from the spawn: the maximum misses, the minimum reaches.
lootdist_rule maxspawndist 10
lootdist_kill 4 64 0
check_item "phase50 maxspawndist 10 misses 36 blocks" minecraft:diamond 0
lootdist_rule minspawndist 10
lootdist_kill 4 64 0
check_item "phase50 minspawndist 10 reaches 36 blocks" minecraft:diamond 5
# At the spawn the same pair flips: 0 <= 100 matches, 0 >= 100 does not.
ctl command "execute in minecraft:overworld run fill -3 99 -3 12 99 3 minecraft:stone"
ctl command "execute in minecraft:overworld run tp @s 3.5 100 0.5"
ctl wait 20
lootdist_rule maxspawndist 10
lootdist_kill 0 100 0
check_item "phase50 maxspawndist 10 reaches at the spawn" minecraft:diamond 5
lootdist_rule minspawndist 10
lootdist_kill 0 100 0
check_item "phase50 minspawndist 10 misses at the spawn" minecraft:diamond 0
# Both bounds are inclusive: ten blocks east is exactly v*v.
lootdist_rule maxspawndist 10
lootdist_kill 10 100 0
check_item "phase50 maxspawndist 10 matches at the bound" minecraft:diamond 5
lootdist_rule minspawndist 10
lootdist_kill 10 100 0
check_item "phase50 minspawndist 10 matches at the bound" minecraft:diamond 5
# The height bounds read the same origin, inclusively.
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 20
lootdist_rule minheight 100
lootdist_kill 4 64 0
check_item "phase50 minheight 100 misses y 64" minecraft:diamond 0
lootdist_rule maxheight 64
lootdist_kill 4 64 0
check_item "phase50 maxheight 64 matches at the bound" minecraft:diamond 5
lootdist_rule minheight 65
lootdist_kill 4 64 0
check_item "phase50 minheight 65 misses y 64" minecraft:diamond 0
loot '[]'
# PhaseRule registers neither distance key: a phases.json entry is skipped.
phase_rules '[{"name": "lootdist", "conditions": {"minspawndist": 10}}]'
ctl wait 30
expect_phase lootdist 0 "a phases.json loot-distance entry is skipped"
phase_rules '[]'
ctl command "kill @e[type=zombie]" || true
# One frame for the vision record, in the same default leg.
ctl command "execute in minecraft:the_end run tp @s -1 64 2.5 270 10"
ctl wait 20
ctl command "summon minecraft:zombie 2 64 0 {NoAI:1b}"
ctl wait 20
ctl screenshot "$SHOT_DIR/lootdist-arena.png" || true
echo "  screenshot: lootdist-arena.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/lootdist-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/lootdist-arena.png"
ctl command "kill @e[type=zombie]" || true

echo "== phase 51: the loot light conditions (minlight/maxlight and the sky forms) =="
# Upstream's LootRule registers the light keys too; the check reads the block
# and sky light at the roll origin (the dying mob's block position), exactly as
# the spawn path reads its spawn position. Two sealed boxes in the End: one
# dark (0/0) and one lit by glowstone in its ceiling (about 13/0 at the floor).
# Each rule below replaces the zombie's drops with five diamonds when it
# matches, so the diamond count is the rule's decision; the vanilla drops
# (rotten flesh) are what a non-matching rule leaves.
ctl command "execute in minecraft:the_end run fill 18 63 -2 36 63 2 minecraft:stone"
ctl command "execute in minecraft:the_end run fill 20 64 -2 24 67 2 minecraft:stone"
ctl command "execute in minecraft:the_end run fill 21 64 -1 23 66 1 minecraft:air"
ctl command "execute in minecraft:the_end run fill 30 64 -2 34 67 2 minecraft:stone"
ctl command "execute in minecraft:the_end run fill 31 64 -1 33 66 1 minecraft:air"
ctl command "execute in minecraft:the_end run setblock 32 66 0 minecraft:glowstone"
# The player stands between the boxes: both are within the 16-block item
# radius of `ctl entities`, and neither is within the pickup radius.
ctl command "execute in minecraft:the_end run tp @s 27.5 64 0.5"
ctl wait 20
lootlight_rule() { loot "[{\"mob\": \"minecraft:zombie\", \"$1\": $2, \"replace\": true, \"drops\": [{\"item\": \"minecraft:diamond\", \"min\": 5, \"max\": 5}]}]"; }
# The dark box reads 0/0: the block minimum misses and the block maximum matches.
lootlight_rule minlight 5
lootdist_kill 22 64 0
check_item "phase51 minlight 5 misses the dark box" minecraft:diamond 0
lootlight_rule maxlight 5
lootdist_kill 22 64 0
check_item "phase51 maxlight 5 matches the dark box" minecraft:diamond 5
# Beside glowstone the block light is about 13: the same pair flips.
lootlight_rule minlight 5
lootdist_kill 32 64 0
check_item "phase51 minlight 5 matches the lit box" minecraft:diamond 5
lootlight_rule maxlight 5
lootdist_kill 32 64 0
check_item "phase51 maxlight 5 misses the lit box" minecraft:diamond 0
# The sky forms read the sky layer: the lit box is block 13, sky 0.
lootlight_rule minlight_sky 5
lootdist_kill 32 64 0
check_item "phase51 minlight_sky 5 misses the lit box (sky 0)" minecraft:diamond 0
lootlight_rule maxlight_sky 0
lootdist_kill 32 64 0
check_item "phase51 maxlight_sky 0 matches the lit box" minecraft:diamond 5
# Control: no rule leaves the vanilla drops (no diamond).
loot '[]'
lootdist_kill 22 64 0
check_item "phase51 no rule leaves no diamond" minecraft:diamond 0
# PhaseRule registers no light key: the entry is skipped and the phase stays off.
phase_rules '[{"name": "lootlight", "conditions": {"minlight": 5}}]'
ctl wait 30
expect_phase lootlight 0 "a phases.json loot-light entry is skipped"
phase_rules '[]'
ctl command "kill @e[type=zombie]" || true
# One frame for the vision record, in the same default leg.
ctl command "execute in minecraft:the_end run tp @s 27.5 64 2 180 10"
ctl wait 20
ctl command "summon minecraft:zombie 27 64 0 {NoAI:1b}"
ctl wait 20
ctl screenshot "$SHOT_DIR/lootlight-box.png" || true
echo "  screenshot: lootlight-box.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/lootlight-box.png" ] || fail "no screenshot was captured at $SHOT_DIR/lootlight-box.png"
ctl command "kill @e[type=zombie]" || true

echo "== phase 52: the loot time conditions (time/mintime/maxtime) =="
# Upstream's LootRule registers the time keys too (RuleKeys.TIME/MINTIME/
# MAXTIME through the shared factory): the check reads the level's day time
# modulo 24000 at the roll origin, exactly as the spawn path reads it, with
# the `time` expression sharing the `number` grammar and both bounds
# inclusive. /time set drives the shared clock (the same clock in every
# dimension); each rule below replaces the zombie's drops with five diamonds
# when it matches, so the diamond count is the rule's decision.
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 20
loottime_rule() { loot "[{\"mob\": \"minecraft:zombie\", \"$1\": $2, \"replace\": true, \"drops\": [{\"item\": \"minecraft:diamond\", \"min\": 5, \"max\": 5}]}]"; }
# mintime 12000: noon is outside the window, midnight inside.
loottime_rule mintime 12000
time_set 6000
lootdist_kill 4 64 0
check_item "phase52 mintime 12000 misses a noon kill" minecraft:diamond 0
time_set 18000
lootdist_kill 4 64 0
check_item "phase52 mintime 12000 matches a midnight kill" minecraft:diamond 5
# maxtime 12000: the pair flips.
loottime_rule maxtime 12000
time_set 6000
lootdist_kill 4 64 0
check_item "phase52 maxtime 12000 matches a noon kill" minecraft:diamond 5
time_set 18000
lootdist_kill 4 64 0
check_item "phase52 maxtime 12000 misses a midnight kill" minecraft:diamond 0
# The expression form follows the same clock.
loottime_rule time '"ge(12000)"'
time_set 6000
lootdist_kill 4 64 0
check_item "phase52 time ge(12000) misses a noon kill" minecraft:diamond 0
time_set 18000
lootdist_kill 4 64 0
check_item "phase52 time ge(12000) matches a midnight kill" minecraft:diamond 5
# Control: no rule leaves the vanilla drops (no diamond).
loot '[]'
lootdist_kill 4 64 0
check_item "phase52 no rule leaves no diamond" minecraft:diamond 0
# PhaseRule registers the time keys (unlike the light keys of phase 51), so
# this entry is a real automatic phase: present by day, removed by night.
phase_rules '[{"name": "lootclock", "conditions": {"mintime": 0, "maxtime": 12000}}]'
time_set 6000
ctl wait 30
expect_phase lootclock 1 "a phases.json time entry is a real phase rule by day"
time_set 18000
ctl wait 30
expect_phase lootclock 0 "a phases.json time entry is removed by night"
phase_rules '[]'
time_set 1000
ctl command "kill @e[type=zombie]" || true
# One frame for the vision record, in the same default leg.
ctl command "execute in minecraft:the_end run tp @s 27.5 64 2 180 10"
ctl wait 20
ctl command "summon minecraft:zombie 27 64 0 {NoAI:1b}"
ctl wait 20
ctl screenshot "$SHOT_DIR/loottime-box.png" || true
echo "  screenshot: loottime-box.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/loottime-box.png" ] || fail "no screenshot was captured at $SHOT_DIR/loottime-box.png"
ctl command "kill @e[type=zombie]" || true

echo "== phase 53: the loot difficulty conditions (difficulty/mindifficulty/maxdifficulty) =="
# Upstream's LootRule registers the shared difficulty keys: `difficulty` is
# the level's exact difficulty (`Level.getDifficulty`), `mindifficulty`/
# `maxdifficulty` bound the local effective difficulty at the roll origin
# (`getCurrentDifficultyAt(pos).getEffectiveDifficulty()`, `>=` / `<=`). In a
# fresh world the effective value is about 0.75 at easy, 1.5 at normal and
# 2.25 at hard (the same values phase 27 measured), so the 2.0 bound splits
# normal from hard and the 1000 pair is always/never reached. Each rule
# replaces the zombie's drops with five diamonds when it matches.
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 20
lootdiff_rule() { loot "[{\"mob\": \"minecraft:zombie\", \"$1\": $2, \"replace\": true, \"drops\": [{\"item\": \"minecraft:diamond\", \"min\": 5, \"max\": 5}]}]"; }
# The exact difficulty key follows /difficulty.
ctl command "difficulty normal"
lootdiff_rule difficulty '"hard"'
lootdist_kill 4 64 0
check_item "phase53 difficulty hard misses at normal" minecraft:diamond 0
lootdiff_rule difficulty '"normal"'
lootdist_kill 4 64 0
check_item "phase53 difficulty normal matches at normal" minecraft:diamond 5
ctl command "difficulty hard"
lootdiff_rule difficulty '"hard"'
lootdist_kill 4 64 0
check_item "phase53 difficulty hard matches at hard" minecraft:diamond 5
# The 1000 pair at hard: the maximum is always reached, the minimum never.
lootdiff_rule maxdifficulty 1000
lootdist_kill 4 64 0
check_item "phase53 maxdifficulty 1000 matches at hard" minecraft:diamond 5
lootdiff_rule mindifficulty 1000
lootdist_kill 4 64 0
check_item "phase53 mindifficulty 1000 misses at hard" minecraft:diamond 0
# The 2.0 pair flips as the effective value crosses it: normal ~1.5, hard ~2.25.
ctl command "difficulty normal"
lootdiff_rule mindifficulty 2.0
lootdist_kill 4 64 0
check_item "phase53 mindifficulty 2.0 misses at normal" minecraft:diamond 0
lootdiff_rule maxdifficulty 2.0
lootdist_kill 4 64 0
check_item "phase53 maxdifficulty 2.0 matches at normal" minecraft:diamond 5
ctl command "difficulty hard"
lootdiff_rule mindifficulty 2.0
lootdist_kill 4 64 0
check_item "phase53 mindifficulty 2.0 matches at hard" minecraft:diamond 5
lootdiff_rule maxdifficulty 2.0
lootdist_kill 4 64 0
check_item "phase53 maxdifficulty 2.0 misses at hard" minecraft:diamond 0
# Control: no rule leaves the vanilla drops (no diamond).
loot '[]'
lootdist_kill 4 64 0
check_item "phase53 no rule leaves no diamond" minecraft:diamond 0
# PhaseRule registers `difficulty` (a real automatic phase) but neither local
# bound (its query has no position), so that entry is skipped.
phase_rules '[{"name": "lootbrutal", "conditions": {"difficulty": "hard"}}]'
ctl wait 30
expect_phase lootbrutal 1 "a phases.json difficulty entry is a real phase rule at hard"
ctl command "difficulty normal"
ctl wait 30
expect_phase lootbrutal 0 "a phases.json difficulty entry is removed at normal"
phase_rules '[{"name": "lootlocald", "conditions": {"mindifficulty": 1.0}}]'
ctl wait 30
expect_phase lootlocald 0 "a phases.json local difficulty entry is skipped"
phase_rules '[]'
ctl command "difficulty normal"
ctl command "kill @e[type=zombie]" || true
# One frame for the vision record, in the same default leg.
ctl command "execute in minecraft:the_end run tp @s 27.5 64 2 180 10"
ctl wait 20
ctl command "summon minecraft:zombie 27 64 0 {NoAI:1b}"
ctl wait 20
ctl screenshot "$SHOT_DIR/lootdiff-arena.png" || true
echo "  screenshot: lootdiff-arena.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/lootdiff-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/lootdiff-arena.png"
ctl command "kill @e[type=zombie]" || true

echo "== phase 54: the random condition on loot rules =="
# Upstream's LootRule registers RANDOM through the shared factory:
# addRandomCheck is `rnd.nextFloat() < r` (GenericRuleEvaluator.java:448-450)
# and nextFloat() is in [0, 1), so a 0 bound can never pass and a 1 bound
# always does. Each rule replaces the zombie's drops with five diamonds when
# it matches.
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 20
lootrandom_rule() { loot "[{\"mob\": \"minecraft:zombie\", \"random\": $1, \"replace\": true, \"drops\": [{\"item\": \"minecraft:diamond\", \"min\": 5, \"max\": 5}]}]"; }
lootrandom_rule 0
lootdist_kill 4 64 0
check_item "phase54 random 0 never passes" minecraft:diamond 0
lootrandom_rule 1
lootdist_kill 4 64 0
check_item "phase54 random 1 always passes" minecraft:diamond 5
# Control: no rule leaves the vanilla drops (no diamond).
loot '[]'
lootdist_kill 4 64 0
check_item "phase54 no rule leaves no diamond" minecraft:diamond 0
# PhaseRule registers no RANDOM key (PhaseRule.java:76-88): the entry is
# skipped with a warning and the set is left alone.
phase_rules '[{"name": "lootrnd", "conditions": {"random": 0.5}}]'
ctl wait 30
expect_phase lootrnd 0 "a phases.json random entry is skipped"
phase_rules '[]'
ctl command "kill @e[type=zombie]" || true
# One frame for the vision record, in the same default leg.
ctl command "execute in minecraft:the_end run tp @s 27.5 64 2 180 10"
ctl wait 20
ctl command "summon minecraft:zombie 27 64 0 {NoAI:1b}"
ctl wait 20
ctl screenshot "$SHOT_DIR/lootrandom-arena.png" || true
echo "  screenshot: lootrandom-arena.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/lootrandom-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/lootrandom-arena.png"
ctl command "kill @e[type=zombie]" || true

echo "== phase 55: the loot held-item conditions (the killer's hands) =="
# Upstream's LootRule registers HELDITEM/PLAYER_HELDITEM/OFFHANDITEM/
# BOTHHANDSITEM through the shared factory, and its event query answers the
# ATTACKING player (LootRule.EVENT_QUERY.getPlayer) - the player whose hit
# killed the mob - through LivingEntity.getItemInHand. The ctl player kills
# with a player_attack damage source (`by @s`), so the hands set with /item
# replace (the phase-38 `hands` helper) are the killer's. Each rule replaces
# the zombie's drops with five diamonds when it matches.
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 20
lootheld_kill() {
    ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true
    ctl wait 5
    clear_items
    ctl command "setblock 4 64 0 air"
    ctl command "setblock 4 65 0 air"
    ctl command "summon minecraft:zombie 4 64 0 {NoAI:1b,PersistenceRequired:1b}"
    ctl wait 20
    damage_retry "damage @e[type=zombie,limit=1] 100 minecraft:player_attack by @s" >/dev/null || fail "lootheld_kill: the damage command never found the zombie"
    ctl wait 20
}
lootheld_rule() { loot "[{\"mob\": \"minecraft:zombie\", \"$1\": \"$2\", \"replace\": true, \"drops\": [{\"item\": \"minecraft:diamond\", \"min\": 5, \"max\": 5}]}]"; }
lootheld_rule helditem minecraft:diamond_sword
hands minecraft:diamond_sword minecraft:air
lootheld_kill
check_item "phase55 helditem sword in the main hand" minecraft:diamond 5
hands minecraft:air minecraft:air
lootheld_kill
check_item "phase55 helditem empty main hand" minecraft:diamond 0
hands minecraft:air minecraft:diamond_sword
lootheld_kill
check_item "phase55 helditem ignores the off hand" minecraft:diamond 0
lootheld_rule offhanditem minecraft:diamond_sword
lootheld_kill
check_item "phase55 offhanditem matches the off hand" minecraft:diamond 5
hands minecraft:diamond_sword minecraft:air
lootheld_kill
check_item "phase55 offhanditem ignores the main hand" minecraft:diamond 0
lootheld_rule bothhandsitem minecraft:diamond_sword
lootheld_kill
check_item "phase55 bothhandsitem matches the main hand" minecraft:diamond 5
hands minecraft:air minecraft:diamond_sword
lootheld_kill
check_item "phase55 bothhandsitem matches the off hand" minecraft:diamond 5
hands minecraft:stick minecraft:apple
lootheld_kill
check_item "phase55 bothhandsitem with neither hand" minecraft:diamond 0
lootheld_rule lackhelditem minecraft:diamond_sword
hands minecraft:diamond_sword minecraft:air
lootheld_kill
check_item "phase55 lackhelditem with the sword held" minecraft:diamond 0
hands minecraft:stick minecraft:air
lootheld_kill
check_item "phase55 lackhelditem with a stick" minecraft:diamond 5
loot '[]'
# PhaseRule registers no held-item key: the entry is skipped.
phase_rules '[{"name": "lootheld", "conditions": {"helditem": "minecraft:diamond_sword"}}]'
ctl wait 30
expect_phase lootheld 0 "a phases.json held-item entry is skipped"
phase_rules '[]'
hands minecraft:air minecraft:air
ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true
# One frame for the vision record, in the same default leg.
ctl command "execute in minecraft:the_end run tp @s 27.5 64 2 180 10"
ctl wait 20
ctl command "summon minecraft:zombie 27 64 0 {NoAI:1b}"
ctl wait 20
ctl screenshot "$SHOT_DIR/lootheld-arena.png" || true
echo "  screenshot: lootheld-arena.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/lootheld-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/lootheld-arena.png"
ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true

echo "== phase 56: the loot damage-source conditions (source and the four flags) =="
# Upstream's LootRule factory registers SOURCE, EXPLOSION, PROJECTILE, FIRE
# and MAGIC (RuleKeys), all read from the death's DAMAGE_SOURCE. The ctl
# player kills the zombie with an explicit damage type, so the source is
# exactly what the command names; each rule replaces the drops with five
# diamonds when it matches.
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 20
lootdmg_kill() { # damage-type [causing] [direct]
    local type=$1 causing=${2:-} direct=${3:-}
    ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true
    ctl wait 5
    clear_items
    ctl command "setblock 4 64 0 air"
    ctl command "setblock 4 65 0 air"
    ctl command "summon minecraft:zombie 4 64 0 {NoAI:1b,PersistenceRequired:1b}"
    ctl wait 20
    if [ -n "$direct" ]; then
        damage_retry "damage @e[type=zombie,limit=1] 100 $type by $causing from $direct" >/dev/null || fail "lootdmg_kill: the damage command never found the zombie"
    elif [ -n "$causing" ]; then
        damage_retry "damage @e[type=zombie,limit=1] 100 $type by $causing" >/dev/null || fail "lootdmg_kill: the damage command never found the zombie"
    else
        damage_retry "damage @e[type=zombie,limit=1] 100 $type" >/dev/null || fail "lootdmg_kill: the damage command never found the zombie"
    fi
    ctl wait 20
}
lootdmg_rule() { loot "[{\"mob\": \"minecraft:zombie\", \"$1\": $2, \"replace\": true, \"drops\": [{\"item\": \"minecraft:diamond\", \"min\": 5, \"max\": 5}]}]"; }
# source: the damage type message id must be in the list (addSourceCheck).
lootdmg_rule source '"player_attack"'
lootdmg_kill minecraft:player_attack @s
check_item "phase56 source player_attack matches a player kill" minecraft:diamond 5
lootdmg_kill minecraft:lava
check_item "phase56 source player_attack misses a lava kill" minecraft:diamond 0
# explosion: is(DamageTypes.EXPLOSION), both directions.
lootdmg_rule explosion true
lootdmg_kill minecraft:explosion
check_item "phase56 explosion true matches an explosion" minecraft:diamond 5
lootdmg_kill minecraft:player_attack @s
check_item "phase56 explosion true misses a player attack" minecraft:diamond 0
lootdmg_rule explosion false
lootdmg_kill minecraft:player_attack @s
check_item "phase56 explosion false matches a player attack" minecraft:diamond 5
lootdmg_kill minecraft:explosion
check_item "phase56 explosion false misses an explosion" minecraft:diamond 0
# projectile: the direct entity is a projectile (the corrected read - upstream
# tests the explosion type in both branches). The command's `by` entity is
# DamageSource.getDirectEntity (the pin's own comment), so the arrow goes
# there and the shooter in `from` - the shape of a real arrow kill.
lootdmg_rule projectile true
ctl command "summon minecraft:arrow 4 64 2"
ctl wait 5
lootdmg_kill minecraft:arrow "@e[type=arrow,limit=1]" @s
check_item "phase56 projectile true matches an arrow" minecraft:diamond 5
lootdmg_kill minecraft:player_attack @s
check_item "phase56 projectile true misses a melee hit" minecraft:diamond 0
lootdmg_rule projectile false
lootdmg_kill minecraft:player_attack @s
check_item "phase56 projectile false matches a melee hit" minecraft:diamond 5
ctl command "kill @e[type=arrow]" >/dev/null 2>&1 || true
# fire: is(DamageTypes.IN_FIRE); magic: is(DamageTypes.MAGIC).
lootdmg_rule fire true
lootdmg_kill minecraft:in_fire
check_item "phase56 fire true matches in_fire" minecraft:diamond 5
lootdmg_kill minecraft:player_attack @s
check_item "phase56 fire true misses a player attack" minecraft:diamond 0
lootdmg_rule magic true
lootdmg_kill minecraft:magic
check_item "phase56 magic true matches magic" minecraft:diamond 5
lootdmg_kill minecraft:player_attack @s
check_item "phase56 magic true misses a player attack" minecraft:diamond 0
loot '[]'
# PhaseRule registers no damage-source key: the entry is skipped.
phase_rules '[{"name": "lootdmg", "conditions": {"source": "player_attack"}}]'
ctl wait 30
expect_phase lootdmg 0 "a phases.json damage-source entry is skipped"
phase_rules '[]'
ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true
# One frame for the vision record, in the same default leg.
ctl command "execute in minecraft:the_end run tp @s 27.5 64 2 180 10"
ctl wait 20
ctl command "summon minecraft:zombie 27 64 0 {NoAI:1b}"
ctl wait 20
ctl screenshot "$SHOT_DIR/lootdmg-arena.png" || true
echo "  screenshot: lootdmg-arena.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/lootdmg-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/lootdmg-arena.png"
ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true

echo "== phase 57: the loot biome conditions (biome and biometags) =="
# Upstream's LootRule factory registers BIOME and BIOMETAGS (RuleKeys) as
# multi attributes; both read the biome at the roll origin (the dying mob):
# addBiomesCheck matches any listed id, addBiomeTagCheck any listed biome
# tag. The End arena is minecraft:the_end, which is in the vanilla
# minecraft:is_end tag and not in is_overworld; each rule replaces the
# drops with five diamonds when it matches.
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 20
lootbiome_rule() { loot "[{\"mob\": \"minecraft:zombie\", \"$1\": $2, \"replace\": true, \"drops\": [{\"item\": \"minecraft:diamond\", \"min\": 5, \"max\": 5}]}]"; }
lootbiome_rule biome '"minecraft:the_end"'
lootdmg_kill minecraft:player_attack @s
check_item "phase57 biome the_end matches the End arena" minecraft:diamond 5
lootbiome_rule biome '"minecraft:plains"'
lootdmg_kill minecraft:player_attack @s
check_item "phase57 biome plains misses the End arena" minecraft:diamond 0
lootbiome_rule biome '["minecraft:plains", "minecraft:the_end"]'
lootdmg_kill minecraft:player_attack @s
check_item "phase57 biome list matches any entry" minecraft:diamond 5
lootbiome_rule biometags '"minecraft:is_end"'
lootdmg_kill minecraft:player_attack @s
check_item "phase57 biometags is_end matches the End arena" minecraft:diamond 5
lootbiome_rule biometags '"minecraft:is_overworld"'
lootdmg_kill minecraft:player_attack @s
check_item "phase57 biometags is_overworld misses the End arena" minecraft:diamond 0
loot '[]'
# PhaseRule registers neither biome key: the entry is skipped.
phase_rules '[{"name": "lootbiome", "conditions": {"biome": "minecraft:the_end", "biometags": "minecraft:is_end"}}]'
ctl wait 30
expect_phase lootbiome 0 "a phases.json biome entry is skipped"
phase_rules '[]'
ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true
# One frame for the vision record, in the same default leg.
ctl command "execute in minecraft:the_end run tp @s 27.5 64 2 180 10"
ctl wait 20
ctl command "summon minecraft:zombie 27 64 0 {NoAI:1b}"
ctl wait 20
ctl screenshot "$SHOT_DIR/lootbiome-arena.png" || true
echo "  screenshot: lootbiome-arena.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/lootbiome-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/lootbiome-arena.png"
ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true

echo "== phase 58: the loot structure conditions (structure and hasstructure) =="
# Upstream's LootRule factory registers STRUCTURE (a multi) and HASSTRUCTURE
# (a boolean), both answered by StructureCache over the roll origin's chunk
# references; the pin answers the position read (LevelRef::structures_at).
# Phase 35 located the End city ($SX $SZ) and proved its start box holds
# ($SX $inside_y $SZ); the arena reaches no structure. The player stands at
# the city for those rows so the dropped items are inside the 16-block count
# radius, and returns to the arena for the control rows.
[ -n "${SX:-}" ] && [ -n "${inside_y:-}" ] || fail "phase 58 needs phase 35's located end city"
lootstruct_kill() { # x y z
    # Every selector is evaluated at the target position in the player's
    # current dimension: the command console executes at the world spawn, so a
    # bare `distance=..6` once matched nothing (run 51695890593), and a bare
    # `@e[type=zombie]` before it could reach a zombie in another level and
    # roll the drops at the wrong origin (run 51685046503).
    local x=$1 y=$2 z=$3 dim
    dim=$(ctl status | jq -r '.dimension')
    [ -n "$dim" ] && [ "$dim" != "null" ] || fail "lootstruct_kill could not read the player dimension"
    ctl command "execute in $dim positioned $x $y $z run kill @e[type=zombie,distance=..6]" >/dev/null 2>&1 || true
    ctl wait 5
    ctl command "execute in $dim positioned $x $y $z run kill @e[type=item,distance=..16]" >/dev/null 2>&1 || true
    ctl wait 5
    # NoGravity keeps the kill origin exactly at the proven position; the
    # Invulnerable body waits for the command kill (which /kill still takes).
    ctl command "execute in $dim run summon minecraft:zombie $x $y $z {Invulnerable:1b,NoAI:1b,NoGravity:1b,PersistenceRequired:1b}" || true
    ctl wait 20
    # The exact entity position the loot hook reads as its origin.
    echo "  kill dimension: $dim"
    echo "  kill origin: $(ctl command "execute in $dim positioned $x $y $z run data get entity @e[type=zombie,distance=..6,limit=1] Pos" | jq -r '.chat[0] // ""')"
    ctl command "execute in $dim positioned $x $y $z run kill @e[type=zombie,distance=..6]"
    ctl wait 20
    # A distance-independent echo: the item entities exist wherever the drops
    # fell (the count below is the radius read the assertions use).
    echo "  nearby diamond item entities: $(ctl command "execute in $dim positioned $x $y $z run execute if entity @e[type=item,distance=..16,nbt={Item:{id:\"minecraft:diamond\"}}]" | jq -r '.chat[0] // "none"')"
}
lootstruct_rule() { loot "[{\"mob\": \"minecraft:zombie\", \"$1\": $2, \"replace\": true, \"drops\": [{\"item\": \"minecraft:diamond\", \"min\": 5, \"max\": 5}]}]"; }
# The arena refers to no structure: `hasstructure: false` applies there and
# `true` does not - the differential runs both ways.
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 20
lootstruct_rule hasstructure true
lootstruct_kill 4 64 0
check_item "phase58 hasstructure true misses the arena (no structure)" minecraft:diamond 0
lootstruct_rule hasstructure false
lootstruct_kill 4 64 0
check_item "phase58 hasstructure false matches the arena" minecraft:diamond 5
# The city phase 35 visited is a saved chunk now: the pin's mod-facing read
# answers only starts the generator still holds, and they are dropped when the
# streaming view settles (forget_kept_starts clears them; run 51411806488
# showed even an immediate locate does not rebuild them). So this phase locates
# a city this session never generated, force-loads and generates it now, and
# probes its start box with the spawn rule pair exactly as phase 35 did - the
# starts are fresh, as they were there.
ctl command "gamerule spawn_mobs false"
locate_line=$(ctl command "execute in minecraft:the_end positioned 12000 64 12000 run locate structure minecraft:end_city" | jq -r '.chat[0] // ""')
echo "locate a fresh end_city -> $locate_line"
SX2=""; SZ2=""
read -r SX2 SZ2 <<<"$(sed -n 's/.*is at \[\([-0-9]*\), ~, \([-0-9]*\)\].*/\1 \2/p' <<<"$locate_line")" || true
[ -n "${SX2:-}" ] && [ -n "${SZ2:-}" ] || fail "could not read the fresh end city position: $locate_line"
echo "fresh end city at $SX2 $SZ2"
ctl command "forceload add $((SX2 - 32)) $((SZ2 - 32)) $((SX2 + 32)) $((SZ2 + 32))" >/dev/null
ctl wait 400
inside_y2=""
for y in 40 50 60 70 80 90 100 110 120 130 140 150; do
    rules '[{"mob": "minecraft:zombie", "structure": "minecraft:end_city", "when": "onjoin", "result": "deny"}]'
    ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true
    ctl wait 5
    ctl command "summon minecraft:zombie $SX2 $y $SZ2 {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" >/dev/null || true
    ctl wait 10
    right=$(global_count zombie)
    rules '[{"mob": "minecraft:zombie", "structure": "minecraft:stronghold", "when": "onjoin", "result": "deny"}]'
    ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true
    ctl wait 5
    ctl command "summon minecraft:zombie $SX2 $y $SZ2 {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" >/dev/null || true
    ctl wait 10
    wrong=$(global_count zombie)
    echo "fresh structure probe y=$y: end_city -> $right, stronghold -> $wrong"
    if [ "$right" -eq 0 ] && [ "$wrong" -eq 1 ]; then inside_y2=$y; break; fi
done
rules '[]'
ctl command "gamerule spawn_mobs true"
[ -n "${inside_y2:-}" ] || fail "the fresh end city did not read as inside at any probed height"
# The player stands at the city so the dropped items are inside the 16-block
# count radius; a floor under the kill spot keeps them there (the tower's
# interior can be a shaft, and a falling item entity leaves that radius in
# about a second - measured on run 51392561961).
ctl command "execute in minecraft:the_end run tp @s $SX2 $((inside_y2 + 3)) $SZ2"
ctl wait 20
ctl command "execute in minecraft:the_end run fill $((SX2 - 2)) $((inside_y2 - 1)) $((SZ2 - 2)) $((SX2 + 2)) $((inside_y2 - 1)) $((SZ2 + 2)) minecraft:stone" >/dev/null
lootstruct_rule hasstructure true
lootstruct_kill $SX2 $inside_y2 $SZ2
check_item "phase58 hasstructure true matches the end city" minecraft:diamond 5
lootstruct_rule hasstructure false
lootstruct_kill $SX2 $inside_y2 $SZ2
check_item "phase58 hasstructure false misses the end city" minecraft:diamond 0
# `structure` is the id-specific form, any of a list.
lootstruct_rule structure '"minecraft:end_city"'
lootstruct_kill $SX2 $inside_y2 $SZ2
check_item "phase58 structure end_city matches the end city" minecraft:diamond 5
lootstruct_rule structure '"minecraft:village"'
lootstruct_kill $SX2 $inside_y2 $SZ2
check_item "phase58 structure village misses the end city" minecraft:diamond 0
lootstruct_rule structure '["minecraft:village", "minecraft:end_city"]'
lootstruct_kill $SX2 $inside_y2 $SZ2
check_item "phase58 structure list matches any entry" minecraft:diamond 5
loot '[]'
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5"
ctl wait 20
# PhaseRule registers neither key: the entries are skipped.
phase_rules '[{"name": "lootstruct", "conditions": {"structure": "minecraft:end_city"}}]'
ctl wait 30
expect_phase lootstruct 0 "a phases.json structure entry is skipped"
phase_rules '[{"name": "loothasstruct", "conditions": {"hasstructure": true}}]'
ctl wait 30
expect_phase loothasstruct 0 "a phases.json hasstructure entry is skipped"
phase_rules '[]'
# One frame for the vision record, in the same default leg.
ctl command "execute in minecraft:the_end run tp @s -1 64 0.5 270 10" >/dev/null || true
ctl wait 20
ctl command "summon minecraft:zombie 2 64 0" || true
ctl wait 20
ctl screenshot "$SHOT_DIR/lootstructure-arena.png" || true
echo "  screenshot: lootstructure-arena.png zombie = $(count zombie) (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/lootstructure-arena.png" ] || fail "no screenshot was captured at $SHOT_DIR/lootstructure-arena.png"
ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true
ctl command "forceload remove all" >/dev/null || true

echo "== phase 59: the loot structuretags condition (structure tag membership) =="
# Upstream's LootRule factory registers STRUCTURETAGS too (LootRule.java:150,
# beside STRUCTURE and HASSTRUCTURE): the reaching structures are resolved in
# the structure registry and the rule applies when ANY one of them is in ANY
# one of the rule's tags (addStructureTagsCheck, any-of). A fresh stronghold is
# located far away, generated now and probed (a saved chunk's starts are
# dropped when the streaming view settles - phase 58's recorded pin fact), so
# the tag read has something to resolve; the end city rows then prove the same
# read misses where the city is in no eye tag while hasstructure still reads it.
# The player is moved to the Overworld BEFORE the stronghold is located and
# generated, so the active level's generator holds its starts; run 51607871384
# probed the stronghold from the End and then teleported in, and the loot read
# at the stronghold answered nothing. The Overworld platform phase 50 built at
# 0..12, y=100, -3..3 is a safe standing spot.
ctl command "gamerule spawn_mobs false"
loot '[]'
ctl command "execute in minecraft:overworld run tp @s 3.5 100 0.5" >/dev/null || true
ctl wait 20
# The probes count server-wide, so every leftover zombie of any dimension is
# cleared before them and each probe kills only its own dimension's.
ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true
ctl command "execute in minecraft:overworld run kill @e[type=zombie]" >/dev/null 2>&1 || true
ctl command "execute in minecraft:the_nether run kill @e[type=zombie]" >/dev/null 2>&1 || true
locate_line=$(ctl command "execute in minecraft:overworld positioned 12000 64 12000 run locate structure minecraft:stronghold" | jq -r '.chat[0] // ""')
echo "locate a fresh stronghold -> $locate_line"
TX=""; TZ=""
read -r TX TZ <<<"$(sed -n 's/.*is at \[\([-0-9]*\), ~, \([-0-9]*\)\].*/\1 \2/p' <<<"$locate_line")" || true
[ -n "${TX:-}" ] && [ -n "${TZ:-}" ] || fail "could not read the fresh stronghold position: $locate_line"
echo "fresh stronghold at $TX $TZ"
# The locate position is the start chunk's corner at y 0; the stronghold's
# start piece box begins at chunk*16+2 in x/z and its y is shifted into the
# world build range (it can sit below y 0). Probe inside the start piece and
# across the negative and positive heights: the box is 11 tall, so a step of
# 8 cannot miss it.
HX=$((TX + 4))
HZ=$((TZ + 4))
ctl command "execute in minecraft:overworld run forceload add $((TX - 32)) $((TZ - 32)) $((TX + 32)) $((TZ + 32))" >/dev/null
ctl wait 400
inside_ty=""
for y in -64 -56 -48 -40 -32 -24 -16 -8 0 8 16 24 32 40 48 56 64; do
    rules '[{"mob": "minecraft:zombie", "structure": "minecraft:stronghold", "when": "onjoin", "result": "deny"}]'
    ctl command "execute in minecraft:overworld run kill @e[type=zombie]" >/dev/null 2>&1 || true
    ctl wait 5
    ctl command "execute in minecraft:overworld run summon minecraft:zombie $HX $y $HZ {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" >/dev/null || true
    ctl wait 10
    right=$(global_count zombie)
    rules '[{"mob": "minecraft:zombie", "structure": "minecraft:end_city", "when": "onjoin", "result": "deny"}]'
    ctl command "execute in minecraft:overworld run kill @e[type=zombie]" >/dev/null 2>&1 || true
    ctl wait 5
    ctl command "execute in minecraft:overworld run summon minecraft:zombie $HX $y $HZ {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" >/dev/null || true
    ctl wait 10
    wrong=$(global_count zombie)
    echo "fresh stronghold probe y=$y: stronghold -> $right, end_city -> $wrong"
    if [ "$right" -eq 0 ] && [ "$wrong" -eq 1 ]; then inside_ty=$y; break; fi
done
rules '[]'
[ -n "${inside_ty:-}" ] || fail "the fresh stronghold did not read as inside at any probed height"
# The player stays at the Overworld arena (3.5 100 0.5) for these rows: a
# teleport into the stronghold let the streaming view settle and the pin's
# generator forgot the kept starts (`forget_kept_starts`), so the loot hook's
# `structures_at` saw none while the spawn read moments earlier still did
# (run 51708478436: loot structure stronghold = 0 after a passing spawn deny).
# The stronghold chunks are force-loaded, so the summon and kill run there
# (`execute in ... positioned`) and the drops are counted server-wide inside
# the Overworld instead of within the player's 16-block radius.
ctl command "execute in minecraft:overworld run fill $((HX - 2)) $((inside_ty - 1)) $((HZ - 2)) $((HX + 2)) $((inside_ty - 1)) $((HZ + 2)) minecraft:stone" >/dev/null
# Server-wide count of the 5-diamond stacks the rules drop at the stronghold.
stronghold_diamond_stacks() {
    local line
    line=$(ctl command "execute in minecraft:overworld if entity @e[type=item,nbt={Item:{id:\"minecraft:diamond\",count:5}}]" | jq -r '.chat[0] // ""')
    case $line in
        *"Count: "*) echo "${line##*Count: }" ;;
        *) echo 0 ;;
    esac
}
check_diamond_stacks() { # label want-stacks
    local label=$1 want=$2 got
    got=$(stronghold_diamond_stacks)
    echo "$label: minecraft:diamond = $got stack(s) of 5 (expected $want)"
    [ "$got" -eq "$want" ] || fail "$label: expected $want diamond stack(s) of 5, got $got"
}
# The spawn-path tag read at the same point, as a differential for the loot
# read below: the same structures_at + registry tag resolution, answered
# through entity_join_level.
rules '[{"mob": "minecraft:zombie", "structuretags": "minecraft:eye_of_ender_located", "when": "onjoin", "result": "deny"}]'
ctl command "execute in minecraft:overworld run kill @e[type=zombie]" >/dev/null 2>&1 || true
ctl wait 5
ctl command "execute in minecraft:overworld run summon minecraft:zombie $HX $inside_ty $HZ {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" >/dev/null || true
ctl wait 10
got=$(global_count zombie)
echo "spawn structuretags eye at the stronghold: zombie = $got (expected 0)"
[ "$got" -eq 0 ] || fail "spawn structuretags did not deny at the stronghold"
rules '[]'
# The id-specific structure read at the same origin, then the tag read: a
# structure match with no tag match separates the position read from the
# registry tag resolution.
lootstruct_rule structure '"minecraft:stronghold"'
echo "  stronghold loot reload: $(ctl messages 8 | jq -c '.chat')"
lootstruct_kill $HX $inside_ty $HZ
check_diamond_stacks "phase59 structure stronghold matches the stronghold" 1
# The stronghold is in eye_of_ender_located and not in village: the same kill
# flips between the two rules, so the tag membership decides, not the position.
lootstruct_rule structuretags '"minecraft:eye_of_ender_located"'
lootstruct_kill $HX $inside_ty $HZ
check_diamond_stacks "phase59 structuretags eye matches the stronghold" 1
lootstruct_rule structuretags '"minecraft:village"'
lootstruct_kill $HX $inside_ty $HZ
check_diamond_stacks "phase59 structuretags village misses the stronghold" 0
lootstruct_rule structuretags '["minecraft:village", "minecraft:eye_of_ender_located"]'
lootstruct_kill $HX $inside_ty $HZ
check_diamond_stacks "phase59 structuretags list matches its second entry" 1
# One frame for the vision record, in the same default leg: the stronghold
# scene the tag rows just proved. Move the player there only after the loot
# rows (the teleport is what lets the kept starts go).
ctl command "execute in minecraft:overworld run tp @s $HX $((inside_ty + 3)) $HZ" >/dev/null || true
ctl wait 20
ctl screenshot "$SHOT_DIR/lootstructuretags-stronghold.png" || true
echo "  screenshot: lootstructuretags-stronghold.png (read-open by the agent, never committed)"
[ -s "$SHOT_DIR/lootstructuretags-stronghold.png" ] || fail "no screenshot was captured at $SHOT_DIR/lootstructuretags-stronghold.png"
# A fresh end city (a different origin than phase 58's): the eye tag misses it,
# while hasstructure still reads the city at the same origin - the 0 is the tag
# answer, not an unread position. Switch to the End (the arena floor) BEFORE
# locating and generating the city, so the active level's generator holds its
# starts.
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5" >/dev/null || true
ctl wait 20
locate_line=$(ctl command "execute in minecraft:the_end positioned -12000 64 12000 run locate structure minecraft:end_city" | jq -r '.chat[0] // ""')
echo "locate another fresh end_city -> $locate_line"
CX=""; CZ=""
read -r CX CZ <<<"$(sed -n 's/.*is at \[\([-0-9]*\), ~, \([-0-9]*\)\].*/\1 \2/p' <<<"$locate_line")" || true
[ -n "${CX:-}" ] && [ -n "${CZ:-}" ] || fail "could not read the second fresh end city position: $locate_line"
echo "second fresh end city at $CX $CZ"
# The locate position is the chunk corner; the city starts at chunk*16+7 in
# x/z (startHouseTower), so probe its origin.
EX=$((CX + 7))
EZ=$((CZ + 7))
ctl command "execute in minecraft:the_end run forceload add $((CX - 32)) $((CZ - 32)) $((CX + 32)) $((CZ + 32))" >/dev/null
ctl wait 400
inside_cy=""
for y in 40 50 60 70 80 90 100 110 120 130 140 150; do
    rules '[{"mob": "minecraft:zombie", "structure": "minecraft:end_city", "when": "onjoin", "result": "deny"}]'
    ctl command "execute in minecraft:the_end run kill @e[type=zombie]" >/dev/null 2>&1 || true
    ctl wait 5
    ctl command "execute in minecraft:the_end run summon minecraft:zombie $EX $y $EZ {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" >/dev/null || true
    ctl wait 10
    right=$(global_count zombie)
    rules '[{"mob": "minecraft:zombie", "structure": "minecraft:stronghold", "when": "onjoin", "result": "deny"}]'
    ctl command "execute in minecraft:the_end run kill @e[type=zombie]" >/dev/null 2>&1 || true
    ctl wait 5
    ctl command "execute in minecraft:the_end run summon minecraft:zombie $EX $y $EZ {Invulnerable:1b,NoAI:1b,PersistenceRequired:1b}" >/dev/null || true
    ctl wait 10
    wrong=$(global_count zombie)
    echo "second city probe y=$y: end_city -> $right, stronghold -> $wrong"
    if [ "$right" -eq 0 ] && [ "$wrong" -eq 1 ]; then inside_cy=$y; break; fi
done
rules '[]'
[ -n "${inside_cy:-}" ] || fail "the second fresh end city did not read as inside at any probed height"
ctl command "execute in minecraft:the_end run tp @s $EX $((inside_cy + 3)) $EZ"
ctl wait 20
ctl command "execute in minecraft:the_end run fill $((EX - 2)) $((inside_cy - 1)) $((EZ - 2)) $((EX + 2)) $((inside_cy - 1)) $((EZ + 2)) minecraft:stone" >/dev/null
lootstruct_rule structuretags '"minecraft:eye_of_ender_located"'
lootstruct_kill $EX $inside_cy $EZ
check_item "phase59 structuretags eye misses the end city" minecraft:diamond 0
lootstruct_rule hasstructure true
lootstruct_kill $EX $inside_cy $EZ
check_item "phase59 hasstructure true at the city (the read is live)" minecraft:diamond 5
loot '[]'
# PhaseRule registers no STRUCTURETAGS key: the entry is skipped.
phase_rules '[{"name": "lootstt", "conditions": {"structuretags": "minecraft:eye_of_ender_located"}}]'
ctl wait 30
expect_phase lootstt 0 "a phases.json loot structuretags entry is skipped"
phase_rules '[]'
ctl command "execute in minecraft:the_end run tp @s 0.5 64 3.5" >/dev/null || true
ctl wait 10
ctl command "execute in minecraft:the_end run forceload remove all" >/dev/null || true
ctl command "execute in minecraft:overworld run forceload remove all" >/dev/null || true
ctl command "kill @e[type=zombie]" >/dev/null 2>&1 || true
ctl command "gamerule spawn_mobs true"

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
echo "PASS: the join hook vetoes onjoin mobs by id, dimension, height box and block light (an NBT summon included); position rules answer the placement check first and the position check where the pin routes past it; despawn rules keep or discard; finalize rules equip, attribute, name and tag a made mob; phase rules apply only while every named phase is active (the commands set, clear and read the set back) on spawns and loot; phases.json adds and removes phases from the world clock (time window, time expression, day-count bounds) and gates rules the same way; number rules apply only while the named counter passes its expression (the commands set and read the map back) on spawns and loot; the weather condition follows the level's rain and thunder in rules and phases.json; the difficulty condition follows the level's difficulty in rules and phases.json; the local difficulty bounds follow the effective difficulty across easy/normal/hard (a phases.json entry naming one is skipped); the random condition follows upstream's draw direction (a 0 bound never denies, a 1 bound always does; a phases.json entry naming it is skipped); count rules apply only while the level's mob count passes the bound (the minimum at or above it, the maximum strictly below, the rule's own mob type by default, a mob list and the hostile/passive class counters in the object form; a phases.json entry naming one is skipped); the seesky condition follows Level.canSeeSkyFromBelowWater in rules (an open-sky cell and a sealed roof flip it both ways) and a phases.json entry naming it is skipped; the cave condition follows the six-ray cave-tag scan under a sealed box (a glass box is the scan's differential) and a phases.json entry naming it is skipped; the block condition matches the block below the position by id, tag and whole state and blocktest scans its distbelow/distabove with onlyair (a phases.json entry naming either key is skipped); the slime condition splits the true/false rule pair in the same chunk (exactly one denies, in two chunks); the structure condition reaches a located end city by id (the arena refers to none; a phases.json entry naming it is skipped); the hasstructure condition reads the same reaching list both ways (false denies in the arena, true denies at the city; a phases.json entry naming it is skipped); the area condition matches a named areas.json shape only in its dimension and within its half-extents (inside denies, 20 blocks away allows, another dimension never matches, an unknown name is inert; a phases.json entry naming it is skipped); the structuretags condition follows a structure's tag membership (the stronghold is in eye_of_ender_located and not in village, so the same rule denies there and the village rule allows at the same spot; the end city is in neither and allows; a list matches any entry; a phases.json entry naming it is skipped); the held-item conditions read the nearest player's hands (a matching id in the named hand denies, the other hand is ignored, bothhandsitem matches either hand, the lack forms invert); the scoreboardtags conditions read the entity's own tags (all needs every named tag, any needs one, and a tagged item entity is no living entity so it passes); the /incontrol area command names the first areas.json box holding the player in its own dimension (inside names it, 20 blocks away or another dimension names nothing, the Overworld box only in the Overworld, a reordered file changes the answer); the /incontrol days command reads and sets the day counter the day-count conditions share (a set reads back, prints nothing, and adds then removes a phases.json phase); the /incontrol list command counts the player's own dimension's mobs by type (two zombies are one row, the cow its own, the player is no Mob, a Nether pig is not listed, killed zombies are gone); the /incontrol kill command removes the entities of the player's own dimension a filter takes (all but the player, the animals, the enemies, the non-animals, one exact type id; a bare name matches nothing and a kept type stays in /incontrol list); the /incontrol info command prints the block and sky light at the player's position (0/0 sealed, 14/0 beside glowstone), the day counter the days command reads (a set value follows) and the Overworld clock with its daytime (t % 24000), the blocked structure counts and full light omitted; the passive/hostile/baby conditions split an Enemy from an Animal and read a summoned zombie's baby state (a phases.json entry naming any of them is skipped); the armor conditions read the nearest player's armor slots (a helmet rule matches only the head, the lack forms pass an empty slot and a non-matching item, each key its own slot); the blockoffset offset and look forms move the block read (the y offset reaches the stone under the glass, the x axis reads beside the valid position, the view ray follows the player's aim and falls back to the valid position on a miss, a phases.json entry naming it is skipped); the shared-spawn distance pair follows the world spawn (far from it the maximum allows and the minimum denies, at it the pair flips, both bounds inclusive at the exact bound; a phases.json entry naming either key is skipped); loot rules deny, replace and add drops for a mob and a block; loot light bounds read the roll origin's block and sky light (the sealed box and the glowstone box flip the pair, the sky forms follow the sky layer; a phases.json entry naming either is skipped); loot time bounds read the roll origin's clock (the same rule flips between a noon and a midnight kill for mintime, maxtime and the time expression; a phases.json time entry is a real phase rule); reload applies edits; loot damage-source conditions follow the death's damage source (a source list matches the message id, the explosion/projectile/fire/magic flags flip between damage types, and a phases.json entry naming one is skipped); loot biome conditions match the roll origin's biome id and its biome tags (the End arena is the_end, in is_end and not is_overworld; a phases.json entry naming either key is skipped); loot structure conditions reach the located end city by structure id and by the any-structure flag, both boolean directions, while the arena reaches none (a phases.json entry naming either key is skipped); loot structure tag conditions follow a structure's tag membership (a fresh stronghold matches the eye tag and not village, a list matches its second entry, and a second fresh end city matches the eye tag not at all while hasstructure still reads it there; a phases.json entry naming the key is skipped)"
echo "EXIT:0"
