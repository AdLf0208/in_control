//! InControl for Horizon — one flat SDK package: the mod's code, no content.
//!
//! Ported from InControl 1.21-10.3.0 (McJtyMods/InControl, MIT); see `notes.md`
//! for the upstream evidence, the helper → hook table, the deviations and the
//! verification. The pure rule engine lives in [`runtime`] and is unit-tested by
//! `cargo test`; this file is the glue — the one `impl Hooks`, the state the
//! rules load into, and the SDK calls that read a level and take a mob back out.
//!
//! Six moments, the same ones the retired bundle injected plus the finalize hook:
//!
//! - `server_about_to_start`: read `config/incontrol/spawn.json` and
//!   `config/incontrol/loot.json`, keeping the rules already in force when a
//!   file cannot be read or parsed.
//! - `level_tick_pre`: every ten ticks, re-evaluate the
//!   `config/incontrol/phases.json` rules against the shared world clock and
//!   add or remove the phases they name (upstream ticks `DataStorage` from the
//!   Overworld's tick).
//! - `entity_join_level`: decide a fresh entity's join against the `onjoin`
//!   rules; a deny cancels the join before the entity ticks (a pre-join veto,
//!   which also hears a mob `/summon`ed with NBT).
//! - `mob_spawn_placement_check`: decide a mob spawn attempt against the
//!   `position` rules first - after vanilla's spawn predicate, before the mob
//!   is created.
//! - `mob_spawn_position_check`: the same `position` rules again where the
//!   game reaches the mob's own position check (only when the placement check
//!   did not refuse); a deny forces the check to fail.
//! - `mob_despawn`: answer the mob's despawn check with the `when: despawn`
//!   rules (deny keeps it, allow discards it).
//! - `finalize_spawn`: edit the made mob's equipment, attribute bases, tags and
//!   custom name through the hook's scoped editor; a deny stops the spawn and
//!   an allow skips the mob's own finalization, keeping the edits.
//! - `loot_drops`: rewrite the rolled drops through the loot rules.
//! - `register_commands` / `run_mod_command`: `/incontrol reload` and
//!   `/incontrol status` at permission level 1, the phase commands
//!   (`/incontrol phases`, `setphase <phase>`, `clearphase <phase>`), the
//!   number commands (`/incontrol numbers`, `setnumber <number> <value>`),
//!   the area readout (`/incontrol area`), the day counter
//!   (`/incontrol days [<number>]`), the mob readout (`/incontrol list`)
//!   and the kill command (`/incontrol kill <type>`) at level 2, with the
//!   0.1.0 readout text unchanged.
//!
//! The rule files are the calling mod's own config folder (`Host::config_files`,
//! which owns `config/<mod id>/`), so no raw filesystem path is read. The port
//! has no logger: diagnostics are the command readout and the skipped-rule
//! counts it reports (recorded in `notes.md`).
//!
//! `#[rustfmt::skip]` on the module is deliberate: `src/runtime.rs` must stay
//! byte-identical to the retired copy, and a few of its lines are wider than
//! rustfmt's default, so formatting it would break the campaign's carry rule for
//! a cosmetic diff (`ports/xnet/notes.md` trap 27 records the same situation).
#[rustfmt::skip]
pub mod runtime;

use std::sync::Mutex;
use std::sync::MutexGuard;

use mod_api::serde_json::Value;
use mod_api::{
    self, ClipBlock, ClipFluid, Command, CommandArgumentValue, Component, Compound,
    ConfigFileError, ConfigFiles, ConfigPath, Despawn, EntityJoinLevelEvent, EquipmentSlot,
    FinalizeSpawnEvent, Flow, Hand, Hooks, Host, Identifier, ItemKey, ItemStack, LevelRef,
    LightLayer, LootDropsEvent, MobDespawnEvent, MobSpawnPlacementCheckEvent,
    MobSpawnPositionCheckEvent, PlayerRef, RandomSource, RegisterCommandsEvent, RunModCommandEvent,
    ServerAboutToStartEvent, ServerHost, SpawnCheck, Tag, Text,
};
use mod_api::{EntityRef, RemovalReason};

use mod_api::LevelTickPreEvent;

use crate::runtime::{
    ArmorItems, AttrChange, BlockFacts, BlockNeeds, BlockReadKey, CountNeeds, Counts, Decision,
    DespawnDecision, Difficulty, EquipSlot, FinalizeDecision, HandItems, Light, Loaded, LootLoaded,
    LootOp, LootQuery, NearbyMob, Rule, Spawn, Weather, When, block_needs, block_tags, count_needs,
    decide_despawn, decide_finalize, decide_join_acted, decide_position, decide_position_acted,
    info_lines, load, load_loot, loot_ops, validate_loot_items,
};
use crate::runtime::{DamageInfo, KillCandidate, KillFilter};

use crate::runtime::{PhaseClock, PhaseLoaded, PhaseQuery, apply_phase_rules, load_phases};

/// The mod's folder under `config/`, as upstream (`RulesManager.readAllRules`).
const RULE_DIR: &str = "incontrol";
/// The spawn rules.
const SPAWN_FILE: &str = "spawn.json";
/// The loot rules.
const LOOT_FILE: &str = "loot.json";
/// The automatic phase rules.
const PHASES_FILE: &str = "phases.json";
/// The named areas a rule's `area` key reads.
const AREAS_FILE: &str = "areas.json";
/// The folder the readout names; the API hands no filesystem path.
const RULE_DIR_DISPLAY: &str = "config/incontrol";
/// The radius upstream's nearest-player lookup uses for player-specific
/// conditions (`Config.perPlayerRadius`, default 100). The port reads no
/// `config/incontrol/config.json`, so the default is fixed here.
const NEAREST_PLAYER_RADIUS: f64 = 100.0;
/// The view-ray length of upstream's `blockoffset` `look` form: `LookAtTools`
/// hardcodes `reach = 5.0` (its server-player reach read is commented out).
const LOOK_REACH: f64 = 5.0;
/// The cave-block tag upstream's `checkCave` scans for
/// (`ModSetup.CAVE_BLOCK`), carried as this port's own data file
/// (`data/incontrol/tags/block/cave_block.json`).
const CAVE_BLOCK_TAG: &str = "incontrol:cave_block";

/// The block and sky light at `pos` in `level`, or `None` where the level
/// cannot answer (an unloaded chunk), which fails every light condition.
///
/// The position is Java's `(int)` cast of the spawn position, as upstream
/// reads it at every moment.
fn light_at(host: &dyn Host, level: LevelRef, pos: [f64; 3]) -> Option<Light> {
    let at = [pos[0] as i32, pos[1] as i32, pos[2] as i32];
    light_at_block(host, level, at)
}

/// The block and sky light at an exact block position (`/incontrol info`
/// reads the player's block position, which is already floored).
fn light_at_block(host: &dyn Host, level: LevelRef, at: [i32; 3]) -> Option<Light> {
    Some(Light {
        block: u8::try_from(level.brightness(host, LightLayer::Block, at)?).ok()?,
        sky: u8::try_from(level.brightness(host, LightLayer::Sky, at)?).ok()?,
    })
}

/// Whether `pos` in `level` can see the sky, or `None` where the level cannot
/// answer (an unloaded chunk), which fails every `seesky` condition.
///
/// Upstream's `addSeeSkyCheck` reads `Level.canSeeSkyFromBelowWater(pos)` with
/// the same invalid-chunk guard as the light checks
/// (`GenericRuleEvaluator.java:486-505`); the pin exposes that read as
/// `LevelRef::can_see_sky_from_below_water`. The position is Java's `(int)`
/// cast, as every other read here.
fn sky_at(host: &dyn Host, level: LevelRef, pos: [f64; 3]) -> Option<bool> {
    let at = [pos[0] as i32, pos[1] as i32, pos[2] as i32];
    level.can_see_sky_from_below_water(host, at)
}

/// Whether `pos` in `level` is a cave, as upstream's `checkCave` decides it,
/// or `None` where the level cannot answer the sky read (an unloaded chunk),
/// which fails every `cave` condition.
///
/// Upstream's `addCaveCheck` (`GenericRuleEvaluator.java:452-459`) guards the
/// chunk and compares `checkCave(world, pos)` with the rule's boolean;
/// `checkCave` (`:461-484`) refuses an open-sky position and scans the six
/// cardinal directions for the `incontrol:cave_block` tag through air, water
/// and lava. `seesky` is the read already taken for the rule's `seesky`
/// condition, so the position is not read twice.
fn cave_at(host: &dyn Host, level: LevelRef, pos: [f64; 3], seesky: Option<bool>) -> Option<bool> {
    let sky = seesky?;
    let at = [pos[0] as i32, pos[1] as i32, pos[2] as i32];
    Some(runtime::check_cave(at, sky, |p| cave_step(host, level, p)))
}

/// One block of a cave ray: the cave tag first, then upstream's air / water /
/// lava pass-through.
fn cave_step(host: &dyn Host, level: LevelRef, at: [i32; 3]) -> runtime::CaveStep {
    let Some(state) = level.block_state(host, at) else {
        // Java reads an unloaded chunk (or a position outside the world) as
        // air, so the ray keeps scanning.
        return runtime::CaveStep::Passable;
    };
    if host.block_in_tag(state.block(), CAVE_BLOCK_TAG) == Some(true) {
        return runtime::CaveStep::Cave;
    }
    let name = host.block_state_string(state).unwrap_or_default();
    let id = name.split_once('[').map_or(name.as_str(), |(id, _)| id);
    runtime::CaveStep::from_block_id(id)
}

/// Whether `pos` in `level` is in a slime chunk, or `None` where the level
/// cannot answer (an unloaded chunk), which fails every `slime` condition.
///
/// Upstream's `addSlimeChunkCheck` (`GenericRuleEvaluator.java:504-510`)
/// compares `TestingTools.isSlimeChunk(new ChunkPos(pos), world)` with the
/// rule's boolean; `isSlimeChunk` is vanilla's
/// `WorldgenRandom.seedSlimeChunk(cp.x, cp.z, seed, 987234911).nextInt(10) == 0`
/// (`TestingTools.java:389-395`). The pin exposes the same read as
/// `ChunkRef::is_slime_chunk`, and the chunk is the block position shifted
/// `>> 4`, as `ChunkPos(BlockPos)` reads it.
fn slime_at(host: &dyn Host, level: LevelRef, pos: [f64; 3]) -> Option<bool> {
    let at = [pos[0] as i32, pos[1] as i32, pos[2] as i32];
    let chunk = host.chunk(level, [at[0] >> 4, at[2] >> 4])?;
    chunk.is_slime_chunk(host)
}

/// The structures reaching `pos` in `level`, as `structure` rules read them,
/// or `None` where the level cannot answer (an unloaded chunk, or a structure
/// reference whose starts it does not hold), which fails every `structure`
/// condition.
///
/// Upstream's `addStructureCheck` (`GenericRuleEvaluator.java:617-632`) asks
/// `StructureCache.isInStructure` for each named structure: a read of the
/// chunk's structure references. The pin exposes the position read instead
/// (`structures_at`: a structure whose start's box or one of whose placed
/// pieces holds the position); `notes.md` records the difference.
fn structures_at(host: &dyn Host, level: LevelRef, pos: [f64; 3]) -> Option<Vec<String>> {
    let at = [pos[0] as i32, pos[1] as i32, pos[2] as i32];
    let mut names = Vec::new();
    for reach in level.structures_at(host, at)? {
        if !names.contains(&reach.structure) {
            names.push(reach.structure);
        }
    }
    Some(names)
}

/// The structure tags the rules of one moment can name, deduplicated: the most
/// the glue resolves in one event (a rule skipped as inert reads nothing).
fn structure_tags_needed(rules: &[Rule], when: When) -> Vec<String> {
    let mut tags = Vec::new();
    for rule in rules {
        if rule.when != when || !rule.unsupported.is_empty() {
            continue;
        }
        for tag in rule.structure_tags.iter().flatten() {
            if !tags.contains(tag) {
                tags.push(tag.clone());
            }
        }
    }
    tags
}

/// The named tags that at least one reaching structure belongs to.
///
/// Upstream's `addStructureTagsCheck` (`GenericRuleEvaluator.java:634-657`)
/// walks the chunk's non-empty structure references and asks each structure's
/// registry holder whether it is in any of the rule's tags. The port reads the
/// reaching ids from the pin (`structures_at`) and resolves each id through the
/// registry: an id or an entry the registry does not know contributes nothing
/// (upstream skips a reference whose resource key is absent). `None` when the
/// position was unread or no tag is named - the rule then never matches.
fn structure_tags_at(
    host: &dyn Host,
    structures: Option<&[String]>,
    tags: &[String],
) -> Option<Vec<String>> {
    if tags.is_empty() {
        return None;
    }
    let reaching = structures?;
    let mut reached = Vec::new();
    for id in reaching {
        let Some(entry) = host.registry_entry("minecraft:worldgen/structure", id) else {
            continue;
        };
        for tag in tags {
            if host.registry_entry_in_tag(&entry, tag) == Some(true) && !reached.contains(tag) {
                reached.push(tag.clone());
            }
        }
    }
    Some(reached)
}

/// The facts a block matcher reads at `at`: the block id, the state's
/// properties, the block's default properties and the named tags it is in.
///
/// An unread position (an unloaded chunk or a y outside the world) stays
/// absent, which matches nothing - upstream's invalid-chunk guard.
fn block_facts(host: &dyn Host, level: LevelRef, at: [i32; 3], tags: &[String]) -> BlockFacts {
    let Some(state) = level.block_state(host, at) else {
        return BlockFacts::default();
    };
    let text = host.block_state_string(state).unwrap_or_default();
    let (id, properties) = split_state(&text);
    let defaults = host
        .block_state_default(state.block())
        .and_then(|default| host.block_state_string(default))
        .map_or_else(Vec::new, |text| split_state(&text).1);
    let in_tags = tags
        .iter()
        .filter(|tag| host.block_in_tag(state.block(), tag.as_str()) == Some(true))
        .map(ToString::to_string)
        .collect();
    BlockFacts {
        present: true,
        id,
        properties,
        defaults,
        in_tags,
    }
}

/// `minecraft:oak_stairs[facing=east,half=bottom]` as its id and property
/// pairs; a state with no properties is its id alone.
fn split_state(text: &str) -> (String, Vec<(String, String)>) {
    let Some((id, rest)) = text.split_once('[') else {
        return (text.to_owned(), Vec::new());
    };
    let body = rest.strip_suffix(']').unwrap_or(rest);
    let properties = body
        .split(',')
        .filter_map(|pair| pair.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    (id.to_owned(), properties)
}

/// The block the nearest player's view ray hits, or the valid block position
/// when the ray misses: upstream's `blockoffset` `look` form.
///
/// `TestingBlockTools.parseOffset`'s `look` branch calls
/// `LookAtTools.getMovingObjectPositionFromPlayer`: a ray from the player's
/// eye along its view vector, [`LOOK_REACH`] blocks long, against collider
/// shapes with no fluids. The pin exposes the same ray as `LevelRef::clip`.
/// The port keeps the author's miss branch (the valid position) where 1.21's
/// always-`BlockHitResult` makes it dead upstream - recorded in `notes.md`.
/// `None` when no player is in range or the level cannot answer; the rule
/// then never matches.
fn look_block(
    host: &dyn Host,
    level: LevelRef,
    pos: [f64; 3],
    valid: [i32; 3],
) -> Option<[i32; 3]> {
    let (player, _) = nearest_player_at(host, level, pos)?;
    let entity = player.entity();
    let eye = entity.eye_position(host)?;
    let view = entity.view_vector(host)?;
    let end = [
        eye[0] + view[0] * LOOK_REACH,
        eye[1] + view[1] * LOOK_REACH,
        eye[2] + view[2] * LOOK_REACH,
    ];
    let hit = level.clip(host, eye, end, ClipBlock::Collider, ClipFluid::None)?;
    Some(if hit.miss { valid } else { hit.block })
}

/// The weather at `level`, or an unknown read where the level cannot answer
/// (which fails every `weather` condition, as upstream's non-`Level` world).
///
/// Upstream's `addWeatherCheck` reads `Level.isRaining` / `Level.isThundering`
/// of the event's world; the pin exposes exactly those two reads on a level
/// handle.
fn weather_at(host: &dyn Host, level: LevelRef) -> Weather {
    Weather {
        raining: level.is_raining(host),
        thundering: level.is_thundering(host),
    }
}

/// The difficulty at `level`, or `None` where the level cannot answer
/// (which fails every `difficulty` condition).
///
/// Upstream's `addDifficultyCheck` reads `Level.getDifficulty` of the event's
/// world; the pin exposes the same read on a level handle.
fn difficulty_at(host: &dyn Host, level: LevelRef) -> Option<Difficulty> {
    level.difficulty(host).and_then(Difficulty::parse)
}

/// The local effective difficulty at `pos`, or `None` where the level cannot
/// answer (which fails every `mindifficulty`/`maxdifficulty` condition).
///
/// Upstream's `addMinAdditionalDifficultyCheck` reads
/// `getCurrentDifficultyAt(pos).getEffectiveDifficulty()`
/// (`GenericRuleEvaluator.java:912-918`); the pin exposes the same value as
/// `Difficulty.effective` on `LevelRef::local_difficulty`.
fn local_difficulty_at(host: &dyn Host, level: LevelRef, pos: [f64; 3]) -> Option<f32> {
    let at = [pos[0] as i32, pos[1] as i32, pos[2] as i32];
    level.local_difficulty(host, at).map(|read| read.effective)
}

/// The level's day time (`Level.getDayTime`, the Overworld clock every level
/// shares), or `None` when the level is not open.
///
/// Upstream's `addTimeCheck`/`addMinTimeCheck`/`addMaxTimeCheck` read
/// `((Level) world).getDayTime()` and compare `time % 24000`
/// (`GenericRuleEvaluator.java:761-798`); the pin exposes the same clock as
/// `LevelRef::day_time`. An unread clock never matches a time condition.
fn day_time_at(host: &dyn Host, level: Option<LevelRef>) -> Option<i64> {
    level.and_then(|level| level.day_time(host))
}

/// The squared distance from a block position to a point, as the nearest-player
/// lookup compares them (`Entity.distanceToSqr` from the query's block ints).
fn squared_distance(at: [i32; 3], position: [f64; 3]) -> f64 {
    let dx = f64::from(at[0]) - position[0];
    let dy = f64::from(at[1]) - position[1];
    let dz = f64::from(at[2]) - position[2];
    dx * dx + dy * dy + dz * dz
}

/// The nearest player's block position within [`NEAREST_PLAYER_RADIUS`], or
/// `None` when no player is in range.
///
/// Upstream's `SpawnRule.getClosestPlayer` is
/// `world.getNearestPlayer(x, y, z, perPlayerRadius, false)` - the closest
/// non-spectator player to the query position, or null past the radius - and
/// `mindist`/`maxdist` then compare `pos.distSqr(player.blockPosition())`.
/// The query position is the spawn's block position (Java's `(int)` cast,
/// as every other read here).
fn nearest_player(host: &dyn Host, level: LevelRef, pos: [f64; 3]) -> Option<[i32; 3]> {
    nearest_player_at(host, level, pos).map(|(_, block)| block)
}

/// The nearest player within [`NEAREST_PLAYER_RADIUS`] and its block position,
/// or `None` when no player is in range (the same lookup as
/// [`nearest_player`], which the player hand conditions share).
fn nearest_player_at(
    host: &dyn Host,
    level: LevelRef,
    pos: [f64; 3],
) -> Option<(PlayerRef, [i32; 3])> {
    let at = [pos[0] as i32, pos[1] as i32, pos[2] as i32];
    let mut best: Option<(PlayerRef, [i32; 3], f64)> = None;
    for player in level.online_players(host)? {
        if player.is_spectator(host).unwrap_or(false) {
            continue;
        }
        let entity = player.entity();
        let Some(position) = entity.position(host) else {
            continue;
        };
        let squared = squared_distance(at, position);
        if squared > NEAREST_PLAYER_RADIUS * NEAREST_PLAYER_RADIUS {
            continue;
        }
        if best.is_none_or(|(_, _, nearest)| squared < nearest) {
            let Some(block) = entity.block_position(host) else {
                continue;
            };
            best = Some((player, block, squared));
        }
    }
    best.map(|(player, block, _)| (player, block))
}

/// The nearest player's hand item ids, written into `main`/`off`; empty hands
/// when no player is in range.
///
/// Upstream's player-specific conditions read `query.getPlayer(event)` - the
/// closest player within `Config.perPlayerRadius` (`SpawnRule.java:229`,
/// default 100) - and compare `LivingEntity.getItemInHand`. The pin exposes the
/// hand as `LivingRef::hand_item(host, hand)` and an item's id as
/// `ItemKey::id(host)`.
fn read_hands(
    host: &dyn Host,
    level: Option<LevelRef>,
    pos: [f64; 3],
    main: &mut Option<String>,
    off: &mut Option<String>,
) {
    let Some(level) = level else {
        return;
    };
    let Some((player, _)) = nearest_player_at(host, level, pos) else {
        return;
    };
    read_player_hands(host, Some(player), main, off);
}

/// One player's hand item ids, written into `main`/`off`; empty hands when the
/// player is absent.
///
/// The spawn path names the nearest player (see [`read_hands`]); the loot path
/// names the killer, because upstream's `LootRule` query answers
/// `ATTACKING_ENTITY` as `getPlayer`. The pin exposes the hand as
/// `LivingRef::hand_item(host, hand)` and an item's id as `ItemKey::id(host)`.
fn read_player_hands(
    host: &dyn Host,
    player: Option<PlayerRef>,
    main: &mut Option<String>,
    off: &mut Option<String>,
) {
    let Some(player) = player else {
        return;
    };
    let Some(living) = host.living(player.entity()) else {
        return;
    };
    *main = living
        .hand_item(host, Hand::Main)
        .map(|stack| stack.item().id(host));
    *off = living
        .hand_item(host, Hand::Off)
        .map(|stack| stack.item().id(host));
}

/// Whether the damage source's direct entity is a projectile.
///
/// The pin's `ServerHost::projectile` answers a `ProjectileRef` for an arrow,
/// a trident, a fireball, a thrown item and the like; `EntityRef` is resolved
/// from the source's `direct` id (0 or a non-projectile for a melee hit).
/// Upstream's `addProjectileCheck` tests the explosion damage type in both
/// branches (a copy-paste defect), which this read corrects.
fn is_projectile(host: &dyn ServerHost, direct: i32) -> bool {
    let Ok(id) = u32::try_from(direct) else {
        return false;
    };
    let Some(entity) = host.entity(id) else {
        return false;
    };
    host.projectile(entity).is_some()
}

/// The nearest player's armor item ids, written into the four buffers; empty
/// slots when no player is in range.
///
/// Upstream's armor conditions read `query.getPlayer(event)` - the closest
/// player within `Config.perPlayerRadius` (the same player the hand
/// conditions read) - and compare `LivingEntity.getItemBySlot(slot)`. The pin
/// exposes each slot as `LivingRef::equipment(host, EquipmentSlot)` and an
/// item's id as `ItemKey::id(host)`.
fn read_armor(
    host: &dyn Host,
    level: Option<LevelRef>,
    pos: [f64; 3],
    head: &mut Option<String>,
    chest: &mut Option<String>,
    legs: &mut Option<String>,
    feet: &mut Option<String>,
) {
    let Some(level) = level else {
        return;
    };
    let Some((player, _)) = nearest_player_at(host, level, pos) else {
        return;
    };
    let Some(living) = host.living(player.entity()) else {
        return;
    };
    *head = living
        .equipment(host, EquipmentSlot::Head)
        .map(|stack| stack.item().id(host));
    *chest = living
        .equipment(host, EquipmentSlot::Chest)
        .map(|stack| stack.item().id(host));
    *legs = living
        .equipment(host, EquipmentSlot::Legs)
        .map(|stack| stack.item().id(host));
    *feet = living
        .equipment(host, EquipmentSlot::Feet)
        .map(|stack| stack.item().id(host));
}

/// `instanceof Enemy` / `instanceof Animal` for one entity type, resolved once
/// per type in this event (the pin answers both per type id).
fn class_flags(
    host: &dyn Host,
    kind: &str,
    classes: &mut Vec<(String, bool, bool)>,
) -> (bool, bool) {
    match classes.iter().find(|(id, _, _)| id == kind) {
        Some((_, enemy, animal)) => (*enemy, *animal),
        None => {
            let enemy = host.entity_type_is_enemy(kind);
            let animal = host.entity_type_is_animal(kind);
            classes.push((kind.to_owned(), enemy, animal));
            (enemy, animal)
        }
    }
}

/// The level's mobs at the event, as a count condition reads them, or `None`
/// when the level's entity list cannot be read.
///
/// Upstream's count cache walks every `Mob` of the level (`RuleCache`); the
/// pin's `LevelRef::all_entities` is that list, so only the mobs are kept
/// (`Host::mob` is `instanceof Mob`) and each kind's `instanceof Enemy` /
/// `instanceof Animal` flags are resolved once per type.
fn nearby_mobs(host: &dyn Host, level: LevelRef) -> Option<Vec<NearbyMob>> {
    let entities = level.all_entities(host)?;
    let mut classes: Vec<(String, bool, bool)> = Vec::new();
    let mut mobs = Vec::new();
    for entity in entities {
        if host.mob(entity).is_none() {
            continue;
        }
        let Some(kind) = entity.kind(host).map(|key| key.id(host)) else {
            continue;
        };
        let (enemy, animal) = class_flags(host, &kind, &mut classes);
        mobs.push(NearbyMob {
            kind,
            enemy,
            animal,
        });
    }
    Some(mobs)
}

/// Every entity of the level as `/incontrol kill` filters it, with its handle,
/// or `None` when the level's entity list cannot be read.
///
/// Upstream's `CmdKillMobs` walks `worldServer.getEntities(ANY_TYPE, …)` -
/// every entity, not only the mobs - so the player is one of them (the filter
/// spares it) and an item entity counts as an entity too. The class flags are
/// resolved once per type, as [`nearby_mobs`] does.
fn kill_candidates(host: &dyn Host, level: LevelRef) -> Option<Vec<(EntityRef, KillCandidate)>> {
    let entities = level.all_entities(host)?;
    let mut classes: Vec<(String, bool, bool)> = Vec::new();
    let mut candidates = Vec::new();
    for entity in entities {
        let Some(kind) = entity.kind(host).map(|key| key.id(host)) else {
            continue;
        };
        let player = kind == "minecraft:player";
        let (enemy, animal) = class_flags(host, &kind, &mut classes);
        candidates.push((
            entity,
            KillCandidate {
                kind,
                player,
                enemy,
                animal,
            },
        ));
    }
    Some(candidates)
}

/// The non-spectator players in the level (`perplayer`'s number).
fn player_count(host: &dyn Host, level: LevelRef) -> Option<i32> {
    let players = level.online_players(host)?;
    let count = players
        .iter()
        .filter(|player| !player.is_spectator(host).unwrap_or(false))
        .count();
    i32::try_from(count).ok()
}

/// The loaded chunks of the level (`perchunk`'s number).
fn chunk_count(host: &dyn Host, level: LevelRef) -> Option<i32> {
    let chunks = level.loaded_chunks(host)?;
    i32::try_from(chunks.len()).ok()
}

/// How many `random` checks the rules of one moment can evaluate: one draw
/// each, the most the engine consumes in one event (a rule skipped as inert
/// draws nothing, so this is an upper bound).
fn random_draws_needed(rules: &[Rule], when: When) -> usize {
    rules
        .iter()
        .filter(|rule| rule.when == when && rule.random.is_some() && rule.unsupported.is_empty())
        .count()
}

/// Draws `count` floats from `random`, in order.
fn draw_floats(random: &mut impl RandomSource, count: usize) -> Vec<f32> {
    (0..count).map(|_| random.next_float()).collect()
}

/// Draws `count` floats from the level's own stream and stores it back: the
/// join hook is the one spawn moment whose host lets a mod write.
///
/// A level that is not open yields no draws, which fails a `random` condition
/// closed.
fn draw_randoms(host: &mut dyn ServerHost, level: Option<LevelRef>, count: usize) -> Vec<f32> {
    let Some(level) = level.filter(|_| count > 0) else {
        return Vec::new();
    };
    level
        .with_random(host, |random| draw_floats(random, count))
        .unwrap_or_default()
}

/// The outcome of one load, for the command feedback.
struct Report {
    /// One line for the caller.
    message: String,
    /// One line per skipped rule, inert condition or unknown item.
    warnings: Vec<String>,
}

/// The rules in force and how the last load went.
#[derive(Default)]
struct Core {
    /// The spawn rules in force; `None` until a file has been read.
    spawn: Option<Loaded>,
    /// The loot rules in force; `None` until a file has been read.
    loot: Option<LootLoaded>,
    /// Whether the loot items have been checked against the item registry,
    /// which is only joined once a world opens (not at `about_to_start`).
    loot_checked: bool,
    /// How many spawn rules the last load skipped or found inert.
    skipped: usize,
    /// How many loot rules or item entries the last load skipped.
    loot_skipped: usize,
    /// The last failure to read or parse a file.
    error: Option<String>,
    /// How many spawn attempts the placement check has denied since the last
    /// reload. The placement check runs before the mob is created and before
    /// the position check, so a deny here means the position check never ran
    /// for that attempt - the readout is what proves which hook answered.
    denied_placement: usize,
    /// How many spawn attempts the position check has denied since the last
    /// reload (reached only when the placement check did not refuse).
    denied_position: usize,
    /// The phase names active now, sorted. A rule that names phases applies
    /// only while all of them are here. Port state like the deny counters, but
    /// it survives a reload: upstream keeps phases in the world's saved data,
    /// and a reload re-reads rules, not phases.
    phases: Vec<String>,
    /// The named counters active now, sorted by name. A rule's `number`
    /// condition reads one (a missing name is 0). Session state that survives
    /// a reload, like the phases; upstream saves it with the world.
    numbers: Vec<(String, i32)>,
    /// The `phases.json` rules in force; `None` until the file has been read.
    phase_rules: Option<PhaseLoaded>,
    /// The day clock and the ten-tick cadence that drives the phase rules
    /// (upstream's `DataStorage` fields, kept across a reload).
    clock: PhaseClock,
    /// The named areas in force (`AreaSystem`'s map). A rule's `area` key
    /// looks its name up here; an unknown name leaves the rule inert. Kept
    /// when `areas.json` cannot be read, like every other rule file.
    areas: Vec<runtime::Area>,
}

/// The mod's session state. One `Mod` lives for the session (the generated
/// `hooks()` boxes one `Default`), and `Hooks` is `Send + Sync`, so the state is
/// a `Mutex` and not a `RefCell`.
#[derive(Default)]
struct Mod {
    core: Mutex<Option<Core>>,
}

/// What the distance conditions of one moment read.
#[derive(Default)]
struct DistanceReads {
    /// The nearest player's block position (`Level.getNearestPlayer` within
    /// upstream's radius), or `None` when no player is in range.
    nearest_player: Option<[i32; 3]>,
    /// The shared world spawn's block position (`LevelData.RespawnData`),
    /// or `None` when the level could not be read.
    shared_spawn: Option<[i32; 3]>,
}

impl Mod {
    fn core(&self) -> MutexGuard<'_, Option<Core>> {
        self.core
            .lock()
            .expect("the incontrol rule-state lock is not held across a panic")
    }

    /// The count conditions of one moment, read once: the level's mobs and,
    /// only when a rule scales by them, the player and chunk numbers.
    ///
    /// `nearby` is the caller's buffer so the gathered list lives as long as
    /// the decision that reads it. A moment without a count rule reads
    /// nothing, and a level that cannot answer leaves the numbers unread,
    /// which fails a `perplayer`/`perchunk` condition closed.
    fn counts_at<'a>(
        &self,
        host: &dyn Host,
        level: Option<LevelRef>,
        nearby: &'a mut Vec<NearbyMob>,
        when: When,
    ) -> Counts<'a> {
        let needs = {
            let guard = self.core();
            guard
                .as_ref()
                .and_then(|core| core.spawn.as_ref())
                .map_or_else(CountNeeds::default, |loaded| {
                    count_needs(&loaded.rules, when)
                })
        };
        let Some(level) = level.filter(|_| needs.mobs || needs.players || needs.chunks) else {
            return Counts::default();
        };
        let mobs: Option<&'a [NearbyMob]> = if needs.mobs {
            match nearby_mobs(host, level) {
                Some(list) => {
                    *nearby = list;
                    Some(nearby.as_slice())
                }
                None => None,
            }
        } else {
            None
        };
        let players = if needs.players {
            player_count(host, level)
        } else {
            None
        };
        let chunks = if needs.chunks {
            chunk_count(host, level)
        } else {
            None
        };
        Counts {
            mobs,
            players,
            chunks,
        }
    }

    /// The distance conditions' reads when a rule of `when` carries one: the
    /// nearest player's block position and/or the shared world spawn.
    ///
    /// Only `mindist`/`maxdist` read the player and only
    /// `minspawndist`/`maxspawndist` read the shared spawn, so a moment
    /// without one reads no level at all - the despawn check runs for every
    /// mob every tick.
    fn distance_at(
        &self,
        host: &dyn Host,
        level: Option<LevelRef>,
        pos: [f64; 3],
        when: When,
    ) -> DistanceReads {
        let (needs_player, needs_spawn) = {
            let guard = self.core();
            guard
                .as_ref()
                .and_then(|core| core.spawn.as_ref())
                .map_or((false, false), |loaded| {
                    loaded
                        .rules
                        .iter()
                        .filter(|rule| rule.when == when && rule.unsupported.is_empty())
                        .fold((false, false), |(player, spawn), rule| {
                            (
                                player || rule.min_dist.is_some() || rule.max_dist.is_some(),
                                spawn
                                    || rule.min_spawn_dist.is_some()
                                    || rule.max_spawn_dist.is_some(),
                            )
                        })
                })
        };
        if !needs_player && !needs_spawn {
            return DistanceReads::default();
        }
        let Some(level) = level else {
            return DistanceReads::default();
        };
        DistanceReads {
            nearest_player: if needs_player {
                nearest_player(host, level, pos)
            } else {
                None
            },
            shared_spawn: if needs_spawn {
                level.respawn_data(host).map(|data| data.pos)
            } else {
                None
            },
        }
    }

    /// Whether any loaded rule at `when` carries the `cave` condition: the
    /// cave scan (up to 300 block reads per event) is only read when one
    /// does. Like [`Mod::distance_at`], a rule this port cannot evaluate is
    /// skipped - it can never match anyway.
    fn wants_cave(&self, when: When) -> bool {
        let guard = self.core();
        guard
            .as_ref()
            .and_then(|core| core.spawn.as_ref())
            .is_some_and(|loaded| {
                loaded.rules.iter().any(|rule| {
                    rule.when == when && rule.unsupported.is_empty() && rule.cave.is_some()
                })
            })
    }

    /// Whether any loaded rule at `when` names a held-item condition: the
    /// nearest player's hands are only read when one does, like
    /// [`Mod::wants_cave`].
    fn wants_hands(&self, when: When) -> bool {
        let guard = self.core();
        guard
            .as_ref()
            .and_then(|core| core.spawn.as_ref())
            .is_some_and(|loaded| {
                loaded.rules.iter().any(|rule| {
                    rule.when == when && rule.unsupported.is_empty() && rule.names_hands()
                })
            })
    }

    /// Whether any loaded rule at `when` names an armor-item condition: the
    /// nearest player's armor slots are only read when one does, like
    /// [`Mod::wants_hands`].
    fn wants_armor(&self, when: When) -> bool {
        let guard = self.core();
        guard
            .as_ref()
            .and_then(|core| core.spawn.as_ref())
            .is_some_and(|loaded| {
                loaded.rules.iter().any(|rule| {
                    rule.when == when && rule.unsupported.is_empty() && rule.names_armor()
                })
            })
    }

    /// Whether any loaded rule at `when` carries a `hostile` or `passive`
    /// condition: the entity type's class flags are only resolved when one
    /// does, like [`Mod::wants_cave`].
    fn wants_classes(&self, when: When) -> bool {
        let guard = self.core();
        guard
            .as_ref()
            .and_then(|core| core.spawn.as_ref())
            .is_some_and(|loaded| {
                loaded.rules.iter().any(|rule| {
                    rule.when == when
                        && rule.unsupported.is_empty()
                        && (rule.hostile.is_some() || rule.passive.is_some())
                })
            })
    }

    /// Whether any loaded rule at `when` carries a `baby` condition: the event
    /// entity's baby state is only read when one does, like
    /// [`Mod::wants_cave`].
    fn wants_baby(&self, when: When) -> bool {
        let guard = self.core();
        guard
            .as_ref()
            .and_then(|core| core.spawn.as_ref())
            .is_some_and(|loaded| {
                loaded.rules.iter().any(|rule| {
                    rule.when == when && rule.unsupported.is_empty() && rule.baby.is_some()
                })
            })
    }

    /// Whether any loaded rule at `when` carries a `time`, `mintime` or
    /// `maxtime` condition: the level clock is only read when one does, like
    /// [`Mod::wants_cave`].
    fn wants_day_time(&self, when: When) -> bool {
        let guard = self.core();
        guard
            .as_ref()
            .and_then(|core| core.spawn.as_ref())
            .is_some_and(|loaded| {
                loaded.rules.iter().any(|rule| {
                    rule.when == when
                        && rule.unsupported.is_empty()
                        && (rule.time.is_some()
                            || rule.min_time.is_some()
                            || rule.max_time.is_some())
                })
            })
    }

    /// The event entity type's `instanceof Enemy`/`instanceof Animal` flags
    /// when a rule of `when` carries `hostile` or `passive`, else
    /// `(None, None)`: an unread class never matches, as at every other unread
    /// condition. Both are type-level reads (`Host::entity_type_is_enemy` /
    /// `is_animal`), resolved once per type in this event.
    fn mob_classes_at(
        &self,
        host: &dyn Host,
        kind: &str,
        when: When,
    ) -> (Option<bool>, Option<bool>) {
        if !self.wants_classes(when) {
            return (None, None);
        }
        let mut classes = Vec::new();
        let (enemy, animal) = class_flags(host, kind, &mut classes);
        (Some(enemy), Some(animal))
    }

    /// Whether any loaded rule at `when` carries a `scoreboardtags_all` or
    /// `scoreboardtags_any` condition: the event entity's tags are only read
    /// when one does, like [`Mod::wants_cave`].
    fn wants_tags(&self, when: When) -> bool {
        let guard = self.core();
        guard
            .as_ref()
            .and_then(|core| core.spawn.as_ref())
            .is_some_and(|loaded| {
                loaded.rules.iter().any(|rule| {
                    rule.when == when
                        && rule.unsupported.is_empty()
                        && (rule.scoreboard_tags_all.is_some()
                            || rule.scoreboard_tags_any.is_some())
                })
            })
    }

    /// Whether any loaded rule at `when` carries the `structure`,
    /// `hasstructure` or `structuretags` condition: the read is only taken
    /// when one does, like [`Mod::wants_cave`].
    fn wants_structures(&self, when: When) -> bool {
        let guard = self.core();
        guard
            .as_ref()
            .and_then(|core| core.spawn.as_ref())
            .is_some_and(|loaded| {
                loaded.rules.iter().any(|rule| {
                    rule.when == when
                        && rule.unsupported.is_empty()
                        && (rule.structures.is_some()
                            || rule.has_structure.is_some()
                            || rule.structure_tags.is_some())
                })
            })
    }

    /// The named tags a reaching structure belongs to for the rules of `when`,
    /// or `None` when no rule names a tag or the position was unread.
    ///
    /// The registry membership is resolved in the glue because the runtime is
    /// pure: [`structure_tags_at`] does the lookups, [`structure_tags_needed`]
    /// names the tags the moment's rules carry.
    fn reached_structure_tags(
        &self,
        host: &dyn Host,
        structures: Option<&[String]>,
        when: When,
    ) -> Option<Vec<String>> {
        let needed = {
            let guard = self.core();
            guard
                .as_ref()
                .and_then(|core| core.spawn.as_ref())
                .map_or_else(Vec::new, |loaded| {
                    structure_tags_needed(&loaded.rules, when)
                })
        };
        structure_tags_at(host, structures, &needed)
    }

    /// The block facts a `block`/`blocktest` rule of `when` reads around the
    /// valid block position, or an empty column when no rule reads one.
    ///
    /// The valid position is the event position's block, one below
    /// (upstream's `getValidBlockPos`: `blockPosition().below()` at the join,
    /// Java's `(int) y - 1` at the other moments). A `block` rule reads its own
    /// key: the valid position shifted by its `blockoffset`, or the nearest
    /// player's view-ray hit for the offset's `look` form; a `blocktest` entry
    /// reads its own `distbelow..distabove` vertical offsets. `column` is the
    /// caller's buffer so the facts live as long as the decision that reads
    /// them; a moment without such a rule reads nothing.
    fn block_column<'a>(
        &self,
        host: &dyn Host,
        level: Option<LevelRef>,
        pos: [f64; 3],
        column: &'a mut Vec<(BlockReadKey, BlockFacts)>,
        when: When,
    ) -> &'a [(BlockReadKey, BlockFacts)] {
        let (needs, tags) = {
            let guard = self.core();
            guard.as_ref().and_then(|core| core.spawn.as_ref()).map_or(
                (BlockNeeds::default(), Vec::new()),
                |loaded| {
                    (
                        block_needs(&loaded.rules, when),
                        block_tags(&loaded.rules, when),
                    )
                },
            )
        };
        if needs.reads.is_empty() && needs.below == 0 && needs.above == 0 {
            return &[];
        }
        let Some(level) = level else {
            return &[];
        };
        let valid = [pos[0] as i32, pos[1] as i32 - 1, pos[2] as i32];
        let mut keys = needs.reads;
        for offset in needs.below..=needs.above {
            if offset != 0 {
                keys.push(BlockReadKey::Offset([0, offset, 0]));
            }
        }
        keys.sort_unstable();
        keys.dedup();
        for key in keys {
            let at = match key {
                BlockReadKey::Offset(offset) => [
                    valid[0] + offset[0],
                    valid[1] + offset[1],
                    valid[2] + offset[2],
                ],
                BlockReadKey::Look(offset) => {
                    let Some(block) = look_block(host, level, pos, valid) else {
                        column.push((key, BlockFacts::default()));
                        continue;
                    };
                    [
                        block[0] + offset[0],
                        block[1] + offset[1],
                        block[2] + offset[2],
                    ]
                }
            };
            column.push((key, block_facts(host, level, at, &tags)));
        }
        column
    }

    /// Reads the rule files and puts them in force.
    ///
    /// A read or parse failure keeps the previous rules of that file and records
    /// the error; the other files still reload. Item ids are checked on the first
    /// drop, when the item registry is joined.
    fn reload(&self, files: &dyn ConfigFiles) -> Report {
        let spawn_outcome = read_rules(files, SPAWN_FILE, |text| {
            load(text).map_err(|error| error.to_string())
        });
        let loot_outcome = read_rules(files, LOOT_FILE, |text| {
            load_loot(text).map_err(|error| error.to_string())
        });
        let phases_outcome = read_rules(files, PHASES_FILE, |text| {
            load_phases(text).map_err(|error| error.to_string())
        });
        let areas_outcome = read_rules(files, AREAS_FILE, |text| {
            runtime::load_areas(text).map_err(|error| error.to_string())
        });

        let mut guard = self.core();
        let core = guard.get_or_insert_with(Core::default);
        let mut errors = Vec::new();
        let mut warnings = Vec::new();
        // The deny counters describe the rule set in force: a reload starts
        // them over.
        core.denied_placement = 0;
        core.denied_position = 0;

        match spawn_outcome {
            Ok(Some(mut loaded)) => {
                core.skipped = loaded.warnings.len();
                for warning in loaded.warnings.drain(..) {
                    warnings.push(format!("spawn.json {warning}"));
                }
                core.spawn = Some(loaded);
            }
            // No file yet: upstream reads none and spawns stay vanilla.
            Ok(None) => {
                core.skipped = 0;
                core.spawn = Some(Loaded {
                    rules: Vec::new(),
                    warnings: Vec::new(),
                });
            }
            Err(reason) => errors.push(reason),
        }
        match loot_outcome {
            Ok(Some(mut loaded)) => {
                core.loot_skipped = loaded.warnings.len();
                for warning in loaded.warnings.drain(..) {
                    warnings.push(format!("loot.json {warning}"));
                }
                core.loot = Some(loaded);
                core.loot_checked = false;
            }
            Ok(None) => {
                core.loot_skipped = 0;
                core.loot = Some(LootLoaded {
                    rules: Vec::new(),
                    warnings: Vec::new(),
                });
                core.loot_checked = true;
            }
            Err(reason) => errors.push(reason),
        }
        match phases_outcome {
            Ok(Some(mut loaded)) => {
                for warning in loaded.warnings.drain(..) {
                    warnings.push(format!("phases.json {warning}"));
                }
                core.phase_rules = Some(loaded);
            }
            Ok(None) => {
                core.phase_rules = Some(PhaseLoaded {
                    rules: Vec::new(),
                    warnings: Vec::new(),
                });
            }
            Err(reason) => errors.push(reason),
        }
        match areas_outcome {
            Ok(Some(mut loaded)) => {
                for warning in loaded.warnings.drain(..) {
                    warnings.push(format!("areas.json {warning}"));
                }
                core.areas = loaded.areas;
            }
            Ok(None) => core.areas = Vec::new(),
            Err(reason) => errors.push(reason),
        }
        // A rule naming an area no loaded area has can never match; upstream
        // reports it when the rule is built. The two files reload
        // independently, so the check runs over what is in force now.
        if let Some(loaded) = core.spawn.as_ref() {
            for rule in &loaded.rules {
                if let Some(name) = &rule.area
                    && !core.areas.iter().any(|area| &area.name == name)
                {
                    warnings.push(format!(
                        "spawn.json rule {}: unknown area '{}'",
                        rule.index, name
                    ));
                }
            }
        }

        let spawn_count = core.spawn.as_ref().map_or(0, |loaded| loaded.rules.len());
        let loot_count = core.loot.as_ref().map_or(0, |loaded| loaded.rules.len());
        let message = if errors.is_empty() {
            format!(
                "Reloaded InControl rules: {spawn_count} spawn rules ({} skipped), {loot_count} loot rules ({} skipped)",
                core.skipped, core.loot_skipped
            )
        } else {
            format!(
                "InControl reload failed: {} (keeping {spawn_count} spawn rules, {loot_count} loot rules)",
                errors.join("; ")
            )
        };
        core.error = (!errors.is_empty()).then(|| errors.join("; "));
        Report { message, warnings }
    }

    /// The level tick: advance the day clock and, every ten ticks, apply the
    /// `phases.json` rules to the active phase set.
    ///
    /// Upstream ticks `DataStorage` from the Overworld's `LevelTickEvent.Pre`;
    /// here the hook rides every level the server actually ticks (a level
    /// nobody is in is not ticked at this pin), because the day clock it
    /// reads is the Overworld clock shared by every level
    /// (`LevelRef::day_time`). The day counter is derived from its day/night
    /// edges exactly as upstream's `tickTime` does, and a matching rule adds
    /// its phase while a non-matching one removes it.
    fn level_tick(&self, host: &mut dyn ServerHost, event: &mut LevelTickPreEvent) {
        let as_host: &dyn Host = host;
        let Some(day_time) = event.level.day_time(as_host) else {
            return;
        };
        let mut guard = self.core();
        let Some(core) = guard.as_mut() else {
            return;
        };
        core.clock.observe(day_time);
        if !core.clock.due() {
            return;
        }
        // Upstream hands `PhaseRule.match` the Overworld; the weather and the
        // difficulty are read there too (the day clock is already the
        // Overworld's, shared by every level). A rule that cannot be read
        // leaves them unknown.
        let overworld = host.level("minecraft:overworld");
        let weather = overworld.map_or_else(Weather::default, |level| weather_at(as_host, level));
        let query = PhaseQuery {
            day_time,
            day_counter: core.clock.day_counter(),
            weather,
            difficulty: overworld.and_then(|level| difficulty_at(as_host, level)),
        };
        let Some(rules) = core.phase_rules.as_ref() else {
            return;
        };
        apply_phase_rules(&rules.rules, &mut core.phases, query);
    }

    /// An entity is joining the level: an `onjoin` deny rule takes the join.
    ///
    /// This is the pre-join veto: the hook is cancellable, so the entity is
    /// taken back out as if never added - zero ticks of life, no death, no
    /// loot - and it hears a `/summon` with NBT, which never reaches the
    /// finalize path. A matching rule's `changenumber` and phase actions run
    /// too (not a deny's: upstream's DENY branch runs none).
    fn on_join(&self, host: &mut dyn ServerHost, event: &mut EntityJoinLevelEvent<'_>) -> Flow {
        let has_join_rule = {
            let guard = self.core();
            guard
                .as_ref()
                .and_then(|core| core.spawn.as_ref())
                .is_some_and(|loaded| loaded.rules.iter().any(|rule| rule.when == When::OnJoin))
        };
        // Every entity joins through this hook: read no light with no rule.
        if !has_join_rule {
            return Flow::Continue;
        }
        let pos = event.pos;
        // The entity is already in a loaded level, so the light probe can read
        // it (upstream's position with Java's `(int)` cast). A read the level
        // cannot answer fails the light conditions, as upstream's invalid
        // chunk does.
        let level = host.level(event.dimension);
        let light = level.and_then(|level| light_at(host, level, pos));
        let seesky = level.and_then(|level| sky_at(host, level, pos));
        let cave = if self.wants_cave(When::OnJoin) {
            level.and_then(|level| cave_at(host, level, pos, seesky))
        } else {
            None
        };
        let slime = level.and_then(|level| slime_at(host, level, pos));
        let structures = if self.wants_structures(When::OnJoin) {
            level.and_then(|level| structures_at(host, level, pos))
        } else {
            None
        };
        let structure_tags = self.reached_structure_tags(host, structures.as_deref(), When::OnJoin);
        let mut nearby = Vec::new();
        let counts = self.counts_at(host, level, &mut nearby, When::OnJoin);
        // Upstream reads the event world's weather; an unread one fails a
        // `weather` condition.
        let weather = level.map_or_else(Weather::default, |level| weather_at(host, level));
        let difficulty = level.and_then(|level| difficulty_at(host, level));
        let local_difficulty = level.and_then(|level| local_difficulty_at(host, level, pos));
        let day_time = if self.wants_day_time(When::OnJoin) {
            day_time_at(host, level)
        } else {
            None
        };
        let random_count = {
            let guard = self.core();
            guard
                .as_ref()
                .and_then(|core| core.spawn.as_ref())
                .map_or(0, |loaded| random_draws_needed(&loaded.rules, When::OnJoin))
        };
        let randoms = draw_randoms(host, level, random_count);
        let distances = self.distance_at(host, level, pos, When::OnJoin);
        let mut block_buffer = Vec::new();
        let blocks = self.block_column(host, level, pos, &mut block_buffer, When::OnJoin);
        let mut hand_main = None;
        let mut hand_off = None;
        let hands = if self.wants_hands(When::OnJoin) {
            read_hands(host, level, pos, &mut hand_main, &mut hand_off);
            Some(HandItems {
                main: hand_main.as_deref(),
                off: hand_off.as_deref(),
            })
        } else {
            None
        };
        let mut armor_head = None;
        let mut armor_chest = None;
        let mut armor_legs = None;
        let mut armor_feet = None;
        let armor = if self.wants_armor(When::OnJoin) {
            read_armor(
                host,
                level,
                pos,
                &mut armor_head,
                &mut armor_chest,
                &mut armor_legs,
                &mut armor_feet,
            );
            Some(ArmorItems {
                head: armor_head.as_deref(),
                chest: armor_chest.as_deref(),
                legs: armor_legs.as_deref(),
                feet: armor_feet.as_deref(),
            })
        } else {
            None
        };
        // Upstream's scoreboard-tag checks read the event entity's own tags,
        // and only for a LivingEntity (`instanceof LivingEntity`, else false):
        // the join hook hears every kind, so a tagged item entity reads none.
        let entity_tags = if self.wants_tags(When::OnJoin) {
            match host.entity(event.entity) {
                Some(entity) if host.living(entity).is_some() => entity.tags(host),
                _ => None,
            }
        } else {
            None
        };
        // The entity has joined, so its baby state is the living read; a
        // non-living join (an item, an orb) has none and matches neither
        // direction, as upstream's `instanceof LivingEntity` answers false.
        let (enemy, animal) = self.mob_classes_at(host, event.kind, When::OnJoin);
        let baby = if self.wants_baby(When::OnJoin) {
            host.entity(event.entity)
                .and_then(|entity| host.living(entity))
                .and_then(|living| living.baby(host))
        } else {
            None
        };
        let decision = {
            let mut guard = self.core();
            let Some(core) = guard.as_mut() else {
                return Flow::Continue;
            };
            let Some(loaded) = core.spawn.as_ref() else {
                return Flow::Continue;
            };
            let acted = decide_join_acted(
                &loaded.rules,
                Spawn {
                    hands,
                    armor,
                    entity_tags: entity_tags.as_deref(),
                    dimension: event.dimension,
                    mob: event.kind,
                    enemy,
                    animal,
                    baby,
                    pos,
                    light,
                    seesky,
                    cave,
                    slime,
                    structures: structures.as_deref(),
                    structure_tags: structure_tags.as_deref(),
                    loaded_from_disk: event.loaded_from_disk,
                    phases: &core.phases,
                    numbers: &core.numbers,
                    weather,
                    difficulty,
                    local_difficulty,
                    day_time,
                    randoms: &randoms,
                    counts,
                    nearest_player: distances.nearest_player,
                    shared_spawn: distances.shared_spawn,
                    block_column: blocks,
                    areas: &core.areas,
                },
            );
            // The actions' map and phase set stay in force for the next event
            // (upstream's saved data); a reload keeps them too.
            core.numbers = acted.numbers;
            core.phases = acted.phases;
            acted.decision
        };
        match decision {
            Decision::Deny { .. } => Flow::Cancel,
            Decision::Allow => Flow::Continue,
        }
    }

    /// A mob spawn attempt's placement check: a `position` deny fails it.
    ///
    /// It runs after vanilla's spawn predicate (`default_result` is its
    /// answer) and before the mob is created, so it is the first of the two
    /// spawn checks. Only a deny acts: `allow`/`default` keep vanilla's
    /// answer, so a rule can never force a spawn the game refused.
    fn placement_check(&self, host: &dyn Host, event: &mut MobSpawnPlacementCheckEvent<'_>) {
        let pos = event.pos;
        let decision = self.decide_spawn_check(
            host,
            event.dimension,
            event.kind,
            [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)],
            event.level,
        );
        if let Decision::Deny { .. } = decision {
            *event.result = SpawnCheck::Fail;
            if let Some(core) = self.core().as_mut() {
                core.denied_placement += 1;
            }
        }
    }

    /// A mob spawn attempt's position check: a `position` deny fails it.
    ///
    /// Upstream's default moment (`MobSpawnEvent.PositionCheck`): natural
    /// spawning, chunk generation, spawners, patrols, sieges and
    /// reinforcements reach it; a `/summon` or a spawn egg does not. It runs
    /// after the placement check above, and only when that one did not
    /// refuse. The host is read-only, so the rule only reads the level and
    /// writes the result. A matching rule's `changenumber` and phase actions
    /// run here, once per attempt (upstream runs them in this same event; the
    /// placement check above runs none).
    fn position_check(&self, host: &dyn Host, event: &mut MobSpawnPositionCheckEvent<'_>) {
        let has_position_rule = {
            let guard = self.core();
            guard
                .as_ref()
                .and_then(|core| core.spawn.as_ref())
                .is_some_and(|loaded| loaded.rules.iter().any(|rule| rule.when == When::Position))
        };
        // The hook runs for every attempt: read no light with no rule.
        if !has_position_rule {
            return;
        }
        // Upstream's position query uses Java's `(int)` cast
        // (`SpawnRule.java:93-95`); a light read the level cannot answer fails
        // a light condition.
        let light = light_at(host, event.level, event.pos);
        let seesky = sky_at(host, event.level, event.pos);
        let cave = if self.wants_cave(When::Position) {
            cave_at(host, event.level, event.pos, seesky)
        } else {
            None
        };
        let slime = slime_at(host, event.level, event.pos);
        let structures = if self.wants_structures(When::Position) {
            structures_at(host, event.level, event.pos)
        } else {
            None
        };
        let structure_tags =
            self.reached_structure_tags(host, structures.as_deref(), When::Position);
        let weather = weather_at(host, event.level);
        let difficulty = difficulty_at(host, event.level);
        let local_difficulty = local_difficulty_at(host, event.level, event.pos);
        let day_time = if self.wants_day_time(When::Position) {
            day_time_at(host, Some(event.level))
        } else {
            None
        };
        let mut nearby = Vec::new();
        let counts = self.counts_at(host, Some(event.level), &mut nearby, When::Position);
        let distances = self.distance_at(host, Some(event.level), event.pos, When::Position);
        let mut block_buffer = Vec::new();
        let blocks = self.block_column(
            host,
            Some(event.level),
            event.pos,
            &mut block_buffer,
            When::Position,
        );
        let mut hand_main = None;
        let mut hand_off = None;
        let hands = if self.wants_hands(When::Position) {
            read_hands(
                host,
                Some(event.level),
                event.pos,
                &mut hand_main,
                &mut hand_off,
            );
            Some(HandItems {
                main: hand_main.as_deref(),
                off: hand_off.as_deref(),
            })
        } else {
            None
        };
        let mut armor_head = None;
        let mut armor_chest = None;
        let mut armor_legs = None;
        let mut armor_feet = None;
        let armor = if self.wants_armor(When::Position) {
            read_armor(
                host,
                Some(event.level),
                event.pos,
                &mut armor_head,
                &mut armor_chest,
                &mut armor_legs,
                &mut armor_feet,
            );
            Some(ArmorItems {
                head: armor_head.as_deref(),
                chest: armor_chest.as_deref(),
                legs: armor_legs.as_deref(),
                feet: armor_feet.as_deref(),
            })
        } else {
            None
        };
        let entity_tags = if self.wants_tags(When::Position) {
            event.mob.tags(host).ok()
        } else {
            None
        };
        // The mob is not in a level yet: the pin lends its baby state through
        // `UnspawnedMobRef::baby`, and an unread answer matches neither
        // direction.
        let (enemy, animal) = self.mob_classes_at(host, event.kind, When::Position);
        let baby = if self.wants_baby(When::Position) {
            event.mob.baby(host).ok()
        } else {
            None
        };
        let mut guard = self.core();
        let Some(core) = guard.as_mut() else {
            return;
        };
        let Some(loaded) = core.spawn.as_ref() else {
            return;
        };
        let acted = decide_position_acted(
            &loaded.rules,
            Spawn {
                hands,
                armor,
                entity_tags: entity_tags.as_deref(),
                dimension: event.dimension,
                mob: event.kind,
                enemy,
                animal,
                baby,
                pos: event.pos,
                light,
                seesky,
                cave,
                slime,
                structures: structures.as_deref(),
                structure_tags: structure_tags.as_deref(),
                loaded_from_disk: false,
                phases: &core.phases,
                numbers: &core.numbers,
                weather,
                difficulty,
                local_difficulty,
                day_time,
                randoms: &[],
                counts,
                nearest_player: distances.nearest_player,
                shared_spawn: distances.shared_spawn,
                block_column: blocks,
                areas: &core.areas,
            },
        );
        core.numbers = acted.numbers;
        core.phases = acted.phases;
        if let Decision::Deny { .. } = acted.decision {
            *event.result = SpawnCheck::Fail;
            core.denied_position += 1;
        }
    }

    /// The placement check's `position` decision.
    ///
    /// `pos` is the attempt's position (the placement check hands a block
    /// position, widened exactly). Light is read only when a position rule
    /// exists, and a read the level cannot answer fails a light condition.
    /// No actions run here: upstream runs a spawn rule's actions at its
    /// PositionCheck, which is the position hook above.
    fn decide_spawn_check(
        &self,
        host: &dyn Host,
        dimension: &str,
        kind: &str,
        pos: [f64; 3],
        level: LevelRef,
    ) -> Decision {
        let has_position_rule = {
            let guard = self.core();
            guard
                .as_ref()
                .and_then(|core| core.spawn.as_ref())
                .is_some_and(|loaded| loaded.rules.iter().any(|rule| rule.when == When::Position))
        };
        // The hook runs for every attempt: read no light with no rule.
        if !has_position_rule {
            return Decision::Allow;
        }
        // Upstream's position query uses Java's `(int)` cast
        // (`SpawnRule.java:93-95`); a light read the level cannot answer fails
        // a light condition.
        let light = light_at(host, level, pos);
        let seesky = sky_at(host, level, pos);
        let cave = if self.wants_cave(When::Position) {
            cave_at(host, level, pos, seesky)
        } else {
            None
        };
        let slime = slime_at(host, level, pos);
        let structures = if self.wants_structures(When::Position) {
            structures_at(host, level, pos)
        } else {
            None
        };
        let structure_tags =
            self.reached_structure_tags(host, structures.as_deref(), When::Position);
        let weather = weather_at(host, level);
        let difficulty = difficulty_at(host, level);
        let local_difficulty = local_difficulty_at(host, level, pos);
        let day_time = if self.wants_day_time(When::Position) {
            day_time_at(host, Some(level))
        } else {
            None
        };
        let mut nearby = Vec::new();
        let counts = self.counts_at(host, Some(level), &mut nearby, When::Position);
        let distances = self.distance_at(host, Some(level), pos, When::Position);
        let mut block_buffer = Vec::new();
        let blocks = self.block_column(host, Some(level), pos, &mut block_buffer, When::Position);
        let mut hand_main = None;
        let mut hand_off = None;
        let hands = if self.wants_hands(When::Position) {
            read_hands(host, Some(level), pos, &mut hand_main, &mut hand_off);
            Some(HandItems {
                main: hand_main.as_deref(),
                off: hand_off.as_deref(),
            })
        } else {
            None
        };
        let mut armor_head = None;
        let mut armor_chest = None;
        let mut armor_legs = None;
        let mut armor_feet = None;
        let armor = if self.wants_armor(When::Position) {
            read_armor(
                host,
                Some(level),
                pos,
                &mut armor_head,
                &mut armor_chest,
                &mut armor_legs,
                &mut armor_feet,
            );
            Some(ArmorItems {
                head: armor_head.as_deref(),
                chest: armor_chest.as_deref(),
                legs: armor_legs.as_deref(),
                feet: armor_feet.as_deref(),
            })
        } else {
            None
        };
        // The placement check runs before the mob exists and lends no mob, so
        // there is no baby read here (upstream's query has no entity at this
        // check either and its `instanceof LivingEntity` answers false); a
        // `baby` rule is answered at the position check, which has one. The
        // class flags still read the attempt's type.
        let (enemy, animal) = self.mob_classes_at(host, kind, When::Position);
        let baby = None;
        let guard = self.core();
        let Some(core) = guard.as_ref() else {
            return Decision::Allow;
        };
        let Some(loaded) = core.spawn.as_ref() else {
            return Decision::Allow;
        };
        decide_position(
            &loaded.rules,
            Spawn {
                hands,
                armor,
                entity_tags: None,
                dimension,
                mob: kind,
                enemy,
                animal,
                baby,
                pos,
                light,
                seesky,
                cave,
                slime,
                structures: structures.as_deref(),
                structure_tags: structure_tags.as_deref(),
                loaded_from_disk: false,
                phases: &core.phases,
                numbers: &core.numbers,
                weather,
                difficulty,
                local_difficulty,
                day_time,
                randoms: &[],
                counts,
                nearest_player: distances.nearest_player,
                shared_spawn: distances.shared_spawn,
                block_column: blocks,
                areas: &core.areas,
            },
        )
    }

    /// A mob is about to run its despawn check: `when: despawn` rules answer.
    ///
    /// The hook is a read-only listener: the port sets the event's result and
    /// the game acts on it (`Allow` discards the mob now, `Deny` keeps it).
    fn despawn_check(&self, host: &dyn Host, event: &mut MobDespawnEvent<'_>) {
        let has_despawn_rule = {
            let guard = self.core();
            guard
                .as_ref()
                .and_then(|core| core.spawn.as_ref())
                .is_some_and(|loaded| loaded.rules.iter().any(|rule| rule.when == When::Despawn))
        };
        // The hook runs for every mob every tick: read no light with no rule.
        if !has_despawn_rule {
            return;
        }
        let pos = event.pos;
        // Upstream's despawn query reads the event position with Java's `(int)`
        // cast; a light read the level cannot answer fails a light condition.
        let level = host.level(event.dimension);
        let light = level.and_then(|level| light_at(host, level, pos));
        let seesky = level.and_then(|level| sky_at(host, level, pos));
        let cave = if self.wants_cave(When::Despawn) {
            level.and_then(|level| cave_at(host, level, pos, seesky))
        } else {
            None
        };
        let slime = level.and_then(|level| slime_at(host, level, pos));
        let structures = if self.wants_structures(When::Despawn) {
            level.and_then(|level| structures_at(host, level, pos))
        } else {
            None
        };
        let structure_tags =
            self.reached_structure_tags(host, structures.as_deref(), When::Despawn);
        let weather = level.map_or_else(Weather::default, |level| weather_at(host, level));
        let difficulty = level.and_then(|level| difficulty_at(host, level));
        let local_difficulty = level.and_then(|level| local_difficulty_at(host, level, pos));
        let day_time = if self.wants_day_time(When::Despawn) {
            day_time_at(host, level)
        } else {
            None
        };
        let mut nearby = Vec::new();
        let counts = self.counts_at(host, level, &mut nearby, When::Despawn);
        let distances = self.distance_at(host, level, pos, When::Despawn);
        let mut block_buffer = Vec::new();
        let blocks = self.block_column(host, level, pos, &mut block_buffer, When::Despawn);
        let mut hand_main = None;
        let mut hand_off = None;
        let hands = if self.wants_hands(When::Despawn) {
            read_hands(host, level, pos, &mut hand_main, &mut hand_off);
            Some(HandItems {
                main: hand_main.as_deref(),
                off: hand_off.as_deref(),
            })
        } else {
            None
        };
        let mut armor_head = None;
        let mut armor_chest = None;
        let mut armor_legs = None;
        let mut armor_feet = None;
        let armor = if self.wants_armor(When::Despawn) {
            read_armor(
                host,
                level,
                pos,
                &mut armor_head,
                &mut armor_chest,
                &mut armor_legs,
                &mut armor_feet,
            );
            Some(ArmorItems {
                head: armor_head.as_deref(),
                chest: armor_chest.as_deref(),
                legs: armor_legs.as_deref(),
                feet: armor_feet.as_deref(),
            })
        } else {
            None
        };
        let entity_tags = if self.wants_tags(When::Despawn) {
            event.mob.entity().tags(host)
        } else {
            None
        };
        // The mob exists: its baby state is the living read, and a stale handle
        // or a non-living answer matches neither direction.
        let (enemy, animal) = self.mob_classes_at(host, event.kind, When::Despawn);
        let baby = if self.wants_baby(When::Despawn) {
            event.mob.living().baby(host)
        } else {
            None
        };
        let decision = {
            let guard = self.core();
            let Some(core) = guard.as_ref() else {
                return;
            };
            let Some(loaded) = core.spawn.as_ref() else {
                return;
            };
            decide_despawn(
                &loaded.rules,
                Spawn {
                    hands,
                    armor,
                    entity_tags: entity_tags.as_deref(),
                    dimension: event.dimension,
                    mob: event.kind,
                    enemy,
                    animal,
                    baby,
                    pos,
                    light,
                    seesky,
                    cave,
                    slime,
                    structures: structures.as_deref(),
                    structure_tags: structure_tags.as_deref(),
                    loaded_from_disk: false,
                    phases: &core.phases,
                    numbers: &core.numbers,
                    weather,
                    difficulty,
                    local_difficulty,
                    day_time,
                    randoms: &[],
                    counts,
                    nearest_player: distances.nearest_player,
                    shared_spawn: distances.shared_spawn,
                    block_column: blocks,
                    areas: &core.areas,
                },
            )
        };
        match decision {
            DespawnDecision::Default => {}
            DespawnDecision::Allow => *event.result = Despawn::Allow,
            DespawnDecision::Deny => *event.result = Despawn::Deny,
        }
    }

    /// A made mob is about to run its own finalization: `when: finalize` rules
    /// change it through the hook's scoped editor.
    ///
    /// The host is the read-only one (the hook runs inside spawning passes that
    /// hold the level shared), so the actions are exactly the edits the pin
    /// lends: equipment, attribute bases, tags and the custom name. A `deny`
    /// result stops the spawn; `allow` applies its edits and skips the mob's
    /// own finalization, which keeps them.
    fn finalize(&self, host: &dyn Host, event: &mut FinalizeSpawnEvent<'_>) -> Flow {
        let has_finalize_rule = {
            let guard = self.core();
            guard
                .as_ref()
                .and_then(|core| core.spawn.as_ref())
                .is_some_and(|loaded| loaded.rules.iter().any(|rule| rule.when == When::Finalize))
        };
        // The hook runs for every made mob: read no light with no rule.
        if !has_finalize_rule {
            return Flow::Continue;
        }
        let pos = event.pos;
        // Upstream's finalize query reads the event position with Java's
        // `(int)` cast; a light read the level cannot answer fails a light
        // condition, as at every other moment.
        let level = host.level(event.dimension);
        let light = level.and_then(|level| light_at(host, level, pos));
        let seesky = level.and_then(|level| sky_at(host, level, pos));
        let cave = if self.wants_cave(When::Finalize) {
            level.and_then(|level| cave_at(host, level, pos, seesky))
        } else {
            None
        };
        let slime = level.and_then(|level| slime_at(host, level, pos));
        let structures = if self.wants_structures(When::Finalize) {
            level.and_then(|level| structures_at(host, level, pos))
        } else {
            None
        };
        let structure_tags =
            self.reached_structure_tags(host, structures.as_deref(), When::Finalize);
        let weather = level.map_or_else(Weather::default, |level| weather_at(host, level));
        let difficulty = level.and_then(|level| difficulty_at(host, level));
        let local_difficulty = level.and_then(|level| local_difficulty_at(host, level, pos));
        let day_time = if self.wants_day_time(When::Finalize) {
            day_time_at(host, level)
        } else {
            None
        };
        let mut nearby = Vec::new();
        let counts = self.counts_at(host, level, &mut nearby, When::Finalize);
        let distances = self.distance_at(host, level, pos, When::Finalize);
        let mut block_buffer = Vec::new();
        let blocks = self.block_column(host, level, pos, &mut block_buffer, When::Finalize);
        let mut hand_main = None;
        let mut hand_off = None;
        let hands = if self.wants_hands(When::Finalize) {
            read_hands(host, level, pos, &mut hand_main, &mut hand_off);
            Some(HandItems {
                main: hand_main.as_deref(),
                off: hand_off.as_deref(),
            })
        } else {
            None
        };
        let mut armor_head = None;
        let mut armor_chest = None;
        let mut armor_legs = None;
        let mut armor_feet = None;
        let armor = if self.wants_armor(When::Finalize) {
            read_armor(
                host,
                level,
                pos,
                &mut armor_head,
                &mut armor_chest,
                &mut armor_legs,
                &mut armor_feet,
            );
            Some(ArmorItems {
                head: armor_head.as_deref(),
                chest: armor_chest.as_deref(),
                legs: armor_legs.as_deref(),
                feet: armor_feet.as_deref(),
            })
        } else {
            None
        };
        let entity_tags = if self.wants_tags(When::Finalize) {
            event.mob.tags(host).ok()
        } else {
            None
        };
        // The made mob is lent before its own finalization: `isBaby` is what it
        // is now (a mob finalization turns into a baby is still an adult here,
        // the pin's documented caveat), and an unread answer matches neither
        // direction.
        let (enemy, animal) = self.mob_classes_at(host, event.kind, When::Finalize);
        let baby = if self.wants_baby(When::Finalize) {
            event.mob.baby(host).ok()
        } else {
            None
        };
        let decision;
        {
            let guard = self.core();
            let Some(core) = guard.as_ref() else {
                return Flow::Continue;
            };
            let Some(loaded) = core.spawn.as_ref() else {
                return Flow::Continue;
            };
            let plan = decide_finalize(
                &loaded.rules,
                Spawn {
                    hands,
                    armor,
                    entity_tags: entity_tags.as_deref(),
                    dimension: event.dimension,
                    mob: event.kind,
                    enemy,
                    animal,
                    baby,
                    pos,
                    light,
                    seesky,
                    cave,
                    slime,
                    structures: structures.as_deref(),
                    structure_tags: structure_tags.as_deref(),
                    loaded_from_disk: false,
                    phases: &core.phases,
                    numbers: &core.numbers,
                    weather,
                    difficulty,
                    local_difficulty,
                    day_time,
                    randoms: &[],
                    counts,
                    nearest_player: distances.nearest_player,
                    shared_spawn: distances.shared_spawn,
                    block_column: blocks,
                    areas: &core.areas,
                },
            );
            decision = plan.decision;
            let mob = event.mob;
            let edits = event.edits;
            for actions in plan.actions {
                for (slot, item) in &actions.equipment {
                    let Some(stack) = item_key(host, item).and_then(|item| ItemStack::new(item, 1))
                    else {
                        continue;
                    };
                    let slot = match slot {
                        EquipSlot::MainHand => EquipmentSlot::MainHand,
                        EquipSlot::Feet => EquipmentSlot::Feet,
                        EquipSlot::Legs => EquipmentSlot::Legs,
                        EquipSlot::Chest => EquipmentSlot::Chest,
                        EquipSlot::Head => EquipmentSlot::Head,
                    };
                    let _ = edits.set_equipment(mob, slot, Some(stack));
                }
                for (attribute, change) in &actions.attributes {
                    let Ok(attribute) = Identifier::parse(attribute) else {
                        continue;
                    };
                    let base = match change {
                        AttrChange::Set(value) => *value,
                        AttrChange::Multiply(_) | AttrChange::Add(_) => {
                            // Multiply and add read the mob's current base first.
                            let Ok(current) = mob.attribute_base(host, &attribute) else {
                                continue;
                            };
                            change.apply(current)
                        }
                    };
                    let _ = edits.set_attribute_base(mob, &attribute, base);
                }
                for tag in &actions.tags {
                    let _ = edits.add_tag(mob, tag);
                }
                if let Some(name) = &actions.custom_name {
                    let _ = edits.set_custom_name(mob, Some(Text::literal(name.clone())));
                }
            }
        }
        match decision {
            FinalizeDecision::Default => Flow::Continue,
            // The edits stay: no finalization follows to overwrite them.
            FinalizeDecision::Allow => Flow::Cancel,
            FinalizeDecision::Deny => {
                event.spawn_cancelled = true;
                Flow::Continue
            }
        }
    }

    /// Drops are being rolled: rewrite them through `loot.json`.
    ///
    /// A block break names its block and a mob death names its type, exactly the
    /// two sources a loot rule can match. A drop set with no loot table (a leashed
    /// mob's lead) is left alone, as upstream's loot modifier only sees tables.
    fn rewrite_drops(&self, host: &mut dyn ServerHost, event: &mut LootDropsEvent<'_>) {
        let context = event.context;
        if context.table.is_empty() {
            return;
        }
        let block = context
            .block
            .and_then(|(_, state)| host.block_state_string(state))
            .map(|state| {
                // `minecraft:stone[property=value]` → `minecraft:stone`.
                state
                    .split_once('[')
                    .map_or(state.clone(), |(id, _)| id.to_owned())
            });
        self.ensure_loot_items(host);
        let looting = context
            .weapon_item(host)
            .and_then(|stack| stack.get(&Looting))
            .unwrap_or(0);
        let level = host.level(context.dimension);
        // The roll origin's block position, as every rule position read here.
        let at = [
            context.origin[0] as i32,
            context.origin[1] as i32,
            context.origin[2] as i32,
        ];
        let ops = {
            let guard = self.core();
            let Some(core) = guard.as_ref() else {
                return;
            };
            let Some(loot) = core.loot.as_ref() else {
                return;
            };
            if loot.rules.is_empty() {
                return;
            }
            // The shared spawn is a level read: pay it only when a rule of
            // this loot file carries a spawn-distance key.
            let needs_spawn = loot
                .rules
                .iter()
                .any(|rule| rule.min_spawn_dist.is_some() || rule.max_spawn_dist.is_some());
            let shared_spawn = if needs_spawn {
                level.and_then(|level| level.respawn_data(host).map(|data| data.pos))
            } else {
                None
            };
            // The light is a level read too: pay it only when a rule of this
            // loot file carries a light condition.
            let needs_light = loot.rules.iter().any(|rule| {
                rule.min_light.is_some()
                    || rule.max_light.is_some()
                    || rule.min_light_sky.is_some()
                    || rule.max_light_sky.is_some()
            });
            let light = if needs_light {
                level.and_then(|level| light_at_block(host, level, at))
            } else {
                None
            };
            // The clock is a level read too: pay it only when a rule of this
            // loot file carries a time condition.
            let needs_time = loot.rules.iter().any(|rule| {
                rule.time.is_some() || rule.min_time.is_some() || rule.max_time.is_some()
            });
            let day_time = if needs_time {
                day_time_at(host, level)
            } else {
                None
            };
            // The difficulty reads are level reads too: pay them only when a
            // rule of this loot file carries a difficulty condition.
            let needs_difficulty = loot.rules.iter().any(|rule| rule.difficulty.is_some());
            let difficulty = if needs_difficulty {
                level.and_then(|level| difficulty_at(host, level))
            } else {
                None
            };
            let needs_local_difficulty = loot
                .rules
                .iter()
                .any(|rule| rule.min_difficulty.is_some() || rule.max_difficulty.is_some());
            let local_difficulty = if needs_local_difficulty {
                level.and_then(|level| local_difficulty_at(host, level, context.origin))
            } else {
                None
            };
            // The killer's hands are a player read too: pay them only when a
            // rule of this loot file carries a held-item condition. Upstream's
            // loot query answers the attacking player
            // (`LootRule.EVENT_QUERY.getPlayer`), so the pin's
            // `context.player` names whose hands are read - not the nearest
            // player the spawn path reads.
            let needs_hands = loot.rules.iter().any(|rule| rule.names_hands());
            let mut hand_main = None;
            let mut hand_off = None;
            let hands = if needs_hands {
                let player = context.player.and_then(|uuid| host.player(uuid));
                read_player_hands(host, player, &mut hand_main, &mut hand_off);
                Some(HandItems {
                    main: hand_main.as_deref(),
                    off: hand_off.as_deref(),
                })
            } else {
                None
            };
            // The death's damage source is a context read too: pay it only
            // when a rule of this loot file carries a damage-source condition.
            // `source` compares the message id (the type's path) and the
            // `projectile` flag asks whether the direct entity is one.
            let needs_damage = loot.rules.iter().any(|rule| rule.names_damage());
            let damage = if needs_damage {
                context.damage_source.map(|source| DamageInfo {
                    damage_type: source.damage_type,
                    projectile: is_projectile(host, source.direct),
                })
            } else {
                None
            };
            // The origin biome is a level read too: pay it only when a rule of
            // this loot file carries a biome condition. `biome` compares the
            // id; `biometags` needs the rule-named tags the biome is in,
            // resolved through the level's tag tables (any-of semantics are
            // the runtime's).
            let needs_biome = loot.rules.iter().any(|rule| rule.names_biome());
            let biome = if needs_biome {
                level.and_then(|level| level.biome_at(host, at))
            } else {
                None
            };
            let needs_biome_tags = loot.rules.iter().any(|rule| rule.names_biome_tags());
            let mut reached_tags: Vec<String> = Vec::new();
            if needs_biome_tags
                && let Some(level) = level
                && let Some(biome) = biome.as_deref()
            {
                let mut named: Vec<&str> = loot
                    .rules
                    .iter()
                    .filter_map(|rule| rule.biome_tags.as_deref())
                    .flatten()
                    .map(String::as_str)
                    .collect();
                named.sort_unstable();
                named.dedup();
                for tag in named {
                    if level.biome_in_tag(host, biome, tag) == Some(true) {
                        reached_tags.push(tag.to_owned());
                    }
                }
            }
            let biome_tags = if needs_biome_tags && biome.is_some() {
                Some(reached_tags.as_slice())
            } else {
                None
            };
            // The reaching structures are a level read too: pay them only when
            // a rule of this loot file carries a structure condition.
            // Upstream asks the chunk's structure references
            // (`StructureCache.isInStructure`/`isInAnyStructure`); the pin
            // answers the position read (`structures_at`), and `notes.md`
            // records the difference.
            let needs_structures = loot.rules.iter().any(|rule| rule.names_structures());
            let structures = if needs_structures {
                level.and_then(|level| structures_at(host, level, context.origin))
            } else {
                None
            };
            // The structure-tag membership is resolved only when a rule of
            // this loot file names a tag: each reaching id is looked up in
            // the structure registry and asked for membership in the
            // rule-named tags (the same [`structure_tags_at`] the spawn path
            // uses). An id or entry the registry cannot answer contributes
            // nothing, as upstream skips a reference whose key is absent.
            let needs_structure_tags = loot.rules.iter().any(|rule| rule.names_structure_tags());
            let structure_tags = if needs_structure_tags {
                let mut named: Vec<String> = loot
                    .rules
                    .iter()
                    .filter_map(|rule| rule.structure_tags.as_deref())
                    .flatten()
                    .cloned()
                    .collect();
                named.sort_unstable();
                named.dedup();
                structure_tags_at(host, structures.as_deref(), &named)
            } else {
                None
            };
            let query = LootQuery {
                mob: context.entity.map(|(_, kind)| kind),
                block: block.as_deref(),
                dimension: context.dimension,
                at,
                shared_spawn,
                light,
                day_time,
                difficulty,
                local_difficulty,
                hands,
                damage,
                biome: biome.as_deref(),
                biome_tags,
                structures: structures.as_deref(),
                structure_tags: structure_tags.as_deref(),
                looting,
                phases: &core.phases,
                numbers: &core.numbers,
            };
            loot_ops(&loot.rules, query, &mut |bound| roll(level, host, bound))
        };
        apply_loot_ops(host, event.drops, ops);
    }

    /// Drops the loot entries naming an item the game does not have.
    ///
    /// The item registry is only joined once a world opens, so this runs on the
    /// first set of drops rather than at load time; it reports once and is then
    /// marked done until the next reload.
    fn ensure_loot_items(&self, host: &mut dyn ServerHost) {
        let keys: &dyn Host = host;
        let mut guard = self.core();
        let Some(core) = guard.as_mut() else {
            return;
        };
        if core.loot_checked {
            return;
        }
        if let Some(loot) = core.loot.as_mut() {
            validate_loot_items(loot, |id| item_key(keys, id).is_some());
        }
        core.loot_skipped = core.loot.as_ref().map_or(0, |loot| loot.warnings.len());
        core.loot_checked = true;
    }

    /// The readout `/incontrol status` prints, one line per entry.
    fn status_lines(&self) -> Vec<String> {
        let guard = self.core();
        let Some(core) = guard.as_ref() else {
            return vec!["InControl is not initialised.".to_owned()];
        };
        let spawn = core.spawn.as_ref().map_or(0, |loaded| loaded.rules.len());
        let loot = core.loot.as_ref().map_or(0, |loaded| loaded.rules.len());
        let mut lines = vec![format!("InControl: {spawn} spawn rules, {loot} loot rules")];
        // Which spawn check answered since the last reload: the placement
        // check runs first, so its count moving means the position check
        // never ran for those attempts.
        lines.push(format!(
            "denied: {} placement, {} position",
            core.denied_placement, core.denied_position
        ));
        // The phase set a rule's `phase` condition reads (upstream's
        // `/incontrol phases` command prints the same set).
        lines.push(format!("phases: {}", phase_words(&core.phases)));
        // The named counters a rule's `number` condition reads.
        lines.push(format!("numbers: {}", numbers_words(&core.numbers)));
        if core.skipped + core.loot_skipped > 0 {
            lines.push(format!(
                "skipped: {} spawn conditions, {} loot entries",
                core.skipped, core.loot_skipped
            ));
        }
        lines.push(format!("rules: {RULE_DIR_DISPLAY}"));
        if let Some(error) = &core.error {
            lines.push(format!("last error: {error}"));
        }
        lines
    }

    /// The active phase names, sorted.
    fn active_phases(&self) -> Vec<String> {
        self.core()
            .as_ref()
            .map_or_else(Vec::new, |core| core.phases.clone())
    }

    /// Adds or removes one phase, keeping the list sorted and unique.
    fn set_phase(&self, name: &str, active: bool) {
        let mut guard = self.core();
        let core = guard.get_or_insert_with(Core::default);
        core.phases.retain(|phase| phase != name);
        if active {
            core.phases.push(name.to_owned());
            core.phases.sort();
        }
    }

    /// The named counters active now, sorted by name.
    fn active_numbers(&self) -> Vec<(String, i32)> {
        self.core()
            .as_ref()
            .map_or_else(Vec::new, |core| core.numbers.clone())
    }

    /// The name of the area holding `at` in `dimension`, if any: the answer
    /// `/incontrol area` prints (upstream's `AreaSystem.isInArea`).
    fn current_area(&self, dimension: &str, at: [i32; 3]) -> Option<String> {
        let guard = self.core();
        let core = guard.as_ref()?;
        runtime::area_at(&core.areas, dimension, at).map(str::to_owned)
    }

    /// Sets one named counter, keeping the list sorted and unique.
    fn set_number(&self, name: &str, value: i32) {
        let mut guard = self.core();
        let core = guard.get_or_insert_with(Core::default);
        core.numbers.retain(|(key, _)| key != name);
        core.numbers.push((name.to_owned(), value));
        core.numbers.sort();
    }

    /// The day counter the day-count conditions read (upstream's
    /// `DataStorage.daycounter`), 0 before the first tick.
    fn day_counter(&self) -> i32 {
        let guard = self.core();
        guard.as_ref().map_or(0, |core| core.clock.day_counter())
    }

    /// Sets the day counter, as upstream's `/incontrol days <number>` does.
    fn set_day_counter(&self, day: i32) {
        let mut guard = self.core();
        guard
            .get_or_insert_with(Core::default)
            .clock
            .set_day_counter(day);
    }
}

/// "a b" for a phase list; "(none)" when empty, so a readout line never ends
/// in a bare colon.
fn phase_words(phases: &[String]) -> String {
    if phases.is_empty() {
        "(none)".to_owned()
    } else {
        phases.join(" ")
    }
}

/// `{wave=2, hp=5}` for the counter map, Java's `Map.toString` shape with the
/// entries sorted by name; `{}` when empty.
fn numbers_words(numbers: &[(String, i32)]) -> String {
    let entries: Vec<String> = numbers
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    format!("{{{}}}", entries.join(", "))
}

#[mod_api::horizon_mod]
impl Hooks for Mod {
    /// Declares `/incontrol reload` and `/incontrol status` at permission level 1
    /// (upstream's reload level, `CmdReload.java:16-40`), `/incontrol info` at
    /// level 0 (`CmdInfo` requires 0), and the phase, number,
    /// area, day and list commands at level 2 (`CmdPhases`/`CmdSetPhase`/`CmdClearPhase`,
    /// `CmdNumbers`/`CmdSetNumber`, `CmdArea`, `CmdDays` and `CmdList` all require level 2).
    fn register_commands(&self, _host: &mut dyn ServerHost, event: &mut RegisterCommandsEvent<'_>) {
        event.commands.push(Command::op("incontrol reload", 1));
        event.commands.push(Command::op("incontrol status", 1));
        event.commands.push(Command::op("incontrol info", 0));
        event.commands.push(Command::op("incontrol phases", 2));
        event
            .commands
            .push(Command::op("incontrol setphase <phase:word>", 2));
        event
            .commands
            .push(Command::op("incontrol clearphase <phase:word>", 2));
        event.commands.push(Command::op("incontrol numbers", 2));
        event.commands.push(Command::op(
            "incontrol setnumber <number:word> <value:integer>",
            2,
        ));
        event.commands.push(Command::op("incontrol area", 2));
        event.commands.push(Command::op("incontrol days", 2));
        event
            .commands
            .push(Command::op("incontrol days <number:integer>", 2));
        event.commands.push(Command::op("incontrol list", 2));
        event
            .commands
            .push(Command::op("incontrol kill <type:text>", 2));
    }

    /// Before the server starts: read the rule files.
    fn server_about_to_start(
        &self,
        host: &mut dyn ServerHost,
        _event: &mut ServerAboutToStartEvent,
    ) {
        let _ = self.reload(host.config_files());
    }

    /// The Overworld ticks: the day clock advances and, every ten ticks, the
    /// `phases.json` rules add or remove the phases they name.
    fn level_tick_pre(&self, host: mod_api::HostSide<'_>, event: &mut LevelTickPreEvent) {
        let mod_api::HostSide::Server(host) = host else {
            return;
        };
        self.level_tick(host, event);
    }

    /// An entity joins `dimension`: the `onjoin` rules decide, and a deny
    /// cancels the join before the entity ticks.
    fn entity_join_level(
        &self,
        host: &mut dyn ServerHost,
        event: &mut EntityJoinLevelEvent<'_>,
    ) -> Flow {
        self.on_join(host, event)
    }

    /// A mob spawn attempt's placement check: the `position` rules answer it
    /// first, before the mob is created.
    fn mob_spawn_placement_check(
        &self,
        host: &dyn Host,
        event: &mut MobSpawnPlacementCheckEvent<'_>,
    ) {
        self.placement_check(host, event);
    }

    /// A mob spawn attempt's position check: the `position` rules answer it.
    fn mob_spawn_position_check(
        &self,
        host: &dyn Host,
        event: &mut MobSpawnPositionCheckEvent<'_>,
    ) {
        self.position_check(host, event);
    }

    /// A mob's despawn check: `when: despawn` rules answer keep or discard.
    fn mob_despawn(&self, host: &dyn Host, event: &mut MobDespawnEvent<'_>) {
        self.despawn_check(host, event);
    }

    /// A made mob is about to be finalized: `when: finalize` rules edit it
    /// (equipment, attribute bases, tags, custom name) and may stop the spawn.
    fn finalize_spawn(&self, host: &dyn Host, event: &mut FinalizeSpawnEvent<'_>) -> Flow {
        self.finalize(host, event)
    }

    /// The drops a mob death or a block break rolled: `loot.json` rewrites them.
    fn loot_drops(&self, host: &mut dyn ServerHost, event: &mut LootDropsEvent<'_>) {
        self.rewrite_drops(host, event);
    }

    /// Runs the two commands; another usage is left to the game.
    fn run_mod_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut RunModCommandEvent<'_>,
    ) -> Flow {
        let literals: Vec<&str> = event.command.literals.iter().map(String::as_str).collect();
        match literals.as_slice() {
            ["incontrol", "reload"] => {
                let report = self.reload(host.config_files());
                feedback(host, report.message);
                for warning in report.warnings.iter().take(5) {
                    feedback(host, warning.clone());
                }
                if report.warnings.len() > 5 {
                    feedback(host, format!("and {} more", report.warnings.len() - 5));
                }
                Flow::Cancel
            }
            ["incontrol", "status"] => {
                for line in self.status_lines() {
                    feedback(host, line);
                }
                Flow::Cancel
            }
            // Upstream's `/incontrol phases` lists the active set
            // (`CmdPhases.java:21-26`); `setphase`/`clearphase` add and remove
            // one name (`CmdSetPhase`/`CmdClearPhase`, both level 2).
            ["incontrol", "phases"] => {
                feedback(
                    host,
                    format!("Current phases: {}", self.active_phases().join(" ")),
                );
                Flow::Cancel
            }
            ["incontrol", "setphase"] => {
                if let Some(name) = argument_word(event) {
                    self.set_phase(name, true);
                }
                Flow::Cancel
            }
            ["incontrol", "clearphase"] => {
                if let Some(name) = argument_word(event) {
                    self.set_phase(name, false);
                }
                Flow::Cancel
            }
            // Upstream's `/incontrol numbers` lists the map
            // (`CmdNumbers.java:21-26`); `setnumber <number> <value>` writes one
            // entry (`CmdSetNumber`), with no feedback of its own.
            ["incontrol", "numbers"] => {
                feedback(
                    host,
                    format!("Current numbers: {}", numbers_words(&self.active_numbers())),
                );
                Flow::Cancel
            }
            ["incontrol", "setnumber"] => {
                let arguments = &event.command.arguments;
                let name = arguments
                    .first()
                    .and_then(|argument| match &argument.value {
                        CommandArgumentValue::String(text) => Some(text.as_str()),
                        _ => None,
                    });
                let value = arguments.get(1).and_then(|argument| match &argument.value {
                    CommandArgumentValue::Integer(value) => Some(*value),
                    _ => None,
                });
                if let (Some(name), Some(value)) = (name, value) {
                    self.set_number(name, value);
                }
                Flow::Cancel
            }
            // Upstream's `/incontrol area` (`CmdArea`, level 2): the player's
            // block position and dimension against the areas.json map, then
            // `Current area: <name>` or `Not in any area`.
            ["incontrol", "area"] => {
                let keys: &dyn Host = host;
                let reply = match event.source {
                    mod_api::CommandSource::Player { player, .. } => {
                        let dimension = player.dimension(keys).map(|id| id.to_string());
                        match (dimension, player.entity().block_position(keys)) {
                            (Some(dimension), Some(at)) => {
                                match self.current_area(&dimension, at) {
                                    Some(name) => format!("Current area: {name}"),
                                    None => "Not in any area".to_owned(),
                                }
                            }
                            _ => "Not in any area".to_owned(),
                        }
                    }
                    // Upstream dereferences a null `getPlayer()` off a player
                    // and crashes; the port answers a refusal instead (a
                    // recorded deviation - the console has no position).
                    _ => "This command can only be run by a player".to_owned(),
                };
                feedback(host, reply);
                Flow::Cancel
            }
            // Upstream's `/incontrol days` (`CmdDays`, level 2): no argument
            // prints `Current day is <n>`; an integer argument sets the counter
            // the `daycount`/`mindaycount`/`maxdaycount` conditions read, with
            // no feedback of its own.
            ["incontrol", "days"] => {
                let number =
                    event
                        .command
                        .arguments
                        .first()
                        .and_then(|argument| match &argument.value {
                            CommandArgumentValue::Integer(value) => Some(*value),
                            _ => None,
                        });
                match number {
                    Some(number) => self.set_day_counter(number),
                    None => feedback(host, format!("Current day is {}", self.day_counter())),
                }
                Flow::Cancel
            }
            // Upstream's `/incontrol list` (`CmdList`, level 2): every Mob of
            // the player's own dimension counted by entity type, one
            // `Mob <id>: <count>` line per type. The Counter iterates a
            // HashMap upstream; the port sorts by id (recorded deviation).
            ["incontrol", "list"] => {
                let keys: &dyn Host = host;
                let rows = match event.source {
                    mod_api::CommandSource::Player { player, .. } => Some(
                        player
                            .level(keys)
                            .and_then(|level| nearby_mobs(keys, level))
                            .map(|mobs| runtime::mob_counts(&mobs))
                            .unwrap_or_default(),
                    ),
                    // Upstream's getPlayerOrException fails the command off a
                    // player; the port answers a refusal (the area command's
                    // deviation).
                    _ => None,
                };
                match rows {
                    Some(rows) => {
                        for (kind, count) in rows {
                            feedback(host, format!("Mob {kind}: {count}"));
                        }
                    }
                    None => {
                        feedback(host, "This command can only be run by a player".to_owned());
                    }
                }
                Flow::Cancel
            }
            // Upstream's `/incontrol kill <type>` (`CmdKillMobs`, level 2):
            // every entity of the player's own dimension the filter takes is
            // removed with `setRemoved(KILLED)` - no death, no loot (the pin's
            // `EntityRef::remove(Killed)` is that call) - and the reply counts
            // them. `all`, `passive`, `hostile` and `entity` are the class
            // filters; any other word is the exact entity type id. The reply
            // counts the removals that succeeded: the pin refuses a player, so
            // `kill minecraft:player` removes nothing where upstream's type
            // compare could name one (recorded deviation).
            ["incontrol", "kill"] => {
                let filter = KillFilter::parse(argument_word(event).unwrap_or(""));
                let reply = match event.source {
                    mod_api::CommandSource::Player { player, .. } => {
                        let gathered = {
                            let keys: &dyn Host = host;
                            player
                                .level(keys)
                                .and_then(|level| kill_candidates(keys, level))
                        };
                        match gathered {
                            Some(candidates) => {
                                let mut removed = 0usize;
                                for (entity, candidate) in candidates {
                                    if filter.matches(&candidate)
                                        && entity.remove(host, RemovalReason::Killed)
                                    {
                                        removed += 1;
                                    }
                                }
                                format!("Removed {removed} entities!")
                            }
                            // A level that cannot be read removes nothing, as
                            // /incontrol list then lists nothing.
                            None => "Removed 0 entities!".to_owned(),
                        }
                    }
                    // Upstream's getPlayerOrException fails the command off a
                    // player; the port answers a refusal (the area command's
                    // deviation).
                    _ => "This command can only be run by a player".to_owned(),
                };
                feedback(host, reply);
                Flow::Cancel
            }
            // Upstream's `/incontrol info` (`CmdInfo`, level 0): the light at
            // the player's block position, the day counter and the day time.
            // The structure-reference counts and the `full` light are blocked
            // at this pin (no chunk-reference count read; no skyDarken probe):
            // recorded in notes.md and omitted, never faked.
            ["incontrol", "info"] => {
                let lines = {
                    let keys: &dyn Host = host;
                    match event.source {
                        mod_api::CommandSource::Player { player, .. } => {
                            match player.level(keys) {
                                Some(level) => {
                                    let light = player
                                        .entity()
                                        .block_position(keys)
                                        .and_then(|at| light_at_block(keys, level, at));
                                    info_lines(light, self.day_counter(), level.day_time(keys))
                                }
                                // A stale handle reads nothing; the day counter
                                // is port state and still answers.
                                None => info_lines(None, self.day_counter(), None),
                            }
                        }
                        // Upstream's getPlayerOrException fails the command off
                        // a player; the port answers a refusal (the area
                        // command's deviation).
                        _ => vec!["This command can only be run by a player".to_owned()],
                    }
                };
                for line in lines {
                    feedback(host, line);
                }
                Flow::Cancel
            }
            _ => Flow::Continue,
        }
    }
}

/// Reads one rule file, if it exists. A read error is the caller's to keep.
fn read_rules<T>(
    files: &dyn ConfigFiles,
    name: &str,
    parse: impl Fn(&str) -> Result<T, String>,
) -> Result<Option<T>, String> {
    let path = ConfigPath::new(&format!("{RULE_DIR}/{name}"))
        .map_err(|error| format!("{RULE_DIR}/{name}: {error}"))?;
    let bytes = match files.read(&path) {
        Ok(bytes) => bytes,
        Err(ConfigFileError::NotFound) => return Ok(None),
        Err(error) => return Err(format!("{RULE_DIR}/{name}: {error}")),
    };
    let text = String::from_utf8_lossy(&bytes);
    parse(&text)
        .map(Some)
        .map_err(|reason| format!("{RULE_DIR}/{name}: {reason}"))
}

/// Applies the engine's operations, in order, to the rolled stacks.
fn apply_loot_ops(host: &mut dyn ServerHost, drops: &mut Vec<ItemStack>, ops: Vec<LootOp>) {
    let keys: &dyn Host = host;
    for op in ops {
        match op {
            LootOp::Clear => drops.clear(),
            LootOp::Remove(ids) => drops.retain(|stack| {
                let held = stack.item().id(keys);
                !ids.contains(&held)
            }),
            LootOp::Add(stacks) => {
                for drop in stacks {
                    let Some(mut stack) = item_key(keys, &drop.item)
                        .and_then(|item| ItemStack::new(item, drop.count))
                    else {
                        continue;
                    };
                    if let Some(nbt) = drop.nbt.as_deref()
                        && let Some(tag) = json_tag(nbt)
                    {
                        let mut patch = Compound::new();
                        patch.insert("minecraft:custom_data".into(), tag);
                        let _ = stack.set_components(patch);
                    }
                    drops.push(stack);
                }
            }
        }
    }
}

/// One chance or count draw from the drop's own level, as 0.1.0 drew from
/// `game.world.random`: a replay of the same world stays deterministic. 0 where
/// the level is not open, which the engine treats as the lowest draw.
fn roll(level: Option<LevelRef>, host: &mut dyn ServerHost, bound: u32) -> u32 {
    let Some(level) = level else {
        return 0;
    };
    let Ok(bound) = i32::try_from(bound) else {
        return 0;
    };
    level
        .with_random(host, |random| random.next_int_bound(bound).unwrap_or(0))
        .and_then(|drawn| u32::try_from(drawn).ok())
        .unwrap_or(0)
}

/// The item a registry id names, or `None` when the game does not have it.
fn item_key(host: &dyn Host, id: &str) -> Option<ItemKey> {
    Identifier::parse(id).ok().and_then(|id| host.item_key(&id))
}

/// A stack's `minecraft:looting` level, read from its `minecraft:enchantments`
/// component (the killer's weapon, as 0.1.0 read the held stack's level).
struct Looting;

impl Component for Looting {
    type Value = u32;

    fn id(&self) -> &str {
        "minecraft:enchantments"
    }

    fn decode(&self, value: &Tag) -> Option<u32> {
        match value.get("minecraft:looting")? {
            Tag::Byte(level) => u32::try_from(*level).ok(),
            Tag::Short(level) => u32::try_from(*level).ok(),
            Tag::Int(level) => u32::try_from(*level).ok(),
            _ => None,
        }
    }

    fn encode(&self, value: u32) -> Tag {
        let mut levels = Compound::new();
        levels.insert(
            "minecraft:looting".into(),
            Tag::Int(i32::try_from(value).unwrap_or(i32::MAX)),
        );
        Tag::Compound(levels)
    }
}

/// A rule's `nbt` object as the tag of an added stack's `minecraft:custom_data`.
///
/// The retired glue handed this to the game's JSON→NBT converter
/// (`horizon_client_core::scoreboard::json_to_tag`); the SDK exports no such
/// function, so the conversion is here, with the same rules: a JSON integer takes
/// the narrowest signed tag, a non-integer is a `Double`, a boolean is a `Byte`,
/// and an object or array nests. `null` is refused (NBT has no null to hold it).
fn json_tag(text: &str) -> Option<Tag> {
    let value: Value = mod_api::serde_json::from_str(text).ok()?;
    tag_of(&value)
}

fn tag_of(value: &Value) -> Option<Tag> {
    match value {
        Value::Null => None,
        Value::Bool(flag) => Some(Tag::Byte(i8::from(*flag))),
        Value::Number(number) => Some(number_tag(number)),
        Value::String(text) => Some(Tag::String(text.as_str().into())),
        Value::Array(items) => items
            .iter()
            .map(tag_of)
            .collect::<Option<Vec<Tag>>>()
            .map(Tag::List),
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| tag_of(value).map(|tag| (key.as_str().into(), tag)))
            .collect::<Option<Compound>>()
            .map(Tag::Compound),
    }
}

fn number_tag(number: &mod_api::serde_json::Number) -> Tag {
    if let Some(value) = number.as_i64() {
        if let Ok(value) = i8::try_from(value) {
            return Tag::Byte(value);
        }
        if let Ok(value) = i16::try_from(value) {
            return Tag::Short(value);
        }
        if let Ok(value) = i32::try_from(value) {
            return Tag::Int(value);
        }
        return Tag::Long(value);
    }
    Tag::Double(number.as_f64().unwrap_or(0.0).to_bits())
}

/// Sends one line to the command's own source (the caller, not a broadcast).
fn feedback(host: &mut dyn ServerHost, line: String) {
    let _ = host.commands().feedback(Text::literal(line));
}

/// The first `<name:word>` argument of a mod command, if it has one.
fn argument_word<'a>(event: &RunModCommandEvent<'a>) -> Option<&'a str> {
    event
        .command
        .arguments
        .first()
        .and_then(|argument| match &argument.value {
            CommandArgumentValue::String(text) => Some(text.as_str()),
            _ => None,
        })
}
