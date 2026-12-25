# InControl for Horizon

A clean-room Rust rewrite of **InControl 1.21-10.3.0**
([McJtyMods/InControl](https://github.com/McJtyMods/InControl), MIT) as **one
flat SDK package** for Horizon at pin `ee172b7` (nightly 2026-12-24), targeted
at Minecraft 26.4.1.

It is a server-side rule engine: `config/incontrol/spawn.json` cancels mob
spawns and `config/incontrol/loot.json` rewrites the drops of a mob or a block.
The package carries no blocks, items or assets of its own — only the code (the
`runtime` rules and the one `impl Hooks` that drives them).

**Local-only**: the licence allows derivatives, but the campaign publishes only
with the maintainer's approval ([ARCHITECTURE.md](../../ARCHITECTURE.md) §8).

## Spawn rules

`config/incontrol/spawn.json` holds a JSON array of rules, evaluated top to
bottom. A rule matches when **every** condition in it matches; the first match
decides unless it says `"continue": true`.

```json
[
  {
    "mob": "minecraft:zombie",
    "dimension": "minecraft:overworld",
    "minheight": 0,
    "maxheight": 60,
    "maxlight": 7,
    "when": "onjoin",
    "result": "deny"
  }
]
```

| Key | Values | Notes |
|---|---|---|
| `when` | `position` (default), `onjoin`, `despawn` or `finalize` | `position` = a mob spawn attempt's own checks (natural spawning, spawners, chunk generation, patrols, sieges), as upstream: the placement check first (`MobSpawnEvent.SpawnPlacementCheck`, after vanilla's predicate and before the mob exists), then the position check; `onjoin` = every fresh entity joining the level, commands and NBT summons included (a chunk's saved mobs are left alone, like upstream's newer `firstjoin`); `despawn` = a mob's despawn check; `finalize` = a made mob before its own setup runs |
| `mob` | id or list of ids | bare ids gain `minecraft:`; `#tag` cannot be read at this pin (the rule is then inert) |
| `mod` | namespace or list | matches the entity id's namespace |
| `dimension` | id or list | bare ids gain `minecraft:` |
| `minheight` / `maxheight` | integer block y, inclusive | the block y is the spawn y truncated, as upstream |
| `minlight` / `maxlight` | integer block light, inclusive | block light at the spawn block (`LightLayer.BLOCK`) |
| `minlight_sky` / `maxlight_sky` | integer sky light, inclusive | sky light at the spawn block (`LightLayer.SKY`) |
| `seesky` | `true` / `false` | the rule applies only while the spawn position can (`true`) or cannot (`false`) see the sky: `Level.canSeeSkyFromBelowWater`, upstream's `addSeeSkyCheck`; an unread position never matches |
| `cave` | `true` / `false` | the rule applies only while the spawn position is (`true`) or is not (`false`) a cave, upstream's `checkCave`: not under open sky, and the `incontrol:cave_block` tag reached within 50 blocks on all six cardinal rays through air, water or lava; an unread position never matches |
| `block` | block id, `tag:<id>`, or object, or a list of them; optional `blockoffset` | the rule applies only while the block **below** the position (upstream's `getValidBlockPos`) matches any entry: an id in any state, a tag (`"tag:minecraft:base_stone_overworld"` or `{"tag": …}`), or `{"block": id, "properties": [{"name": …, "value": …}]}` as a whole state (the named properties plus every other property at its default); an object may add `"mod": namespace`. `blockoffset` (an object naming `x`/`y`/`z`, directly or under `offset`) shifts that position; `look: true` starts from the block the nearest player's view ray hits instead (5 blocks, collider shapes, no fluids - upstream's own hardcoded reach - with a miss falling back to the valid position). `energy`/`contains` filters are not read at this pin (the rule is inert) |
| `blocktest` | the same entries plus `distbelow` (default 1), `distabove` (default 0), `onlyair` (default false) | the rule applies only while the y-range scan around the position (offset 0 skipped) finds a matching block; `onlyair` stops the scan at the first non-air block |
| `slime` | `true` / `false` | the rule applies only while the position's chunk is (`true`) or is not (`false`) a slime chunk: vanilla's seed-based formula, upstream's `TestingTools.isSlimeChunk`; an unread chunk never matches |
| `structure` | id or list of ids | the rule applies only while the spawn position reaches one of the named structures (upstream's `addStructureCheck`, `StructureCache.isInStructure`): a structure whose start's box or one of whose placed pieces holds the position, as the pin's `structures_at` reads it. Ids are compared as written - upstream does not add `minecraft:` to a bare name - and an unread position never matches |
| `hasstructure` | `true` / `false` | the rule applies only while the spawn position reaches any structure (`true`) or none (`false`), upstream's `addHasStructureCheck` (`StructureCache.isInAnyStructure == c`), read from the same reaching list as `structure`; an unread position never matches |
| `structuretags` | structure tag id or list of them | the rule applies only while a reaching structure belongs to **any one** of the named tags (upstream's `addStructureTagsCheck`, any-of not all-of): the reaching ids are resolved in the structure registry and each named tag is asked for membership; an id or tag the registry cannot answer contributes nothing, and an unread position never matches |
| `area` | name of an entry in `areas.json` | the rule applies only while the event's dimension is the area's and the position is inside its shape (upstream's `addAreaCheck`); an unknown name leaves the rule inert; see *Areas* |
| `phase` | name, number or list of names | the rule applies only while **every** named phase is active (see *Phases*); upstream reads each entry with Gson's `getAsString`, so `2` names the phase `"2"` |
| `number` | object `{"name": …, "expression": …}` | the rule applies only while the named counter passes the expression (see *Numbers*); a counter that was never set is 0 |
| `weather` | `rain` or `thunder` (matched by prefix, case-insensitive) | the rule applies only while the moment's level is raining (`Level.isRaining`) or thundering (`Level.isThundering`) |
| `difficulty` | `peaceful`, `easy`, `normal` or `hard` (case-insensitive) | the rule applies only while the moment's level has exactly that difficulty (`Level.getDifficulty`, as `/difficulty` names it); any other word makes the rule inert |
| `mindifficulty` / `maxdifficulty` | number | the rule applies only while the local effective difficulty at the spawn position (`getCurrentDifficultyAt(pos).getEffectiveDifficulty()`, the world difficulty scaled by age, inhabited time and moon) is at least / at most it; an unread position makes the rule not match |
| `time` / `mintime` / `maxtime` | `time`: an expression string (the `number` grammar); `mintime`/`maxtime`: integer time of day, inclusive | the rule applies only while the level's day time modulo 24000 passes `time`'s expression, is at least `mintime` and at most `maxtime` (upstream's `addTimeCheck`/`addMinTimeCheck`/`addMaxTimeCheck` over `Level.getDayTime()`); an unread clock never matches |
| `mincount` / `maxcount` | number, `"<amount>,<mob>"` or object | the rule applies only while the level's mob count is at least / strictly below the bound (see *Counts*) |
| `hostile` | `true` / `false` | the rule applies only while the event entity is (`true`) or is not (`false`) an `Enemy` (upstream's `addHostileCheck`, `instanceof Enemy`); the class is resolved from the entity type, and an unread class never matches |
| `passive` | `true` / `false` | the rule applies only while the event entity is (`true`) or is not (`false`) an `Animal` that is not an `Enemy` (upstream's `addPassiveCheck`); a mob that is both (a hoglin) counts as hostile, never passive |
| `baby` | `true` / `false` | the rule applies only while the event entity is (`true`) or is not (`false`) a baby (`LivingEntity.isBaby`): read from the joined entity at `onjoin`, from the lent mob at `position`/`finalize` (before its own finalization turns it into a baby - the pin's caveat), and from the mob at `despawn`; a non-living or unread entity matches neither direction |
| `mindist` / `maxdist` | number | the rule applies only while the block distance from the spawn to the nearest player (within upstream's 100-block lookup radius) is at least / at most it: `distSqr(player.blockPosition()) >= v*v` / `<= v*v`, both bounds inclusive; with no player in range the minimum passes and the maximum fails |
| `minspawndist` / `maxspawndist` | number | the rule applies only while the block distance from the spawn to the world's shared spawn (`LevelData.RespawnData`, what `/setworldspawn` sets) is at least / at most it: `distSqr(sharedSpawnPos) >= v*v` / `<= v*v`, both bounds inclusive; an unread shared spawn never matches |
| `helditem`, `playerhelditem`, `offhanditem`, `bothhandsitem`, `lackhelditem`, `lackoffhanditem` | item id or list of ids | the rule applies only while the nearest player's hand holds one of the ids (upstream reads the closest player within its 100-block radius, never the spawn's own entity): `helditem`/`playerhelditem` the main hand, `offhanditem` the off hand, `bothhandsitem` either hand, and the `lack...` forms invert their check, so a non-matching hand - or no player in range - passes them. `helditem` is also the finalize equipment action, as upstream registers both under one key; stack descriptions (`id/components`, `id@damage`) are not compared and make the rule inert |
| `helmet`, `chestplate`, `leggings`, `boots`, `lackhelmet`, `lackchestplate`, `lackleggings`, `lackboots` | item id or list of ids | the rule applies only while the nearest player's armor slot (head, chest, legs, feet) holds one of the ids, upstream's `addArmorCheck` through `addHelmetCheck` and its family: a `lack...` form passes when the slot holds none of them - and, as upstream's null player and empty stack do, when the slot is empty or no player is in range; stack descriptions are not compared and make the rule inert |
| `scoreboardtags_all` / `scoreboardtags_any` | tag name or list of them | the rule applies only while the event entity carries **every** named tag (`all`) or **at least one** (`any`): upstream's `addAllScoreboardTagsCheck`/`addAnyScoreboardTagsCheck` read `Entity.getTags` on a `LivingEntity` only, so a non-living entity never matches; an entity the moment cannot read (the placement check has none) never matches either |
| `changenumber` | string `"<name>=<expr>"` | when the rule matches, updates that counter (`+ - * / %`, a leading digit sets; `"wave +1"` is this port's space spelling); runs at the join and position moments, never for a plain `deny` |
| `result` | `deny`, `deny_with_actions`, `allow`, `default` | any other word denies, as upstream; `deny_with_actions` denies without running actions in this port |
| `continue` | `true`/`false` | keep evaluating later rules after this match |

No matching rule leaves the spawn alone. A rule using a key this port cannot
evaluate (`biome`, `minlight_full`, `nbt`, …) is
**inert**: it never matches, and `/incontrol reload` says so. That is
deliberate — a rule we cannot read in full must never deny more than its author
asked.

A broken file is refused and the rules already in force stay: a typo must not
silently un-deny every spawn.

At the despawn moment (`"when": "despawn"`) a rule's result answers the mob's
despawn check: `deny` keeps the mob, `allow` discards it now, `default` leaves
vanilla's slow idle despawn alone.

At the finalize moment (`"when": "finalize"`) a rule edits the made mob before
its own setup runs: `armorhelmet`/`armorchest`/`armorlegs`/`armorboots`/
`helditem` put an item in that slot, `customname` names it,
`addscoreboardtags` tags it, and the attribute actions (`healthset|
healthmultiply|healthadd`, `speed*`, `damage*`, `armor*`, `armortoughness*`,
`attackspeed*`, `followrange*`, `knockback*`, `knockbackresistance*`, each
`set`/`multiply`/`add`) change the mob's attribute bases. `default` applies them
and lets the mob's own setup run; `allow` applies them and skips that setup (the
edits are kept); `deny` stops the spawn. The pin has no health write, so the
health actions move only the maximum-health ceiling, not the current health;
an NBT merge, AI edits, potions and phases stay unsupported and make the rule
inert.

## Phases

A phase is a **named flag** (`hard`, `after_10days`, `2`) a pack author turns
on and off; upstream keeps the set in the world's saved data. A rule carrying
`"phase"` applies only while every phase it names is active, so one rule file
can describe different stages of a pack without editing it. The set is managed
with the commands below, read by `phase` conditions in both `spawn.json` and
`loot.json`, and also driven by `phases.json` (see *Automatic phases*). In this
port the set lives for the server session (it is not saved with the world yet),
and a `/incontrol reload` re-reads the rules but keeps the set.

A matching rule can also **change** the set: `"setphase": "hard"` adds a phase,
`"clearphase": "hard"` removes one and `"togglephase": "hard"` flips it
(upstream's spawn-rule actions). The set is updated inside the rule walk, so a
later `continue` rule sees the change in the same event; a plain `deny` runs no
action, and the actions run at the `onjoin` and `position` moments only - a rule
needing one at `despawn`/`finalize` stays inert.

## Automatic phases

`config/incontrol/phases.json` holds `PhaseRule`s that add or remove phases from
the world clock, re-evaluated every ten ticks on the Overworld (upstream ticks
its data storage there):

```json
[
  { "name": "day", "conditions": { "mintime": 0, "maxtime": 12000 } },
  { "name": "first_days", "conditions": { "maxdaycount": 3 } }
]
```

Each entry has a `name` and a `conditions` object. A matching rule keeps its
phase active; a **non-matching one removes it, even a phase set by hand** -
upstream's set does not remember how a phase got there. Conditions read the
Overworld clock: `time` (an expression over the time of day, the same grammar as
a rule's `number`), `mintime`/`maxtime` (inclusive, `dayTime % 24000`),
`daycount` (a number means "a multiple of", a string is an expression over the
counter), `mindaycount` and `maxdaycount` (the cap is **strict**: `counter < n`),
and `weather` (`rain…` while the Overworld rains, `thunder…` while it thunders -
the same condition a spawn rule reads), and `difficulty` (`peaceful`, `easy`,
`normal` or `hard` - the Overworld's difficulty, the same condition a spawn rule
reads). The day counter starts at 0 each session
and moves only when the clock is seen to go from night to day, exactly as
upstream's `tickTime`. Conditions this port cannot read (seasons, `state`,
`kubejs`, `mindifficulty`/`maxdifficulty`: upstream's `PhaseRule` registers
neither and its query has no position, and `mindist`/`maxdist`: it registers
neither distance key, and the armor-item keys `helmet` … `lackboots`: it
registers none of them) make the rule skipped entirely - it
neither adds nor removes its phase - and `/incontrol reload` says so.

## Areas

`config/incontrol/areas.json` defines **named areas** a spawn rule names with `"area"`:

```json
[
  { "dimension": "minecraft:the_end", "name": "spawn", "type": "box", "x": 0, "y": 64, "z": 0, "dimx": 5, "dimy": 5, "dimz": 5 }
]
```

Every field is required: `dimension` (the only dimension the area applies in), `name`, `type`
(`box`, `sphere` or `cylinder`) and the centre `x`/`y`/`z` with the half-extents
`dimx`/`dimy`/`dimz`. A `box` covers every axis within its half-extent (inclusive); a `sphere`
(an ellipsoid) and a `cylinder` compare normalised squared offsets summed to 1 or less in
Java's integer arithmetic, exactly as upstream. A rule matches only when the event's dimension
is the area's **and** its position is inside. An unknown area name leaves the rule inert and is
reported by `/incontrol reload`; a later entry with the same name replaces an earlier one; and
a `phases.json` entry naming `area` is skipped (upstream's `PhaseRule` registers no such key).
`/incontrol area` prints the area holding the player, and when areas overlap it names the first
entry in file order (upstream iterates a `HashMap`, so its answer is arbitrary; the port matches
the player's dimension too, which upstream's `AreaSystem.isInArea` ignores).

## Numbers

A number is a **named integer** (`wave`, `kills`, `difficulty`) a pack author
sets and a rule compares against; upstream keeps the map in the world's saved
data. A rule carrying `"number": {"name": "wave", "expression": "ge(2)"}`
applies only while that counter passes the expression, in both `spawn.json`
and `loot.json`; a counter that was never set reads **0**. The expression
grammar is upstream's `Tools.parseExpression`, case-insensitive:
`greater(x)`/`gt(x)`, `greaterOrEqual(x)`/`ge(x)`, `smaller(x)`/`lt(x)`,
`smallerOrEqual(x)`/`le(x)`, `equal(x)`/`eq(x)`, `notEqual(x)`/`ne(x)`,
`range(min,max)`, `outsideRange(min,max)` and `repeat(cycle,min,max)`. The
comparison operators `>x`, `>=x`, `<x`, `<=x`, `==x` and `!=x` are this port's
extension. Like the phase set, the map lives for the server session and
survives `/incontrol reload`.

A rule can also **change** a counter: `"changenumber": "wave=+1"` runs when the
rule matches (upstream's `NumberAction`; the expression is `[<operator><number>]+`
with `+`, `-`, `*`, `/` and `%`, and a leading digit sets: `*30+2`, `60-1`). The
port also accepts the space spelling `"wave +1"`. A plain `deny` runs no action,
and the changed map is what later rules read, so a `continue` chain can change a
counter and then test it in the same event. The action runs at the `onjoin` and
`position` moments; at `despawn`/`finalize` it stays unread and the rule inert.

## Counts

`mincount`/`maxcount` bound how many mobs the level holds; upstream counts its
whole level, and so does this port (the level's entity list at the event,
keeping the mobs). The value is an amount, a `"<amount>,<mob>"` string or an
object:

```json
{ "mob": "minecraft:zombie", "mincount": { "amount": 4, "mob": "minecraft:zombie" }, "when": "onjoin", "result": "deny" }
```

An object's `amount` is required; `mob` (id or list) counts those types, `mod`
a namespace instead, and `hostile`/`passive`/`all` count `instanceof Enemy`,
`instanceof Animal` or every mob. With none of them the rule's own mob type is
counted. `perplayer` multiplies the bound by the players and `perchunk` by the
loaded chunks over 289. The minimum matches at or above the count
(`count >= amount`) and the maximum strictly below it (`count < amount`),
upstream's own comparisons. A malformed value skips the rule with a warning
(upstream drops the check, which makes the rule match everything).

## Loot rules

`config/incontrol/loot.json` holds a JSON array of rules that deny, replace or
add to the drops of a mob or a block, evaluated top to bottom; the first match
applies and stops unless it says `"continue": true`.

```json
[
  {
    "mob": "minecraft:zombie",
    "replace": true,
    "drops": [
      { "item": "minecraft:diamond", "chance": 1.0, "min": 1, "max": 2 }
    ]
  },
  { "block": "minecraft:stone", "remove": true }
]
```

| Key | Values | Notes |
|---|---|---|
| `mob` | id or list | the entity whose drops these are |
| `block` | id or list | the broken block whose drops these are (an extension: upstream only touches entity loot) |
| `mod` | namespace or list | the namespace of the mob or block id |
| `dimension` | id or list | where the drops happened |
| `minheight` / `maxheight` | number | the rule applies only while the roll origin's block y (the dying mob or the broken block, truncated like the spawn position) is at least / at most it, both bounds inclusive |
| `minspawndist` / `maxspawndist` | number | the rule applies only while the block distance from the roll origin to the world's shared spawn (`LevelData.RespawnData`) is at least / at most it: `distSqr(sharedSpawnPos) >= v*v` / `<= v*v`, both bounds inclusive; an unread shared spawn never matches |
| `minlight` / `maxlight` / `minlight_sky` / `maxlight_sky` | number | the rule applies only while the block light (`minlight`/`maxlight`) or sky light (`_sky`) at the roll origin is at least / at most it, both bounds inclusive (the same `LightLayer` comparisons as the spawn rules); an unread light never matches |
| `time` / `mintime` / `maxtime` | expression string / number / number | the rule applies only while the time of day (`dayTime % 24000` of the shared world clock) passes the expression (same grammar as `number`) and is at least / at most the bounds, both inclusive; an unread clock never matches |
| `difficulty` / `mindifficulty` / `maxdifficulty` | difficulty word / number / number | the rule applies only while the level's difficulty is exactly the word (`peaceful`, `easy`, `normal`, `hard`) and the local effective difficulty at the roll origin (`getCurrentDifficultyAt(pos).getEffectiveDifficulty()`) is at least / at most the bounds, both inclusive; an unread value never matches |
| `random` | number | the rule applies only when one draw from the loot stream is below it, upstream's `addRandomCheck` (`rnd.nextFloat() < r` at 24-bit resolution): a 0 bound never passes and a 1 bound always does |
| `helditem` / `playerhelditem` / `offhanditem` / `bothhandsitem` | item id or list of ids | the rule applies only while the **killer's** hand holds one of the ids (upstream's loot query answers the attacking player, not the nearest one): the main hand for `helditem`/`playerhelditem`, the off hand for `offhanditem`, either hand for `bothhandsitem` |
| `lackhelditem` / `lackoffhanditem` | item id or list of ids | the inverted forms: the rule applies only while the named hand holds none of the ids (or there is no killer player). Upstream's loot factory registers neither, so this is the port's extension, with the spawn rules' semantics |
| `source` | damage type id or list | the rule applies only while the death's damage type names one of them: upstream's `addSourceCheck` compares `DamageSource.getMsgId()` (the type's path with no namespace), so `lava` and `minecraft:lava` both name lava; a roll with no damage source never matches |
| `explosion` / `projectile` / `fire` / `magic` | `true`/`false` | the rule applies only while the damage source is (`true`) or is not (`false`) that kind: an explosion type, a projectile direct entity, `minecraft:in_fire`, `minecraft:magic`. With no damage source the `true` forms fail and the `false` ones pass (upstream's null source). `projectile` is the corrected read - upstream's `addProjectileCheck` tests the explosion type in both branches |
| `biome` / `biometags` | biome id or list / biome tag or list | the rule applies only while the biome at the roll origin is one of the ids (`addBiomesCheck`) or is in any one of the tags (`addBiomeTagCheck`, a leading `#` accepted); an unread biome never matches |
| `structure` / `hasstructure` | structure id or list / `true`/`false` | the rule applies only while the roll origin reaches one of the named structures (any-of, ids compared as written) or reaches any structure (`true`) or none (`false`): upstream's `addStructureCheck`/`addHasStructureCheck` over the chunk's structure references, read at the pin as `structures_at` (a structure whose start's box or a placed piece holds the position); an unread position never matches |
| `structuretags` | structure tag id or list of them | the rule applies only while a reaching structure belongs to **any one** of the named tags (upstream's `addStructureTagsCheck`, any-of not all-of): the reaching ids are resolved in the structure registry and each named tag is asked for membership; an id or tag the registry cannot answer contributes nothing, and an unread position never matches |
| `phase` | name, number or list of names | applies only while every named phase is active (same set as spawn rules) |
| `number` | object `{"name": …, "expression": …}` | applies only while the named counter passes the expression (same map as spawn rules) |
| `drops` / `add` | list of drop objects | append to the rolled drops |
| `replace` | `true`/`false` | clear the rolled drops first, then add `drops` |
| `remove` | `true` / item id or list | `true` clears everything; a list takes those ids out |
| `result` | `deny`, `allow`, `default` | `deny` clears; the others change nothing; any other word makes the rule inert |
| `continue` | `true`/`false` | keep evaluating later loot rules |

A drop object is `{"item": id, "chance": 0..1, "min": n, "max": n}`; `chance`
defaults to 1, `min` to 1 and `max` to `min`. `item` (one of each) and
`removeall` are upstream's aliases; `itemcount` (looting-scaled counts, read from
the killer's weapon) is supported, a per-drop `nbt` object rides on the added
stack as `minecraft:custom_data`, and an item id the game does not have is
dropped from the rule with a warning. A drop set with no loot table (a leashed
mob's lead) is left alone.

## Commands

`/incontrol reload` re-reads the rule files, `/incontrol status` prints what is in
force (including `denied: N placement, M position`, the spawn checks each hook
has refused since the last reload, `phases: …`, the active phase set, and
`numbers: {…}`, the counters); both need permission level 1, as upstream.
`/incontrol info` needs no permission (level 0, as upstream's `CmdInfo`): it
prints the block and sky light at the player's position (`Light: <block>,
sky: <sky>`), the day counter (`Current day is <n>`) and the day time
(`Current time is <t> (daytime: <t % 24000>)`, the Overworld clock every
level shares); the structure-reference lines and the `full` light are not
read at this pin and are omitted (notes.md records why).
The phase, number, area, day and list commands need level 2, as upstream: `/incontrol phases`
lists the active set, `/incontrol setphase <name>` adds one and `/incontrol
clearphase <name>` removes one; `/incontrol numbers` lists the counters and
`/incontrol setnumber <name> <value>` sets one; `/incontrol area` prints the
area of `areas.json` holding the player in their own dimension (`Current area:
<name>`, or `Not in any area`); `/incontrol days` prints `Current day is <n>`
and `/incontrol days <number>` sets the day counter the `daycount`,
`mindaycount` and `maxdaycount` conditions read; `/incontrol list` prints
`Mob <id>: <count>` for every mob type in the player's own dimension
(upstream's `CmdList`), and `/incontrol kill <type>` removes the entities of
that dimension a filter takes (upstream's `CmdKillMobs`): `all` everything but
the player, `hostile` an `Enemy`, `passive` an `Animal` that is not an
`Enemy`, `entity` a non-animal that is not the player, and any other word the
exact entity type id (`minecraft:cow`; a bare `cow` matches nothing). The
removal is upstream's `setRemoved(KILLED)`: no death and no loot. It answers
`Removed N entities!`.

## Build and validate

```sh
# the SDK is fetched into .horizon/sdk/ by the first `cargo horizon-mod` command
cargo test                       # the pure rules, 277 tests
cargo clippy --all-targets -- -D warnings
cargo fmt --check                # NOT --all: it would format the fetched SDK

rm -f Cargo.lock                 # a packed lock changes the artifact
cargo horizon-mod build          # -> target/horizon-mod/incontrol.hmod
cargo horizon-mod check incontrol.hmod
cargo horizon-mod fits incontrol.hmod --build nightly
```

The delivered package is `incontrol.hmod` in this directory. The game that runs
it is a **launcher-built** `horizon-client` carrying the package
(`horizon-launcher native-build <this dir> … --trust-native-code`); no `--dev-mod`
is needed, because the package is the mod.

## In-game check

`tools/e2e.sh` drives the rules through `/incontrol reload` in an offscreen world
in The End (frames of the cells are captured for the vision record): a
`[]` baseline, an `onjoin` zombie deny (plain and NBT summons) with
a cow control, an edit back to `[]`, a dimension-scoped pig deny, a height-box
sheep deny with an outside control, a default `position` rule that must not
touch a `/summon`, a broken file that must keep the previous rules, the light
conditions
(`maxlight: 0` denies a dark-box zombie and allows a lit-box one, `minlight: 1`
the inverse, each with a rule-removed differential), a spawner driving both real spawn checks
(`maxlight: 0` denies the dark attempt, `minlight: 1` allows it, `maxheight` /
`minheight` rows; the deny readout proves which check answered: the placement
check on a plain spawner, the position check once custom spawn rules route past
it, and neither for an inert rule), the despawn results (deny keeps, allow discards, an `onjoin`
rule is ignored there, no rule stays vanilla), the finalize actions (a summoned zombie gets a diamond helmet, a
custom name, a tag and max health 40; a 30-damage hit leaves it alive while the
no-rule control dies), the phase commands (a phase-gated deny applies only after
`setphase`, a two-name list needs both names, `/incontrol phases` and `status`
read the set back, clearing returns the rule to inert), `phases.json` (a time
window adds its phase by day and removes it by night, a `time` expression
follows the same clock, the day-count floor and the strict cap flip on a
driven day edge, a phase-gated deny flips with the automatic phase, and with
an empty rule file a manually set phase stays), the number commands (a
number-gated deny applies only at or above the bound, `ge`/`range`/
`outsideRange` and an unset counter read through upstream's grammar,
`/incontrol numbers` and `status` read the map back), the changenumber action
(two summons move `{wave=0}` to `{wave=1}` then `{wave=2}`, the changed counter
gates a deny rule while the same summon at wave 1 stays, no rule at the bound
stays, and the operator grammar reads `hp=*2+1` as 3), then survival loot phases:
stone without a rule drops cobblestone, `replace` makes a killed zombie drop
exactly a diamond, `add` keeps a sheep's wool while adding a diamond, `remove`
denies every drop, an edited file reloads to an emerald, a phase-gated loot rule
follows the same set, a number-gated loot rule follows the counter, plus
`itemcount` tiers at Looting 0 and III and an `nbt` object on an added drop, a
loot rule's height and shared-spawn distance conditions (the distance pair
flips between the End arena and the pinned spawn, both bounds match at the
bound, and the height pair splits at the arena's y), a loot rule's light
conditions (a sealed box reads 0/0 so the block minimum misses and the block
maximum matches, beside glowstone the pair flips, and the sky forms follow the
sky layer rather than the block layer; a `phases.json` entry naming one is
skipped), a loot rule's time conditions (the same `mintime`/`maxtime` window
and `time` expression flip between a noon and a midnight kill, and a
`phases.json` time entry is a real automatic phase), a loot rule's difficulty
conditions (the exact `difficulty` key follows `/difficulty`, at hard the 1000
bound pair is always/never reached, the 2.0 bound pair flips as the effective
difficulty crosses it between normal and hard, a `phases.json` difficulty
entry is a real phase rule and a local bound entry is skipped), and
the weather and difficulty conditions (a rain-gated deny flips with
`/weather rain|clear`, and a `phases.json` weather rule adds and removes its
phase; a hard-gated deny is inert at `/difficulty normal`, denies at
`/difficulty hard` and returns to inert, and a `phases.json` difficulty rule
adds and removes its phase with the same commands; the local difficulty bounds
split the low end at 0.5 and normal from hard at 2.0, the 1000 pair is
always/never, a phases.json entry naming one is skipped), the counts family
(with three zombies a `mincount: 3` denies and a `100` allows, `maxcount` is
strict, the exact-bound min/max pair agrees with itself, a count mob list and
the hostile/passive class counters discriminate, and a phases.json entry naming
one is skipped), and the distance family (a `maxdist: 3` rule denies a zombie
summoned 2 blocks from the player and allows one at 10, `mindist: 3` flips both,
the bound itself matches either way, no rule allows, and a phases.json entry
naming a distance key is skipped), and the shared-spawn distance pair (with the
world spawn set to a known point, the maximum allows 36 blocks away while the
minimum denies, at the spawn the pair flips, both bounds match at the exact
bound, and a phases.json entry naming either key is skipped), and the seesky condition (on a platform above
the arena an open-sky cell and a sealed stone box flip the same rule both ways,
and a phases.json entry naming it is skipped), the cave condition (the same
sealed box reads as a cave where a sealed glass box does not - the six-ray tag
scan is what discriminates, not the sky read - and a phases.json entry naming
it is skipped), and the block family (a `block: stone` deny over the stone floor
returns 1 once the floor is glass, a `tag:` rule follows the same blocks, a
`{block, properties}` rule matches the exact state and refuses `half=top` or
another facing, `blocktest` with `distbelow: 1` matches the stone one below the
valid position and allows once it is air, and a phases.json entry naming either
key is skipped), and the blockoffset forms (a zombie on glass over stone is
denied only with the y -1 offset, the nested offset object and the x axis read
the shifted block, a look rule follows the player's aim down to the floor and
falls back to the valid position on a miss, and a phases.json entry naming it
is skipped), and the slime condition (the `true` and `false` rules run in
turn in the same chunk and exactly one must deny, in two chunks - which one
depends on the seed, so the pair discriminates the read without knowing it),
and the structure condition (the arena refers to no structure so the rule
allows there; an end city is located, its chunk force-loaded and a height of
its start box probed with the pair end_city -> deny, stronghold -> allow, the
no-rule differential stays at the found height, and a phases.json entry
naming it is skipped), and the hasstructure condition (the boolean sibling of
the same read: in the arena `false` denies and `true` allows, at the end city
the pair flips, and a phases.json entry naming it is skipped), and the
structuretags condition (a structure's tag membership, any-of: at the end city
`eye_of_ender_located` allows, at a located stronghold the same rule denies
while `village` allows at the same spot, a list matches any entry, and a
phases.json entry naming it is skipped), and the area
condition (a box around the arena from `areas.json` denies a summon inside and
allows one 20 blocks away, the same box in another dimension never matches, an
unknown area name leaves the rule inert, and a phases.json entry naming it is
skipped), and the held-item conditions (the ctl player's hands set with
`/item replace`: a `helditem` diamond rule denies only while the main hand
holds it and allows with a stick, the off hand does not count for it,
`offhanditem` follows the off hand, `bothhandsitem` matches either hand, and
`lackhelditem`/`lackoffhanditem` invert - a matching item makes them allow,
another item denies), and the armor conditions (the ctl player's armor slots
set with `/item replace`: a `helmet` diamond rule denies only while the head
holds it, each key follows its own slot, and the `lack...` forms invert - an
empty slot or another item passes them), and the scoreboardtags conditions (a summoned zombie's
own tags: `all` needs both named tags and allows with one of them, `any` matches
either, and a tagged item entity is no living entity so a tag-only deny leaves
it), and the `/incontrol area` command (inside a `areas.json` box it names it,
20 blocks away or with the box in another dimension it names nothing, an
Overworld box names the area only while the player is in the Overworld, and with
two overlapping areas the first file entry wins - reordering the file changes
the answer), and the `/incontrol days` command (the day counter the day-count
conditions share: a set reads back through the command, prints nothing itself,
and a `phases.json` `mindaycount` rule adds its phase only while the set value
passes - setting it back removes the phase again), and the `/incontrol list`
command (the mob types of the player's own dimension: two zombies are one row
of 2, the cow its own row, the player is an entity but no Mob, a pig summoned in
the Nether is not listed, and after killing the zombies their row is gone while
the cow stays), and the `/incontrol kill` command (the entities of the player's
own dimension a filter takes: `all` removes the summoned zombie, cow and pig
while the player survives, `passive` the animals only, `hostile` the zombie, the
`entity` filter the non-animals, a full type id exactly one type while a bare
name matches nothing, and each removed type leaves `/incontrol list` while a
kept one stays), and the `/incontrol info` command (a sealed stone box reads
`Light: 0, sky: 0` and a glowstone beside the feet `Light: 14, sky: 0`; the day
line is the `/incontrol days` counter and follows a set value; the time line is
the Overworld clock, bracketed by two `time query time` reads, with daytime
`t % 24000` - the structure-reference counts and the `full` light are unread at
this pin and omitted), and the passive/hostile/baby conditions (one rule with a
summoned zombie and cow: `passive: true` denies the cow and keeps the zombie,
`passive: false` the reverse, `hostile: true` denies the zombie and keeps the
cow, `hostile: false` the reverse, `baby: true` denies an `{IsBaby:1b}` zombie
and leaves an adult, `baby: false` the reverse, and a `phases.json` entry
naming any of them is skipped), and the time conditions (`time`, `mintime`,
`maxtime` over the level clock modulo 24000: the same rule asserted at a day
time and at night flips, for the inclusive window and for the expression), and
the loot `random` bound (a 0 bound never lets the rule pass, a 1 bound always
does, and a `phases.json` entry naming it is skipped), and the loot held-item
conditions (the killer's hands set with `/item replace` and the mob killed by a
player-attack source: a `helditem` sword rule replaces the drops with five
diamonds only while the main hand holds it, the off hand flips only
`offhanditem`, `bothhandsitem` matches either hand, and `lackhelditem` inverts -
a matching item makes it miss, another item matches; a `phases.json` entry
naming a hand key is skipped), and the loot damage-source conditions (the mob
killed by an explicit damage type: a `source` list matches a `player_attack`
kill and misses a lava kill, the `explosion`/`fire`/`magic` flags flip between
their own type and a player attack, `projectile` follows an arrow's direct
entity and not a melee hit, both directions of `explosion`, and a `phases.json`
entry naming one is skipped), and the loot biome conditions (the End arena is
`minecraft:the_end`: a `biome` rule listing it replaces the drops while a
plains listing does not, a list matches any entry, `biometags` follows
`minecraft:is_end` and misses `minecraft:is_overworld`, and a `phases.json`
entry naming either key is skipped), and the loot structure conditions (the
same located End city the spawn structure rows use: `hasstructure: true`
replaces the drops there while the arena reaches none, `hasstructure: false`
is the arena's differential, a `structure` rule naming `minecraft:end_city`
matches at the city and `minecraft:village` does not, a list matches any
entry, and a `phases.json` entry naming either key is skipped), and the loot
structure tag conditions (a fresh stronghold generated in the phase: the
`eye_of_ender_located` rule replaces the drops there while `village` does
not, a list matches its second entry, and at a second fresh End city the eye
tag leaves the drops alone while `hasstructure: true` still reads the city
there; a `phases.json` entry naming the key is skipped).
`COUNTERFACTUAL=1` (alias `SELFTEST=1`) runs the same scenario with no deny rule,
so the deny assertion can fail.

It needs `GAME=<launcher-built horizon-client>`; the hosted Tier G run does that
in the author repo and its logs are the evidence in [notes.md](notes.md).

## Layout

```text
horizon-mod.toml   the only manifest: id, version, api = "0.2", side, capability, [native] pins
Cargo.toml         the crate; its only dependency is horizon-mod-api from .horizon/sdk/
src/lib.rs         the one #[mod_api::horizon_mod] impl Hooks (glue)
src/runtime.rs     the pure spawn.json / loot.json / phases.json / areas.json engines and their 277 tests
data/incontrol/tags/block/cave_block.json  the cave-block tag checkCave scans for
tools/e2e.sh       the in-game scenario (fail-capable)
incontrol.hmod     the delivered package
notes.md           upstream evidence, helper → hook table, deviations, gaps, verification
```

## Licence

MIT (the upstream mod is MIT); `LICENSE` and `LICENSE-NOTICE.md` travel inside
the package. Local-only until the campaign maintainer approves publishing.
