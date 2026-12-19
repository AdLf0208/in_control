# InControl for Horizon

A clean-room Rust rewrite of **InControl 1.21-10.3.0**
([McJtyMods/InControl](https://github.com/McJtyMods/InControl), MIT) as **one
flat SDK package** for Horizon at pin `7ec3f5b` (nightly 2026-12-13), targeted
at Minecraft 26.3.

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
| `phase` | name, number or list of names | the rule applies only while **every** named phase is active (see *Phases*); upstream reads each entry with Gson's `getAsString`, so `2` names the phase `"2"` |
| `number` | object `{"name": …, "expression": …}` | the rule applies only while the named counter passes the expression (see *Numbers*); a counter that was never set is 0 |
| `weather` | `rain` or `thunder` (matched by prefix, case-insensitive) | the rule applies only while the moment's level is raining (`Level.isRaining`) or thundering (`Level.isThundering`) |
| `difficulty` | `peaceful`, `easy`, `normal` or `hard` (case-insensitive) | the rule applies only while the moment's level has exactly that difficulty (`Level.getDifficulty`, as `/difficulty` names it); any other word makes the rule inert |
| `mindifficulty` / `maxdifficulty` | number | the rule applies only while the local effective difficulty at the spawn position (`getCurrentDifficultyAt(pos).getEffectiveDifficulty()`, the world difficulty scaled by age, inhabited time and moon) is at least / at most it; an unread position makes the rule not match |
| `mincount` / `maxcount` | number, `"<amount>,<mob>"` or object | the rule applies only while the level's mob count is at least / strictly below the bound (see *Counts*) |
| `mindist` / `maxdist` | number | the rule applies only while the block distance from the spawn to the nearest player (within upstream's 100-block lookup radius) is at least / at most it: `distSqr(player.blockPosition()) >= v*v` / `<= v*v`, both bounds inclusive; with no player in range the minimum passes and the maximum fails. `minspawndist`/`maxspawndist` stay inert: no host read at this pin exposes the shared spawn position |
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
neither distance key) make the rule skipped entirely - it
neither adds nor removes its phase - and `/incontrol reload` says so.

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
`numbers: {…}`, the counters); both need permission level 1, as upstream. The
phase and number commands need level 2, as upstream: `/incontrol phases` lists
the active set, `/incontrol setphase <name>` adds one and `/incontrol
clearphase <name>` removes one; `/incontrol numbers` lists the counters and
`/incontrol setnumber <name> <value>` sets one.

## Build and validate

```sh
# the SDK is fetched into .horizon/sdk/ by the first `cargo horizon-mod` command
cargo test                       # the pure rules, 154 tests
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
in The End (one screenshot of the arena is captured for the vision record): a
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
`itemcount` tiers at Looting 0 and III and an `nbt` object on an added drop, and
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
naming a distance key is skipped).
`COUNTERFACTUAL=1` (alias `SELFTEST=1`) runs the same scenario with no deny rule,
so the deny assertion can fail.

It needs `GAME=<launcher-built horizon-client>`; the hosted Tier G run does that
in the author repo and its logs are the evidence in [notes.md](notes.md).

## Layout

```text
horizon-mod.toml   the only manifest: id, version, api = "0.2", side, capability, [native] pins
Cargo.toml         the crate; its only dependency is horizon-mod-api from .horizon/sdk/
src/lib.rs         the one #[mod_api::horizon_mod] impl Hooks (glue)
src/runtime.rs     the pure spawn.json / loot.json / phases.json engines and their 160 tests
tools/e2e.sh       the in-game scenario (fail-capable)
incontrol.hmod     the delivered package
notes.md           upstream evidence, helper → hook table, deviations, gaps, verification
```

## Licence

MIT (the upstream mod is MIT); `LICENSE` and `LICENSE-NOTICE.md` travel inside
the package. Local-only until the campaign maintainer approves publishing.
