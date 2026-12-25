// InControl's `spawn.json` and `loot.json` rule engines, pure and testable.
//
// The game glue in `support.rs` loads `config/incontrol/spawn.json` and calls
// [`decide`] for every fresh mob, then loads `config/incontrol/loot.json` and
// calls [`loot_ops`] for every set of rolled drops. This module owns the JSON
// parser, the rule models and the match/precedence semantics, so none of it
// needs a world.
//
// Subset of upstream 1.21-10.3.0 (`SpawnRule`/`GenericRuleEvaluator` and
// `LootRule`/`InControlLootModifier`, see `notes.md`): for spawns `when`
// (`position`/`onjoin`/`despawn`/`finalize`), `mob`, `mod`, `dimension`,
// `minheight`, `maxheight`, `minlight`, `maxlight`, `minlight_sky`,
// `maxlight_sky`, `phase`, `number`, `weather`, `mincount`, `maxcount`,
// `mindist`, `maxdist`, `result` and `continue`; for the finalize moment the
// actions the pin's lend can express (equipment, attribute bases, tags, custom
// name); for loot the `mob`/`mod`/`block`/`dimension`/`phase` conditions and the
// brief's `drops`/`add`/`replace`/`remove`/`result`/`continue` actions plus
// upstream's `item`/`removeall` aliases. Every other key makes the rule inert: a
// rule this port cannot evaluate in full never matches, which can only ever
// deny fewer spawns than upstream, never more, and can only ever leave the
// rolled drops alone.

use std::collections::BTreeMap;
use std::fmt;

/// The lifecycle moment a rule is written for.
///
/// `Position` is upstream's default: a spawn attempt's own placement check,
/// answered by [`decide_position`]. `OnJoin` covers every fresh entity,
/// commands and spawn eggs included, answered by [`decide_join`]. `Despawn` is
/// the mob's own despawn check, once per tick. `Finalize` is the last moment
/// before a made mob's own setup runs, where a rule may change its equipment,
/// attributes, tags and name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// A mob spawn attempt (`MobSpawnEvent.PositionCheck`), answered by
    /// [`decide_position`] and never by [`decide_join`].
    Position,
    /// Any fresh entity entering the level (`EntityJoinLevelEvent`), answered
    /// by [`decide_join`] and never by [`decide_position`].
    OnJoin,
    /// A mob's despawn check (`MobDespawnEvent`), answered by
    /// [`decide_despawn`] and never by [`decide_join`] or [`decide_position`].
    Despawn,
    /// A mob's finalization (`FinalizeSpawnEvent`), answered by
    /// [`decide_finalize`] and never by the spawn decisions.
    Finalize,
}

/// What a matching rule asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Keep the game's own decision and stop evaluating later rules.
    Default,
    /// Allow the spawn and stop evaluating later rules.
    Allow,
    /// Cancel the spawn.
    Deny,
}

/// The block and sky light at a spawn position, each 0 to 15.
///
/// The values are raw `LightLayer.BLOCK` and `LightLayer.SKY` readings, as
/// upstream's `minlight`/`maxlight` compare them. `minlight_full` is not
/// modelled: upstream's `getMaxLocalRawBrightness` subtracts the level's
/// `skyDarken`, which this pin exposes no probe for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Light {
    /// Block light (`LightLayer.BLOCK`), 0 to 15.
    pub block: u8,
    /// Sky light (`LightLayer.SKY`), 0 to 15.
    pub sky: u8,
}

/// One block the cave scan meets on its way out from the spawn position.
///
/// Upstream's `checkCave` (`GenericRuleEvaluator.java:461-484`) walks each of
/// the six cardinal directions and stops a ray at the first block that is not
/// air, water or lava, counting it only when that block is in the
/// `incontrol:cave_block` tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaveStep {
    /// The configured cave block (`incontrol:cave_block`): the ray hit.
    Cave,
    /// Air, water or lava: the ray keeps scanning.
    Passable,
    /// Any other block: the ray stops without a hit.
    Blocked,
}

impl CaveStep {
    /// What a block outside the cave tag is, by its registry id: the three air
    /// states, water and lava let the ray continue; anything else stops it
    /// (upstream's `!state.isAir() && !state.is(WATER) && !state.is(LAVA)`).
    #[must_use]
    pub fn from_block_id(id: &str) -> Self {
        match id {
            "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air" | "minecraft:water"
            | "minecraft:lava" => Self::Passable,
            _ => Self::Blocked,
        }
    }
}

/// The six directions a cave scan walks, in upstream's `Direction.values()`
/// order (down, up, north, south, west, east).
const CAVE_DIRECTIONS: [[i32; 3]; 6] = [
    [0, -1, 0],
    [0, 1, 0],
    [0, 0, -1],
    [0, 0, 1],
    [-1, 0, 0],
    [1, 0, 0],
];

/// How far each cave ray scans (upstream's `for (int i = 0; i < 50; i++)`).
const CAVE_SCAN: i32 = 50;

/// Upstream's `checkCave` over a block reader: `false` when the position sees
/// the sky, otherwise `true` when the cave block is reached within 50 blocks
/// on all six cardinal rays, passing only air, water and lava.
///
/// The reader answers one absolute position at a time; an unreadable position
/// is the glue's to classify (Java reads an unloaded chunk as air).
#[must_use]
pub fn check_cave(
    origin: [i32; 3],
    seesky: bool,
    mut step: impl FnMut([i32; 3]) -> CaveStep,
) -> bool {
    if seesky {
        // Upstream: "We can see the sky, so not a cave".
        return false;
    }
    let mut hits = 0;
    for direction in CAVE_DIRECTIONS {
        let mut at = origin;
        for _ in 0..CAVE_SCAN {
            at = [at[0] + direction[0], at[1] + direction[1], at[2] + direction[2]];
            match step(at) {
                CaveStep::Cave => {
                    hits += 1;
                    break;
                }
                CaveStep::Blocked => break,
                CaveStep::Passable => {}
            }
        }
    }
    // Upstream's `cnt >= 6`: with six directions every one must hit.
    hits >= 6
}

/// The block at one position, as a `block`/`blocktest` matcher reads it.
///
/// The glue fills it from the pin's block reads (`LevelRef::block_state`,
/// `Host::block_state_string`, `Host::block_state_default`,
/// `Host::block_in_tag`); an unread position (`present` false) matches
/// nothing, as upstream's invalid-chunk guard does.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BlockFacts {
    /// Whether the level answered at the position.
    pub present: bool,
    /// The block id (`minecraft:oak_stairs`).
    pub id: String,
    /// The state's properties, sorted by name.
    pub properties: Vec<(String, String)>,
    /// The block's default-state properties, sorted by name.
    pub defaults: Vec<(String, String)>,
    /// The block tags it is in, among the tags the moment's rules name.
    pub in_tags: Vec<String>,
}

impl BlockFacts {
    /// Whether the block is one of air's three states (`BlockState.isAir`:
    /// air, cave air and void air).
    #[must_use]
    pub fn is_air(&self) -> bool {
        is_air_id(&self.id)
    }
}

/// The three states `BlockState.isAir` answers true for.
fn is_air_id(id: &str) -> bool {
    matches!(id, "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")
}

/// The `block` condition's optional position offset, upstream's
/// `TestingBlockTools.parseOffset`.
///
/// The offset form shifts the valid block position; the `look` form starts
/// from the block the nearest player's view ray hits instead (falling back to
/// the valid position on a miss). `Rule::block_offset` holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockOffset {
    /// The x offset.
    pub x: i32,
    /// The y offset.
    pub y: i32,
    /// The z offset.
    pub z: i32,
    /// Whether the base position is the nearest player's view-ray hit
    /// (upstream's `look` key) instead of the valid block position.
    pub look: bool,
}

impl BlockOffset {
    /// The x/y/z offset as a triple.
    #[must_use]
    pub fn offset(self) -> [i32; 3] {
        [self.x, self.y, self.z]
    }
}

/// One block position a `block`/`blocktest` condition reads, relative to the
/// valid block position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BlockReadKey {
    /// A fixed offset from the valid block position: the `block` condition
    /// with no `blockoffset` (or its offset form), and each `blocktest` scan
    /// offset.
    Offset([i32; 3]),
    /// The block the nearest player's view ray hits, or the valid position on
    /// a miss, plus the offset: the `blockoffset` `look` form.
    Look([i32; 3]),
}

/// One parsed block description, upstream's `TestingBlockTools.parseBlockJson`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockMatcher {
    /// Any block: the object form names neither a block nor a tag (for
    /// example `{"mod": "minecraft"}`), so the base test is always true.
    Any,
    /// A block id in any state (upstream's `state.getBlock() == block`).
    Block(String),
    /// A block tag (upstream's `state.is(tag)`).
    Tag(String),
    /// A block with named properties, compared as a whole state: upstream
    /// builds `defaultBlockState()` and sets each property on it.
    State {
        /// The normalised block id.
        block: String,
        /// The properties the rule names, in file order.
        properties: Vec<(String, String)>,
    },
}

/// One `block`/`blocktest` entry: a matcher and upstream's optional `mod`
/// namespace filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockEntry {
    /// The block description.
    pub matcher: BlockMatcher,
    /// The block id's namespace must equal this, when named.
    pub mod_filter: Option<String>,
}

impl BlockEntry {
    /// Whether the block `facts` match this entry.
    fn matches(&self, facts: &BlockFacts) -> bool {
        if !facts.present {
            return false;
        }
        let base = match &self.matcher {
            BlockMatcher::Any => true,
            BlockMatcher::Block(id) => facts.id == *id,
            BlockMatcher::Tag(tag) => facts.in_tags.iter().any(|known| known == tag),
            BlockMatcher::State { block, properties } => {
                facts.id == *block && state_matches(facts, properties)
            }
        };
        base && self
            .mod_filter
            .as_ref()
            .is_none_or(|name| namespace(&facts.id) == name.as_str())
    }
}

/// Upstream's whole-state comparison: `defaultBlockState()` with each named
/// property set equals the actual state.
///
/// A named property the block does not have is ignored (upstream's loop runs
/// over the block's own properties); a named value the property cannot take
/// never equals the actual one (upstream leaves the default state unchanged).
fn state_matches(facts: &BlockFacts, properties: &[(String, String)]) -> bool {
    for (name, value) in properties {
        if !facts.defaults.iter().any(|(key, _)| key == name) {
            continue;
        }
        let actual = facts
            .properties
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str());
        if actual != Some(value.as_str()) {
            return false;
        }
    }
    // Every property the rule does not name must hold its default value.
    facts.properties.iter().all(|(name, value)| {
        properties.iter().any(|(named, _)| named == name)
            || facts
                .defaults
                .iter()
                .any(|(key, default)| key == name && default == value)
    })
}

/// One `blocktest` entry: a matcher plus upstream's scan settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockTest {
    /// The matcher and its `mod` filter.
    pub entry: BlockEntry,
    /// How many blocks below the position to scan (`distbelow`, default 1).
    pub dist_below: i32,
    /// How many blocks above the position to scan (`distabove`, default 0).
    pub dist_above: i32,
    /// Stop the scan after a non-air block (`onlyair`).
    pub only_air: bool,
}

/// Upstream's `blocktest` scan of one entry over a column of block facts.
///
/// The scan walks `-distbelow..=distabove` around the valid block position,
/// skipping offset 0 (upstream's `if (y != 0)`), and answers true on the first
/// matcher hit. With `onlyair` a non-air block ends the scan. An offset the
/// column does not hold was outside the world (upstream's build-height guard)
/// and is skipped.
#[must_use]
pub fn check_block_test(test: &BlockTest, column: &[(BlockReadKey, BlockFacts)]) -> bool {
    for offset in -test.dist_below..=test.dist_above {
        if offset == 0 {
            continue;
        }
        let key = BlockReadKey::Offset([0, offset, 0]);
        let Some(facts) = column
            .iter()
            .find(|(known, _)| *known == key)
            .map(|(_, facts)| facts)
        else {
            continue;
        };
        if test.entry.matches(facts) {
            return true;
        }
        if facts.present && test.only_air && !facts.is_air() {
            break;
        }
    }
    false
}

/// What one moment's rules read of blocks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockNeeds {
    /// The `block` conditions' read positions, in rule order, deduplicated.
    pub reads: Vec<BlockReadKey>,
    /// The lowest scanned offset (negative or 0).
    pub below: i32,
    /// The highest scanned offset.
    pub above: i32,
}

/// What the non-inert rules of `when` read of blocks: each `block` rule's
/// position (the valid position, shifted by its `blockoffset`, or the view-ray
/// hit for its `look` form) and the widest scan around it for a `blocktest` one.
#[must_use]
pub fn block_needs(rules: &[Rule], when: When) -> BlockNeeds {
    let mut needs = BlockNeeds::default();
    for rule in rules {
        if rule.when != when || !rule.unsupported.is_empty() {
            continue;
        }
        if !rule.blocks.is_empty() {
            let key = rule.block_key();
            if !needs.reads.contains(&key) {
                needs.reads.push(key);
            }
        }
        for test in &rule.block_tests {
            needs.below = needs.below.min(-test.dist_below);
            needs.above = needs.above.max(test.dist_above);
        }
    }
    needs
}

/// The block tags the non-inert rules of `when` name, sorted and unique.
///
/// A tag matcher needs the block's membership at the read position; the glue
/// reads each of these once per position.
#[must_use]
pub fn block_tags(rules: &[Rule], when: When) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for rule in rules {
        if rule.when != when || !rule.unsupported.is_empty() {
            continue;
        }
        let entries = rule
            .blocks
            .iter()
            .chain(rule.block_tests.iter().map(|test| &test.entry));
        for entry in entries {
            if let BlockMatcher::Tag(tag) = &entry.matcher
                && !tags.contains(tag)
            {
                tags.push(tag.to_string());
            }
        }
    }
    tags.sort();
    tags
}

/// The weather at the queried level, as a `weather` condition reads it.
///
/// Upstream's `addWeatherCheck` reads `Level.isRaining()` for a `rain…`
/// value and `Level.isThundering()` for a `thunder…` one
/// (`GenericRuleEvaluator.java:543-563`). Each flag is `None` when the level
/// could not answer (a stale handle); such a read never matches, the same
/// direction as upstream's non-`Level` world answering false.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Weather {
    /// Whether the level is raining (`Level.isRaining`), or `None` unread.
    pub raining: Option<bool>,
    /// Whether the level is thundering (`Level.isThundering`), or `None` unread.
    pub thundering: Option<bool>,
}

/// One `weather` condition value.
///
/// Upstream matches by prefix on the lowercased text: `rain` and anything
/// starting with it asks for rain, `thunder…` for thunder; any other word is
/// reported as unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeatherKind {
    /// `rain…`: the level must be raining.
    Rain,
    /// `thunder…`: the level must be thundering.
    Thunder,
}

impl WeatherKind {
    /// Upstream's prefix read (`startsWith`, case-insensitive).
    fn parse(text: &str) -> Option<Self> {
        let lower = text.trim().to_ascii_lowercase();
        if lower.starts_with("rain") {
            Some(Self::Rain)
        } else if lower.starts_with("thunder") {
            Some(Self::Thunder)
        } else {
            None
        }
    }

    /// Whether `weather` is what this kind asks for. An unread flag fails.
    fn matches(self, weather: Weather) -> bool {
        match self {
            Self::Rain => weather.raining == Some(true),
            Self::Thunder => weather.thundering == Some(true),
        }
    }
}

/// A `difficulty` condition: the level's difficulty, as `/difficulty` names it.
///
/// Upstream's `addDifficultyCheck` lowercases the value, resolves it with
/// `Difficulty.byName` and compares `Level.getDifficulty` with it
/// (`GenericRuleEvaluator.java:532-541`); the pin exposes the same read as
/// `Host::level_difficulty`. A rule naming a difficulty this port cannot
/// resolve is inert and reported, and an unread level never matches, as at
/// the other conditions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Difficulty {
    /// `peaceful`.
    Peaceful,
    /// `easy`.
    Easy,
    /// `normal`.
    Normal,
    /// `hard`.
    Hard,
}

impl Difficulty {
    /// The four names `Difficulty.byName` knows, case-insensitively.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "peaceful" => Some(Self::Peaceful),
            "easy" => Some(Self::Easy),
            "normal" => Some(Self::Normal),
            "hard" => Some(Self::Hard),
            _ => None,
        }
    }

    /// The name `/difficulty` prints.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Peaceful => "peaceful",
            Self::Easy => "easy",
            Self::Normal => "normal",
            Self::Hard => "hard",
        }
    }

    /// Whether the level's difficulty is this one. An unread level fails.
    fn matches(self, read: Option<Self>) -> bool {
        read == Some(self)
    }
}

/// One mob the level holds, as a `mincount`/`maxcount` condition reads it.
///
/// The glue gathers these from the level's entity list, keeping only the mobs
/// (upstream's count cache walks `Mob` instances), and resolves each kind's
/// class flags: `enemy` is `instanceof Enemy` and `animal` is
/// `instanceof Animal`, the two tests upstream's `hostile`/`passive` counters
/// make (`CountInfo.java:51-56`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NearbyMob {
    /// The canonical entity type id (`minecraft:zombie`).
    pub kind: String,
    /// `instanceof Enemy` for this type.
    pub enemy: bool,
    /// `instanceof Animal` for this type.
    pub animal: bool,
}

/// What a count condition reads from the level at one event.
///
/// Upstream counts a level-wide cache (`RuleCache`); the port counts the
/// level's entity list at the event. `mobs` is `None` when the level could not
/// answer, which fails every count condition closed, as an unread light does.
/// `players` and `chunks` are the two scaling numbers (`perplayer`/`perchunk`);
/// `None` means no rule of the moment asked for them, and a condition that
/// needs one then fails closed too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts<'a> {
    /// The level's mobs at the event, or `None` when it could not be read.
    pub mobs: Option<&'a [NearbyMob]>,
    /// The non-spectator players in the level, when asked.
    pub players: Option<i32>,
    /// The loaded chunks of the level, when asked.
    pub chunks: Option<i32>,
}

/// What one moment's count conditions need the glue to gather.
///
/// A count is only read when a rule of the moment carries one, and the two
/// scaling numbers only when a rule scales by them - the same lazy reads the
/// light and weather conditions make.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CountNeeds {
    /// Some rule counts mobs.
    pub mobs: bool,
    /// Some rule scales by the player count.
    pub players: bool,
    /// Some rule scales by the loaded chunk count.
    pub chunks: bool,
}

/// What one moment's rules need the glue to gather for their count
/// conditions: nothing for a rule of another moment or an inert one.
#[must_use]
pub fn count_needs(rules: &[Rule], when: When) -> CountNeeds {
    let mut needs = CountNeeds::default();
    for rule in rules.iter().filter(|rule| rule.when == when) {
        let one = rule.count_needs();
        needs.mobs |= one.mobs;
        needs.players |= one.players;
        needs.chunks |= one.chunks;
    }
    needs
}

/// The `/incontrol list` rows: one `(entity type id, count)` per mob kind the
/// level holds, sorted by id.
///
/// Upstream's `CmdList` counts every `Mob` of the player's own dimension in a
/// `Counter` and prints `Mob <id>: <count>` per type. Its `Counter` iterates a
/// `HashMap`, so the line order is arbitrary; the port sorts by id so the
/// readout is deterministic (a recorded deviation).
#[must_use]
pub fn mob_counts(mobs: &[NearbyMob]) -> Vec<(String, usize)> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for mob in mobs {
        *counts.entry(mob.kind.as_str()).or_insert(0) += 1;
    }
    counts
        .into_iter()
        .map(|(kind, count)| (kind.to_owned(), count))
        .collect()
}

/// The lines `/incontrol info` prints, from the reads this port can make.
///
/// Upstream's `CmdInfo` prints the player's chunk structure references, then
/// `Light: <block>, sky: <sky>, full: <full>` (`getBrightness` for the two
/// light layers and `getMaxLocalRawBrightness` for `full`), the day counter
/// and `Current time is <t> (daytime: <t % 24000>)`. The structure-reference
/// counts and the `full` light are blocked at this pin (no chunk-reference
/// count read; no `skyDarken` probe), so the light line carries the two
/// readable layers and the structure lines are omitted - recorded in
/// notes.md, never faked. `time` is the level's day time (the Overworld clock,
/// shared by every level); the daytime is Java's remainder, which Rust's `%`
/// matches for every sign.
#[must_use]
pub fn info_lines(light: Option<Light>, day: i32, time: Option<i64>) -> Vec<String> {
    let light_line = match light {
        Some(light) => format!("Light: {}, sky: {}", light.block, light.sky),
        None => "Light: unread, sky: unread".to_owned(),
    };
    let time_line = match time {
        Some(time) => format!("Current time is {time} (daytime: {})", time % 24000),
        None => "Current time is unread".to_owned(),
    };
    vec![light_line, format!("Current day is {day}"), time_line]
}

/// One entity of the level as `/incontrol kill` filters it.
///
/// Upstream's `CmdKillMobs` walks every entity (`getEntities(ANY_TYPE, …)`) and
/// tests Java classes: `Player`, `Animal`, `Enemy`. The glue fills one of these
/// for every entity the level lists, resolving the type's class flags once per
/// type (`Host::entity_type_is_enemy`/`is_animal`) and the player by its type
/// id, exactly as `FakeHost::entity_kind` names a player `minecraft:player`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KillCandidate {
    /// The canonical entity type id (`minecraft:zombie`).
    pub kind: String,
    /// `instanceof Player`.
    pub player: bool,
    /// `instanceof Enemy` for this type.
    pub enemy: bool,
    /// `instanceof Animal` for this type.
    pub animal: bool,
}

/// The `<type>` argument of `/incontrol kill`, upstream's five filters.
///
/// `CmdKillMobs.java:run` reads the word once: `all`, `passive`, `hostile` and
/// `entity` are the four named filters and any other word is compared with
/// `equals` against the entity type's full registry id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KillFilter {
    /// Everything but a player.
    All,
    /// An `Animal` that is not an `Enemy`.
    Passive,
    /// An `Enemy`.
    Hostile,
    /// The non-animals that are not a player.
    Entity,
    /// Exactly this entity type id.
    Type(String),
}

impl KillFilter {
    /// The filter a `<type>` word names: one of the four names, else a type id.
    #[must_use]
    pub fn parse(word: &str) -> Self {
        match word {
            "all" => Self::All,
            "passive" => Self::Passive,
            "hostile" => Self::Hostile,
            "entity" => Self::Entity,
            other => Self::Type(other.to_owned()),
        }
    }

    /// Whether upstream's filter takes this entity.
    ///
    /// The four named filters are its class tests in order; the type filter is
    /// its `type.equals(id)`, so the full id is required and a bare name never
    /// matches.
    #[must_use]
    pub fn matches(&self, candidate: &KillCandidate) -> bool {
        match self {
            Self::All => !candidate.player,
            Self::Passive => candidate.animal && !candidate.enemy,
            Self::Hostile => candidate.enemy,
            Self::Entity => !candidate.animal && !candidate.player,
            Self::Type(kind) => &candidate.kind == kind,
        }
    }
}

/// One `mincount`/`maxcount` condition (upstream's `CountInfo`).
///
/// The value is a number (an amount), a string `"<amount>,<mob>"` or an object
/// (`{"amount": 2, "mob": [...], "mod": "...", "perplayer": true,
/// "perchunk": true, "hostile": true, "passive": true, "all": true}`),
/// exactly upstream's three forms (`CountInfo.parseCountInfo`). The minimum
/// matches at or above its bound (`count >= amount`) and the maximum below it
/// (`count < amount`), upstream's two comparisons.
#[derive(Debug, Clone, PartialEq)]
pub struct CountSpec {
    /// The bound before `perplayer`/`perchunk` scaling.
    pub amount: i32,
    /// Entity ids to count, any of them; empty counts the event mob's own type.
    pub mobs: Vec<String>,
    /// A namespace to count instead of types (`mod`).
    pub mod_name: Option<String>,
    /// Scale the bound by the number of players (`perplayer`).
    pub per_player: bool,
    /// Scale the bound by the loaded chunks over 289 (`perchunk`).
    pub per_chunk: bool,
    /// Count `instanceof Enemy` mobs (`hostile`).
    pub hostile: bool,
    /// Count `instanceof Animal` mobs (`passive`).
    pub passive: bool,
    /// Count every mob (`all`).
    pub all: bool,
}

impl CountSpec {
    /// The bound after scaling, or `None` when a needed number was not read.
    ///
    /// Upstream's `getAmountAdjuster`: `perchunk` multiplies by the loaded
    /// chunks and divides by vanilla's 289, `perplayer` multiplies by the
    /// players. The arithmetic wraps as Java's `int` does.
    fn bound(&self, counts: Counts<'_>) -> Option<i32> {
        if self.per_chunk {
            return counts.chunks.map(|chunks| self.amount.wrapping_mul(chunks) / 289);
        }
        if self.per_player {
            return counts.players.map(|players| self.amount.wrapping_mul(players));
        }
        Some(self.amount)
    }

    /// How many of the level's mobs this condition counts, or `None` when the
    /// level's mob list was not read.
    ///
    /// Upstream's `CountInfo.getCounter`: a `mod` counts every mob of the
    /// namespace (narrowed by `hostile`/`passive`/`all` when one is set), a
    /// class counter counts that class, and otherwise the named types (or the
    /// event mob's type) are counted.
    fn counted(&self, counts: Counts<'_>, event_mob: &str) -> Option<i32> {
        let mobs = counts.mobs?;
        let event_mob = normalize_id(event_mob);
        let class: Option<fn(&NearbyMob) -> bool> = if self.hostile {
            Some(|mob: &NearbyMob| mob.enemy)
        } else if self.passive {
            Some(|mob: &NearbyMob| mob.animal)
        } else if self.all {
            Some(|_mob: &NearbyMob| true)
        } else {
            None
        };
        let total = mobs
            .iter()
            .filter(|mob| {
                if let Some(name) = &self.mod_name {
                    namespace(&mob.kind) == name && class.is_none_or(|wanted| wanted(mob))
                } else if let Some(wanted) = class {
                    wanted(mob)
                } else if self.mobs.is_empty() {
                    mob.kind == event_mob
                } else {
                    self.mobs.contains(&mob.kind)
                }
            })
            .count();
        Some(i32::try_from(total).unwrap_or(i32::MAX))
    }

    /// Upstream's `addMinCountCheck` comparison: `count >= amount`.
    fn matches_min(&self, counts: Counts<'_>, event_mob: &str) -> bool {
        let (Some(bound), Some(count)) = (self.bound(counts), self.counted(counts, event_mob))
        else {
            return false;
        };
        count >= bound
    }

    /// Upstream's `addMaxCountCheck` comparison: `count < amount` (strict).
    fn matches_max(&self, counts: Counts<'_>, event_mob: &str) -> bool {
        let (Some(bound), Some(count)) = (self.bound(counts), self.counted(counts, event_mob))
        else {
            return false;
        };
        count < bound
    }
}

/// One `mincount`/`maxcount` value, in upstream's three forms.
///
/// A number is an amount, a string is `"<amount>,<mob>"` and an object carries
/// `amount` plus the optional selectors (`CountInfo.parseCountInfo`). The
/// combinations upstream's `CountInfo.validate` refuses are errors here too,
/// so the rule is skipped with a warning rather than silently losing its
/// count (which upstream's dropped check would turn into "matches
/// everything").
fn parse_count_spec(value: Json) -> Result<CountSpec, String> {
    let mut spec = CountSpec {
        amount: 0,
        mobs: Vec::new(),
        mod_name: None,
        per_player: false,
        per_chunk: false,
        hostile: false,
        passive: false,
        all: false,
    };
    match value {
        Json::Number(number) => spec.amount = number as i32,
        Json::String(text) => {
            let mut parts = text.split(',');
            let amount = parts.next().unwrap_or("").trim();
            spec.amount = amount
                .parse::<i32>()
                .map_err(|_| format!("bad amount `{amount}`"))?;
            if let Some(mob) = parts.next() {
                spec.mobs.push(normalize_id(mob));
            }
        }
        Json::Object(fields) => {
            let mut amount = None;
            for (field, value) in fields {
                match field.as_str() {
                    "amount" => {
                        let Json::Number(number) = value else {
                            return Err("`amount` must be a number".to_owned());
                        };
                        amount = Some(number as i32);
                    }
                    "mob" => {
                        spec.mobs = string_list("mob", value)?
                            .iter()
                            .map(|id| normalize_id(id))
                            .collect();
                    }
                    "mod" => {
                        let Json::String(name) = value else {
                            return Err("`mod` must be a string".to_owned());
                        };
                        spec.mod_name = Some(name.trim().to_ascii_lowercase());
                    }
                    "perplayer" | "perchunk" | "hostile" | "passive" | "all" => {
                        let Json::Bool(flag) = value else {
                            return Err(format!("`{field}` must be true or false"));
                        };
                        match field.as_str() {
                            "perplayer" => spec.per_player = flag,
                            "perchunk" => spec.per_chunk = flag,
                            "hostile" => spec.hostile = flag,
                            "passive" => spec.passive = flag,
                            _ => spec.all = flag,
                        }
                    }
                    _ => {}
                }
            }
            spec.amount = amount.ok_or("needs an `amount` field")?;
        }
        _ => return Err("must be a number, a string or an object".to_owned()),
    }
    // Upstream's CountInfo.validate: the combinations it refuses.
    if spec.per_player && spec.per_chunk {
        return Err("`perplayer` and `perchunk` cannot be combined".to_owned());
    }
    if spec.mod_name.is_some() && !spec.mobs.is_empty() {
        return Err("`mod` cannot be combined with `mob`".to_owned());
    }
    if u8::from(spec.passive) + u8::from(spec.hostile) + u8::from(spec.all) > 1 {
        return Err("use only one of `all`, `passive` and `hostile`".to_owned());
    }
    if (spec.passive || spec.hostile || spec.all) && !spec.mobs.is_empty() {
        return Err("`all`/`passive`/`hostile` cannot be combined with `mob`".to_owned());
    }
    Ok(spec)
}

/// A `number` condition: a named counter compared against an expression.
///
/// Upstream keeps the counters in the world's saved data
/// (`DataStorage.numbers`, a `Map<String, Integer>`); a name that was never
/// set reads 0 (`getNumber` is `getOrDefault(name, 0)`). The expression is
/// [`parse_expression`]'s, upstream's `Tools.parseExpression`.
#[derive(Debug, Clone, PartialEq)]
pub struct NumberCheck {
    /// The counter's name, as `/incontrol setnumber` writes it.
    pub name: String,
    /// The comparison the counter's value must pass.
    pub expression: NumberExpr,
}

/// One parsed `Tools.parseExpression` comparison.
///
/// The first nine variants are upstream's function grammar; the last six are
/// the comparison operators this port adds as a documented extension (a slice
/// brief writes `">=2"`, which upstream does not know).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberExpr {
    /// `greater(x)` / `gt(x)`.
    Greater(i32),
    /// `greaterOrEqual(x)` / `ge(x)`.
    GreaterOrEqual(i32),
    /// `smaller(x)` / `lt(x)`.
    Smaller(i32),
    /// `smallerOrEqual(x)` / `le(x)`.
    SmallerOrEqual(i32),
    /// `equal(x)` / `eq(x)`.
    Equal(i32),
    /// `notEqual(x)` / `ne(x)`.
    NotEqual(i32),
    /// `range(min,max)`, inclusive.
    Range(i32, i32),
    /// `outsideRange(min,max)`: below `min` or above `max`.
    OutsideRange(i32, i32),
    /// `repeat(cycle,min,max)`: the value modulo `cycle` is within the range.
    Repeat {
        /// The modulo.
        cycle: i32,
        /// The lowest matching remainder.
        min: i32,
        /// The highest matching remainder.
        max: i32,
    },
    /// `>x` (the extension): above `x`.
    Above(i32),
    /// `>=x` (the extension): at least `x`.
    AtLeast(i32),
    /// `<x` (the extension): below `x`.
    Below(i32),
    /// `<=x` (the extension): at most `x`.
    AtMost(i32),
    /// `==x` (the extension): exactly `x`.
    Exactly(i32),
    /// `!=x` (the extension): anything but `x`.
    Not(i32),
}

impl NumberExpr {
    /// Whether `value` passes this comparison, as upstream's predicate does.
    #[must_use]
    pub fn matches(self, value: i32) -> bool {
        match self {
            Self::Greater(bound) | Self::Above(bound) => value > bound,
            Self::GreaterOrEqual(bound) | Self::AtLeast(bound) => value >= bound,
            Self::Smaller(bound) | Self::Below(bound) => value < bound,
            Self::SmallerOrEqual(bound) | Self::AtMost(bound) => value <= bound,
            Self::Equal(bound) | Self::Exactly(bound) => value == bound,
            Self::NotEqual(bound) | Self::Not(bound) => value != bound,
            Self::Range(min, max) => value >= min && value <= max,
            Self::OutsideRange(min, max) => value < min || value > max,
            // Upstream throws on a zero cycle (a Java division); the port fails
            // the condition instead of crashing the server.
            Self::Repeat { cycle, min, max } => {
                cycle != 0 && (min..=max).contains(&(value % cycle))
            }
        }
    }
}

/// One `changenumber` action: a named counter updated by an expression.
///
/// Upstream's `RuleBase.addChangeNumberAction` parses `"<name>=<expr>"` and
/// `NumberAction.parseActions` reads the expression as `[<operator><number>]+`
/// (`*30+2` means multiply by 30, then add 2; `60-1` sets 60, then subtracts
/// 1). The action runs when a matching rule's actions run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberAction {
    /// The counter's name, as `/incontrol setnumber` writes it.
    pub name: String,
    /// The operations, in order.
    pub ops: Vec<NumberOp>,
}

/// One operation of a [`NumberAction`], with its operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberOp {
    /// A leading digit: set the value.
    Set(i32),
    /// `+`: add.
    Add(i32),
    /// `-`: subtract.
    Subtract(i32),
    /// `*`: multiply.
    Multiply(i32),
    /// `/`: divide (Java's truncating integer division).
    Divide(i32),
    /// `%`: remainder.
    Modulo(i32),
}

impl NumberAction {
    /// The value this action writes, from the counter's current value.
    ///
    /// The arithmetic wraps like Java's `int`; a division or remainder by zero
    /// keeps the value, where upstream throws inside its event handler (a
    /// recorded deviation, so a bad action cannot crash the server).
    #[must_use]
    pub fn apply(&self, value: i32) -> i32 {
        let mut value = value;
        for op in &self.ops {
            value = match *op {
                NumberOp::Set(number) => number,
                NumberOp::Add(number) => value.wrapping_add(number),
                NumberOp::Subtract(number) => value.wrapping_sub(number),
                NumberOp::Multiply(number) => value.wrapping_mul(number),
                NumberOp::Divide(number) if number != 0 => value.wrapping_div(number),
                NumberOp::Modulo(number) if number != 0 => value.wrapping_rem(number),
                NumberOp::Divide(_) | NumberOp::Modulo(_) => value,
            };
        }
        value
    }

    /// Runs this action on its named counter of `numbers`, which stays sorted
    /// by name. A counter that was never set starts at 0, as upstream's
    /// `DataStorage.getNumber` (`getOrDefault(name, 0)`) answers.
    pub fn run(&self, numbers: &mut Vec<(String, i32)>) {
        let value = self.apply(counter(numbers, &self.name));
        match numbers.binary_search_by(|(key, _)| key.as_str().cmp(&self.name)) {
            Ok(index) => numbers[index].1 = value,
            Err(index) => numbers.insert(index, (self.name.clone(), value)),
        }
    }
}

/// Parses one `changenumber` value, upstream's `"<name>=<expr>"`.
///
/// The upstream split is `StringUtils.split(s, '=')`: every `=` separates, and
/// empty parts are dropped, so the first part is the name and the second the
/// expression (anything after it is ignored). The port also accepts the space
/// spelling `"<name> <expr>"` (the slice sketch writes `"wave +1"`), which
/// upstream does not know.
///
/// # Errors
///
/// Returns the reason when the name or the expression is missing, or the
/// expression names no operator.
pub fn parse_number_action(input: &str) -> Result<NumberAction, String> {
    let (name, expression) = if input.contains('=') {
        let mut parts = input.split('=').filter(|part| !part.is_empty());
        let name = parts.next().map(str::trim).unwrap_or_default();
        let expression = parts
            .next()
            .ok_or_else(|| format!("`{input}`: needs a <name>=<expression>"))?;
        (name, expression)
    } else {
        let (name, expression) = input
            .trim()
            .split_once(char::is_whitespace)
            .ok_or_else(|| format!("`{input}`: needs a <name>=<expression>"))?;
        (name, expression)
    };
    if name.is_empty() {
        return Err(format!("`{input}`: the counter needs a name"));
    }
    Ok(NumberAction {
        name: name.to_owned(),
        ops: parse_number_ops(expression)?,
    })
}

/// Parses `[<operator><number>]+`, upstream's `NumberAction.parseActions`.
///
/// The operators are `+ - * / %`; a digit starts a **set** and is itself the
/// first digit of the operand. Spaces between tokens are skipped; an operator
/// with no digits after it is an error (upstream logs and drops the action).
fn parse_number_ops(expression: &str) -> Result<Vec<NumberOp>, String> {
    let mut ops = Vec::new();
    let mut rest = expression;
    loop {
        rest = rest.trim_start_matches(' ');
        let Some(first) = rest.chars().next() else {
            return Ok(ops);
        };
        let (make, after): (fn(i32) -> NumberOp, &str) = match first {
            '+' => (NumberOp::Add, &rest[1..]),
            '-' => (NumberOp::Subtract, &rest[1..]),
            '*' => (NumberOp::Multiply, &rest[1..]),
            '/' => (NumberOp::Divide, &rest[1..]),
            '%' => (NumberOp::Modulo, &rest[1..]),
            digit if digit.is_ascii_digit() => (NumberOp::Set, rest),
            other => return Err(format!("`{other}` is not an operator")),
        };
        let digits = after.len() - after.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if digits == 0 {
            return Err(format!("the operator `{first}` needs a number after it"));
        }
        let number = after[..digits]
            .parse::<i32>()
            .map_err(|_| format!("`{}` is not a whole number", &after[..digits]))?;
        ops.push(make(number));
        rest = &after[digits..];
    }
}

/// One phase action: `setphase`, `clearphase` or `togglephase`.
///
/// Upstream's `RuleBase.addActions` consumes the three keys and registers a
/// closure that writes the world's phase set (`DataStorage.setPhase` /
/// `togglePhase`): `setphase` adds a name, `clearphase` removes it and
/// `togglephase` flips it. The action runs when a matching rule's actions run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseAction {
    /// The phase name, as `/incontrol setphase` writes it.
    pub name: String,
    /// What the action does to the name.
    pub mode: PhaseMode,
}

/// What a [`PhaseAction`] does to its phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhaseMode {
    /// `setphase`: add the name.
    Set,
    /// `clearphase`: remove the name.
    Clear,
    /// `togglephase`: remove it if present, add it otherwise.
    Toggle,
}

impl PhaseAction {
    /// Runs this action on `phases`, which stays sorted by name.
    pub fn run(&self, phases: &mut Vec<String>) {
        let present = phases.iter().any(|phase| phase == &self.name);
        let active = match self.mode {
            PhaseMode::Set => true,
            PhaseMode::Clear => false,
            PhaseMode::Toggle => !present,
        };
        phases.retain(|phase| phase != &self.name);
        if active {
            phases.push(self.name.clone());
            phases.sort();
        }
    }
}

/// One player-slot item condition, upstream's `addHeldItemCheck` /
/// `addOffHandItemCheck` / `addBothHandsItemCheck` / `addArmorCheck`: the
/// nearest player's slot item must be one of these ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotRule {
    /// Item ids that match, any of them (normalised).
    pub items: Vec<String>,
    /// Upstream's `lacking` flag (`lackhelditem`/`lackoffhanditem`/
    /// `lackhelmet` and their family): the condition passes when the slot
    /// matches none of the items.
    pub lacking: bool,
}

impl SlotRule {
    /// Whether `id` is one of the condition's items.
    fn matches(&self, id: &str) -> bool {
        self.items.iter().any(|item| item == id)
    }
}

/// The nearest player's hand item ids, as the glue resolved them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HandItems<'a> {
    /// The main hand's item id, or `None` when the hand is empty.
    pub main: Option<&'a str>,
    /// The off hand's item id, or `None` when the hand is empty.
    pub off: Option<&'a str>,
}

/// The nearest player's armor item ids, as the glue resolved them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ArmorItems<'a> {
    /// The helmet slot's item id, or `None` when the slot is empty.
    pub head: Option<&'a str>,
    /// The chestplate slot's item id, or `None` when the slot is empty.
    pub chest: Option<&'a str>,
    /// The leggings slot's item id, or `None` when the slot is empty.
    pub legs: Option<&'a str>,
    /// The boots slot's item id, or `None` when the slot is empty.
    pub feet: Option<&'a str>,
}

/// One parsed `spawn.json` entry.
///
/// A rule with a non-empty [`Rule::unsupported`] list never matches: the port
/// cannot honour a condition it cannot read.
#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    /// Position in the file, for `/incontrol reload` reports.
    pub index: usize,
    /// The lifecycle moment this rule belongs to.
    pub when: When,
    /// Entity ids or tags that match, any of them.
    pub mobs: Option<Vec<String>>,
    /// Entity-id namespaces that match, any of them.
    pub mods: Option<Vec<String>>,
    /// The `hostile` condition, if the rule carries one: the event entity must
    /// be an `Enemy` (`true`) or must not be one (`false`), upstream's
    /// `addHostileCheck` (`instanceof Enemy`).
    pub hostile: Option<bool>,
    /// The `passive` condition, if the rule carries one: the event entity must
    /// be an `Animal` that is not an `Enemy` (`true`), or must not be one
    /// (`false`), upstream's `addPassiveCheck`
    /// (`instanceof Animal && !instanceof Enemy`).
    pub passive: Option<bool>,
    /// The `baby` condition, if the rule carries one: the event entity must be
    /// a baby living entity (`true`) or an adult (`false`), upstream's
    /// `addBabyCheck` (`instanceof LivingEntity && isBaby() == baby`); a
    /// non-living or unread entity matches neither direction.
    pub baby: Option<bool>,
    /// Dimension ids that match, any of them.
    pub dimensions: Option<Vec<String>>,
    /// Phase names this rule needs active, all of them; empty means every
    /// phase. Upstream filters its rule lists by the world's active phases
    /// (`DataStorage.getPhases`), so a rule whose phases are not all active
    /// does not exist for that moment.
    pub phases: Vec<String>,
    /// The `number` condition, if the rule carries one: the named counter must
    /// pass the expression (a name that was never set reads 0).
    pub number: Option<NumberCheck>,
    /// The `weather` condition, if the rule carries one: the moment's level
    /// must be raining (`rain…`) or thundering (`thunder…`).
    pub weather: Option<WeatherKind>,
    /// The `difficulty` condition, if the rule carries one: the moment's
    /// level must have exactly that difficulty.
    pub difficulty: Option<Difficulty>,
    /// The `mindifficulty` condition, if the rule carries one: the local
    /// effective difficulty at the position must be at least this.
    pub min_difficulty: Option<f32>,
    /// The `maxdifficulty` condition, if the rule carries one: the local
    /// effective difficulty at the position must be at most this.
    pub max_difficulty: Option<f32>,
    /// The `time` condition, if the rule carries one: an expression over the
    /// time of day (`dayTime % 24000`), upstream's `addTimeCheck` with the
    /// same `Tools.parseExpression` grammar as [`Rule::number`].
    pub time: Option<NumberExpr>,
    /// The `mintime` condition: lowest matching time of day, inclusive
    /// (upstream's `(dayTime % 24000) >= mintime`).
    pub min_time: Option<i32>,
    /// The `maxtime` condition: highest matching time of day, inclusive
    /// (upstream's `(dayTime % 24000) <= maxtime`).
    pub max_time: Option<i32>,
    /// The `mincount` condition, if the rule carries one: the level must hold
    /// at least the bound's mobs (`count >= amount`).
    pub min_count: Option<CountSpec>,
    /// The `maxcount` condition, if the rule carries one: the level must hold
    /// fewer than the bound's mobs (`count < amount`, strict).
    pub max_count: Option<CountSpec>,
    /// The `random` condition, if the rule carries one: it passes when the
    /// level's next draw is below this bound (upstream's `addRandomCheck` is
    /// `rnd.nextFloat() < r`). A bound of 0 never passes and a bound of 1
    /// always does, the draw being in `[0, 1)`.
    pub random: Option<f32>,
    /// The `mindist` condition, if the rule carries one: the squared block
    /// distance to the nearest player must be at least the bound squared
    /// (upstream's `addMinDistCheck`); with no player it passes.
    pub min_dist: Option<f32>,
    /// The `maxdist` condition, if the rule carries one: the squared block
    /// distance to the nearest player must be at most the bound squared
    /// (upstream's `addMaxDistCheck`); with no player it fails.
    pub max_dist: Option<f32>,
    /// The `minspawndist` condition, if the rule carries one: the squared
    /// block distance from the spawn to the shared world spawn must be at
    /// least the bound squared (upstream's `addMinSpawnDistCheck`). An
    /// unread shared spawn never matches.
    pub min_spawn_dist: Option<f32>,
    /// The `maxspawndist` condition, if the rule carries one: the squared
    /// block distance from the spawn to the shared world spawn must be at
    /// most the bound squared (upstream's `addMaxSpawnDistCheck`). An
    /// unread shared spawn never matches.
    pub max_spawn_dist: Option<f32>,
    /// The main-hand item checks: `helditem`, upstream's alias
    /// `playerhelditem`, and `lackhelditem` (each a [`SlotRule`]; every one
    /// must pass, as upstream adds one check per key).
    pub main_hand: Vec<SlotRule>,
    /// The off-hand checks: `offhanditem` and `lackoffhanditem`.
    pub off_hand: Vec<SlotRule>,
    /// The `bothhandsitem` checks: either hand must match.
    pub both_hands: Vec<SlotRule>,
    /// The helmet checks: `helmet` and `lackhelmet` (each a [`SlotRule`];
    /// every one must pass, as upstream adds one `addArmorCheck` per key).
    pub helmet: Vec<SlotRule>,
    /// The chestplate checks: `chestplate` and `lackchestplate`.
    pub chestplate: Vec<SlotRule>,
    /// The leggings checks: `leggings` and `lackleggings`.
    pub leggings: Vec<SlotRule>,
    /// The boots checks: `boots` and `lackboots`.
    pub boots: Vec<SlotRule>,
    /// The `scoreboardtags_all` condition's tag names, if the rule carries
    /// one: the event entity must carry every one of them (upstream's
    /// `addAllScoreboardTagsCheck`, `living.getTags().containsAll(tags)`; a
    /// non-living entity answers false).
    pub scoreboard_tags_all: Option<Vec<String>>,
    /// The `scoreboardtags_any` condition's tag names, if the rule carries
    /// one: the event entity must carry at least one of them (upstream's
    /// `addAnyScoreboardTagsCheck`, `anyMatch`; a non-living entity answers
    /// false).
    pub scoreboard_tags_any: Option<Vec<String>>,
    /// Lowest matching block y, inclusive.
    pub min_height: Option<i32>,
    /// Highest matching block y, inclusive.
    pub max_height: Option<i32>,
    /// Lowest matching block light, inclusive.
    pub min_light: Option<i32>,
    /// Highest matching block light, inclusive.
    pub max_light: Option<i32>,
    /// Lowest matching sky light, inclusive.
    pub min_light_sky: Option<i32>,
    /// Highest matching sky light, inclusive.
    pub max_light_sky: Option<i32>,
    /// The `seesky` condition, if the rule carries one: the position must see
    /// the sky (`true`) or must not (`false`), upstream's `addSeeSkyCheck`.
    pub seesky: Option<bool>,
    /// The `cave` condition, if the rule carries one: the position must be a
    /// cave (`true`) or must not (`false`), upstream's `addCaveCheck`.
    pub cave: Option<bool>,
    /// The `slime` condition, if the rule carries one: the position's chunk
    /// must be a slime chunk (`true`) or must not be (`false`), upstream's
    /// `addSlimeChunkCheck` (`TestingTools.isSlimeChunk`).
    pub slime: Option<bool>,
    /// The `structure` condition's names, if the rule carries one: the
    /// position must reach any one of them (upstream's `addStructureCheck`,
    /// `StructureCache.isInStructure`). Empty is never present - the list
    /// matches nothing - because upstream's empty set has no entry to reach.
    pub structures: Option<Vec<String>>,
    /// The `hasstructure` condition, if the rule carries one: the position must
    /// reach any structure (`true`) or none (`false`), upstream's
    /// `addHasStructureCheck` (`StructureCache.isInAnyStructure == c`). It
    /// reads the same reaching list as [`Rule::structures`]; an unread
    /// position never matches either direction.
    pub has_structure: Option<bool>,
    /// The `structuretags` condition's tag names, if the rule carries one: the
    /// position must reach a structure that belongs to any one of them
    /// (upstream's `addStructureTagsCheck`, a structure-tag membership over
    /// the same chunk references as [`Rule::structures`]). Any-of, not
    /// all-of, and an empty list matches nothing, as upstream's empty set.
    pub structure_tags: Option<Vec<String>>,
    /// The `area` condition, if the rule carries one: the name of an area in
    /// `areas.json` that must hold the event's dimension and position
    /// (upstream's `addAreaCheck`). A name no loaded area has leaves the rule
    /// inert; upstream would drop the check and then match everything.
    pub area: Option<String>,
    /// The `block` condition's entries, upstream's `addBlocksCheck`: any one
    /// matching the block below the position satisfies it. Empty when absent.
    pub blocks: Vec<BlockEntry>,
    /// The `blocktest` entries, upstream's `addBlockTestCheck`: any one whose
    /// scan finds a match satisfies it. Empty when absent.
    pub block_tests: Vec<BlockTest>,
    /// The `block` condition's optional position offset, upstream's
    /// `TestingBlockTools.parseOffset` (read inside `addBlocksCheck`, so only a
    /// `block` condition reads it): the offset form shifts the valid block
    /// position, the `look` form starts from the nearest player's view-ray hit.
    pub block_offset: Option<BlockOffset>,
    /// The action to take.
    pub outcome: Outcome,
    /// Upstream's `continue`: keep evaluating after this match.
    pub again: bool,
    /// The finalize actions this rule carries (equipment, attributes, tags,
    /// name); only applied at the finalize moment.
    pub finalize: FinalizeActions,
    /// The `changenumber` actions this rule runs when it matches (upstream's
    /// `RuleBase.addChangeNumberAction`); only run at the join and position
    /// moments, where this port evaluates actions.
    pub changes: Vec<NumberAction>,
    /// The `setphase`/`clearphase`/`togglephase` actions this rule runs when it
    /// matches (upstream's `RuleBase.addSetPhaseAction` and friends); only run
    /// at the join and position moments, like [`Rule::changes`].
    pub phase_changes: Vec<PhaseAction>,
    /// Keys and values this port cannot evaluate; they make the rule inert.
    pub unsupported: Vec<String>,
}

/// The rules of one successfully parsed file.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    /// Parsed rules in file order.
    pub rules: Vec<Rule>,
    /// One line per skipped rule or inert condition, for the reload report.
    pub warnings: Vec<String>,
}

/// A JSON or rule-model error, with the place it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadError {
    /// 1-based line.
    pub line: usize,
    /// 1-based byte column.
    pub column: usize,
    /// What was wrong.
    message: String,
}

impl fmt::Display for LoadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "line {} column {}: {}",
            self.line, self.column, self.message
        )
    }
}

impl std::error::Error for LoadError {}

/// A minimal JSON value: enough for `spawn.json`, no dependency.
#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

/// The keys a rule cannot honour. A rule with any is inert.
trait Inert {
    fn unsupported_keys(&self) -> &[String];
}

impl Inert for Rule {
    fn unsupported_keys(&self) -> &[String] {
        &self.unsupported
    }
}

impl Inert for LootRule {
    fn unsupported_keys(&self) -> &[String] {
        &self.unsupported
    }
}

/// Parses one `spawn.json` file.
///
/// # Errors
///
/// Returns [`LoadError`] when the text is not well-formed JSON or its top level
/// is not the array of rules upstream expects.
pub fn load(text: &str) -> Result<Loaded, LoadError> {
    let (rules, warnings) = load_rule_array(text, parse_rule)?;
    Ok(Loaded { rules, warnings })
}

/// Parses one `loot.json` file.
///
/// # Errors
///
/// Returns [`LoadError`] when the text is not well-formed JSON or its top level
/// is not the array of rules upstream expects.
pub fn load_loot(text: &str) -> Result<LootLoaded, LoadError> {
    let (rules, warnings) = load_rule_array(text, parse_loot_rule)?;
    Ok(LootLoaded { rules, warnings })
}

/// The shared shape of both rule files: a top-level array of rule objects,
/// parsed in file order. A malformed rule is skipped with a warning; an inert
/// one is kept but never matches.
fn load_rule_array<T: Inert>(
    text: &str,
    parse: impl Fn(usize, Vec<(String, Json)>) -> Result<T, String>,
) -> Result<(Vec<T>, Vec<String>), LoadError> {
    let root = parse_json(text)?;
    let Json::Array(entries) = root else {
        return Err(LoadError {
            line: 1,
            column: 1,
            message: "the top level must be an array of rules".to_owned(),
        });
    };
    let mut rules = Vec::with_capacity(entries.len());
    let mut warnings = Vec::new();
    for (index, entry) in entries.into_iter().enumerate() {
        let Json::Object(keys) = entry else {
            warnings.push(format!("rule {index}: not an object, skipped"));
            continue;
        };
        match parse(index, keys) {
            Ok(rule) => {
                if !rule.unsupported_keys().is_empty() {
                    warnings.push(format!(
                        "rule {index}: unsupported {}, so it never matches",
                        rule.unsupported_keys().join(", ")
                    ));
                }
                rules.push(rule);
            }
            Err(reason) => warnings.push(format!("rule {index}: {reason}, skipped")),
        }
    }
    Ok((rules, warnings))
}

/// `ResourceLocation.parse`: bare names are `minecraft:` and ids are lowercase.
fn normalize_id(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.contains(':') {
        trimmed
    } else {
        format!("minecraft:{trimmed}")
    }
}

fn parse_rule(index: usize, keys: Vec<(String, Json)>) -> Result<Rule, String> {
    let mut rule = Rule {
        index,
        when: When::Position,
        mobs: None,
        mods: None,
        hostile: None,
        passive: None,
        baby: None,
        dimensions: None,
        phases: Vec::new(),
        number: None,
        weather: None,
        difficulty: None,
        min_difficulty: None,
        max_difficulty: None,
        time: None,
        min_time: None,
        max_time: None,
        min_count: None,
        max_count: None,
        random: None,
        min_dist: None,
        max_dist: None,
        min_spawn_dist: None,
        max_spawn_dist: None,
        main_hand: Vec::new(),
        off_hand: Vec::new(),
        both_hands: Vec::new(),
        helmet: Vec::new(),
        chestplate: Vec::new(),
        leggings: Vec::new(),
        boots: Vec::new(),
        scoreboard_tags_all: None,
        scoreboard_tags_any: None,
        min_height: None,
        max_height: None,
        min_light: None,
        max_light: None,
        min_light_sky: None,
        max_light_sky: None,
        seesky: None,
        cave: None,
        slime: None,
        structures: None,
        has_structure: None,
        structure_tags: None,
        area: None,
        blocks: Vec::new(),
        block_tests: Vec::new(),
        block_offset: None,
        outcome: Outcome::Default,
        again: false,
        finalize: FinalizeActions::default(),
        changes: Vec::new(),
        phase_changes: Vec::new(),
        unsupported: Vec::new(),
    };
    // Later duplicates win, as upstream's attribute map overwrites.
    for (key, value) in collapse_duplicates(keys) {
        match key.as_str() {
            "when" => match value {
                Json::String(name) => match name.to_ascii_lowercase().as_str() {
                    "position" => rule.when = When::Position,
                    "onjoin" => rule.when = When::OnJoin,
                    "despawn" => rule.when = When::Despawn,
                    "finalize" => rule.when = When::Finalize,
                    other => rule.unsupported.push(format!("when={other}")),
                },
                _ => return Err("`when` must be a string".to_owned()),
            },
            "mob" => {
                let mut ids = Vec::new();
                for id in string_list(&key, value)? {
                    if let Some(tag) = id.trim().strip_prefix('#') {
                        let tag = normalize_id(tag);
                        rule.unsupported.push(format!("mob tag #{tag}"));
                    } else {
                        ids.push(normalize_id(&id));
                    }
                }
                rule.mobs = Some(ids);
            }
            "mod" => {
                let mods: Vec<String> = string_list(&key, value)?
                    .into_iter()
                    .map(|name| name.trim().to_ascii_lowercase())
                    .collect();
                rule.mods = Some(mods);
            }
            "dimension" => {
                let dimensions = string_list(&key, value)?
                    .into_iter()
                    .map(|id| normalize_id(&id))
                    .collect();
                rule.dimensions = Some(dimensions);
            }
            // Upstream's rule-level phase filter (`PhaseTools.getPhases`): the
            // rule applies only while every named phase is active.
            "phase" => rule.phases = phase_list(&key, value)?,
            // Upstream's named-counter condition (`RuleKeys.NUMBER`).
            "number" => rule.number = Some(number_check(&key, value)?),
            // Upstream's weather condition (`RuleKeys.WEATHER`).
            "weather" => {
                let Json::String(text) = value else {
                    return Err("`weather` must be a string".to_owned());
                };
                match WeatherKind::parse(&text) {
                    Some(kind) => rule.weather = Some(kind),
                    None => rule.unsupported.push(format!("weather={text}")),
                }
            }
            // Upstream's difficulty condition (`RuleKeys.DIFFICULTY`).
            "difficulty" => {
                let Json::String(text) = value else {
                    return Err("`difficulty` must be a string".to_owned());
                };
                match Difficulty::parse(&text) {
                    Some(difficulty) => rule.difficulty = Some(difficulty),
                    None => rule.unsupported.push(format!("difficulty={text}")),
                }
            }
            // Upstream's local difficulty bounds (`RuleKeys.MINDIFFICULTY` /
            // `MAXDIFFICULTY`): floats compared with the effective difficulty.
            "mindifficulty" | "maxdifficulty" => {
                let Json::Number(number) = value else {
                    return Err(format!("`{key}` must be a number"));
                };
                if key == "mindifficulty" {
                    rule.min_difficulty = Some(number as f32);
                } else {
                    rule.max_difficulty = Some(number as f32);
                }
            }
            // Upstream's time conditions (`RuleKeys.TIME`/`MINTIME`/`MAXTIME`):
            // the day time modulo 24000 tested by an expression (the same
            // `Tools.parseExpression` grammar as `number`) or bounded
            // inclusively.
            "time" => {
                let Json::String(expression) = value else {
                    return Err("`time` must be a string expression".to_owned());
                };
                rule.time = Some(parse_expression(&expression)?);
            }
            "mintime" | "maxtime" => {
                let Json::Number(number) = value else {
                    return Err(format!("`{key}` must be a number"));
                };
                if key == "mintime" {
                    rule.min_time = Some(number as i32);
                } else {
                    rule.max_time = Some(number as i32);
                }
            }
            // Upstream's random condition (`RuleKeys.RANDOM`): the draw from
            // the level's stream must be below the bound.
            "random" => {
                let Json::Number(number) = value else {
                    return Err("`random` must be a number".to_owned());
                };
                rule.random = Some(number as f32);
            }
            // Upstream's entity counters (`RuleKeys.MINCOUNT`/`MAXCOUNT`):
            // the level's mobs compared with `>=` for the minimum and a
            // strict `<` for the maximum (`GenericRuleEvaluator.java:1233-1264`).
            "mincount" | "maxcount" => {
                let spec = parse_count_spec(value).map_err(|reason| format!("`{key}`: {reason}"))?;
                if key == "mincount" {
                    rule.min_count = Some(spec);
                } else {
                    rule.max_count = Some(spec);
                }
            }
            // Upstream's player-distance bounds (`RuleKeys.MINDIST`/
            // `MAXDIST`): squared block distances to the nearest player,
            // compared `>=` for the minimum and `<=` for the maximum
            // (`GenericRuleEvaluator.java:800-825`).
            "mindist" | "maxdist" => {
                let Json::Number(number) = value else {
                    return Err(format!("`{key}` must be a number"));
                };
                if key == "mindist" {
                    rule.min_dist = Some(number as f32);
                } else {
                    rule.max_dist = Some(number as f32);
                }
            }
            // Upstream's spawn-distance bounds (`RuleKeys.MINSPAWNDIST`/
            // `MAXSPAWNDIST`): squared block distances from the spawn to the
            // shared world spawn, compared `>=` for the minimum and `<=` for
            // the maximum (`GenericRuleEvaluator.java:852-870`).
            "minspawndist" | "maxspawndist" => {
                let Json::Number(number) = value else {
                    return Err(format!("`{key}` must be a number"));
                };
                if key == "minspawndist" {
                    rule.min_spawn_dist = Some(number as f32);
                } else {
                    rule.max_spawn_dist = Some(number as f32);
                }
            }
            "minheight" | "maxheight" => {
                let Json::Number(number) = value else {
                    return Err(format!("`{key}` must be a number"));
                };
                if key == "minheight" {
                    rule.min_height = Some(number as i32);
                } else {
                    rule.max_height = Some(number as i32);
                }
            }
            "minlight" | "maxlight" | "minlight_sky" | "maxlight_sky" => {
                let Json::Number(number) = value else {
                    return Err(format!("`{key}` must be a number"));
                };
                let bound = number as i32;
                match key.as_str() {
                    "minlight" => rule.min_light = Some(bound),
                    "maxlight" => rule.max_light = Some(bound),
                    "minlight_sky" => rule.min_light_sky = Some(bound),
                    _ => rule.max_light_sky = Some(bound),
                }
            }
            // Upstream's see-sky condition (`RuleKeys.SEESKY`, a boolean).
            "seesky" => {
                let Json::Bool(value) = value else {
                    return Err("`seesky` must be true or false".to_owned());
                };
                rule.seesky = Some(value);
            }
            // Upstream's cave condition (`RuleKeys.CAVE`, a boolean).
            "cave" => {
                let Json::Bool(value) = value else {
                    return Err("`cave` must be true or false".to_owned());
                };
                rule.cave = Some(value);
            }
            // Upstream's slime-chunk condition (`RuleKeys.SLIME`, a boolean):
            // `TestingTools.isSlimeChunk` on the chunk of the rule position.
            "slime" => {
                let Json::Bool(value) = value else {
                    return Err("`slime` must be true or false".to_owned());
                };
                rule.slime = Some(value);
            }
            // Upstream's mob-class conditions (`RuleKeys.HOSTILE`/`PASSIVE`/
            // `BABY`, booleans; `addHostileCheck`/`addPassiveCheck`/
            // `addBabyCheck`): the event entity's classes or baby state
            // compared with the rule's value.
            "hostile" | "passive" | "baby" => {
                let Json::Bool(value) = value else {
                    return Err(format!("`{key}` must be true or false"));
                };
                match key.as_str() {
                    "hostile" => rule.hostile = Some(value),
                    "passive" => rule.passive = Some(value),
                    _ => rule.baby = Some(value),
                }
            }
            // Upstream's structure condition (`RuleKeys.STRUCTURE`, read as a
            // list): the position must reach one of the names
            // (`StructureCache.isInStructure`, compared as raw strings).
            "structure" => rule.structures = Some(string_list(&key, value)?),
            // Upstream's has-structure condition (`RuleKeys.HASSTRUCTURE`, a
            // boolean): the position must reach any structure (`true`) or none
            // (`false`), `StructureCache.isInAnyStructure == c`. It reads the
            // same reaching list as `structure`.
            "hasstructure" => {
                let Json::Bool(value) = value else {
                    return Err("`hasstructure` must be true or false".to_owned());
                };
                rule.has_structure = Some(value);
            }
            // Upstream's structure-tag condition (`RuleKeys.STRUCTURETAGS`,
            // read as a list): the position must reach a structure that is in
            // any one of the named structure tags (`addStructureTagsCheck`).
            "structuretags" => rule.structure_tags = Some(string_list(&key, value)?),
            // Upstream's scoreboard-tag conditions (`RuleKeys.SCOREBOARDTAGS_ALL`
            // / `_ANY`, read as lists): the event entity's own tags, all-of for
            // the first key and any-of for the second
            // (`GenericRuleEvaluator.java:590-611`).
            "scoreboardtags_all" => rule.scoreboard_tags_all = Some(string_list(&key, value)?),
            "scoreboardtags_any" => rule.scoreboard_tags_any = Some(string_list(&key, value)?),
            // Upstream's area condition (`RuleKeys.AREA`): the name of an
            // entry in areas.json that must hold the event's dimension and
            // position (`addAreaCheck`); the areas load separately.
            "area" => {
                let Json::String(name) = value else {
                    return Err("`area` must be a string".to_owned());
                };
                rule.area = Some(name);
            }
            // Upstream's block condition (`RuleKeys.BLOCK`): a list of block
            // descriptions matched at the block below the position
            // (`GenericRuleEvaluator.java:714-760`).
            "block" => {
                let entries = block_list(value, &mut rule.unsupported)?;
                rule.blocks.extend(entries);
            }
            // Upstream's blocktest condition (`RuleKeys.BLOCKTEST`): the same
            // descriptions with a scan range around the position
            // (`GenericRuleEvaluator.java:681-713`).
            "blocktest" => {
                let tests = block_test_list(value, &mut rule.unsupported)?;
                rule.block_tests.extend(tests);
            }
            // Upstream's optional offset for the `block` position
            // (`TestingBlockTools.parseOffset`): a JSON object naming x/y/z
            // (directly or under `offset`), and `look` to start from the
            // nearest player's view-ray hit instead of the valid position.
            "blockoffset" => rule.block_offset = Some(block_offset(value)?),
            "result" => {
                let Json::String(name) = value else {
                    return Err("`result` must be a string".to_owned());
                };
                let lower = name.to_ascii_lowercase();
                rule.outcome = if lower == "default" || lower.starts_with("def") {
                    Outcome::Default
                } else if lower == "allow" || lower == "true" {
                    Outcome::Allow
                } else {
                    // Upstream's else branch: `deny_with_actions` and any typo deny.
                    Outcome::Deny
                };
            }
            "continue" => {
                let Json::Bool(value) = value else {
                    return Err("`continue` must be true or false".to_owned());
                };
                rule.again = value;
            }
            // Finalize actions: what the pin's finalize-spawn lend can express.
            "armorhelmet" => push_equipment(&mut rule, EquipSlot::Head, &key, value)?,
            "armorchest" => push_equipment(&mut rule, EquipSlot::Chest, &key, value)?,
            "armorlegs" => push_equipment(&mut rule, EquipSlot::Legs, &key, value)?,
            "armorboots" => push_equipment(&mut rule, EquipSlot::Feet, &key, value)?,
            // Upstream's player hand conditions (`RuleKeys.HELDITEM` and its
            // family, `GenericRuleEvaluator.java:118-128`): the closest
            // player's hands. `helditem` is ALSO the finalize equipment action
            // (`RuleKeys.ACTION_HELDITEM`), and upstream registers both under
            // the same JSON key, so both are read here.
            "helditem" | "playerhelditem" => {
                let check = slot_rule(&key, value.clone(), false, &mut rule.unsupported)?;
                rule.main_hand.push(check);
                if key == "helditem" {
                    push_equipment(&mut rule, EquipSlot::MainHand, &key, value)?;
                }
            }
            "lackhelditem" => {
                let check = slot_rule(&key, value, true, &mut rule.unsupported)?;
                rule.main_hand.push(check);
            }
            "offhanditem" => {
                let check = slot_rule(&key, value, false, &mut rule.unsupported)?;
                rule.off_hand.push(check);
            }
            "lackoffhanditem" => {
                let check = slot_rule(&key, value, true, &mut rule.unsupported)?;
                rule.off_hand.push(check);
            }
            "bothhandsitem" => {
                let check = slot_rule(&key, value, false, &mut rule.unsupported)?;
                rule.both_hands.push(check);
            }
            // Upstream's player armor conditions (`RuleKeys.HELMET` and its
            // family, `GenericRuleEvaluator.java:128-137`): the closest
            // player's armor slots, the hand conditions' siblings.
            "helmet" => {
                let check = slot_rule(&key, value, false, &mut rule.unsupported)?;
                rule.helmet.push(check);
            }
            "chestplate" => {
                let check = slot_rule(&key, value, false, &mut rule.unsupported)?;
                rule.chestplate.push(check);
            }
            "leggings" => {
                let check = slot_rule(&key, value, false, &mut rule.unsupported)?;
                rule.leggings.push(check);
            }
            "boots" => {
                let check = slot_rule(&key, value, false, &mut rule.unsupported)?;
                rule.boots.push(check);
            }
            "lackhelmet" => {
                let check = slot_rule(&key, value, true, &mut rule.unsupported)?;
                rule.helmet.push(check);
            }
            "lackchestplate" => {
                let check = slot_rule(&key, value, true, &mut rule.unsupported)?;
                rule.chestplate.push(check);
            }
            "lackleggings" => {
                let check = slot_rule(&key, value, true, &mut rule.unsupported)?;
                rule.leggings.push(check);
            }
            "lackboots" => {
                let check = slot_rule(&key, value, true, &mut rule.unsupported)?;
                rule.boots.push(check);
            }
            "healthset" | "healthmultiply" | "healthadd" => push_attribute(
                &mut rule,
                "minecraft:max_health",
                attribute_change(&key, value)?,
            ),
            "speedset" | "speedmultiply" | "speedadd" => push_attribute(
                &mut rule,
                "minecraft:movement_speed",
                attribute_change(&key, value)?,
            ),
            "damageset" | "damagemultiply" | "damageadd" => push_attribute(
                &mut rule,
                "minecraft:attack_damage",
                attribute_change(&key, value)?,
            ),
            "armorset" | "armormultiply" | "armoradd" => push_attribute(
                &mut rule,
                "minecraft:armor",
                attribute_change(&key, value)?,
            ),
            "armortoughnessset" | "armortoughnessmultiply" | "armortoughnessadd" => {
                push_attribute(
                    &mut rule,
                    "minecraft:armor_toughness",
                    attribute_change(&key, value)?,
                );
            }
            "attackspeedset" | "attackspeedmultiply" | "attackspeedadd" => push_attribute(
                &mut rule,
                "minecraft:attack_speed",
                attribute_change(&key, value)?,
            ),
            "followrangeset" | "followrangemultiply" | "followrangeadd" => push_attribute(
                &mut rule,
                "minecraft:follow_range",
                attribute_change(&key, value)?,
            ),
            "knockbackset" | "knockbackmultiply" | "knockbackadd" => push_attribute(
                &mut rule,
                "minecraft:attack_knockback",
                attribute_change(&key, value)?,
            ),
            "knockbackresistanceset" | "knockbackresistancemultiply"
            | "knockbackresistanceadd" => push_attribute(
                &mut rule,
                "minecraft:knockback_resistance",
                attribute_change(&key, value)?,
            ),
            "customname" => {
                let Json::String(name) = value else {
                    return Err("`customname` must be a string".to_owned());
                };
                rule.finalize.custom_name = Some(name);
            }
            "addscoreboardtags" => rule.finalize.tags.extend(string_list(&key, value)?),
            // Upstream's `changenumber` action (`RuleKeys.ACTION_CHANGENUMBER`).
            "changenumber" => {
                let Json::String(text) = value else {
                    return Err("`changenumber` must be a string".to_owned());
                };
                rule.changes.push(
                    parse_number_action(&text).map_err(|reason| format!("`changenumber`: {reason}"))?,
                );
            }
            // Upstream's phase actions (`RuleKeys.ACTION_SETPHASE` and the
            // clear/toggle pair): each names one phase.
            "setphase" | "clearphase" | "togglephase" => {
                let Json::String(name) = value else {
                    return Err(format!("`{key}` must be a string"));
                };
                let mode = match key.as_str() {
                    "setphase" => PhaseMode::Set,
                    "clearphase" => PhaseMode::Clear,
                    _ => PhaseMode::Toggle,
                };
                rule.phase_changes.push(PhaseAction { name, mode });
            }
            other => rule.unsupported.push(other.to_owned()),
        }
    }
    // The action is run where this port evaluates actions (the join and the
    // position check); at the other moments it stays unread and the rule inert,
    // as every unread key makes it.
    if !rule.changes.is_empty() && matches!(rule.when, When::Despawn | When::Finalize) {
        rule.unsupported
            .push("changenumber at this moment".to_owned());
    }
    if !rule.phase_changes.is_empty() && matches!(rule.when, When::Despawn | When::Finalize) {
        rule.unsupported
            .push("phase action at this moment".to_owned());
    }
    // The draw needs a writable random stream, and only the join hook lends one
    // (`LevelRandomHost`); at the other moments the rule is inert and reported.
    if rule.random.is_some() && rule.when != When::OnJoin {
        rule.unsupported.push("random at this moment".to_owned());
    }
    Ok(rule)
}

/// A multi-valued string condition: one string, or a list of strings.
fn string_list(key: &str, value: Json) -> Result<Vec<String>, String> {
    match value {
        Json::String(text) => Ok(vec![text]),
        Json::Array(items) => items
            .into_iter()
            .map(|item| match item {
                Json::String(text) => Ok(text),
                _ => Err(format!("`{key}` must hold strings")),
            })
            .collect(),
        _ => Err(format!("`{key}` must be a string or a list of strings")),
    }
}

/// A `block`/`blocktest` value's entries: one description, or a list of them
/// (upstream reads each element with `asArrayOrSingle`).
fn block_values(value: Json) -> Vec<Json> {
    match value {
        Json::Array(items) => items,
        other => vec![other],
    }
}

/// The `block` entries of one rule.
fn block_list(value: Json, unsupported: &mut Vec<String>) -> Result<Vec<BlockEntry>, String> {
    let mut entries = Vec::new();
    for item in block_values(value) {
        entries.push(block_entry(item, unsupported)?);
    }
    // An empty list upstream adds a check that can never pass; the port keeps
    // the rule inert instead (same outcome, reported).
    if entries.is_empty() {
        unsupported.push("block list is empty".to_owned());
    }
    Ok(entries)
}

/// The `blocktest` entries of one rule: each a block description plus its
/// scan settings (`distbelow` default 1, `distabove` default 0, `onlyair`
/// default false).
fn block_test_list(value: Json, unsupported: &mut Vec<String>) -> Result<Vec<BlockTest>, String> {
    let mut tests = Vec::new();
    for item in block_values(value) {
        let (dist_below, dist_above, only_air) = match &item {
            Json::Object(fields) => {
                let mut below = 1;
                let mut above = 0;
                let mut only_air = false;
                for (key, value) in fields {
                    match key.as_str() {
                        "distbelow" => below = whole_number(key, value)?,
                        "distabove" => above = whole_number(key, value)?,
                        "onlyair" => {
                            let Json::Bool(flag) = value else {
                                return Err("`onlyair` must be true or false".to_owned());
                            };
                            only_air = *flag;
                        }
                        _ => {}
                    }
                }
                (below, above, only_air)
            }
            _ => (1, 0, false),
        };
        let entry = block_entry(item, unsupported)?;
        tests.push(BlockTest {
            entry,
            dist_below,
            dist_above,
            only_air,
        });
    }
    if tests.is_empty() {
        unsupported.push("blocktest list is empty".to_owned());
    }
    Ok(tests)
}

/// One block description, upstream's `TestingBlockTools.parseBlockJson`.
fn block_entry(value: Json, unsupported: &mut Vec<String>) -> Result<BlockEntry, String> {
    match value {
        Json::String(name) => Ok(BlockEntry {
            matcher: block_matcher_from_name(&name),
            mod_filter: None,
        }),
        Json::Object(fields) => {
            let mut tag = None;
            let mut block = None;
            let mut properties = None;
            let mut mod_filter = None;
            for (key, value) in fields {
                match key.as_str() {
                    "tag" => tag = Some(string_field(&key, value)?),
                    "block" => block = Some(string_field(&key, value)?),
                    "properties" => properties = Some(properties_of(value)?),
                    "mod" => {
                        mod_filter = Some(string_field(&key, value)?.trim().to_ascii_lowercase());
                    }
                    // Upstream reads these as extra filters on the block
                    // entity at the position; the pin lends no such read, so
                    // the rule is kept inert rather than matching more.
                    "energy" => {
                        unsupported.push("block energy (no block-entity energy read)".to_owned());
                    }
                    "contains" => {
                        unsupported.push("block contains (no block-entity inventory read)".to_owned());
                    }
                    _ => {}
                }
            }
            // Upstream reads `tag` first, then `block`; neither leaves the
            // base test always true.
            let matcher = if let Some(tag) = tag {
                BlockMatcher::Tag(normalize_id(&tag))
            } else if let Some(block) = block {
                let block = normalize_id(&block);
                match properties {
                    Some(properties) => BlockMatcher::State { block, properties },
                    None => BlockMatcher::Block(block),
                }
            } else {
                BlockMatcher::Any
            };
            Ok(BlockEntry {
                matcher,
                mod_filter,
            })
        }
        _ => Err("`block` entries must be a block name or an object".to_owned()),
    }
}

/// A block name string: `tag:<id>` names a block tag, anything else a block
/// id.
fn block_matcher_from_name(name: &str) -> BlockMatcher {
    match name.trim().strip_prefix("tag:") {
        Some(tag) => BlockMatcher::Tag(normalize_id(tag)),
        None => BlockMatcher::Block(normalize_id(name)),
    }
}

/// The `properties` list of a block object: `[{"name": ..., "value": ...}]`.
fn properties_of(value: Json) -> Result<Vec<(String, String)>, String> {
    let Json::Array(items) = value else {
        return Err("`block.properties` must be a list".to_owned());
    };
    let mut properties = Vec::new();
    for item in items {
        let Json::Object(fields) = item else {
            return Err("`block.properties` entries must be objects".to_owned());
        };
        let mut name = None;
        let mut value = None;
        for (key, item) in fields {
            match key.as_str() {
                "name" => name = Some(string_field(&key, item)?),
                "value" => value = Some(string_field(&key, item)?),
                _ => {}
            }
        }
        let name = name.ok_or("`block.properties` needs a `name`")?;
        let value = value.ok_or("`block.properties` needs a `value`")?;
        properties.push((name, value));
    }
    Ok(properties)
}

/// A string field of an object; Gson's `getAsString` also reads a number or a
/// boolean as its text.
fn string_field(key: &str, value: Json) -> Result<String, String> {
    scalar_name(value).ok_or_else(|| format!("`{key}` must be a string"))
}

/// A whole-number field (`distbelow`, `distabove`).
fn whole_number(key: &str, value: &Json) -> Result<i32, String> {
    let Json::Number(number) = value else {
        return Err(format!("`{key}` must be a number"));
    };
    Ok(*number as i32)
}

/// A `blockoffset` value, upstream's `TestingBlockTools.parseOffset`: the
/// `offset` object's x/y/z when it has one, else the top level's, each missing
/// axis 0; a `look` key of any value switches the base position to the nearest
/// player's view-ray hit.
fn block_offset(value: Json) -> Result<BlockOffset, String> {
    let Json::Object(fields) = value else {
        return Err("`blockoffset` must be an object".to_owned());
    };
    let look = fields.iter().any(|(key, _)| key == "look");
    let offset_fields = match fields.iter().find(|(key, _)| key == "offset") {
        Some((_, Json::Object(offset))) => offset,
        Some(_) => return Err("`blockoffset.offset` must be an object".to_owned()),
        None => &fields,
    };
    let mut offset = [0i32; 3];
    for (key, value) in offset_fields {
        let axis = match key.as_str() {
            "x" => 0,
            "y" => 1,
            "z" => 2,
            _ => continue,
        };
        offset[axis] = whole_number(key, value)?;
    }
    Ok(BlockOffset {
        x: offset[0],
        y: offset[1],
        z: offset[2],
        look,
    })
}

/// A `phase` condition: one name, or a list of names.
///
/// Upstream reads each entry with Gson's `getAsString` (`PhaseTools.getPhases`),
/// so a JSON number or boolean names a phase too: `2` is the phase `"2"` (the
/// form the slice brief wrote), `2.5` is `"2.5"` and `true` is `"true"`. Unlike
/// Gson, which returns the literal text, the port's parser has already turned a
/// number into an `f64`, so an integral one prints without a decimal part.
fn phase_list(key: &str, value: Json) -> Result<Vec<String>, String> {
    match value {
        Json::Array(items) => items
            .into_iter()
            .map(|item| scalar_name(item).ok_or_else(|| format!("`{key}` must hold strings")))
            .collect(),
        other => scalar_name(other)
            .map(|name| vec![name])
            .ok_or_else(|| format!("`{key}` must be a string or a list of strings")),
    }
}

/// Gson's `getAsString` on a JSON scalar: a string is itself, and a number or
/// boolean is its text (`2` names `"2"`).
fn scalar_name(item: Json) -> Option<String> {
    match item {
        Json::String(text) => Some(text),
        Json::Number(number) => Some(number.to_string()),
        Json::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// A `number` condition: `{"name": "<counter>", "expression": "<expr>"}`.
///
/// Upstream's `TestingTools.parseNumberCheck` reads exactly those two fields
/// and ignores any other; a missing field or an unknown expression is an error.
fn number_check(key: &str, value: Json) -> Result<NumberCheck, String> {
    let Json::Object(fields) = value else {
        return Err(format!("`{key}` must be an object with name and expression"));
    };
    let mut name = None;
    let mut expression = None;
    for (field, value) in fields {
        match field.as_str() {
            // Gson's `getAsString`: a number or boolean names a counter too.
            "name" => {
                name = Some(match value {
                    Json::String(text) => text,
                    Json::Number(number) => number.to_string(),
                    Json::Bool(flag) => flag.to_string(),
                    _ => return Err("`number.name` must be a string".to_owned()),
                });
            }
            "expression" => {
                let Json::String(text) = value else {
                    return Err("`number.expression` must be a string".to_owned());
                };
                expression = Some(text);
            }
            _ => {}
        }
    }
    let name = name.ok_or("`number` needs a `name` field")?;
    let expression = expression.ok_or("`number` needs an `expression` field")?;
    Ok(NumberCheck {
        name,
        expression: parse_expression(&expression)?,
    })
}

/// Parses one `number` expression, upstream's `Tools.parseExpression`.
///
/// The function names are case-insensitive, as upstream lowercases its input,
/// and every argument is a signed integer:
/// `greater(x)`/`gt(x)`, `greaterOrEqual(x)`/`ge(x)`, `smaller(x)`/`lt(x)`,
/// `smallerOrEqual(x)`/`le(x)`, `equal(x)`/`eq(x)`, `notEqual(x)`/`ne(x)`,
/// `range(min,max)`, `outsideRange(min,max)`, `repeat(cycle,min,max)`.
/// The comparison operators (`>x`, `>=x`, `<x`, `<=x`, `==x`, `!=x`) are this
/// port's extension.
///
/// # Errors
///
/// Returns the reason when the expression names no known form or an argument
/// is not a whole number.
pub fn parse_expression(input: &str) -> Result<NumberExpr, String> {
    let text = input.trim().to_ascii_lowercase();
    let number = |part: &str| -> Result<i32, String> {
        part.trim()
            .parse::<i32>()
            .map_err(|_| format!("`{input}`: `{}` is not a whole number", part.trim()))
    };
    // The text inside the first parentheses pair after `name`, as upstream
    // takes `substring(indexOf('(') + 1, indexOf(')'))`.
    let inside = |name: &str| -> Option<&str> {
        text.strip_prefix(name)?
            .split_once(')')
            .map(|(value, _)| value)
    };
    if let Some(value) = inside("greater(").or_else(|| inside("gt(")) {
        return Ok(NumberExpr::Greater(number(value)?));
    }
    if let Some(value) = inside("greaterorequal(").or_else(|| inside("ge(")) {
        return Ok(NumberExpr::GreaterOrEqual(number(value)?));
    }
    if let Some(value) = inside("smaller(").or_else(|| inside("lt(")) {
        return Ok(NumberExpr::Smaller(number(value)?));
    }
    if let Some(value) = inside("smallerorequal(").or_else(|| inside("le(")) {
        return Ok(NumberExpr::SmallerOrEqual(number(value)?));
    }
    if let Some(value) = inside("equal(").or_else(|| inside("eq(")) {
        return Ok(NumberExpr::Equal(number(value)?));
    }
    if let Some(value) = inside("notequal(").or_else(|| inside("ne(")) {
        return Ok(NumberExpr::NotEqual(number(value)?));
    }
    if let Some(value) = inside("range(") {
        let (min, max) = value
            .split_once(',')
            .ok_or_else(|| format!("`{input}`: range needs min,max"))?;
        return Ok(NumberExpr::Range(number(min)?, number(max)?));
    }
    if let Some(value) = inside("outsiderange(") {
        let (min, max) = value
            .split_once(',')
            .ok_or_else(|| format!("`{input}`: outsideRange needs min,max"))?;
        return Ok(NumberExpr::OutsideRange(number(min)?, number(max)?));
    }
    if let Some(value) = inside("repeat(") {
        let parts: Vec<&str> = value.split(',').collect();
        let [cycle, min, max] = parts[..] else {
            return Err(format!("`{input}`: repeat needs cycle,min,max"));
        };
        return Ok(NumberExpr::Repeat {
            cycle: number(cycle)?,
            min: number(min)?,
            max: number(max)?,
        });
    }
    // The port's extension: the comparison operators a brief writes (`>=2`).
    if let Some(rest) = text.strip_prefix(">=") {
        return Ok(NumberExpr::AtLeast(number(rest)?));
    }
    if let Some(rest) = text.strip_prefix("<=") {
        return Ok(NumberExpr::AtMost(number(rest)?));
    }
    if let Some(rest) = text.strip_prefix("==") {
        return Ok(NumberExpr::Exactly(number(rest)?));
    }
    if let Some(rest) = text.strip_prefix("!=") {
        return Ok(NumberExpr::Not(number(rest)?));
    }
    if let Some(rest) = text.strip_prefix('>') {
        return Ok(NumberExpr::Above(number(rest)?));
    }
    if let Some(rest) = text.strip_prefix('<') {
        return Ok(NumberExpr::Below(number(rest)?));
    }
    Err(format!("`{input}`: unknown expression"))
}

/// The change an `<attribute><set|multiply|add>` action key names.
fn attribute_change(key: &str, value: Json) -> Result<AttrChange, String> {
    let Json::Number(amount) = value else {
        return Err(format!("`{key}` must be a number"));
    };
    Ok(if key.ends_with("set") {
        AttrChange::Set(amount)
    } else if key.ends_with("multiply") {
        AttrChange::Multiply(amount)
    } else {
        AttrChange::Add(amount)
    })
}

/// Records one attribute action for the finalize moment.
fn push_attribute(rule: &mut Rule, attribute: &str, change: AttrChange) {
    rule.finalize.attributes.push((attribute.to_owned(), change));
}

/// Records the first item of an equipment action for its slot.
fn push_equipment(rule: &mut Rule, slot: EquipSlot, key: &str, value: Json) -> Result<(), String> {
    if let Some(item) = first_item(key, value)? {
        rule.finalize.equipment.push((slot, item));
    }
    Ok(())
}

/// The first entry of an equipment action's list, as a normalised item id.
///
/// An entry is an id (`minecraft:diamond_helmet`), a weighted one
/// (`2.0=minecraft:diamond_helmet`) or an object with an `item` field, as
/// upstream accepts. Upstream draws one entry by weight from the level's
/// random; the finalize host is read-only (no random source), so the port
/// takes the first entry and records that in `notes.md`.
fn first_item(key: &str, value: Json) -> Result<Option<String>, String> {
    let entries = match value {
        Json::String(text) => vec![text],
        Json::Array(items) => items
            .into_iter()
            .map(|item| match item {
                Json::String(text) => Ok(text),
                Json::Object(fields) => fields
                    .into_iter()
                    .find(|(field, _)| field == "item")
                    .and_then(|(_, value)| match value {
                        Json::String(text) => Some(text),
                        _ => None,
                    })
                    .ok_or_else(|| format!("`{key}` entries must hold an item id")),
                _ => Err(format!("`{key}` entries must hold an item id")),
            })
            .collect::<Result<Vec<_>, String>>()?,
        _ => return Err(format!("`{key}` must be a string or a list")),
    };
    Ok(entries.into_iter().next().map(|entry| {
        let entry = entry.split_once('=').map_or(entry.as_str(), |(_, id)| id);
        let entry = entry.split_once('{').map_or(entry, |(id, _)| id);
        normalize_id(entry)
    }))
}

/// One held-item condition's entries: plain item ids (bare ids gain
/// `minecraft:`), every one kept, since upstream matches the stack against any
/// of them.
///
/// Upstream also accepts stack descriptions (`id/components`, `id@damage`) and
/// JSON objects (`item`/`damage`/`empty`); this port compares item ids only, so
/// such an entry makes the rule inert and reported instead of silently
/// narrowing the match.
fn slot_rule(
    key: &str,
    value: Json,
    lacking: bool,
    unsupported: &mut Vec<String>,
) -> Result<SlotRule, String> {
    let mut items = Vec::new();
    for entry in string_list(key, value)? {
        let entry = entry.trim();
        if entry.is_empty() {
            unsupported.push(format!("{key} empty entry"));
        } else if entry.contains('/') || entry.contains('@') || entry.starts_with('{') {
            unsupported.push(format!("{key} stack description {entry}"));
        } else {
            items.push(normalize_id(entry));
        }
    }
    Ok(SlotRule { items, lacking })
}

/// Later duplicates win, as upstream's attribute map overwrites.
fn collapse_duplicates(keys: Vec<(String, Json)>) -> Vec<(String, Json)> {
    let mut seen: Vec<(String, Json)> = Vec::with_capacity(keys.len());
    for (key, value) in keys {
        if let Some(slot) = seen.iter_mut().find(|(seen, _)| *seen == key) {
            slot.1 = value;
        } else {
            seen.push((key, value));
        }
    }
    seen
}

impl Json {
    /// A compact JSON form, for the `nbt` action the glue turns into
    /// `minecraft:custom_data`.
    fn to_json(&self) -> String {
        match self {
            Self::Null => "null".to_owned(),
            Self::Bool(value) => value.to_string(),
            Self::Number(value) => {
                if value.fract() == 0.0 && value.is_finite() {
                    format!("{value:.0}")
                } else {
                    value.to_string()
                }
            }
            Self::String(text) => {
                let mut out = String::with_capacity(text.len() + 2);
                out.push('"');
                for ch in text.chars() {
                    match ch {
                        '"' => out.push_str("\\\""),
                        '\\' => out.push_str("\\\\"),
                        '\n' => out.push_str("\\n"),
                        '\r' => out.push_str("\\r"),
                        '\t' => out.push_str("\\t"),
                        other => out.push(other),
                    }
                }
                out.push('"');
                out
            }
            Self::Array(items) => {
                let inner: Vec<String> = items.iter().map(Self::to_json).collect();
                format!("[{}]", inner.join(","))
            }
            Self::Object(fields) => {
                let inner: Vec<String> = fields
                    .iter()
                    .map(|(key, value)| {
                        format!(
                            "{}:{}",
                            Self::String(key.clone()).to_json(),
                            value.to_json()
                        )
                    })
                    .collect();
                format!("{{{}}}", inner.join(","))
            }
        }
    }
}

/// Parses upstream's looting tiers, `"5/7-10/20-30"`: one entry per Looting
/// level, a fixed count or an inclusive `min-max` range.
fn parse_count_tiers(text: &str) -> Option<Vec<(u32, u32)>> {
    let mut tiers = Vec::new();
    for part in text.split('/') {
        let part = part.trim();
        let (min, max) = match part.split_once('-') {
            Some((min, max)) => (parse_count(min)?, parse_count(max)?),
            None => {
                let count = parse_count(part)?;
                (count, count)
            }
        };
        if max < min {
            return None;
        }
        tiers.push((min, max));
    }
    (!tiers.is_empty()).then_some(tiers)
}

fn parse_count(text: &str) -> Option<u32> {
    let count = text.trim().parse::<u32>().ok()?;
    (count <= MAX_COUNT).then_some(count)
}

/// One spawn decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// No rule denies this spawn; the game keeps its own decision.
    Allow,
    /// The spawn is denied, by the rule at this index in `spawn.json`.
    Deny { rule: usize },
}

/// What one fresh mob looks like to the engine.
#[derive(Debug, Clone, Copy)]
pub struct Spawn<'a> {
    /// The dimension id (`minecraft:overworld`).
    pub dimension: &'a str,
    /// The entity id (`minecraft:zombie`).
    pub mob: &'a str,
    /// The spawn position.
    pub pos: [f64; 3],
    /// Block and sky light at the spawn position, or `None` when the level
    /// could not be read there (upstream's invalid-chunk case).
    pub light: Option<Light>,
    /// Whether the spawn position can see the sky
    /// (`Level.canSeeSkyFromBelowWater`), or `None` when the level could not
    /// be read there. A rule carrying `seesky` reads it, and an unread
    /// position never matches (upstream's invalid-chunk guard returns false).
    pub seesky: Option<bool>,
    /// Whether the spawn position is a cave, as upstream's `checkCave` reads
    /// it (no sky, and the cave block within 50 blocks on all six cardinal
    /// rays), or `None` when it was not read. A rule carrying `cave` reads it,
    /// and an unread position never matches.
    pub cave: Option<bool>,
    /// Whether the spawn position's chunk is a slime chunk
    /// (`TestingTools.isSlimeChunk`, vanilla's seed-based formula), or `None`
    /// when the level could not answer (an unloaded chunk). A rule carrying
    /// `slime` reads it, and an unread chunk never matches either direction.
    pub slime: Option<bool>,
    /// `entity instanceof Enemy` for the event entity, or `None` when not
    /// read. A rule carrying `hostile` or `passive` reads it; an unread class
    /// never matches, as at every other unread condition.
    pub enemy: Option<bool>,
    /// `entity instanceof Animal` for the event entity, or `None` when not
    /// read (see [`Spawn::enemy`]).
    pub animal: Option<bool>,
    /// `LivingEntity.isBaby` for the event entity, or `None` when not read (a
    /// non-living entity, or a moment the pin lends no mob read - the
    /// placement check has no mob). A rule carrying `baby` never matches
    /// then, as upstream's `instanceof LivingEntity` answers false.
    pub baby: Option<bool>,
    /// The structures reaching the spawn position (`structures_at`: each
    /// structure whose start's box or one of whose placed pieces holds it),
    /// or `None` when the level could not answer (an unloaded chunk, or a
    /// reference whose starts are not held). A rule carrying `structure` or
    /// `hasstructure` reads it, and an unread position never matches.
    pub structures: Option<&'a [String]>,
    /// The named structure tags that at least one reaching structure belongs
    /// to, as the glue resolves them through the registry (`registry_entry` +
    /// `registry_entry_in_tag`). `None` when the position was unread or no
    /// rule names a tag: a rule carrying `structuretags` never matches then,
    /// as at every other unread condition.
    pub structure_tags: Option<&'a [String]>,
    /// True for an entity read back with its chunk; false for a fresh join.
    /// Only [`decide_join`] reads it: upstream's newer `firstjoin`, and this
    /// port since 0.1.0, leaves a saved mob alone when its chunk loads again.
    pub loaded_from_disk: bool,
    /// The phase names active now. A rule that names phases applies only when
    /// all of them are here (upstream filters its rule lists by the active
    /// set); empty means no phase filter.
    pub phases: &'a [String],
    /// The named counters active now, sorted by name. A rule that names one
    /// reads its value here; a missing name reads 0, as upstream's
    /// `getNumber` does.
    pub numbers: &'a [(String, i32)],
    /// The weather at the queried level. A rule carrying `weather` reads it;
    /// an unread flag never matches.
    pub weather: Weather,
    /// The difficulty at the queried level. A rule carrying `difficulty`
    /// reads it; an unread level never matches.
    pub difficulty: Option<Difficulty>,
    /// The local effective difficulty at the spawn position
    /// (`getCurrentDifficultyAt(pos).getEffectiveDifficulty()`), or `None`
    /// when the level could not be read there. A rule carrying
    /// `mindifficulty` or `maxdifficulty` reads it; an unread value never
    /// matches.
    pub local_difficulty: Option<f32>,
    /// The level's day time (`Level.getDayTime`, the Overworld clock every
    /// level shares), or `None` when the level could not be read. A rule
    /// carrying `time`/`mintime`/`maxtime` reads it, and an unread clock
    /// never matches (upstream's non-`Level` world answers false).
    pub day_time: Option<i64>,
    /// The level's pre-drawn random values, consumed in order by the `random`
    /// condition of each evaluated rule (one draw per rule, as upstream's
    /// `rnd.nextFloat()` runs inside each rule's check). Empty when the level
    /// could not be read: an exhausted sequence fails the condition closed.
    pub randoms: &'a [f32],
    /// The level's mobs at the event and the two scaling numbers, read once by
    /// the glue for the count conditions of this moment. Empty when no rule
    /// carries a count; a `perplayer`/`perchunk` rule then fails closed.
    pub counts: Counts<'a>,
    /// The nearest player's block position (`Level.getNearestPlayer` within
    /// upstream's radius), or `None` when no player is in range. A rule
    /// carrying `mindist`/`maxdist` reads it.
    pub nearest_player: Option<[i32; 3]>,
    /// The shared world spawn's block position (`LevelData.RespawnData`),
    /// or `None` when no level was read. A rule carrying
    /// `minspawndist`/`maxspawndist` reads it; an unread value never matches,
    /// as upstream's server level always answers one.
    pub shared_spawn: Option<[i32; 3]>,
    /// The nearest player's hand items, read only when a rule at this moment
    /// names a hand condition. `None` then means no player was in range (or
    /// nothing was read): a `helditem`-family rule reads empty hands, so its
    /// positive forms fail and its `lack...` forms pass, as upstream's null
    /// player does.
    pub hands: Option<HandItems<'a>>,
    /// The nearest player's armor items, read only when a rule at this moment
    /// names an armor condition. `None` then means no player was in range (or
    /// nothing was read): a `helmet`-family rule reads empty slots, so its
    /// positive forms fail and its `lack...` forms pass, as upstream's null
    /// player and empty stack do.
    pub armor: Option<ArmorItems<'a>>,
    /// The tags on the event's entity (`Entity.getTags`), or `None` when no
    /// living entity was read at this moment: the placement check has no
    /// entity, and upstream's check answers false for a non-living one. A
    /// rule carrying `scoreboardtags_all` or `scoreboardtags_any` reads it;
    /// an unread entity never matches.
    pub entity_tags: Option<&'a [String]>,
    /// The block facts a `block`/`blocktest` rule reads, keyed by read
    /// position relative to the valid block position (the event position's
    /// block, one below): `Offset` entries are fixed offsets (offset 0 is the
    /// valid position itself, negative is below), `Look` entries are the
    /// nearest player's view-ray hit plus the offset. Empty, or a missing key,
    /// when nothing was read there - a rule never matches an unread position,
    /// and a `blocktest` offset outside the world is skipped.
    pub block_column: &'a [(BlockReadKey, BlockFacts)],
    /// The areas loaded from `areas.json`. A rule carrying `area` looks its
    /// name up here and checks the event's dimension and position against it
    /// (upstream's `addAreaCheck`); an empty list, or a name not present,
    /// never matches.
    pub areas: &'a [Area],
}

/// Decides one fresh join against the rules, in file order.
///
/// The `onjoin` moment: only rules written for it are read, and a join read
/// back from disk is left alone. The first matching rule decides; `continue`
/// keeps evaluating and a deny cannot be undone by a later rule, as upstream's
/// cancelled join cannot.
#[must_use]
pub fn decide_join(rules: &[Rule], spawn: Spawn<'_>) -> Decision {
    decide_join_acted(rules, spawn).decision
}

/// Decides one fresh join and runs its `changenumber` and phase actions.
///
/// The counter map updates inside the walk, as upstream's loop does (its
/// actions read and write the world's map as each rule runs), so a later
/// `continue` rule reads the changed value. A plain `deny` runs no actions
/// (upstream's DENY branch); `allow`/`default` run theirs.
#[must_use]
pub fn decide_join_acted(rules: &[Rule], spawn: Spawn<'_>) -> ActedDecision {
    decide_acted(rules, spawn, Moment::Join)
}

/// Decides one position check against the rules, in file order.
///
/// The `position` moment (upstream's default): only rules written for it are
/// read. Same precedence as [`decide_join`]; the caller maps a deny onto the
/// game's own `SpawnCheck::Fail`.
#[must_use]
pub fn decide_position(rules: &[Rule], spawn: Spawn<'_>) -> Decision {
    decide_position_acted(rules, spawn).decision
}

/// Decides one position check and runs its `changenumber` and phase actions,
/// exactly as [`decide_join_acted`] does for a join.
#[must_use]
pub fn decide_position_acted(rules: &[Rule], spawn: Spawn<'_>) -> ActedDecision {
    decide_acted(rules, spawn, Moment::Position)
}

/// One spawn decision and the counter and phase state its actions leave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActedDecision {
    /// The game-facing answer.
    pub decision: Decision,
    /// The named counters after the actions, sorted by name (the starting
    /// map when no action ran).
    pub numbers: Vec<(String, i32)>,
    /// The active phases after the actions, sorted (the starting set when no
    /// action ran).
    pub phases: Vec<String>,
}

/// The shared first-match/`continue` walk of both spawn decisions, running
/// each matching rule's `changenumber` and phase actions on the way.
fn decide_acted(rules: &[Rule], spawn: Spawn<'_>, moment: Moment) -> ActedDecision {
    let mut numbers = spawn.numbers.to_vec();
    let mut phases = spawn.phases.to_vec();
    let mut draws = spawn.randoms.iter();
    let mut denied = None;
    for rule in rules {
        let query = Spawn {
            numbers: &numbers,
            phases: &phases,
            ..spawn
        };
        if !rule.matches(query, moment, &mut draws) {
            continue;
        }
        if rule.outcome == Outcome::Deny {
            if denied.is_none() {
                denied = Some(Decision::Deny { rule: rule.index });
            }
        } else {
            for change in &rule.changes {
                change.run(&mut numbers);
            }
            for action in &rule.phase_changes {
                action.run(&mut phases);
            }
        }
        if !rule.again {
            break;
        }
    }
    ActedDecision {
        decision: denied.unwrap_or(Decision::Allow),
        numbers,
        phases,
    }
}

/// What a despawn check should do: the game's own three answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DespawnDecision {
    /// Leave vanilla's despawn rules to decide.
    Default,
    /// Despawn the mob now.
    Allow,
    /// Keep the mob.
    Deny,
}

/// Decides one despawn check against the rules, in file order.
///
/// Upstream's despawn loop writes the event's result for every matching rule
/// and only stops when a rule does not say `continue`, so a later match
/// overrides an earlier one (unlike a spawn, where a cancel is final).
#[must_use]
pub fn decide_despawn(rules: &[Rule], spawn: Spawn<'_>) -> DespawnDecision {
    let mut result = DespawnDecision::Default;
    let mut draws = spawn.randoms.iter();
    for rule in rules {
        if !rule.matches(spawn, Moment::Despawn, &mut draws) {
            continue;
        }
        result = match rule.outcome {
            Outcome::Default => DespawnDecision::Default,
            Outcome::Allow => DespawnDecision::Allow,
            Outcome::Deny => DespawnDecision::Deny,
        };
        if !rule.again {
            break;
        }
    }
    result
}

/// What a finalize check should do with the mob being finalized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinalizeDecision {
    /// Apply the actions and let the mob's own finalization run.
    Default,
    /// Apply the actions and skip finalization (`Flow::Cancel` keeps them).
    Allow,
    /// Stop the spawn (`spawn_cancelled`).
    Deny,
}

/// The actions to apply and the answer of one finalize check.
#[derive(Debug, Clone, PartialEq)]
pub struct FinalizePlan<'r> {
    /// What the game should do after the actions.
    pub decision: FinalizeDecision,
    /// The actions of every matching rule, in file order.
    pub actions: Vec<&'r FinalizeActions>,
}

/// Decides one finalize check against the rules, in file order.
///
/// Upstream's finalize loop applies every matching rule's actions until one
/// does not say `continue`, and its event flags accumulate: once a rule asked
/// for `allow` or `deny` the finalization stays cancelled, and a `deny` also
/// stops the spawn. A `deny` rule runs no actions (upstream's DENY branch);
/// `deny_with_actions` collapses to it in this port.
#[must_use]
pub fn decide_finalize<'r>(rules: &'r [Rule], spawn: Spawn<'_>) -> FinalizePlan<'r> {
    let mut cancelled = false;
    let mut spawn_cancelled = false;
    let mut actions = Vec::new();
    let mut draws = spawn.randoms.iter();
    for rule in rules {
        if !rule.matches(spawn, Moment::Finalize, &mut draws) {
            continue;
        }
        match rule.outcome {
            Outcome::Default => {}
            Outcome::Allow => cancelled = true,
            Outcome::Deny => {
                cancelled = true;
                spawn_cancelled = true;
            }
        }
        if rule.outcome != Outcome::Deny {
            actions.push(&rule.finalize);
        }
        if !rule.again {
            break;
        }
    }
    let decision = if spawn_cancelled {
        FinalizeDecision::Deny
    } else if cancelled {
        FinalizeDecision::Allow
    } else {
        FinalizeDecision::Default
    };
    FinalizePlan { decision, actions }
}

/// The moment a rule is asked at; a rule belongs to exactly one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Moment {
    /// A fresh entity joining the level (`decide_join`).
    Join,
    /// A mob spawn attempt's position check (`decide_position`).
    Position,
    /// A mob's despawn check (`decide_despawn`).
    Despawn,
    /// A made mob's finalization (`decide_finalize`).
    Finalize,
}

/// One slot a finalize rule may fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EquipSlot {
    /// The main hand (`helditem`).
    MainHand,
    /// The boots (`armorboots`).
    Feet,
    /// The leggings (`armorlegs`).
    Legs,
    /// The chestplate (`armorchest`).
    Chest,
    /// The helmet (`armorhelmet`).
    Head,
}

/// One attribute action of a finalize rule.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AttrChange {
    /// Set the base value.
    Set(f64),
    /// Multiply the base value.
    Multiply(f64),
    /// Add to the base value.
    Add(f64),
}

impl AttrChange {
    /// The base value this change writes, from the mob's current base.
    #[must_use]
    pub fn apply(self, base: f64) -> f64 {
        match self {
            Self::Set(value) => value,
            Self::Multiply(factor) => base * factor,
            Self::Add(amount) => base + amount,
        }
    }
}

/// The actions of one finalize rule this port can carry out.
///
/// Upstream also has actions this pin cannot express (a health write, an NBT
/// merge, AI edits, potions, phases, size, fire and commands); their keys stay
/// unsupported and make the rule inert, as every unread key does.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FinalizeActions {
    /// The stacks to put in their slots.
    pub equipment: Vec<(EquipSlot, String)>,
    /// The attribute base changes.
    pub attributes: Vec<(String, AttrChange)>,
    /// The tags to add.
    pub tags: Vec<String>,
    /// The custom name to give.
    pub custom_name: Option<String>,
}

impl Rule {
    /// Whether this rule carries a held-item condition (`helditem` and its
    /// family): the glue reads the nearest player's hands only then.
    pub fn names_hands(&self) -> bool {
        !self.main_hand.is_empty() || !self.off_hand.is_empty() || !self.both_hands.is_empty()
    }

    /// Whether this rule carries an armor-item condition (`helmet` and its
    /// family): the glue reads the nearest player's armor slots only then.
    pub fn names_armor(&self) -> bool {
        !self.helmet.is_empty()
            || !self.chestplate.is_empty()
            || !self.leggings.is_empty()
            || !self.boots.is_empty()
    }

    /// The block position this rule's `block` condition reads: the valid block
    /// position shifted by its `blockoffset` (none = no shift), or the nearest
    /// player's view-ray hit for the offset's `look` form.
    fn block_key(&self) -> BlockReadKey {
        match self.block_offset {
            Some(offset) if offset.look => BlockReadKey::Look(offset.offset()),
            Some(offset) => BlockReadKey::Offset(offset.offset()),
            None => BlockReadKey::Offset([0, 0, 0]),
        }
    }

    /// What this rule's count conditions need the glue to gather: nothing for
    /// an inert rule, mobs for any count, and the scaling numbers only when a
    /// count scales by them.
    fn count_needs(&self) -> CountNeeds {
        if !self.unsupported.is_empty() {
            return CountNeeds::default();
        }
        let mut needs = CountNeeds::default();
        for spec in [self.min_count.as_ref(), self.max_count.as_ref()]
            .into_iter()
            .flatten()
        {
            needs.mobs = true;
            needs.players |= spec.per_player;
            needs.chunks |= spec.per_chunk;
        }
        needs
    }

    /// Whether every condition of this rule matches `spawn`.
    ///
    /// `moment` selects which check is asking: a rule belongs to exactly one
    /// moment (join, position, despawn or finalize), and only that moment
    /// reads it. `draws` is the level's pre-drawn random sequence: a rule
    /// carrying `random` consumes one value, and only once every other
    /// condition has passed (the outcome is order-independent - the checks
    /// are all required - but the draw order is fixed here).
    fn matches(&self, spawn: Spawn<'_>, moment: Moment, draws: &mut std::slice::Iter<'_, f32>) -> bool {
        if !self.unsupported.is_empty() {
            return false;
        }
        let belongs = match moment {
            Moment::Join => self.when == When::OnJoin,
            Moment::Position => self.when == When::Position,
            Moment::Despawn => self.when == When::Despawn,
            Moment::Finalize => self.when == When::Finalize,
        };
        if !belongs {
            return false;
        }
        if moment == Moment::Join && spawn.loaded_from_disk {
            return false;
        }
        if !self.phases.iter().all(|phase| spawn.phases.contains(phase)) {
            return false;
        }
        if let Some(check) = &self.number
            && !check.expression.matches(counter(spawn.numbers, &check.name))
        {
            return false;
        }
        if let Some(weather) = self.weather
            && !weather.matches(spawn.weather)
        {
            return false;
        }
        if let Some(difficulty) = self.difficulty
            && !difficulty.matches(spawn.difficulty)
        {
            return false;
        }
        if let Some(min) = self.min_difficulty
            && !spawn.local_difficulty.is_some_and(|read| read >= min)
        {
            return false;
        }
        if let Some(max) = self.max_difficulty
            && !spawn.local_difficulty.is_some_and(|read| read <= max)
        {
            return false;
        }
        // Upstream's time checks (`addTimeCheck`, `addMinTimeCheck`,
        // `addMaxTimeCheck`): the level's day time modulo 24000, tested by
        // the `time` expression and compared inclusively with `mintime` and
        // `maxtime`. An unread clock never matches, as upstream's non-Level
        // world answers false.
        if self.time.is_some() || self.min_time.is_some() || self.max_time.is_some() {
            let Some(day_time) = spawn.day_time else {
                return false;
            };
            let time = day_time % 24000;
            if let Some(expression) = self.time
                && !expression.matches(time as i32)
            {
                return false;
            }
            if let Some(min) = self.min_time
                && time < i64::from(min)
            {
                return false;
            }
            if let Some(max) = self.max_time
                && time > i64::from(max)
            {
                return false;
            }
        }
        let mob = normalize_id(spawn.mob);
        let dimension = normalize_id(spawn.dimension);
        if let Some(mobs) = &self.mobs
            && !mobs.is_empty()
            && !mobs.contains(&mob)
        {
            return false;
        }
        let namespace = namespace(&mob);
        if let Some(mods) = &self.mods
            && !mods.is_empty()
            && !mods.iter().any(|name| name == namespace)
        {
            return false;
        }
        if let Some(dimensions) = &self.dimensions
            && !dimensions.is_empty()
            && !dimensions.contains(&dimension)
        {
            return false;
        }
        let y = spawn.pos[1] as i32;
        if self.min_height.is_some_and(|min| y < min) {
            return false;
        }
        if self.max_height.is_some_and(|max| y > max) {
            return false;
        }
        // Upstream's light checks read the chunk first and fail the condition
        // when it is not loaded, so a missing read never matches.
        if self.min_light.is_some()
            || self.max_light.is_some()
            || self.min_light_sky.is_some()
            || self.max_light_sky.is_some()
        {
            let Some(light) = spawn.light else {
                return false;
            };
            let block = i32::from(light.block);
            let sky = i32::from(light.sky);
            if self.min_light.is_some_and(|min| block < min)
                || self.max_light.is_some_and(|max| block > max)
                || self.min_light_sky.is_some_and(|min| sky < min)
                || self.max_light_sky.is_some_and(|max| sky > max)
            {
                return false;
            }
        }
        // Upstream's see-sky check (`addSeeSkyCheck`): `canSeeSkyFromBelowWater`
        // at the spawn position against the rule's boolean. An unread position
        // fails it either way - upstream's invalid-chunk guard returns false.
        if let Some(seesky) = self.seesky
            && spawn.seesky != Some(seesky)
        {
            return false;
        }
        // Upstream's cave check (`addCaveCheck`): `checkCave` at the spawn
        // position against the rule's boolean. An unread position fails it,
        // as upstream's invalid-chunk guard does.
        if let Some(cave) = self.cave
            && spawn.cave != Some(cave)
        {
            return false;
        }
        // Upstream's slime-chunk check (`addSlimeChunkCheck`): the chunk of the
        // spawn position against the rule's boolean. An unread chunk never
        // matches, as at every other unread condition.
        if let Some(slime) = self.slime
            && spawn.slime != Some(slime)
        {
            return false;
        }
        // Upstream's mob-class checks (`addHostileCheck`/`addPassiveCheck`):
        // `instanceof Enemy` and `instanceof Animal && !instanceof Enemy`,
        // compared with the rule's boolean. The baby check (`addBabyCheck`)
        // compares `LivingEntity.isBaby`, and a non-living entity answers
        // false in both directions (it never matches). An unread class never
        // matches either direction, the port's rule for every unread read.
        if let Some(wanted) = self.hostile
            && spawn.enemy != Some(wanted)
        {
            return false;
        }
        if let Some(wanted) = self.passive {
            let Some(passive) = spawn
                .animal
                .zip(spawn.enemy)
                .map(|(animal, enemy)| animal && !enemy)
            else {
                return false;
            };
            if passive != wanted {
                return false;
            }
        }
        if let Some(wanted) = self.baby
            && spawn.baby != Some(wanted)
        {
            return false;
        }
        // Upstream's structure check (`addStructureCheck`): the position must
        // reach any one of the named structures (`StructureCache` asks the
        // chunk's references). An unread position never matches, as at every
        // other unread condition.
        if let Some(structures) = &self.structures {
            let Some(reaching) = spawn.structures else {
                return false;
            };
            if !structures.iter().any(|id| reaching.contains(id)) {
                return false;
            }
        }
        // Upstream's has-structure check (`addHasStructureCheck`):
        // `StructureCache.isInAnyStructure(...) == c` over the same reaching
        // list. An unread position never matches either direction, as at every
        // other unread condition (upstream's null chunk reads false; notes.md
        // records the deviation).
        if let Some(wanted) = self.has_structure {
            let Some(reaching) = spawn.structures else {
                return false;
            };
            if reaching.is_empty() == wanted {
                return false;
            }
        }
        // Upstream's structure-tag check (`addStructureTagsCheck`): any one
        // of the reaching structures must belong to any one of the rule's
        // tags (the glue resolves the membership through the registry). An
        // unread position or tag table never matches.
        if let Some(tags) = &self.structure_tags {
            let Some(reached) = spawn.structure_tags else {
                return false;
            };
            if !tags.iter().any(|tag| reached.contains(tag)) {
                return false;
            }
        }
        // Upstream's area check (`addAreaCheck`): the named area must exist,
        // the event's dimension must be the area's, and the position inside
        // its shape. An unknown name never matches here (upstream drops the
        // check and the rule then matches everything; notes.md records the
        // deviation).
        if let Some(name) = &self.area {
            let Some(area) = spawn.areas.iter().find(|area| &area.name == name) else {
                return false;
            };
            if area.dimension != dimension {
                return false;
            }
            let at = [spawn.pos[0] as i32, spawn.pos[1] as i32, spawn.pos[2] as i32];
            if !area.contains(at) {
                return false;
            }
        }
        // Upstream's `block` check (`addBlocksCheck`): any entry matching the
        // block at the rule's position satisfies it - the valid position, one
        // below the mob, shifted by `blockoffset` (or the player's view-ray
        // hit for its `look` form); an unread position fails it.
        if !self.blocks.is_empty() {
            let key = self.block_key();
            let Some(facts) = spawn
                .block_column
                .iter()
                .find(|(known, _)| *known == key)
                .map(|(_, facts)| facts)
            else {
                return false;
            };
            if !self.blocks.iter().any(|entry| entry.matches(facts)) {
                return false;
            }
        }
        // Upstream's `blocktest` check (`addBlockTestCheck`): any entry whose
        // own y-range scan finds a match satisfies it.
        if !self.block_tests.is_empty()
            && !self
                .block_tests
                .iter()
                .any(|test| check_block_test(test, spawn.block_column))
        {
            return false;
        }
        // Upstream's count checks (`addMinCountCheck`/`addMaxCountCheck`): the
        // level's mobs are counted at the event and compared with the bound,
        // `>=` for the minimum and a strict `<` for the maximum.
        if let Some(spec) = &self.min_count
            && !spec.matches_min(spawn.counts, spawn.mob)
        {
            return false;
        }
        if let Some(spec) = &self.max_count
            && !spec.matches_max(spawn.counts, spawn.mob)
        {
            return false;
        }
        // Upstream's distance checks (`addMinDistCheck`/`addMaxDistCheck`):
        // the squared block distance from the spawn to the nearest player,
        // `>= v*v` for the minimum (no player passes) and `<= v*v` for the
        // maximum (no player fails). Both sides are block positions, as
        // `BlockPos.distSqr` compares them.
        if self.min_dist.is_some() || self.max_dist.is_some() {
            let at = [spawn.pos[0] as i32, spawn.pos[1] as i32, spawn.pos[2] as i32];
            let squared = spawn
                .nearest_player
                .map(|player| block_distance_sqr(at, player));
            if let Some(bound) = self.min_dist
                && !squared.is_none_or(|distance| distance >= f64::from(bound * bound))
            {
                return false;
            }
            if let Some(bound) = self.max_dist
                && !squared.is_some_and(|distance| distance <= f64::from(bound * bound))
            {
                return false;
            }
        }
        // Upstream's spawn-distance checks (`addMinSpawnDistCheck`/
        // `addMaxSpawnDistCheck`): the squared block distance from the spawn
        // to the shared world spawn, `>= v*v` for the minimum and `<= v*v`
        // for the maximum. An unread shared spawn never matches either.
        if self.min_spawn_dist.is_some() || self.max_spawn_dist.is_some() {
            let at = [spawn.pos[0] as i32, spawn.pos[1] as i32, spawn.pos[2] as i32];
            let squared = spawn
                .shared_spawn
                .map(|shared| block_distance_sqr(at, shared));
            if let Some(bound) = self.min_spawn_dist
                && !squared.is_some_and(|distance| distance >= f64::from(bound * bound))
            {
                return false;
            }
            if let Some(bound) = self.max_spawn_dist
                && !squared.is_some_and(|distance| distance <= f64::from(bound * bound))
            {
                return false;
            }
        }
        // Upstream's armor checks (`addHelmetCheck` and its family, all
        // `addArmorCheck`): the nearest player's armor slots by id. A null
        // player, an empty slot or no match answers `lacking`, exactly as
        // the hand forms do below.
        if self.names_armor() {
            let armor = spawn.armor.unwrap_or_default();
            for (checks, worn) in [
                (&self.helmet, armor.head),
                (&self.chestplate, armor.chest),
                (&self.leggings, armor.legs),
                (&self.boots, armor.feet),
            ] {
                for check in checks {
                    let matched = worn.is_some_and(|id| check.matches(id));
                    if matched == check.lacking {
                        return false;
                    }
                }
            }
        }
        // Upstream's held-item checks (`addHeldItemCheck`,
        // `addOffHandItemCheck`, `addBothHandsItemCheck`): the nearest
        // player's hand items by id. With no player in range the positive
        // forms fail and the `lack...` forms pass, as upstream's null player
        // answers `return lacking`.
        if self.names_hands() {
            let hands = spawn.hands.unwrap_or_default();
            for check in &self.main_hand {
                let matched = hands.main.is_some_and(|held| check.matches(held));
                if matched == check.lacking {
                    return false;
                }
            }
            for check in &self.off_hand {
                let matched = hands.off.is_some_and(|held| check.matches(held));
                if matched == check.lacking {
                    return false;
                }
            }
            for check in &self.both_hands {
                let matched = hands.main.is_some_and(|held| check.matches(held))
                    || hands.off.is_some_and(|held| check.matches(held));
                if !matched {
                    return false;
                }
            }
        }
        // Upstream's scoreboard-tag checks (`addAllScoreboardTagsCheck`,
        // `addAnyScoreboardTagsCheck`): the event entity's own tags, all-of
        // for the first key and any-of for the second. A non-living entity or
        // an unread one never matches - upstream returns false when the
        // entity is no `LivingEntity`.
        if self.scoreboard_tags_all.is_some() || self.scoreboard_tags_any.is_some() {
            let Some(tags) = spawn.entity_tags else {
                return false;
            };
            if let Some(wanted) = &self.scoreboard_tags_all
                && !wanted.iter().all(|tag| tags.contains(tag))
            {
                return false;
            }
            if let Some(wanted) = &self.scoreboard_tags_any
                && !wanted.iter().any(|tag| tags.contains(tag))
            {
                return false;
            }
        }
        // Upstream's addRandomCheck (`rnd.nextFloat() < r`) runs last here:
        // a rule whose earlier conditions failed consumes no draw, and an
        // exhausted sequence (an unread level) fails the condition closed.
        if let Some(bound) = self.random
            && !draws.next().is_some_and(|draw| *draw < bound)
        {
            return false;
        }
        true
    }
}

/// The namespace of a normalised id (`minecraft` for `minecraft:zombie`).
fn namespace(id: &str) -> &str {
    id.split_once(':').map_or(id, |(namespace, _)| namespace)
}

/// The squared distance between two block positions, as `BlockPos.distSqr`
/// (`Vec3i.distSqr`: Java's wrapping `int` differences, squared as doubles).
fn block_distance_sqr(a: [i32; 3], b: [i32; 3]) -> f64 {
    let dx = f64::from(a[0].wrapping_sub(b[0]));
    let dy = f64::from(a[1].wrapping_sub(b[1]));
    let dz = f64::from(a[2].wrapping_sub(b[2]));
    dx * dx + dy * dy + dz * dz
}

/// One named counter's value; a name that was never set is 0, as upstream's
/// `DataStorage.getNumber` (`getOrDefault(name, 0)`) answers.
fn counter(numbers: &[(String, i32)], name: &str) -> i32 {
    numbers
        .iter()
        .find(|(counter, _)| counter == name)
        .map_or(0, |(_, value)| *value)
}

/// Whether a rule entry names `damage_type`, by path: `minecraft:lava` and
/// `lava` both name lava, as upstream compares `DamageSource.getMsgId()` (the
/// type's path) with the entry as written.
fn damage_type_named(entry: &str, damage_type: &str) -> bool {
    let path = |id: &str| {
        id.rsplit(':')
            .next()
            .unwrap_or(id)
            .trim()
            .to_ascii_lowercase()
    };
    path(entry) == path(damage_type)
}

// ---- loot.json ----

/// One item a loot rule adds, with its chance and count range.
///
/// `chance` is the probability that the entry drops at all (0 to 1); `min` and
/// `max` bound the count, inclusive. `max == min` means a fixed count.
#[derive(Debug, Clone, PartialEq)]
pub struct LootItem {
    /// The normalised item id (`minecraft:diamond`).
    pub item: String,
    /// The probability of dropping, 0 to 1.
    pub chance: f64,
    /// The lowest count, inclusive.
    pub min: u32,
    /// The highest count, inclusive.
    pub max: u32,
    /// Upstream `itemcount` tiers: the `(min, max)` count for Looting 0, 1,
    /// 2, …; the last tier repeats for a higher level.
    pub counts: Option<Vec<(u32, u32)>>,
}

/// One parsed `loot.json` entry.
///
/// A rule with a non-empty [`LootRule::unsupported`] list never matches: the
/// port cannot honour a condition or action it cannot read, so it leaves the
/// rolled drops alone.
#[derive(Debug, Clone, PartialEq)]
pub struct LootRule {
    /// Position in the file, for `/incontrol reload` reports.
    pub index: usize,
    /// Entity ids that match, any of them.
    pub mobs: Option<Vec<String>>,
    /// Namespaces of the entity or block id, any of them.
    pub mods: Option<Vec<String>>,
    /// Block ids that match, any of them.
    pub blocks: Option<Vec<String>>,
    /// Dimension ids that match, any of them.
    pub dimensions: Option<Vec<String>>,
    /// The lowest block y that matches, inclusive.
    pub min_height: Option<i32>,
    /// The highest block y that matches, inclusive.
    pub max_height: Option<i32>,
    /// The smallest block distance to the shared world spawn that matches,
    /// inclusive.
    pub min_spawn_dist: Option<f32>,
    /// The largest block distance to the shared world spawn that matches,
    /// inclusive.
    pub max_spawn_dist: Option<f32>,
    /// The lowest block light that matches, inclusive (upstream's `minlight`).
    pub min_light: Option<i32>,
    /// The highest block light that matches, inclusive (`maxlight`).
    pub max_light: Option<i32>,
    /// The lowest sky light that matches, inclusive (`minlight_sky`).
    pub min_light_sky: Option<i32>,
    /// The highest sky light that matches, inclusive (`maxlight_sky`).
    pub max_light_sky: Option<i32>,
    /// The `time` condition, if the rule carries one: an expression over the
    /// time of day (`dayTime % 24000`), the same grammar as [`Rule::time`].
    pub time: Option<NumberExpr>,
    /// The `mintime` condition: lowest matching time of day, inclusive
    /// (upstream's `(dayTime % 24000) >= mintime`).
    pub min_time: Option<i32>,
    /// The `maxtime` condition: highest matching time of day, inclusive
    /// (upstream's `(dayTime % 24000) <= maxtime`).
    pub max_time: Option<i32>,
    /// The `difficulty` condition, if the rule carries one: the level must
    /// have exactly that difficulty (upstream's `addDifficultyCheck`).
    pub difficulty: Option<Difficulty>,
    /// The `mindifficulty` condition: the local effective difficulty at the
    /// roll origin must be at least this (`>=`, inclusive).
    pub min_difficulty: Option<f32>,
    /// The `maxdifficulty` condition: the local effective difficulty at the
    /// roll origin must be at most this (`<=`, inclusive).
    pub max_difficulty: Option<f32>,
    /// The main-hand item checks: `helditem`, upstream's alias
    /// `playerhelditem`, and `lackhelditem` (each a [`SlotRule`]). Upstream's
    /// loot factory registers the two positive forms; the `lack...` form is
    /// this port's extension (upstream reports it as an invalid keyword and
    /// ignores it).
    pub main_hand: Vec<SlotRule>,
    /// The off-hand checks: `offhanditem` and `lackoffhanditem` (the latter
    /// an extension, as above).
    pub off_hand: Vec<SlotRule>,
    /// The `bothhandsitem` checks: either hand must match.
    pub both_hands: Vec<SlotRule>,
    /// Upstream's `source` list: the damage type message ids that match
    /// (`addSourceCheck`: `source.getMsgId()` in the set). Entries are
    /// compared by path, so `minecraft:lava` and `lava` both name lava.
    pub sources: Option<Vec<String>>,
    /// Upstream's `explosion` flag: true matches an explosion damage source,
    /// false any other (or none): `addExplosionCheck`'s `is(EXPLOSION)`.
    pub explosion: Option<bool>,
    /// Upstream's `projectile` flag. Upstream's `addProjectileCheck` tests
    /// the explosion damage type in both branches (a copy-paste defect); this
    /// port answers whether the direct entity is a projectile instead.
    pub projectile: Option<bool>,
    /// Upstream's `fire` flag: true matches `minecraft:in_fire`
    /// (`addFireCheck`'s `is(IN_FIRE)`), false any other (or none).
    pub fire: Option<bool>,
    /// Upstream's `magic` flag: true matches `minecraft:magic`
    /// (`addMagicCheck`'s `is(MAGIC)`), false any other (or none).
    pub magic: Option<bool>,
    /// Upstream's `biome` list: the rule applies only while the biome at the
    /// roll origin is one of these ids (`addBiomesCheck`, any-of; bare ids
    /// gain `minecraft:` as every other condition id does).
    pub biomes: Option<Vec<String>>,
    /// Upstream's `biometags` list: the rule applies only while the origin
    /// biome is in any one of these biome tags (`addBiomeTagCheck`, any-of;
    /// a leading `#` is accepted and stripped).
    pub biome_tags: Option<Vec<String>>,
    /// Upstream's `structure` list: the rule applies only while the roll
    /// origin reaches one of these structure ids (`addStructureCheck`, any-of;
    /// ids are compared as written, as the spawn rule compares them).
    pub structures: Option<Vec<String>>,
    /// Upstream's `hasstructure` flag: the origin must reach any structure
    /// (`true`) or none (`false`) - `addHasStructureCheck`'s
    /// `StructureCache.isInAnyStructure(...) == c`, over the same reaching
    /// list as [`LootRule::structures`]; an unread position never matches.
    pub has_structure: Option<bool>,
    /// Upstream's `structuretags` list: the rule applies only while a
    /// structure reaching the origin belongs to any one of these structure
    /// tags (`addStructureTagsCheck`, any-of; tags are compared as written,
    /// as the spawn rule compares them). An unread position or tag table
    /// never matches.
    pub structure_tags: Option<Vec<String>>,
    /// The `random` condition, if the rule carries one: one draw from the
    /// loot stream must fall below this bound (upstream's `addRandomCheck`,
    /// `rnd.nextFloat() < r`). `nextFloat()` is in `[0, 1)`, so a 0 bound
    /// never passes and a 1 bound always does.
    pub random: Option<f32>,
    /// Phase names this rule needs active, all of them; empty means every
    /// phase (upstream filters its loot rules by the world's phases too).
    pub phases: Vec<String>,
    /// The `number` condition, if the rule carries one: the named counter must
    /// pass the expression (a name that was never set reads 0).
    pub number: Option<NumberCheck>,
    /// Clear every rolled stack before the adds (`replace`, `remove: true`,
    /// `removeall` or `result: deny`).
    pub clear: bool,
    /// Item ids to take out of the rolled stacks.
    pub remove: Vec<String>,
    /// Items to add, in file order.
    pub adds: Vec<LootItem>,
    /// Upstream's rule-level `itemcount` tiers, used by `item` adds that have
    /// no tiers of their own.
    pub itemcount: Option<Vec<(u32, u32)>>,
    /// Upstream's `nbt`: a JSON object stored as `minecraft:custom_data` on
    /// every added stack.
    pub nbt: Option<String>,
    /// Upstream's `continue`: keep evaluating later loot rules.
    pub again: bool,
    /// Keys and values this port cannot evaluate; they make the rule inert.
    pub unsupported: Vec<String>,
}

/// The rules of one successfully parsed `loot.json` file.
#[derive(Debug, Clone, PartialEq)]
pub struct LootLoaded {
    /// Parsed rules in file order.
    pub rules: Vec<LootRule>,
    /// One line per skipped rule, inert condition or unknown item.
    pub warnings: Vec<String>,
}

/// The damage source of one loot roll, as the `source` and flag conditions
/// read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DamageInfo<'a> {
    /// The damage type's id (`minecraft:player_attack`), from
    /// `HurtSource::damage_type`. `source` compares its path with the rule's
    /// entries, as upstream compares `DamageSource.getMsgId()`.
    pub damage_type: &'a str,
    /// Whether the damage source's direct entity is a projectile
    /// (`ServerHost::projectile` answers one): the corrected `projectile` flag.
    pub projectile: bool,
}

/// What one set of rolled drops looks like to the loot engine.
#[derive(Debug, Clone, Copy)]
pub struct LootQuery<'a> {
    /// The mob that died (`minecraft:zombie`), when a mob dropped these.
    pub mob: Option<&'a str>,
    /// The block that broke (`minecraft:stone`), when a block dropped these.
    pub block: Option<&'a str>,
    /// The dimension id (`minecraft:overworld`).
    pub dimension: &'a str,
    /// The block position of the roll's origin: the dying mob or the broken
    /// block (upstream's event position, truncated like the spawn position).
    pub at: [i32; 3],
    /// The shared world spawn's block position (`LevelData.RespawnData`), or
    /// `None` when the level could not be read.
    pub shared_spawn: Option<[i32; 3]>,
    /// The block and sky light at the roll origin, or `None` when the level
    /// could not be read: a light condition never matches an unread light, as
    /// upstream's invalid-chunk guard fails every light check.
    pub light: Option<Light>,
    /// The level's day time (`Level.getDayTime`, the Overworld clock every
    /// level shares), or `None` when the level could not be read. A rule
    /// carrying `time`/`mintime`/`maxtime` reads it, and an unread clock never
    /// matches (upstream's non-`Level` world answers false).
    pub day_time: Option<i64>,
    /// The level's difficulty (`Level.getDifficulty`), or `None` when the
    /// level could not be read: a `difficulty` condition never matches an
    /// unread level.
    pub difficulty: Option<Difficulty>,
    /// The local effective difficulty at the roll origin
    /// (`getCurrentDifficultyAt(pos).getEffectiveDifficulty()`), or `None`
    /// when the level could not be read. Only a rule carrying
    /// `mindifficulty`/`maxdifficulty` reads it, and an unread value never
    /// matches.
    pub local_difficulty: Option<f32>,
    /// The killer player's hand items, read only when a loot rule names a
    /// hand condition. Upstream's loot query answers the ATTACKING player
    /// (`LootRule.EVENT_QUERY.getPlayer` is `ATTACKING_ENTITY` when it is a
    /// player), so the glue reads that player's hands, not the nearest one's.
    /// `None` then means no player was known (or nothing was read): a
    /// held-item rule reads empty hands, so its positive forms fail and its
    /// `lack...` forms pass, as upstream's null player does.
    pub hands: Option<HandItems<'a>>,
    /// The death's damage source, read only when a loot rule names one of
    /// the damage conditions (`source`, `explosion`, `projectile`, `fire`,
    /// `magic`). Upstream's loot query answers
    /// `LootContextParams.DAMAGE_SOURCE`; a command kill or a block break
    /// with no source is `None`, where the positive flags fail and the false
    /// ones pass (upstream's null source).
    pub damage: Option<DamageInfo<'a>>,
    /// The biome id at the roll origin (`minecraft:the_end`), read only when
    /// a loot rule names `biome` or `biometags`. Upstream's `addBiomesCheck`
    /// compares it with the rule's entries; `None` means the level could not
    /// answer, and a biome condition never matches an unread biome.
    pub biome: Option<&'a str>,
    /// The rule-named biome tags the origin biome is in, resolved by the
    /// glue through the level's tag tables and read only when a loot rule
    /// names `biometags`. Upstream's `addBiomeTagCheck` passes when the biome
    /// is in any one of the rule's tags; `None` means nothing was resolved and
    /// a tag condition never matches it.
    pub biome_tags: Option<&'a [String]>,
    /// The structure ids reaching the roll origin (`structures_at`: each
    /// structure whose start's box or one of whose placed pieces holds it),
    /// read only when a loot rule names `structure` or `hasstructure`.
    /// Upstream asks the chunk's structure references; `None` means the level
    /// could not answer (an unloaded chunk, or references it cannot resolve),
    /// and a structure condition never matches it.
    pub structures: Option<&'a [String]>,
    /// The rule-named structure tags at least one reaching structure belongs
    /// to, resolved by the glue through the structure registry and read only
    /// when a loot rule names `structuretags`. Upstream's
    /// `addStructureTagsCheck` passes when any reaching structure is in any
    /// one of the rule's tags; `None` means nothing was resolved (an unread
    /// position or no tag table) and a tag condition never matches it.
    pub structure_tags: Option<&'a [String]>,
    /// The killer's Looting level (0 when there is no player or weapon).
    pub looting: u32,
    /// The phase names active now; a rule that names phases applies only when
    /// all of them are here.
    pub phases: &'a [String],
    /// The named counters active now, sorted by name; a missing name reads 0.
    pub numbers: &'a [(String, i32)],
}

/// One stack a matching loot rule adds, with its optional `nbt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LootStack {
    /// The normalised item id.
    pub item: String,
    /// The drawn count.
    pub count: u32,
    /// The rule's `nbt`, as JSON text, for `minecraft:custom_data`.
    pub nbt: Option<String>,
}

/// What one matching loot rule asks the glue to do, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LootOp {
    /// Drop nothing that has been rolled so far.
    Clear,
    /// Take these item ids out of the rolled stacks.
    Remove(Vec<String>),
    /// Append these stacks.
    Add(Vec<LootStack>),
}

/// The resolution of the `chance` draw: one in a thousand.
pub const CHANCE_STEPS: u32 = 1000;
/// The resolution of one `random` draw: `java.util.Random.nextFloat()` is a
/// 24-bit value over `2^24`.
const RANDOM_STEPS: u32 = 1 << 24;
/// The largest count a drop entry may ask for, a guard against a typo.
const MAX_COUNT: u32 = 1_000_000;

fn parse_loot_rule(index: usize, keys: Vec<(String, Json)>) -> Result<LootRule, String> {
    let mut rule = LootRule {
        index,
        mobs: None,
        mods: None,
        blocks: None,
        dimensions: None,
        min_height: None,
        max_height: None,
        min_spawn_dist: None,
        max_spawn_dist: None,
        min_light: None,
        max_light: None,
        min_light_sky: None,
        max_light_sky: None,
        time: None,
        min_time: None,
        max_time: None,
        difficulty: None,
        min_difficulty: None,
        max_difficulty: None,
        main_hand: Vec::new(),
        off_hand: Vec::new(),
        both_hands: Vec::new(),
        sources: None,
        explosion: None,
        projectile: None,
        fire: None,
        magic: None,
        biomes: None,
        biome_tags: None,
        structures: None,
        has_structure: None,
        structure_tags: None,
        random: None,
        phases: Vec::new(),
        number: None,
        clear: false,
        remove: Vec::new(),
        adds: Vec::new(),
        itemcount: None,
        nbt: None,
        again: false,
        unsupported: Vec::new(),
    };
    for (key, value) in collapse_duplicates(keys) {
        match key.as_str() {
            "mob" => {
                let mut ids = Vec::new();
                for id in string_list(&key, value)? {
                    if let Some(tag) = id.trim().strip_prefix('#') {
                        let tag = normalize_id(tag);
                        rule.unsupported.push(format!("mob tag #{tag}"));
                    } else {
                        ids.push(normalize_id(&id));
                    }
                }
                rule.mobs = Some(ids);
            }
            "mod" => {
                let mods: Vec<String> = string_list(&key, value)?
                    .into_iter()
                    .map(|name| name.trim().to_ascii_lowercase())
                    .collect();
                rule.mods = Some(mods);
            }
            "block" => {
                let mut blocks = Vec::new();
                for id in string_list(&key, value)? {
                    if let Some(tag) = id.trim().strip_prefix('#') {
                        let tag = normalize_id(tag);
                        rule.unsupported.push(format!("block tag #{tag}"));
                    } else {
                        blocks.push(normalize_id(&id));
                    }
                }
                rule.blocks = Some(blocks);
            }
            "dimension" => {
                let dimensions = string_list(&key, value)?
                    .into_iter()
                    .map(|id| normalize_id(&id))
                    .collect();
                rule.dimensions = Some(dimensions);
            }
            // The event's own block position, read as the spawn rule reads
            // its position: upstream's LootRule query answers the dying
            // entity's position (`LootRule.EVENT_QUERY.getPos`), and the
            // height bounds compare it inclusively.
            "minheight" | "maxheight" => {
                let Json::Number(number) = value else {
                    return Err(format!("`{key}` must be a number"));
                };
                if key == "minheight" {
                    rule.min_height = Some(number as i32);
                } else {
                    rule.max_height = Some(number as i32);
                }
            }
            // RuleKeys.MINSPAWNDIST/MAXSPAWNDIST are registered by LootRule
            // too: the squared block distance from the event position to the
            // shared world spawn, `>= v*v` for the minimum and `<= v*v` for
            // the maximum.
            "minspawndist" | "maxspawndist" => {
                let Json::Number(number) = value else {
                    return Err(format!("`{key}` must be a number"));
                };
                if key == "minspawndist" {
                    rule.min_spawn_dist = Some(number as f32);
                } else {
                    rule.max_spawn_dist = Some(number as f32);
                }
            }
            // LootRule registers the light conditions too (RuleKeys.MINLIGHT/
            // MAXLIGHT and their sky forms): block or sky light at the roll
            // origin, compared inclusively as the spawn rule compares it.
            "minlight" | "maxlight" | "minlight_sky" | "maxlight_sky" => {
                let Json::Number(number) = value else {
                    return Err(format!("`{key}` must be a number"));
                };
                let bound = number as i32;
                match key.as_str() {
                    "minlight" => rule.min_light = Some(bound),
                    "maxlight" => rule.max_light = Some(bound),
                    "minlight_sky" => rule.min_light_sky = Some(bound),
                    _ => rule.max_light_sky = Some(bound),
                }
            }
            // LootRule registers the time conditions too (RuleKeys.TIME/
            // MINTIME/MAXTIME through the shared factory): the day time
            // modulo 24000 tested by an expression (the same
            // `Tools.parseExpression` grammar as `number`) or bounded
            // inclusively, exactly as the spawn rule reads it.
            "time" => {
                let Json::String(expression) = value else {
                    return Err("`time` must be a string expression".to_owned());
                };
                rule.time = Some(parse_expression(&expression)?);
            }
            "mintime" | "maxtime" => {
                let Json::Number(number) = value else {
                    return Err(format!("`{key}` must be a number"));
                };
                if key == "mintime" {
                    rule.min_time = Some(number as i32);
                } else {
                    rule.max_time = Some(number as i32);
                }
            }
            // Upstream's difficulty condition (`RuleKeys.DIFFICULTY`) and the
            // local bounds (`MINDIFFICULTY`/`MAXDIFFICULTY`): the same arms as
            // the spawn rule, because LootRule shares its condition factory.
            "difficulty" => {
                let Json::String(text) = value else {
                    return Err("`difficulty` must be a string".to_owned());
                };
                match Difficulty::parse(&text) {
                    Some(difficulty) => rule.difficulty = Some(difficulty),
                    None => rule.unsupported.push(format!("difficulty={text}")),
                }
            }
            "mindifficulty" | "maxdifficulty" => {
                let Json::Number(number) = value else {
                    return Err(format!("`{key}` must be a number"));
                };
                if key == "mindifficulty" {
                    rule.min_difficulty = Some(number as f32);
                } else {
                    rule.max_difficulty = Some(number as f32);
                }
            }
            // Upstream's held-item conditions, the spawn rule's family: the
            // loot factory registers HELDITEM/PLAYER_HELDITEM/OFFHANDITEM/
            // BOTHHANDSITEM, and its event query answers the attacking player.
            // The lack forms are this port's extension (see LootRule's field
            // docs).
            "helditem" | "playerhelditem" => rule
                .main_hand
                .push(slot_rule(&key, value, false, &mut rule.unsupported)?),
            "lackhelditem" => rule
                .main_hand
                .push(slot_rule(&key, value, true, &mut rule.unsupported)?),
            "offhanditem" => rule
                .off_hand
                .push(slot_rule(&key, value, false, &mut rule.unsupported)?),
            "lackoffhanditem" => rule
                .off_hand
                .push(slot_rule(&key, value, true, &mut rule.unsupported)?),
            "bothhandsitem" => rule
                .both_hands
                .push(slot_rule(&key, value, false, &mut rule.unsupported)?),
            // Upstream's damage-source conditions, all registered by
            // LootRule's factory (RuleKeys.SOURCE as a multi list,
            // EXPLOSION/PROJECTILE/FIRE/MAGIC as booleans) and all read from
            // the death's DAMAGE_SOURCE.
            "source" => rule.sources = Some(string_list(&key, value)?),
            "explosion" | "projectile" | "fire" | "magic" => {
                let Json::Bool(flag) = value else {
                    return Err(format!("`{key}` must be true or false"));
                };
                match key.as_str() {
                    "explosion" => rule.explosion = Some(flag),
                    "projectile" => rule.projectile = Some(flag),
                    "fire" => rule.fire = Some(flag),
                    _ => rule.magic = Some(flag),
                }
            }
            // Upstream's biome conditions, both registered as multis by
            // LootRule's factory (RuleKeys.BIOME, BIOMETAGS): the origin
            // biome's id list (`addBiomesCheck`) and the biome tags it must be
            // in (`addBiomeTagCheck`, any of them). Tag entries are written
            // with the campaign's `#` convention and normalised like every
            // other id.
            "biome" => {
                rule.biomes = Some(
                    string_list(&key, value)?
                        .into_iter()
                        .map(|id| normalize_id(&id))
                        .collect(),
                );
            }
            "biometags" => {
                rule.biome_tags = Some(
                    string_list(&key, value)?
                        .into_iter()
                        .map(|tag| {
                            let tag = tag.trim();
                            normalize_id(tag.strip_prefix('#').unwrap_or(tag))
                        })
                        .collect(),
                );
            }
            // Upstream's structure conditions, both registered by LootRule's
            // factory (RuleKeys.STRUCTURE as a multi, HASSTRUCTURE as a
            // boolean): the reaching structure ids at the roll origin must
            // include any listed one (`addStructureCheck`), or must be empty
            // or not for the boolean (`addHasStructureCheck`). The ids are kept
            // as written, as the spawn rule keeps its own.
            "structure" => rule.structures = Some(string_list(&key, value)?),
            "hasstructure" => {
                let Json::Bool(flag) = value else {
                    return Err("`hasstructure` must be true or false".to_owned());
                };
                rule.has_structure = Some(flag);
            }
            // Upstream's structure-tag condition (`RuleKeys.STRUCTURETAGS`,
            // a multi): any one of the reaching structures must belong to any
            // one of the named tags (`addStructureTagsCheck`). The glue
            // resolves the membership through the structure registry, as the
            // spawn path does.
            "structuretags" => rule.structure_tags = Some(string_list(&key, value)?),
            // Upstream's random condition (`RuleKeys.RANDOM`): one draw from
            // the stream must fall below the bound (`rnd.nextFloat() < r`),
            // the same arm as the spawn rule.
            "random" => {
                let Json::Number(number) = value else {
                    return Err("`random` must be a number".to_owned());
                };
                rule.random = Some(number as f32);
            }
            "phase" => rule.phases = phase_list(&key, value)?,
            // The same shared condition factory applies to loot rules, so a
            // `number` gates a loot rule exactly as it gates a spawn rule.
            "number" => rule.number = Some(number_check(&key, value)?),
            "drops" | "add" => {
                let Json::Array(entries) = value else {
                    return Err(format!("`{key}` must be a list of drop objects"));
                };
                for entry in entries {
                    let (drop, unsupported) = parse_loot_entry(entry)?;
                    rule.adds.push(drop);
                    rule.unsupported.extend(unsupported);
                }
            }
            // Upstream's loot action: `item` adds one of each, with the count
            // from `itemcount`. That count depends on the looting level, which
            // this port cannot reproduce, so `itemcount` makes the rule inert.
            "item" => {
                for id in string_list(&key, value)? {
                    rule.adds.push(LootItem {
                        item: normalize_id(&id),
                        chance: 1.0,
                        min: 1,
                        max: 1,
                        counts: None,
                    });
                }
            }
            "itemcount" => {
                let Json::String(text) = value else {
                    return Err("`itemcount` must be a string".to_owned());
                };
                match parse_count_tiers(&text) {
                    Some(tiers) => rule.itemcount = Some(tiers),
                    None => rule.unsupported.push(format!("itemcount={text}")),
                }
            }
            "nbt" => match value {
                Json::Object(_) => rule.nbt = Some(value.to_json()),
                other => rule.unsupported.push(format!("nbt={}", other.to_json())),
            },
            "replace" => {
                let Json::Bool(value) = value else {
                    return Err("`replace` must be true or false".to_owned());
                };
                rule.clear |= value;
            }
            "removeall" => {
                let Json::Bool(value) = value else {
                    return Err("`removeall` must be true or false".to_owned());
                };
                rule.clear |= value;
            }
            "remove" => match value {
                Json::Bool(value) => rule.clear |= value,
                Json::String(_) | Json::Array(_) => {
                    rule.remove.extend(
                        string_list(&key, value)?
                            .into_iter()
                            .map(|id| normalize_id(&id)),
                    );
                }
                _ => return Err("`remove` must be true, false, a string or a list".to_owned()),
            },
            "result" => {
                let Json::String(name) = value else {
                    return Err("`result` must be a string".to_owned());
                };
                let lower = name.to_ascii_lowercase();
                match lower.as_str() {
                    "deny" => rule.clear = true,
                    "allow" | "default" => {}
                    other => rule.unsupported.push(format!("result={other}")),
                }
            }
            "continue" => {
                let Json::Bool(value) = value else {
                    return Err("`continue` must be true or false".to_owned());
                };
                rule.again = value;
            }
            other => rule.unsupported.push(other.to_owned()),
        }
    }
    Ok(rule)
}

/// One `drops` entry, plus the keys inside it this port cannot read.
fn parse_loot_entry(value: Json) -> Result<(LootItem, Vec<String>), String> {
    let Json::Object(keys) = value else {
        return Err("a `drops` entry must be an object".to_owned());
    };
    let mut item = None;
    let mut chance = 1.0;
    let mut min = 1;
    let mut max = None;
    let mut counts = None;
    let mut unsupported = Vec::new();
    for (key, value) in collapse_duplicates(keys) {
        match key.as_str() {
            "item" => {
                let Json::String(id) = value else {
                    return Err("`drops.item` must be a string".to_owned());
                };
                item = Some(normalize_id(&id));
            }
            "itemcount" | "counts" => {
                let Json::String(text) = value else {
                    return Err(format!("`drops.{key}` must be a string"));
                };
                match parse_count_tiers(&text) {
                    Some(tiers) => counts = Some(tiers),
                    None => unsupported.push(format!("drops.{key}={text}")),
                }
            }
            "chance" => {
                let Json::Number(number) = value else {
                    return Err("`drops.chance` must be a number".to_owned());
                };
                if !(0.0..=1.0).contains(&number) {
                    return Err(format!(
                        "`drops.chance` must be between 0 and 1, got {number}"
                    ));
                }
                chance = number;
            }
            "min" | "max" => {
                let Json::Number(number) = value else {
                    return Err(format!("`drops.{key}` must be a number"));
                };
                let count = count_value(&key, number)?;
                if key == "min" {
                    min = count;
                } else {
                    max = Some(count);
                }
            }
            other => unsupported.push(format!("drops.{other}")),
        }
    }
    let item = item.ok_or("a `drops` entry needs an `item`")?;
    let max = max.unwrap_or(min);
    if max < min {
        return Err(format!("`drops.max` ({max}) is below `drops.min` ({min})"));
    }
    Ok((
        LootItem {
            item,
            chance,
            min,
            max,
            counts,
        },
        unsupported,
    ))
}

/// A whole item count: not negative, not fractional, and not absurd.
fn count_value(key: &str, number: f64) -> Result<u32, String> {
    if number.fract() != 0.0 || number < 0.0 || number > f64::from(MAX_COUNT) {
        return Err(format!(
            "`drops.{key}` must be a whole number from 0 to {MAX_COUNT}, got {number}"
        ));
    }
    Ok(number as u32)
}

/// Drops the entries naming an item the game does not have, with a warning.
///
/// The engine cannot resolve item ids (it has no registry); the glue calls this
/// once the item registry is loaded.
pub fn validate_loot_items(loot: &mut LootLoaded, known: impl Fn(&str) -> bool) {
    let mut warnings = Vec::new();
    for rule in &mut loot.rules {
        let index = rule.index;
        let mut adds = Vec::with_capacity(rule.adds.len());
        for drop in rule.adds.drain(..) {
            if known(&drop.item) {
                adds.push(drop);
            } else {
                warnings.push(format!(
                    "rule {index}: unknown item '{}', entry dropped",
                    drop.item
                ));
            }
        }
        rule.adds = adds;
        let mut removals = Vec::with_capacity(rule.remove.len());
        for id in rule.remove.drain(..) {
            if known(&id) {
                removals.push(id);
            } else {
                warnings.push(format!(
                    "rule {index}: unknown item '{id}', removal dropped"
                ));
            }
        }
        rule.remove = removals;
    }
    loot.warnings.append(&mut warnings);
}

impl LootRule {
    /// Whether this rule carries a held-item condition (`helditem` and its
    /// family): the glue reads the killer's hands only then.
    pub fn names_hands(&self) -> bool {
        !self.main_hand.is_empty() || !self.off_hand.is_empty() || !self.both_hands.is_empty()
    }

    /// Whether this rule carries a damage-source condition (`source` or one
    /// of the four flags): the glue reads the death's damage source only then.
    pub fn names_damage(&self) -> bool {
        self.sources.as_ref().is_some_and(|sources| !sources.is_empty())
            || self.explosion.is_some()
            || self.projectile.is_some()
            || self.fire.is_some()
            || self.magic.is_some()
    }

    /// Whether this rule carries a biome condition (`biome` or `biometags`):
    /// the glue reads the origin biome only then.
    pub fn names_biome(&self) -> bool {
        self.biomes.as_ref().is_some_and(|biomes| !biomes.is_empty())
            || self.names_biome_tags()
    }

    /// Whether this rule carries a biome-tag condition: the glue resolves the
    /// rule's named tags against the origin biome only then.
    pub fn names_biome_tags(&self) -> bool {
        self.biome_tags
            .as_ref()
            .is_some_and(|tags| !tags.is_empty())
    }

    /// Whether this rule carries a structure-tag condition: the glue resolves
    /// the rule's named tags against the reaching structures only then.
    pub fn names_structure_tags(&self) -> bool {
        self.structure_tags
            .as_ref()
            .is_some_and(|tags| !tags.is_empty())
    }

    /// Whether this rule carries a structure condition (`structure`,
    /// `hasstructure` or `structuretags`): the glue reads the reaching
    /// structures at the roll origin only then.
    pub fn names_structures(&self) -> bool {
        self.structures
            .as_ref()
            .is_some_and(|structures| !structures.is_empty())
            || self.has_structure.is_some()
            || self.names_structure_tags()
    }

    /// Whether every condition of this rule matches `query`.
    ///
    /// `roll` is the stream the `random` condition draws from: one draw per
    /// rule carrying it, after every other condition (so a rule that already
    /// failed consumes none), as in the spawn path.
    fn matches(&self, query: LootQuery<'_>, roll: &mut dyn FnMut(u32) -> u32) -> bool {
        if !self.unsupported.is_empty() {
            return false;
        }
        if !self.phases.iter().all(|phase| query.phases.contains(phase)) {
            return false;
        }
        if let Some(check) = &self.number
            && !check.expression.matches(counter(query.numbers, &check.name))
        {
            return false;
        }
        let mob = query.mob.map(normalize_id);
        let block = query.block.map(normalize_id);
        let dimension = normalize_id(query.dimension);
        if let Some(mobs) = &self.mobs
            && !mobs.is_empty()
            && !mob.as_ref().is_some_and(|mob| mobs.contains(mob))
        {
            return false;
        }
        if let Some(blocks) = &self.blocks
            && !blocks.is_empty()
            && !block.as_ref().is_some_and(|block| blocks.contains(block))
        {
            return false;
        }
        let source_namespace = mob.as_deref().or(block.as_deref()).map(namespace);
        if let Some(mods) = &self.mods
            && !mods.is_empty()
            && !source_namespace.is_some_and(|name| mods.iter().any(|mod_id| mod_id == name))
        {
            return false;
        }
        if let Some(dimensions) = &self.dimensions
            && !dimensions.is_empty()
            && !dimensions.contains(&dimension)
        {
            return false;
        }
        if self.min_height.is_some() || self.max_height.is_some() {
            let y = query.at[1];
            if self.min_height.is_some_and(|min| y < min) {
                return false;
            }
            if self.max_height.is_some_and(|max| y > max) {
                return false;
            }
        }
        // The squared block distance from the roll origin to the shared world
        // spawn: `>= v*v` for the minimum and `<= v*v` for the maximum, both
        // inclusive; an unread shared spawn never matches either.
        if self.min_spawn_dist.is_some() || self.max_spawn_dist.is_some() {
            let squared = query
                .shared_spawn
                .map(|shared| block_distance_sqr(query.at, shared));
            if let Some(bound) = self.min_spawn_dist
                && !squared.is_some_and(|distance| distance >= f64::from(bound * bound))
            {
                return false;
            }
            if let Some(bound) = self.max_spawn_dist
                && !squared.is_some_and(|distance| distance <= f64::from(bound * bound))
            {
                return false;
            }
        }
        // Upstream's light checks read the chunk first and fail the condition
        // when it cannot answer, so an unread light never matches.
        if self.min_light.is_some()
            || self.max_light.is_some()
            || self.min_light_sky.is_some()
            || self.max_light_sky.is_some()
        {
            let Some(light) = query.light else {
                return false;
            };
            let block = i32::from(light.block);
            let sky = i32::from(light.sky);
            if self.min_light.is_some_and(|min| block < min)
                || self.max_light.is_some_and(|max| block > max)
                || self.min_light_sky.is_some_and(|min| sky < min)
                || self.max_light_sky.is_some_and(|max| sky > max)
            {
                return false;
            }
        }
        // Upstream's time checks (`addTimeCheck`, `addMinTimeCheck`,
        // `addMaxTimeCheck`): the level's day time modulo 24000, tested by
        // the `time` expression and compared inclusively with `mintime` and
        // `maxtime`. An unread clock never matches, as upstream's non-Level
        // world answers false.
        if self.time.is_some() || self.min_time.is_some() || self.max_time.is_some() {
            let Some(day_time) = query.day_time else {
                return false;
            };
            let time = day_time % 24000;
            if let Some(expression) = self.time
                && !expression.matches(time as i32)
            {
                return false;
            }
            if let Some(min) = self.min_time
                && time < i64::from(min)
            {
                return false;
            }
            if let Some(max) = self.max_time
                && time > i64::from(max)
            {
                return false;
            }
        }
        // Upstream's difficulty checks: the exact level difficulty
        // (`addDifficultyCheck`) and the local effective bounds
        // (`addMinAdditionalDifficultyCheck`/the max form, `>=`/`<=`). An
        // unread difficulty never matches, as upstream's non-Level world
        // answers false from every check.
        if let Some(difficulty) = self.difficulty
            && !difficulty.matches(query.difficulty)
        {
            return false;
        }
        if self.min_difficulty.is_some() || self.max_difficulty.is_some() {
            let Some(local) = query.local_difficulty else {
                return false;
            };
            if self.min_difficulty.is_some_and(|min| local < min)
                || self.max_difficulty.is_some_and(|max| local > max)
            {
                return false;
            }
        }
        // Upstream's held-item checks (the spawn rule's family, registered by
        // LootRule's shared factory too): the attacking player's hand items by
        // id. With no player the positive forms fail and the `lack...` forms
        // pass, as upstream's null player answers `return lacking`.
        if self.names_hands() {
            let hands = query.hands.unwrap_or_default();
            for check in &self.main_hand {
                let matched = hands.main.is_some_and(|held| check.matches(held));
                if matched == check.lacking {
                    return false;
                }
            }
            for check in &self.off_hand {
                let matched = hands.off.is_some_and(|held| check.matches(held));
                if matched == check.lacking {
                    return false;
                }
            }
            for check in &self.both_hands {
                let matched = hands.main.is_some_and(|held| check.matches(held))
                    || hands.off.is_some_and(|held| check.matches(held));
                if !matched {
                    return false;
                }
            }
        }
        // Upstream's damage-source conditions (`addSourceCheck` and the
        // explosion/projectile/fire/magic checks): `source` needs the damage
        // type's message id in its list, and each flag needs its kind. A roll
        // with no damage source fails every positive form and passes every
        // false one, as upstream's null source does.
        if let Some(sources) = &self.sources
            && !sources.is_empty()
            && !query.damage.is_some_and(|damage| {
                sources
                    .iter()
                    .any(|entry| damage_type_named(entry, damage.damage_type))
            })
        {
            return false;
        }
        if self.explosion.is_some()
            || self.projectile.is_some()
            || self.fire.is_some()
            || self.magic.is_some()
        {
            let damage = query.damage;
            let explosion =
                damage.is_some_and(|damage| damage_type_named("explosion", damage.damage_type));
            let projectile = damage.is_some_and(|damage| damage.projectile);
            let fire = damage.is_some_and(|damage| damage_type_named("in_fire", damage.damage_type));
            let magic = damage.is_some_and(|damage| damage_type_named("magic", damage.damage_type));
            if self.explosion.is_some_and(|want| want != explosion)
                || self.projectile.is_some_and(|want| want != projectile)
                || self.fire.is_some_and(|want| want != fire)
                || self.magic.is_some_and(|want| want != magic)
            {
                return false;
            }
        }
        // Upstream's biome conditions (`addBiomesCheck`, `addBiomeTagCheck`):
        // the origin biome's id must be one of the `biome` entries, and it must
        // be in any one of the `biometags` tags. An unread biome or tag set
        // never matches, as a query world that cannot answer fails the check.
        if let Some(biomes) = &self.biomes
            && !biomes.is_empty()
            && !query
                .biome
                .is_some_and(|biome| biomes.contains(&normalize_id(biome)))
        {
            return false;
        }
        if let Some(tags) = &self.biome_tags
            && !tags.is_empty()
            && !query
                .biome_tags
                .is_some_and(|reached| tags.iter().any(|tag| reached.contains(tag)))
        {
            return false;
        }
        // Upstream's structure checks (`addStructureCheck`,
        // `addHasStructureCheck`): the reaching structures at the roll origin
        // must include any one of the `structure` entries, and must be empty
        // or not for `hasstructure`. An unread position never matches either,
        // as at the spawn rule (upstream's null chunk reads false; notes.md
        // records the difference).
        if self.structures.is_some() || self.has_structure.is_some() {
            let Some(reaching) = query.structures else {
                return false;
            };
            if let Some(structures) = &self.structures
                && !structures.iter().any(|id| reaching.contains(id))
            {
                return false;
            }
            if let Some(wanted) = self.has_structure
                && reaching.is_empty() == wanted
            {
                return false;
            }
        }
        // Upstream's structure-tag check (`addStructureTagsCheck`): any one
        // of the reaching structures must belong to any one of the rule's
        // tags (the glue resolves the membership through the registry). An
        // unread position or tag table never matches.
        if let Some(tags) = &self.structure_tags
            && !query
                .structure_tags
                .is_some_and(|reached| tags.iter().any(|tag| reached.contains(tag)))
        {
            return false;
        }
        // Upstream's random condition (`addRandomCheck`): one draw from the
        // stream, the rule applying only while it is below the bound
        // (`rnd.nextFloat() < r`, so it fails at `>= r`). It runs last as in
        // the spawn path, so a rule whose earlier condition failed consumes
        // no draw.
        if let Some(bound) = self.random
            && draw_float(roll) >= bound
        {
            return false;
        }
        true
    }
}

/// The operations of every matching loot rule, in file order.
///
/// The first matching rule decides and later rules are skipped unless it says
/// `continue`; `roll(bound)` must return a value below `bound` and is the only
/// source of randomness (the `random` condition and every chance and count
/// draw), so a seeded or fixed function makes the outcome deterministic.
#[must_use]
pub fn loot_ops(
    rules: &[LootRule],
    query: LootQuery<'_>,
    roll: &mut dyn FnMut(u32) -> u32,
) -> Vec<LootOp> {
    let mut ops = Vec::new();
    for rule in rules {
        if !rule.matches(query, roll) {
            continue;
        }
        if rule.clear {
            ops.push(LootOp::Clear);
        }
        if !rule.remove.is_empty() {
            ops.push(LootOp::Remove(rule.remove.clone()));
        }
        let stacks = rolled_adds(
            &rule.adds,
            rule.itemcount.as_deref(),
            query.looting,
            rule.nbt.as_deref(),
            roll,
        );
        if !stacks.is_empty() {
            ops.push(LootOp::Add(stacks));
        }
        if !rule.again {
            break;
        }
    }
    ops
}

/// The stacks this rule's adds produce, each after its chance and count draws.
fn rolled_adds(
    adds: &[LootItem],
    itemcount: Option<&[(u32, u32)]>,
    looting: u32,
    nbt: Option<&str>,
    roll: &mut dyn FnMut(u32) -> u32,
) -> Vec<LootStack> {
    let mut stacks = Vec::new();
    for add in adds {
        let threshold = chance_threshold(add.chance);
        if threshold == 0 {
            continue;
        }
        if threshold < CHANCE_STEPS && draw(roll, CHANCE_STEPS) >= threshold {
            continue;
        }
        let bounds = add
            .counts
            .as_deref()
            .or(itemcount)
            .and_then(|tiers| tiers.get(looting as usize).or_else(|| tiers.last()))
            .copied()
            .unwrap_or((add.min, add.max));
        let (min, max) = bounds;
        let span = max - min + 1;
        let count = if span > 1 {
            min + draw(roll, span)
        } else {
            min
        };
        if count > 0 {
            stacks.push(LootStack {
                item: add.item.clone(),
                count,
                nbt: nbt.map(str::to_owned),
            });
        }
    }
    stacks
}

/// A chance as a threshold in [`CHANCE_STEPS`], rounded to the nearest step.
fn chance_threshold(chance: f64) -> u32 {
    (chance.clamp(0.0, 1.0) * f64::from(CHANCE_STEPS)).round() as u32
}

/// One bounded draw, clamped so a misbehaving source can never overflow.
fn draw(roll: &mut dyn FnMut(u32) -> u32, bound: u32) -> u32 {
    roll(bound).min(bound - 1)
}

/// One float draw in `[0, 1)`, the shape of `java.util.Random.nextFloat()`: a
/// 24-bit value over `2^24`.
fn draw_float(roll: &mut dyn FnMut(u32) -> u32) -> f32 {
    draw(roll, RANDOM_STEPS) as f32 / RANDOM_STEPS as f32
}

// ---- areas.json: named areas -----------------------------------------------

/// One named area from `areas.json` (upstream's `Area` record): a shape in one
/// dimension, centred on a block with half-extents. A rule's `area` key names
/// one (upstream's `addAreaCheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Area {
    /// The name a rule uses (`"area": "spawn"`).
    pub name: String,
    /// The dimension id it applies in (`minecraft:the_end`): a rule at another
    /// dimension never matches, as upstream's `area.dimension() == key` check.
    pub dimension: String,
    /// The shape the half-extents describe.
    pub shape: AreaShape,
    /// The shape's centre block.
    pub center: [i32; 3],
    /// The half-extents along x, y and z (upstream's `dimx`/`dimy`/`dimz`).
    pub half: [i32; 3],
}

/// The shapes upstream's `Area.Type` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AreaShape {
    /// A box: every axis within its half-extent (`isInBox`).
    Box,
    /// An ellipsoid: the normalised squared offsets sum to 1 or less
    /// (`isInEllipsoid`, upstream's default arm for `SPHERE`).
    Sphere,
    /// A cylinder: the x/z ellipse and `|dy| <= dimy` (`isInCylinder`).
    Cylinder,
}

impl AreaShape {
    /// Upstream's `Type.valueOf(text.toUpperCase())`: case-insensitive, and an
    /// unknown word is refused.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_uppercase().as_str() {
            "BOX" => Some(Self::Box),
            "SPHERE" => Some(Self::Sphere),
            "CYLINDER" => Some(Self::Cylinder),
            _ => None,
        }
    }
}

/// One normalised squared offset, upstream's `(offset * offset) / (half * half)`
/// in Java's wrapping `int` arithmetic. `None` when the squared half-extent is
/// zero (upstream throws there; see [`Area::contains`]).
fn normalised(offset: i32, half: i32) -> Option<i32> {
    let extent = half.wrapping_mul(half);
    if extent == 0 {
        return None;
    }
    Some(offset.wrapping_mul(offset) / extent)
}

impl Area {
    /// Whether the block at `at` is inside this area, as upstream's
    /// `Area.isInArea` answers for its type.
    ///
    /// The ellipsoid and cylinder tests are Java integer arithmetic exactly as
    /// upstream writes them (`(dx * dx) / (dimx * dimx)` truncates), so
    /// `[1, 1, 1]` is inside a sphere of half-extent 2 on every axis. A
    /// half-extent of 0 divides by zero upstream; such an area never matches
    /// here and is reported at load.
    #[must_use]
    pub fn contains(&self, at: [i32; 3]) -> bool {
        let offset = |index: usize| at[index].wrapping_sub(self.center[index]).wrapping_abs();
        let (dx, dy, dz) = (offset(0), offset(1), offset(2));
        let [dimx, dimy, dimz] = self.half;
        match self.shape {
            AreaShape::Box => dx <= dimx && dy <= dimy && dz <= dimz,
            AreaShape::Sphere => {
                let (Some(x), Some(y), Some(z)) = (
                    normalised(dx, dimx),
                    normalised(dy, dimy),
                    normalised(dz, dimz),
                ) else {
                    return false;
                };
                x.wrapping_add(y).wrapping_add(z) <= 1
            }
            AreaShape::Cylinder => {
                let (Some(x), Some(z)) = (normalised(dx, dimx), normalised(dz, dimz)) else {
                    return false;
                };
                x.wrapping_add(z) <= 1 && dy <= dimy
            }
        }
    }
}

/// The name of the area holding `at` in `dimension`, or `None`.
///
/// Upstream's `/incontrol area` command (`CmdArea`) asks
/// `AreaSystem.isInArea`, which ignores the level it is handed and returns the
/// first match from a `HashMap`; this port compares the dimension and scans
/// the areas in file order, so the answer is deterministic (notes.md records
/// the deviation). The first area in file order that holds the position wins,
/// exactly the first-match shape a rule's `area` check uses.
#[must_use]
pub fn area_at<'a>(areas: &'a [Area], dimension: &str, at: [i32; 3]) -> Option<&'a str> {
    areas
        .iter()
        .find(|area| area.dimension == dimension && area.contains(at))
        .map(|area| area.name.as_str())
}

/// The areas of one successfully parsed `areas.json` file.
#[derive(Debug, Clone, PartialEq)]
pub struct AreaLoaded {
    /// Parsed areas in file order, one per name: a later entry with a name
    /// already present replaces the earlier (upstream's `Map.put` in
    /// `AreaSystem.addArea`).
    pub areas: Vec<Area>,
    /// One line per skipped entry.
    pub warnings: Vec<String>,
}

/// Parses one `areas.json` file.
///
/// # Errors
///
/// Returns [`LoadError`] when the text is not well-formed JSON or its top level
/// is not the array upstream expects.
pub fn load_areas(text: &str) -> Result<AreaLoaded, LoadError> {
    let root = parse_json(text)?;
    let Json::Array(entries) = root else {
        return Err(LoadError {
            line: 1,
            column: 1,
            message: "the top level must be an array of areas".to_owned(),
        });
    };
    let mut areas: Vec<Area> = Vec::new();
    let mut warnings = Vec::new();
    for (index, entry) in entries.into_iter().enumerate() {
        let Json::Object(keys) = entry else {
            warnings.push(format!("area {index}: not an object, skipped"));
            continue;
        };
        match parse_area(keys) {
            Ok(area) => match areas.iter_mut().find(|known| known.name == area.name) {
                Some(known) => *known = area,
                None => areas.push(area),
            },
            Err(reason) => warnings.push(format!("area {index}: {reason}, skipped")),
        }
    }
    Ok(AreaLoaded { areas, warnings })
}

/// One area entry, upstream's `Area.parse`: every field is required, and a
/// missing or malformed one drops the area.
fn parse_area(keys: Vec<(String, Json)>) -> Result<Area, String> {
    let mut dimension = None;
    let mut name = None;
    let mut shape = None;
    let mut center = [None; 3];
    let mut half = [None; 3];
    for (key, value) in collapse_duplicates(keys) {
        match key.as_str() {
            "dimension" => dimension = Some(normalize_id(&string_field(&key, value)?)),
            "name" => name = Some(string_field(&key, value)?),
            "type" => {
                let text = string_field(&key, value)?;
                let parsed = AreaShape::parse(&text)
                    .ok_or_else(|| format!("unknown area type `{text}`"))?;
                shape = Some(parsed);
            }
            "x" => center[0] = Some(whole_number(&key, &value)?),
            "y" => center[1] = Some(whole_number(&key, &value)?),
            "z" => center[2] = Some(whole_number(&key, &value)?),
            "dimx" => half[0] = Some(whole_number(&key, &value)?),
            "dimy" => half[1] = Some(whole_number(&key, &value)?),
            "dimz" => half[2] = Some(whole_number(&key, &value)?),
            _ => {}
        }
    }
    let name = name.ok_or("missing `name`")?;
    let dimension = dimension.ok_or("missing `dimension`")?;
    let shape = shape.ok_or("missing `type`")?;
    let center = [
        center[0].ok_or("missing `x`")?,
        center[1].ok_or("missing `y`")?,
        center[2].ok_or("missing `z`")?,
    ];
    let half = [
        half[0].ok_or("missing `dimx`")?,
        half[1].ok_or("missing `dimy`")?,
        half[2].ok_or("missing `dimz`")?,
    ];
    // Upstream divides by a squared half-extent in these two shapes.
    let divides = match shape {
        AreaShape::Box => false,
        AreaShape::Sphere => half.contains(&0),
        AreaShape::Cylinder => half[0] == 0 || half[2] == 0,
    };
    if divides {
        return Err(format!("area `{name}` has a zero half-extent"));
    }
    Ok(Area {
        name,
        dimension,
        shape,
        center,
        half,
    })
}

// ---- phases.json: automatic phases ------------------------------------------
//
// Upstream's `PhaseRule` plus `DataStorage.tickPhases`: every ten ticks each
// rule is matched against the world, and its phase name is added to the active
// set while it matches and removed while it does not. The glue evaluates the
// same rules from `level_tick_pre`, reading the Overworld clock that every
// level shares (`LevelRef::day_time`), where upstream ticks `DataStorage` from
// the Overworld's tick.

/// One parsed `phases.json` entry: a phase name and its conditions.
///
/// Upstream's shape is `{"name": "<phase>", "conditions": {...}}`
/// (`PhaseRule.parse`). A condition this port cannot read is recorded in
/// [`PhaseRule::unsupported`] and the rule is skipped entirely by
/// [`apply_phase_rules`]: it neither adds nor removes its phase. (Upstream
/// drops an unknown condition, and the rule then matches every time; the port
/// leaves the set untouched instead, recorded in `notes.md`.)
#[derive(Debug, Clone, PartialEq)]
pub struct PhaseRule {
    /// Position in the file, for `/incontrol reload` reports.
    pub index: usize,
    /// The phase this rule keeps active while it matches.
    pub name: String,
    /// `time`: an expression over the time of day (`dayTime % 24000`).
    pub time: Option<NumberExpr>,
    /// `mintime`: lowest matching time of day, inclusive.
    pub min_time: Option<i32>,
    /// `maxtime`: highest matching time of day, inclusive.
    pub max_time: Option<i32>,
    /// `daycount`: a multiple of the day counter, or an expression over it.
    pub day_count: Option<DayCount>,
    /// `mindaycount`: lowest matching day counter, inclusive.
    pub min_day_count: Option<i32>,
    /// `maxdaycount`: highest matching day counter, exclusive (upstream's
    /// check is `counter < count`).
    pub max_day_count: Option<i32>,
    /// `weather`: the level must be raining (`rain…`) or thundering
    /// (`thunder…`), the same condition a spawn rule reads.
    pub weather: Option<WeatherKind>,
    /// `difficulty`: the level must have exactly this difficulty, the same
    /// condition a spawn rule reads.
    pub difficulty: Option<Difficulty>,
    /// Conditions this port cannot read; they make the rule skipped.
    pub unsupported: Vec<String>,
}

impl Inert for PhaseRule {
    fn unsupported_keys(&self) -> &[String] {
        &self.unsupported
    }
}

/// One `daycount` condition, in either upstream form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DayCount {
    /// The integer form: the day counter is a multiple of it
    /// (`counter % n == 0`); a zero never matches (upstream throws).
    Multiple(i32),
    /// The string form: an expression over the day counter.
    Expr(NumberExpr),
}

/// What one `phases.json` pass reads from the world.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhaseQuery {
    /// The Overworld clock's day time in ticks (`Level.getOverworldClockTime`),
    /// as upstream's `world.getDayTime()`.
    pub day_time: i64,
    /// The day counter from [`PhaseClock`].
    pub day_counter: i32,
    /// The weather at the Overworld level (upstream hands `PhaseRule.match`
    /// the Overworld). An unread flag never matches a `weather` condition.
    pub weather: Weather,
    /// The difficulty at the Overworld level (upstream's query world). An
    /// unread level never matches a `difficulty` condition.
    pub difficulty: Option<Difficulty>,
}

impl PhaseRule {
    /// Whether every condition of this rule matches `query`.
    ///
    /// `time`/`mintime`/`maxtime` read the time of day (`dayTime % 24000`,
    /// Java's signed modulo), `daycount`/`mindaycount`/`maxdaycount` the day
    /// counter. The cap is strict, as upstream's `amount < count`.
    fn matches(&self, query: PhaseQuery) -> bool {
        let time = query.day_time % 24000;
        if let Some(expression) = self.time
            && !expression.matches(time as i32)
        {
            return false;
        }
        if let Some(min) = self.min_time
            && time < i64::from(min)
        {
            return false;
        }
        if let Some(max) = self.max_time
            && time > i64::from(max)
        {
            return false;
        }
        if let Some(day_count) = self.day_count {
            let matched = match day_count {
                DayCount::Multiple(count) => count != 0 && query.day_counter % count == 0,
                DayCount::Expr(expression) => expression.matches(query.day_counter),
            };
            if !matched {
                return false;
            }
        }
        if let Some(min) = self.min_day_count
            && query.day_counter < min
        {
            return false;
        }
        if let Some(max) = self.max_day_count
            && query.day_counter >= max
        {
            return false;
        }
        if let Some(weather) = self.weather
            && !weather.matches(query.weather)
        {
            return false;
        }
        if let Some(difficulty) = self.difficulty
            && !difficulty.matches(query.difficulty)
        {
            return false;
        }
        true
    }
}

/// The rules of one successfully parsed `phases.json` file.
#[derive(Debug, Clone, PartialEq)]
pub struct PhaseLoaded {
    /// Parsed rules in file order.
    pub rules: Vec<PhaseRule>,
    /// One line per skipped rule or unreadable condition.
    pub warnings: Vec<String>,
}

/// Parses one `phases.json` file.
///
/// # Errors
///
/// Returns [`LoadError`] when the text is not well-formed JSON or its top level
/// is not the array of rules upstream expects.
pub fn load_phases(text: &str) -> Result<PhaseLoaded, LoadError> {
    let (rules, warnings) = load_rule_array(text, parse_phase_rule)?;
    Ok(PhaseLoaded { rules, warnings })
}

fn parse_phase_rule(index: usize, keys: Vec<(String, Json)>) -> Result<PhaseRule, String> {
    let mut rule = PhaseRule {
        index,
        name: String::new(),
        time: None,
        min_time: None,
        max_time: None,
        day_count: None,
        min_day_count: None,
        max_day_count: None,
        weather: None,
        difficulty: None,
        unsupported: Vec::new(),
    };
    let mut named = false;
    let mut conditions = None;
    for (key, value) in collapse_duplicates(keys) {
        match key.as_str() {
            // Upstream's `object.get("name").getAsString()`: a number is its text.
            "name" => {
                rule.name = scalar_name(value).ok_or("`name` must be a string")?;
                named = true;
            }
            "conditions" => conditions = Some(value),
            other => rule.unsupported.push(other.to_owned()),
        }
    }
    if !named {
        return Err("`name` is required".to_owned());
    }
    // Upstream aborts the whole file on a missing conditions object; the port
    // skips the one rule, with a warning.
    let Some(value) = conditions else {
        return Err("`conditions` is required".to_owned());
    };
    let Json::Object(fields) = value else {
        return Err("`conditions` must be an object".to_owned());
    };
    for (key, value) in collapse_duplicates(fields) {
        match key.as_str() {
            "time" => {
                let Json::String(text) = value else {
                    return Err("`time` must be a string".to_owned());
                };
                rule.time = Some(parse_expression(&text)?);
            }
            "mintime" | "maxtime" => {
                let Json::Number(number) = value else {
                    return Err(format!("`{key}` must be a number"));
                };
                if key == "mintime" {
                    rule.min_time = Some(number as i32);
                } else {
                    rule.max_time = Some(number as i32);
                }
            }
            "daycount" => {
                rule.day_count = Some(match value {
                    Json::Number(number) => DayCount::Multiple(number as i32),
                    Json::String(text) => DayCount::Expr(parse_expression(&text)?),
                    _ => return Err("`daycount` must be a number or a string".to_owned()),
                });
            }
            "mindaycount" | "maxdaycount" => {
                let Json::Number(number) = value else {
                    return Err(format!("`{key}` must be a number"));
                };
                if key == "mindaycount" {
                    rule.min_day_count = Some(number as i32);
                } else {
                    rule.max_day_count = Some(number as i32);
                }
            }
            "weather" => {
                let Json::String(text) = value else {
                    return Err("`weather` must be a string".to_owned());
                };
                match WeatherKind::parse(&text) {
                    Some(kind) => rule.weather = Some(kind),
                    None => rule.unsupported.push(format!("conditions.weather={text}")),
                }
            }
            "difficulty" => {
                let Json::String(text) = value else {
                    return Err("`difficulty` must be a string".to_owned());
                };
                match Difficulty::parse(&text) {
                    Some(difficulty) => rule.difficulty = Some(difficulty),
                    None => rule.unsupported.push(format!("conditions.difficulty={text}")),
                }
            }
            // Upstream reads these from the world too; this port has no rule
            // for them (seasons, EnigmaScript state, KubeJS).
            other => rule.unsupported.push(format!("conditions.{other}")),
        }
    }
    Ok(rule)
}

/// Applies one `phases.json` pass to the active set.
///
/// Every matching rule adds its phase and every non-matching one removes it -
/// upstream's `tickPhases` removes a rule's name even when the phase was set
/// by hand, because the set does not remember how it got there. A rule with an
/// unreadable condition is skipped entirely. Returns whether the set changed.
pub fn apply_phase_rules(rules: &[PhaseRule], phases: &mut Vec<String>, query: PhaseQuery) -> bool {
    let mut changed = false;
    for rule in rules {
        if !rule.unsupported.is_empty() {
            continue;
        }
        if rule.matches(query) {
            if !phases.contains(&rule.name) {
                phases.push(rule.name.clone());
                phases.sort();
                changed = true;
            }
        } else if let Some(index) = phases.iter().position(|phase| phase == &rule.name) {
            phases.remove(index);
            changed = true;
        }
    }
    changed
}

/// Upstream's `DataStorage` clock fields: the day/night state, the day counter
/// it derives, and the ten-tick check counter.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhaseClock {
    /// Whether it was day at the last observation; `None` before the first.
    is_day: Option<bool>,
    /// How many times the clock has been seen to enter day, as upstream's
    /// `daycounter` (it starts at 0 and moves only on a night -> day edge).
    day_counter: i32,
    /// Upstream's `checkCounter`: ticks to the next `phases.json` pass.
    check: i32,
}

impl PhaseClock {
    /// A clock that has observed nothing yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Observes the Overworld's day time once, as upstream's `tickTime` does:
    /// day is `0 <= time < 12000` of `dayTime % 24000`, the first observation
    /// only records the state, and a night -> day flip counts a day.
    pub fn observe(&mut self, day_time: i64) {
        let time = day_time % 24000;
        let day = (0..12000).contains(&time);
        match self.is_day {
            None => self.is_day = Some(day),
            Some(was_day) if was_day != day => {
                if day {
                    self.day_counter = self.day_counter.wrapping_add(1);
                }
                self.is_day = Some(day);
            }
            Some(_) => {}
        }
    }

    /// Whether the last observation was day; `None` before the first.
    #[must_use]
    pub fn is_day(&self) -> Option<bool> {
        self.is_day
    }

    /// The day counter the `daycount` conditions read.
    #[must_use]
    pub fn day_counter(&self) -> i32 {
        self.day_counter
    }

    /// Sets the day counter, as upstream's `/incontrol days <number>` writes
    /// `DataStorage.daycounter`: the same field [`observe`](Self::observe)
    /// moves on a night -> day edge and the day-count conditions read.
    pub fn set_day_counter(&mut self, day: i32) {
        self.day_counter = day;
    }

    /// Whether a `phases.json` pass is due now: upstream's
    /// `checkCounter--; if (checkCounter <= 0) { checkCounter = 10; ... }`,
    /// so the first tick after a load passes and then every tenth.
    pub fn due(&mut self) -> bool {
        self.check -= 1;
        if self.check <= 0 {
            self.check = 10;
            true
        } else {
            false
        }
    }
}

/// The deepest JSON nesting the config parser accepts. The files it reads — `spawn.json`'s
/// rule objects, a loot table's condition tree — are a handful of levels deep; the bound keeps
/// an imported or corrupt file from exhausting the stack in this recursive parser, on startup
/// or on an operator reload.
pub const MAX_JSON_DEPTH: usize = 32;

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
}

fn parse_json(text: &str) -> Result<Json, LoadError> {
    let mut parser = Parser {
        bytes: text.as_bytes(),
        at: 0,
    };
    let value = parser.value()?;
    parser.skip_space();
    if parser.at != parser.bytes.len() {
        return Err(parser.error("trailing characters after the value"));
    }
    Ok(value)
}

impl Parser<'_> {
    fn error(&self, message: &str) -> LoadError {
        let offset = self.at.min(self.bytes.len());
        let prefix = &self.bytes[..offset];
        let line = 1 + prefix.iter().filter(|byte| **byte == b'\n').count();
        let column = match prefix.iter().rposition(|byte| *byte == b'\n') {
            Some(newline) => offset - newline,
            None => offset + 1,
        };
        LoadError {
            line,
            column,
            message: message.to_owned(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn skip_space(&mut self) {
        while self.peek().is_some_and(|byte| byte.is_ascii_whitespace()) {
            self.at += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Result<(), LoadError> {
        if self.peek() == Some(byte) {
            self.at += 1;
            Ok(())
        } else {
            Err(self.error(&format!("expected '{}'", byte as char)))
        }
    }

    fn value(&mut self) -> Result<Json, LoadError> {
        self.value_at(0)
    }

    fn value_at(&mut self, depth: usize) -> Result<Json, LoadError> {
        self.skip_space();
        match self.peek() {
            Some(b'{') => self.object(depth + 1),
            Some(b'[') => self.array(depth + 1),
            Some(b'"') => self.string().map(Json::String),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(b't') => self.literal("true", Json::Bool(true)),
            Some(b'f') => self.literal("false", Json::Bool(false)),
            Some(b'n') => self.literal("null", Json::Null),
            Some(_) => Err(self.error("expected a value")),
            None => Err(self.error("unexpected end of input, expected a value")),
        }
    }

    fn literal(&mut self, word: &str, value: Json) -> Result<Json, LoadError> {
        if self.bytes[self.at..].starts_with(word.as_bytes()) {
            self.at += word.len();
            Ok(value)
        } else {
            Err(self.error("expected a value"))
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json, LoadError> {
        if depth > MAX_JSON_DEPTH {
            return Err(self.error("nested too deeply"));
        }
        self.expect(b'[')?;
        let mut items = Vec::new();
        self.skip_space();
        if self.peek() == Some(b']') {
            self.at += 1;
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.value_at(depth)?);
            self.skip_space();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b']') => {
                    self.at += 1;
                    return Ok(Json::Array(items));
                }
                _ => return Err(self.error("expected ',' or ']' in a list")),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json, LoadError> {
        if depth > MAX_JSON_DEPTH {
            return Err(self.error("nested too deeply"));
        }
        self.expect(b'{')?;
        let mut fields = Vec::new();
        self.skip_space();
        if self.peek() == Some(b'}') {
            self.at += 1;
            return Ok(Json::Object(fields));
        }
        loop {
            self.skip_space();
            let key = self.string()?;
            self.skip_space();
            self.expect(b':')?;
            let value = self.value_at(depth)?;
            fields.push((key, value));
            self.skip_space();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    return Ok(Json::Object(fields));
                }
                _ => return Err(self.error("expected ',' or '}' in an object")),
            }
        }
    }

    fn string(&mut self) -> Result<String, LoadError> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            let byte = self
                .peek()
                .ok_or_else(|| self.error("unexpected end of input in a string"))?;
            self.at += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let escape = self
                        .peek()
                        .ok_or_else(|| self.error("unexpected end of input in a string"))?;
                    self.at += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => out.push(self.unicode_escape()?),
                        _ => return Err(self.error("invalid escape in a string")),
                    }
                }
                _ if byte < 0x20 => return Err(self.error("a control character must be escaped")),
                _ => {
                    // The input is `&str`, so a multi-byte sequence is copied whole.
                    let start = self.at - 1;
                    while self.peek().is_some_and(|byte| (byte & 0xc0) == 0x80) {
                        self.at += 1;
                    }
                    let text = std::str::from_utf8(&self.bytes[start..self.at])
                        .map_err(|_| self.error("invalid UTF-8 in a string"))?;
                    out.push_str(text);
                }
            }
        }
    }

    fn unicode_escape(&mut self) -> Result<char, LoadError> {
        let digits = self
            .bytes
            .get(self.at..self.at + 4)
            .ok_or_else(|| self.error("unexpected end of input in a `\\u` escape"))?;
        let text = std::str::from_utf8(digits).map_err(|_| self.error("invalid `\\u` escape"))?;
        let code = u32::from_str_radix(text, 16).map_err(|_| self.error("invalid `\\u` escape"))?;
        self.at += 4;
        char::from_u32(code).ok_or_else(|| self.error("invalid `\\u` escape"))
    }

    fn number(&mut self) -> Result<Json, LoadError> {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.at += 1;
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                self.at += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                self.at += 1;
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.at])
            .map_err(|_| self.error("invalid number"))?;
        text.parse::<f64>()
            .map(Json::Number)
            .map_err(|_| self.error("invalid number"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load_one(text: &str) -> Rule {
        let loaded = load(text).expect("the rule file parses");
        assert_eq!(loaded.rules.len(), 1, "warnings: {:?}", loaded.warnings);
        loaded.rules[0].clone()
    }

    #[test]
    fn a_deeply_nested_config_is_refused_instead_of_overflowing_the_stack() {
        // A rule file is a list of objects a few levels deep; an imported or corrupt file
        // can nest thousands of arrays, and the recursive parser would exhaust the stack on
        // startup or on `/incontrol reload`.
        assert_eq!(MAX_JSON_DEPTH, 32);
        let mut deep = String::new();
        for _ in 0..(MAX_JSON_DEPTH * 40) {
            deep.push('[');
        }
        deep.push('1');
        for _ in 0..(MAX_JSON_DEPTH * 40) {
            deep.push(']');
        }
        let error = parse_json(&deep).expect_err("too deep to accept");
        assert!(
            error.message.contains("nested too deeply"),
            "the refusal names the depth: {error:?}"
        );
        // A file a level or two past the bound is refused the same way, and a real rule
        // file well inside it still parses.
        let at_bound = format!("{}{}{}", "[".repeat(MAX_JSON_DEPTH), "\"x\"", "]".repeat(MAX_JSON_DEPTH));
        assert!(parse_json(&at_bound).is_ok(), "the bound itself is accepted");
        let past_bound = format!(
            "{}{}{}",
            "[".repeat(MAX_JSON_DEPTH + 1),
            "\"x\"",
            "]".repeat(MAX_JSON_DEPTH + 1)
        );
        assert!(parse_json(&past_bound).is_err());
    }

    #[test]
    fn empty_array_loads_no_rules() {
        let loaded = load("[]").expect("empty rule list parses");

        assert!(loaded.rules.is_empty());
        assert!(loaded.warnings.is_empty());
    }

    #[test]
    fn whitespace_and_nested_containers_parse() {
        let loaded = load(
            "  [\n  {\n    \"mob\": \"minecraft:zombie\",\n    \"result\": \"deny\"\n  }\n]\n",
        )
        .expect("pretty-printed rule list parses");

        assert_eq!(loaded.rules.len(), 1);
        assert_eq!(loaded.rules[0].outcome, Outcome::Deny);
    }

    #[test]
    fn string_escapes_decode() {
        let value = parse_json(r#""a\"b\\c\n\u0041""#).expect("escapes parse");

        assert_eq!(value, Json::String("a\"b\\c\nA".to_owned()));
    }

    #[test]
    fn numbers_and_booleans_parse() {
        let value = parse_json("[-1.5, 0, 42, true, false, null]").expect("scalars parse");

        assert_eq!(
            value,
            Json::Array(vec![
                Json::Number(-1.5),
                Json::Number(0.0),
                Json::Number(42.0),
                Json::Bool(true),
                Json::Bool(false),
                Json::Null,
            ])
        );
    }

    #[test]
    fn a_syntax_error_names_the_line_and_column() {
        let error = load("[\n  {\"mob\": }\n]").expect_err("a missing value is rejected");

        assert_eq!(error.line, 2, "error: {error}");
        assert!(error.column > 1, "error: {error}");
        assert!(error.to_string().contains("value"), "error: {error}");
    }

    #[test]
    fn a_non_array_file_is_rejected() {
        let error = load("{\"mob\": \"minecraft:zombie\"}").expect_err("an object is not a list");

        assert!(error.to_string().contains("array"), "error: {error}");
    }

    #[test]
    fn a_non_object_rule_is_skipped_with_a_warning() {
        let loaded = load("[\"zombie\", {\"mob\": \"minecraft:cow\", \"result\": \"deny\"}]")
            .expect("the file parses");

        assert_eq!(loaded.rules.len(), 1);
        assert_eq!(loaded.rules[0].index, 1);
        assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
        assert!(
            loaded.warnings[0].contains("rule 0"),
            "{:?}",
            loaded.warnings
        );
    }

    #[test]
    fn a_rule_without_result_defaults_and_stops() {
        let rule = load_one("[{\"mob\": \"minecraft:zombie\"}]");

        assert_eq!(rule.outcome, Outcome::Default);
        assert!(!rule.again);
        assert_eq!(rule.when, When::Position);
    }

    #[test]
    fn result_words_map_to_outcomes() {
        assert_eq!(load_one("[{\"result\": \"deny\"}]").outcome, Outcome::Deny);
        assert_eq!(
            load_one("[{\"result\": \"deny_with_actions\"}]").outcome,
            Outcome::Deny
        );
        assert_eq!(
            load_one("[{\"result\": \"allow\"}]").outcome,
            Outcome::Allow
        );
        assert_eq!(load_one("[{\"result\": \"true\"}]").outcome, Outcome::Allow);
        assert_eq!(
            load_one("[{\"result\": \"default\"}]").outcome,
            Outcome::Default
        );
        assert_eq!(
            load_one("[{\"result\": \"not-a-result\"}]").outcome,
            Outcome::Deny
        );
    }

    #[test]
    fn bare_identifiers_gain_the_minecraft_namespace() {
        let rule =
            load_one("[{\"mob\": \"zombie\", \"dimension\": \"the_end\", \"mod\": \"Minecraft\"}]");

        assert_eq!(
            rule.mobs.as_deref(),
            Some(&["minecraft:zombie".to_owned()][..])
        );
        assert_eq!(
            rule.dimensions.as_deref(),
            Some(&["minecraft:the_end".to_owned()][..])
        );
        assert_eq!(rule.mods.as_deref(), Some(&["minecraft".to_owned()][..]));
    }

    #[test]
    fn list_valued_conditions_accept_one_value_or_an_array() {
        let single =
            load_one("[{\"mob\": \"minecraft:zombie\", \"dimension\": \"minecraft:overworld\"}]");
        let list = load_one(
            "[{\"mob\": [\"minecraft:zombie\", \"minecraft:skeleton\"], \"dimension\": [\"minecraft:overworld\", \"minecraft:the_nether\"]}]",
        );

        assert_eq!(single.mobs.as_ref().map(Vec::len), Some(1));
        assert_eq!(list.mobs.as_ref().map(Vec::len), Some(2));
        assert_eq!(list.dimensions.as_ref().map(Vec::len), Some(2));
    }

    #[test]
    fn height_bounds_parse_and_continue_is_a_boolean() {
        let rule = load_one(
            "[{\"minheight\": 60, \"maxheight\": -1, \"continue\": true, \"when\": \"ONJOIN\"}]",
        );

        assert_eq!(rule.min_height, Some(60));
        assert_eq!(rule.max_height, Some(-1));
        assert!(rule.again);
        assert_eq!(rule.when, When::OnJoin);
    }

    #[test]
    fn unsupported_conditions_make_the_rule_inert() {
        let loaded = load(
            r#"[
              {"mob": "minecraft:zombie", "biome": "minecraft:desert", "result": "deny"},
              {"mob": "minecraft:cow", "result": "deny"}
            ]"#,
        )
        .expect("the file parses");

        assert_eq!(loaded.rules.len(), 2);
        assert_eq!(loaded.rules[0].unsupported, vec!["biome".to_owned()]);
        assert!(loaded.rules[1].unsupported.is_empty());
        assert_eq!(
            loaded.warnings.len(),
            1,
            "one warning for the inert rule: {:?}",
            loaded.warnings
        );
    }

    #[test]
    fn every_deferred_condition_is_named_in_the_warning() {
        let loaded = load(
            "[{\"minlight_full\": 1, \"maxlight_full\": 7, \"kubejs\": \"hard\", \"result\": \"deny\"}]",
        )
        .expect("the file parses");

        let unsupported = &loaded.rules[0].unsupported;
        for key in ["minlight_full", "maxlight_full", "kubejs"] {
            assert!(
                unsupported.iter().any(|item| item == key),
                "{unsupported:?}"
            );
            assert!(loaded.warnings[0].contains(key), "{:?}", loaded.warnings);
        }
    }

    #[test]
    fn a_despawn_rule_is_read_at_despawn_not_as_position() {
        let loaded =
            load("[{\"mob\": \"minecraft:zombie\", \"when\": \"despawn\", \"result\": \"deny\"}]")
                .expect("the file parses");

        // It parses as its own moment (not inert, not misread as position)...
        assert_eq!(loaded.rules[0].when, When::Despawn);
        assert!(
            loaded.rules[0].unsupported.is_empty(),
            "{:?}",
            loaded.rules[0].unsupported
        );
        // ...and the spawn paths never read it, at the join or the position
        // check.
        for decide_spawn in [decide_join, decide_position] {
            assert_eq!(
                decide_spawn(
                    &loaded.rules,
                    spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false),
                ),
                Decision::Allow
            );
        }
    }

    #[test]
    fn an_unknown_key_makes_the_rule_inert() {
        let loaded =
            load("[{\"mob\": \"minecraft:zombie\", \"nonsense\": 1, \"result\": \"deny\"}]")
                .expect("the file parses");

        assert_eq!(loaded.rules[0].unsupported, vec!["nonsense".to_owned()]);
    }

    #[test]
    fn mob_tags_are_inert_until_entity_tags_can_be_read() {
        let loaded = load("[{\"mob\": \"#minecraft:undead\", \"result\": \"deny\"}]")
            .expect("the file parses");

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["mob tag #minecraft:undead".to_owned()]
        );
    }

    #[test]
    fn a_wrongly_typed_value_is_reported_with_its_rule_index() {
        let loaded =
            load("[{\"minheight\": \"high\", \"result\": \"deny\"}]").expect("the file parses");

        assert!(loaded.rules.is_empty(), "{:?}", loaded.rules);
        assert_eq!(loaded.warnings.len(), 1);
        assert!(
            loaded.warnings[0].contains("rule 0"),
            "{:?}",
            loaded.warnings
        );
        assert!(
            loaded.warnings[0].contains("minheight"),
            "{:?}",
            loaded.warnings
        );
    }

    #[test]
    fn duplicate_keys_use_the_last_value() {
        let rule = load_one("[{\"mob\": \"minecraft:cow\", \"mob\": \"minecraft:zombie\"}]");

        assert_eq!(
            rule.mobs.as_deref(),
            Some(&["minecraft:zombie".to_owned()][..])
        );
    }

    fn spawn<'a>(
        dimension: &'a str,
        mob: &'a str,
        pos: [f64; 3],
        loaded_from_disk: bool,
    ) -> Spawn<'a> {
        Spawn {
            areas: &[],
            dimension,
            mob,
            enemy: None,
            animal: None,
            baby: None,
            pos,
            loaded_from_disk,
            light: Some(Light { block: 0, sky: 0 }),
            seesky: None,
            cave: None,
            slime: None,
            structures: None,
            structure_tags: None,
            entity_tags: None,
            hands: None,
            armor: None,
            phases: &[],
            numbers: &[],
            weather: Weather::default(),
            difficulty: None,
            local_difficulty: None,
            day_time: None,
            randoms: &[],
            counts: Counts::default(),
            nearest_player: None,
            shared_spawn: None,
            block_column: &[],
        }
    }

    fn spawn_in_light<'a>(
        dimension: &'a str,
        mob: &'a str,
        pos: [f64; 3],
        loaded_from_disk: bool,
        light: Option<Light>,
    ) -> Spawn<'a> {
        Spawn {
            areas: &[],
            dimension,
            mob,
            enemy: None,
            animal: None,
            baby: None,
            pos,
            loaded_from_disk,
            light,
            seesky: None,
            cave: None,
            slime: None,
            structures: None,
            structure_tags: None,
            entity_tags: None,
            hands: None,
            armor: None,
            phases: &[],
            numbers: &[],
            weather: Weather::default(),
            difficulty: None,
            local_difficulty: None,
            day_time: None,
            randoms: &[],
            counts: Counts::default(),
            nearest_player: None,
            block_column: &[],
            shared_spawn: None,
        }
    }

    #[test]
    fn light_conditions_parse_as_block_and_sky_bounds() {
        let rule = load_one(
            "[{\"minlight\": 1, \"maxlight\": 7, \"minlight_sky\": 2, \"maxlight_sky\": 15}]",
        );

        assert_eq!(rule.min_light, Some(1));
        assert_eq!(rule.max_light, Some(7));
        assert_eq!(rule.min_light_sky, Some(2));
        assert_eq!(rule.max_light_sky, Some(15));
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
    }

    #[test]
    fn minlight_and_maxlight_bound_block_light_inclusively() {
        let min = load_one("[{\"minlight\": 5, \"when\": \"onjoin\", \"result\": \"deny\"}]");
        let max = load_one("[{\"maxlight\": 5, \"when\": \"onjoin\", \"result\": \"deny\"}]");
        let at = |rule: &Rule, block: u8| {
            decide_join(
                std::slice::from_ref(rule),
                spawn_in_light(
                    "minecraft:overworld",
                    "minecraft:zombie",
                    [0.0, 64.0, 0.0],
                    false,
                    Some(Light { block, sky: 0 }),
                ),
            )
        };

        assert_eq!(at(&min, 5), Decision::Deny { rule: 0 });
        assert_eq!(at(&min, 4), Decision::Allow);
        assert_eq!(at(&max, 5), Decision::Deny { rule: 0 });
        assert_eq!(at(&max, 6), Decision::Allow);
    }

    #[test]
    fn sky_light_conditions_read_the_sky_layer_not_block_light() {
        let min = load_one("[{\"minlight_sky\": 10, \"when\": \"onjoin\", \"result\": \"deny\"}]");
        let max = load_one("[{\"maxlight_sky\": 4, \"when\": \"onjoin\", \"result\": \"deny\"}]");
        let at = |rule: &Rule, block: u8, sky: u8| {
            decide_join(
                std::slice::from_ref(rule),
                spawn_in_light(
                    "minecraft:overworld",
                    "minecraft:zombie",
                    [0.0, 64.0, 0.0],
                    false,
                    Some(Light { block, sky }),
                ),
            )
        };

        // Block light is 15 in both cases: only the sky layer may decide.
        assert_eq!(at(&min, 15, 10), Decision::Deny { rule: 0 });
        assert_eq!(at(&min, 15, 9), Decision::Allow);
        assert_eq!(at(&max, 15, 4), Decision::Deny { rule: 0 });
        assert_eq!(at(&max, 15, 5), Decision::Allow);
    }

    #[test]
    fn a_missing_light_read_never_matches_a_light_condition() {
        let min = load_one("[{\"minlight\": 0, \"when\": \"onjoin\", \"result\": \"deny\"}]");
        let max = load_one("[{\"maxlight\": 15, \"when\": \"onjoin\", \"result\": \"deny\"}]");

        for rule in [&min, &max] {
            assert_eq!(
                decide_join(
                    std::slice::from_ref(rule),
                    spawn_in_light(
                        "minecraft:overworld",
                        "minecraft:zombie",
                        [0.0, 64.0, 0.0],
                        false,
                        None,
                    ),
                ),
                Decision::Allow,
                "a missing light read must fail closed"
            );
        }
    }

    #[test]
    fn light_conditions_combine_with_mob_and_dimension() {
        let rule = load_one(
            "[{\"mob\": \"minecraft:zombie\", \"dimension\": \"minecraft:overworld\", \"maxlight\": 0, \"when\": \"onjoin\", \"result\": \"deny\"}]",
        );
        let dark = Some(Light { block: 0, sky: 0 });
        let at = |mob: &str, dimension: &str| {
            decide_join(
                std::slice::from_ref(&rule),
                spawn_in_light(dimension, mob, [0.0, 64.0, 0.0], false, dark),
            )
        };

        assert_eq!(
            at("minecraft:zombie", "minecraft:overworld"),
            Decision::Deny { rule: 0 }
        );
        assert_eq!(at("minecraft:cow", "minecraft:overworld"), Decision::Allow);
        assert_eq!(at("minecraft:zombie", "minecraft:the_end"), Decision::Allow);
    }

    #[test]
    fn a_non_numeric_light_bound_is_reported_and_skipped() {
        let loaded =
            load("[{\"minlight\": \"dark\", \"result\": \"deny\"}]").expect("the file parses");

        assert!(loaded.rules.is_empty(), "{:?}", loaded.rules);
        assert_eq!(loaded.warnings.len(), 1);
        assert!(
            loaded.warnings[0].contains("minlight"),
            "{:?}",
            loaded.warnings
        );
    }

    #[test]
    fn no_rule_allows_every_spawn() {
        let loaded = load("[]").expect("empty rule list parses");

        assert_eq!(
            decide_join(
                &loaded.rules,
                spawn(
                    "minecraft:overworld",
                    "minecraft:zombie",
                    [0.0, 64.0, 0.0],
                    true
                )
            ),
            Decision::Allow
        );
    }

    #[test]
    fn a_deny_matches_its_mob_only() {
        let rule = load_one(
            "[{\"mob\": \"minecraft:zombie\", \"when\": \"onjoin\", \"result\": \"deny\"}]",
        );

        assert_eq!(
            decide_join(
                std::slice::from_ref(&rule),
                spawn(
                    "minecraft:overworld",
                    "minecraft:zombie",
                    [0.0, 64.0, 0.0],
                    false
                )
            ),
            Decision::Deny { rule: 0 }
        );
        assert_eq!(
            decide_join(
                std::slice::from_ref(&rule),
                spawn(
                    "minecraft:overworld",
                    "minecraft:cow",
                    [0.0, 64.0, 0.0],
                    false
                )
            ),
            Decision::Allow
        );
    }

    #[test]
    fn a_bare_mob_id_matches_the_namespaced_kind() {
        let rule = load_one("[{\"mob\": \"zombie\", \"when\": \"onjoin\", \"result\": \"deny\"}]");

        assert_eq!(
            decide_join(
                std::slice::from_ref(&rule),
                spawn(
                    "minecraft:overworld",
                    "minecraft:zombie",
                    [0.0, 64.0, 0.0],
                    false
                )
            ),
            Decision::Deny { rule: 0 }
        );
    }

    #[test]
    fn a_dimension_condition_must_match() {
        let rule = load_one(
            "[{\"mob\": \"minecraft:pig\", \"dimension\": \"minecraft:the_nether\", \"when\": \"onjoin\", \"result\": \"deny\"}]",
        );

        assert_eq!(
            decide_join(
                std::slice::from_ref(&rule),
                spawn(
                    "minecraft:the_end",
                    "minecraft:pig",
                    [0.0, 64.0, 0.0],
                    false
                )
            ),
            Decision::Allow
        );
        assert_eq!(
            decide_join(
                std::slice::from_ref(&rule),
                spawn(
                    "minecraft:the_nether",
                    "minecraft:pig",
                    [0.0, 64.0, 0.0],
                    false
                )
            ),
            Decision::Deny { rule: 0 }
        );
    }

    #[test]
    fn height_bounds_are_inclusive_and_use_the_truncated_y() {
        let rule = load_one(
            "[{\"minheight\": 70, \"maxheight\": 80, \"when\": \"onjoin\", \"result\": \"deny\"}]",
        );
        let at = |y: f64| {
            decide_join(
                std::slice::from_ref(&rule),
                spawn(
                    "minecraft:overworld",
                    "minecraft:zombie",
                    [0.0, y, 0.0],
                    false,
                ),
            )
        };

        assert_eq!(at(70.0), Decision::Deny { rule: 0 });
        assert_eq!(at(80.0), Decision::Deny { rule: 0 });
        assert_eq!(at(69.9), Decision::Allow);
        assert_eq!(at(69.0), Decision::Allow);
        assert_eq!(at(80.9), Decision::Deny { rule: 0 });
        assert_eq!(at(81.0), Decision::Allow);
    }

    #[test]
    fn the_first_matching_rule_decides() {
        let loaded = load(
            r#"[
              {"mob": "minecraft:zombie", "when": "onjoin", "result": "allow"},
              {"mob": "minecraft:zombie", "when": "onjoin", "result": "deny"}
            ]"#,
        )
        .expect("the file parses");

        assert_eq!(
            decide_join(
                &loaded.rules,
                spawn(
                    "minecraft:overworld",
                    "minecraft:zombie",
                    [0.0, 64.0, 0.0],
                    false
                )
            ),
            Decision::Allow
        );
    }

    #[test]
    fn continue_lets_a_later_rule_deny() {
        let loaded = load(
            r#"[
              {"mob": "minecraft:zombie", "when": "onjoin", "result": "allow", "continue": true},
              {"mob": "minecraft:zombie", "when": "onjoin", "result": "deny"}
            ]"#,
        )
        .expect("the file parses");

        assert_eq!(
            decide_join(
                &loaded.rules,
                spawn(
                    "minecraft:overworld",
                    "minecraft:zombie",
                    [0.0, 64.0, 0.0],
                    false
                )
            ),
            Decision::Deny { rule: 1 }
        );
    }

    #[test]
    fn a_deny_is_not_cleared_by_a_later_allow() {
        let loaded = load(
            r#"[
              {"mob": "minecraft:zombie", "when": "onjoin", "result": "deny", "continue": true},
              {"mob": "minecraft:zombie", "when": "onjoin", "result": "allow"}
            ]"#,
        )
        .expect("the file parses");

        assert_eq!(
            decide_join(
                &loaded.rules,
                spawn(
                    "minecraft:overworld",
                    "minecraft:zombie",
                    [0.0, 64.0, 0.0],
                    false
                )
            ),
            Decision::Deny { rule: 0 }
        );
    }

    #[test]
    fn position_rules_ignore_command_spawns_and_onjoin_rules_cover_them() {
        let position = load_one("[{\"mob\": \"minecraft:zombie\", \"result\": \"deny\"}]");
        let onjoin = load_one(
            "[{\"mob\": \"minecraft:zombie\", \"when\": \"onjoin\", \"result\": \"deny\"}]",
        );
        let query = spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false);

        // The position check answers a position rule...
        assert_eq!(
            decide_position(std::slice::from_ref(&position), query),
            Decision::Deny { rule: 0 }
        );
        // ...and a /summon never reaches it, only the join does.
        assert_eq!(
            decide_join(std::slice::from_ref(&position), query),
            Decision::Allow
        );
        assert_eq!(
            decide_join(std::slice::from_ref(&onjoin), query),
            Decision::Deny { rule: 0 }
        );
    }

    #[test]
    fn a_mod_condition_matches_the_namespace() {
        let rule =
            load_one("[{\"mod\": \"minecraft\", \"when\": \"onjoin\", \"result\": \"deny\"}]");
        let other =
            load_one("[{\"mod\": \"othermod\", \"when\": \"onjoin\", \"result\": \"deny\"}]");

        assert_eq!(
            decide_join(
                std::slice::from_ref(&rule),
                spawn(
                    "minecraft:overworld",
                    "minecraft:zombie",
                    [0.0, 64.0, 0.0],
                    false
                )
            ),
            Decision::Deny { rule: 0 }
        );
        assert_eq!(
            decide_join(
                std::slice::from_ref(&other),
                spawn(
                    "minecraft:overworld",
                    "minecraft:zombie",
                    [0.0, 64.0, 0.0],
                    false
                )
            ),
            Decision::Allow
        );
    }

    #[test]
    fn an_inert_rule_never_matches() {
        let loaded = load(
            "[{\"mob\": \"minecraft:zombie\", \"biome\": \"minecraft:desert\", \"when\": \"onjoin\", \"result\": \"deny\"}]",
        )
        .expect("the file parses");

        assert_eq!(
            decide_join(
                &loaded.rules,
                spawn(
                    "minecraft:desert",
                    "minecraft:zombie",
                    [0.0, 64.0, 0.0],
                    false
                )
            ),
            Decision::Allow
        );
    }

    #[test]
    fn a_rule_without_conditions_is_a_wildcard() {
        let rule = load_one("[{\"when\": \"onjoin\", \"result\": \"deny\"}]");

        assert_eq!(
            decide_join(
                std::slice::from_ref(&rule),
                spawn(
                    "minecraft:the_end",
                    "minecraft:cow",
                    [0.0, 64.0, 0.0],
                    false
                )
            ),
            Decision::Deny { rule: 0 }
        );
    }

    #[test]
    fn empty_lists_are_wildcards_as_upstreams_empty_attribute_sets() {
        let rule = load_one(
            "[{\"mob\": [], \"dimension\": [], \"when\": \"onjoin\", \"result\": \"deny\"}]",
        );

        assert_eq!(
            decide_join(
                std::slice::from_ref(&rule),
                spawn(
                    "minecraft:overworld",
                    "minecraft:zombie",
                    [0.0, 64.0, 0.0],
                    false
                )
            ),
            Decision::Deny { rule: 0 }
        );
    }

    #[test]
    fn file_order_is_preserved_in_the_indexes() {
        let loaded = load(
            r#"[
              {"mob": "minecraft:cow", "when": "onjoin", "result": "deny"},
              {"mob": "minecraft:zombie", "when": "onjoin", "result": "deny", "continue": true},
              {"mob": "minecraft:zombie", "when": "onjoin", "result": "deny"}
            ]"#,
        )
        .expect("the file parses");

        assert_eq!(
            decide_join(
                &loaded.rules,
                spawn(
                    "minecraft:overworld",
                    "minecraft:zombie",
                    [0.0, 64.0, 0.0],
                    false
                )
            ),
            Decision::Deny { rule: 1 }
        );
    }

    // ---- loot.json rules ----

    fn loot_one(text: &str) -> LootRule {
        let loaded = load_loot(text).expect("the loot file parses");
        assert_eq!(loaded.rules.len(), 1, "warnings: {:?}", loaded.warnings);
        loaded.rules[0].clone()
    }

    fn loot_query<'a>(
        mob: Option<&'a str>,
        block: Option<&'a str>,
        dimension: &'a str,
    ) -> LootQuery<'a> {
        LootQuery {
            mob,
            block,
            dimension,
            at: [0, 0, 0],
            shared_spawn: None,
            light: None,
            day_time: None,
            difficulty: None,
            local_difficulty: None,
            hands: None,
            damage: None,
            biome: None,
            biome_tags: None,
            structures: None,
            structure_tags: None,
            looting: 0,
            phases: &[],
            numbers: &[],
        }
    }

    /// The same query with the biome at the roll origin and the named tags it
    /// is in, as the glue supplies them when a loot rule carries a `biome` or
    /// `biometags` condition.
    fn loot_query_biome<'a>(
        mob: Option<&'a str>,
        biome: Option<&'a str>,
        tags: Option<&'a [String]>,
    ) -> LootQuery<'a> {
        LootQuery {
            biome,
            biome_tags: tags,
            ..loot_query(mob, None, "minecraft:the_end")
        }
    }

    /// The same query with the block and sky light the glue reads at the roll
    /// origin when a loot rule carries a light condition.
    fn loot_query_light<'a>(mob: Option<&'a str>, light: Option<Light>) -> LootQuery<'a> {
        LootQuery {
            light,
            ..loot_query(mob, None, "minecraft:overworld")
        }
    }

    /// The same query with the clock the glue reads at the roll origin when a
    /// loot rule carries a `time`, `mintime` or `maxtime` condition.
    fn loot_query_time<'a>(day_time: Option<i64>) -> LootQuery<'a> {
        LootQuery {
            day_time,
            ..loot_query(Some("minecraft:zombie"), None, "minecraft:overworld")
        }
    }

    /// The same query with the difficulty reads the glue supplies when a loot
    /// rule carries a `difficulty`, `mindifficulty` or `maxdifficulty`.
    fn loot_query_difficulty<'a>(
        difficulty: Option<Difficulty>,
        local_difficulty: Option<f32>,
    ) -> LootQuery<'a> {
        LootQuery {
            difficulty,
            local_difficulty,
            ..loot_query(Some("minecraft:zombie"), None, "minecraft:overworld")
        }
    }

    /// The same query with the roll origin and the shared spawn the glue
    /// supplies when a loot rule carries a position condition.
    fn loot_query_at<'a>(
        mob: Option<&'a str>,
        dimension: &'a str,
        at: [i32; 3],
        shared_spawn: Option<[i32; 3]>,
    ) -> LootQuery<'a> {
        LootQuery {
            at,
            shared_spawn,
            ..loot_query(mob, None, dimension)
        }
    }

    fn no_draw(_bound: u32) -> u32 {
        panic!("this rule must not draw a random number")
    }

    #[test]
    fn an_empty_loot_file_loads_no_rules() {
        let loaded = load_loot("[]").expect("empty loot list parses");

        assert!(loaded.rules.is_empty());
        assert!(loaded.warnings.is_empty());
    }

    #[test]
    fn a_loot_drop_parses_item_chance_and_counts() {
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "drops": [{"item": "diamond", "chance": 0.5, "min": 1, "max": 3}]}]"#,
        );

        assert_eq!(
            rule.mobs.as_deref(),
            Some(&["minecraft:zombie".to_owned()][..])
        );
        assert_eq!(
            rule.adds,
            vec![LootItem {
                item: "minecraft:diamond".to_owned(),
                chance: 0.5,
                min: 1,
                max: 3,
                counts: None,
            }]
        );
        assert!(!rule.clear);
        assert!(rule.remove.is_empty());
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
    }

    #[test]
    fn loot_drop_defaults_are_one_certain_item() {
        let rule = loot_one(r#"[{"mob": "minecraft:zombie", "drops": [{"item": "diamond"}]}]"#);

        assert_eq!(
            rule.adds,
            vec![LootItem {
                item: "minecraft:diamond".to_owned(),
                chance: 1.0,
                min: 1,
                max: 1,
                counts: None,
            }]
        );
    }

    #[test]
    fn replace_clears_the_rolled_drops_before_adding() {
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "replace": true, "drops": [{"item": "diamond"}]}]"#,
        );

        assert_eq!(
            loot_ops(
                std::slice::from_ref(&rule),
                loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
                &mut no_draw,
            ),
            vec![
                LootOp::Clear,
                LootOp::Add(vec![LootStack { item: "minecraft:diamond".to_owned(), count: 1, nbt: None }])
            ]
        );
    }

    #[test]
    fn remove_true_clears_every_drop() {
        let rule = loot_one(r#"[{"mob": "minecraft:zombie", "remove": true}]"#);

        assert!(rule.clear, "a boolean remove means remove all");
        assert_eq!(
            loot_ops(
                std::slice::from_ref(&rule),
                loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
                &mut no_draw,
            ),
            vec![LootOp::Clear]
        );
    }

    #[test]
    fn remove_takes_out_the_named_items_only() {
        let rule = loot_one(r#"[{"mob": "minecraft:zombie", "remove": ["rotten_flesh"]}]"#);

        assert!(!rule.clear);
        assert_eq!(
            loot_ops(
                std::slice::from_ref(&rule),
                loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
                &mut no_draw,
            ),
            vec![LootOp::Remove(vec!["minecraft:rotten_flesh".to_owned()])]
        );
    }

    #[test]
    fn result_deny_clears_and_the_other_words_keep_the_drops() {
        let deny = loot_one(r#"[{"mob": "minecraft:zombie", "result": "deny"}]"#);
        let allow = loot_one(r#"[{"mob": "minecraft:zombie", "result": "allow"}]"#);
        let default = loot_one(r#"[{"mob": "minecraft:zombie", "result": "default"}]"#);
        let at = |rule: &LootRule| {
            loot_ops(
                std::slice::from_ref(rule),
                loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
                &mut no_draw,
            )
        };

        assert!(deny.clear);
        assert_eq!(at(&deny), vec![LootOp::Clear]);
        assert!(at(&allow).is_empty());
        assert!(at(&default).is_empty());
    }

    #[test]
    fn an_unknown_loot_key_makes_the_rule_inert() {
        // `kubejs` is a real upstream condition this port cannot read, so it
        // stays unsupported (the rule is inert); `phase` is supported now.
        let loaded = load_loot(r#"[{"mob": "minecraft:zombie", "kubejs": "hard", "remove": true}]"#)
            .expect("the file parses");

        assert_eq!(loaded.rules[0].unsupported, vec!["kubejs".to_owned()]);
        assert!(
            loot_ops(
                &loaded.rules,
                loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
                &mut no_draw,
            )
            .is_empty(),
            "an inert rule must not clear anything"
        );
        assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
    }

    #[test]
    fn a_block_rule_matches_only_its_block() {
        let rule =
            loot_one(r#"[{"block": "stone", "replace": true, "drops": [{"item": "diamond"}]}]"#);
        let ops = |block: Option<&str>, mob: Option<&str>| {
            loot_ops(
                std::slice::from_ref(&rule),
                loot_query(mob, block, "minecraft:overworld"),
                &mut no_draw,
            )
        };

        assert_eq!(
            ops(Some("minecraft:stone"), None),
            vec![
                LootOp::Clear,
                LootOp::Add(vec![LootStack { item: "minecraft:diamond".to_owned(), count: 1, nbt: None }])
            ]
        );
        assert!(ops(Some("minecraft:dirt"), None).is_empty());
        assert!(ops(None, Some("minecraft:zombie")).is_empty());
    }

    #[test]
    fn a_mob_rule_never_matches_a_block_break() {
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "replace": true, "drops": [{"item": "diamond"}]}]"#,
        );

        assert!(
            loot_ops(
                std::slice::from_ref(&rule),
                loot_query(None, Some("minecraft:stone"), "minecraft:overworld"),
                &mut no_draw,
            )
            .is_empty()
        );
    }

    #[test]
    fn the_first_matching_loot_rule_stops_unless_continue() {
        let loaded = load_loot(
            r#"[
              {"mob": "minecraft:zombie", "drops": [{"item": "emerald"}]},
              {"mob": "minecraft:zombie", "drops": [{"item": "diamond"}]}
            ]"#,
        )
        .expect("the file parses");

        assert_eq!(
            loot_ops(
                &loaded.rules,
                loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
                &mut no_draw,
            ),
            vec![LootOp::Add(vec![LootStack { item: "minecraft:emerald".to_owned(), count: 1, nbt: None }])]
        );
    }

    #[test]
    fn continue_applies_the_next_loot_rule_too() {
        let loaded = load_loot(
            r#"[
              {"mob": "minecraft:zombie", "drops": [{"item": "emerald"}], "continue": true},
              {"mob": "minecraft:zombie", "drops": [{"item": "diamond"}]}
            ]"#,
        )
        .expect("the file parses");

        assert_eq!(
            loot_ops(
                &loaded.rules,
                loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
                &mut no_draw,
            ),
            vec![
                LootOp::Add(vec![LootStack { item: "minecraft:emerald".to_owned(), count: 1, nbt: None }]),
                LootOp::Add(vec![LootStack { item: "minecraft:diamond".to_owned(), count: 1, nbt: None }]),
            ]
        );
    }

    #[test]
    fn chance_zero_never_drops_and_chance_one_always_does() {
        let never = loot_one(
            r#"[{"mob": "minecraft:zombie", "drops": [{"item": "diamond", "chance": 0}]}]"#,
        );
        let always = loot_one(
            r#"[{"mob": "minecraft:zombie", "drops": [{"item": "diamond", "chance": 1}]}]"#,
        );
        let at = |rule: &LootRule| {
            loot_ops(
                std::slice::from_ref(rule),
                loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
                &mut no_draw,
            )
        };

        assert!(at(&never).is_empty());
        assert_eq!(
            at(&always),
            vec![LootOp::Add(vec![LootStack { item: "minecraft:diamond".to_owned(), count: 1, nbt: None }])]
        );
    }

    #[test]
    fn a_failed_chance_draw_drops_nothing() {
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "drops": [{"item": "diamond", "chance": 0.5}]}]"#,
        );
        let mut bounds = Vec::new();
        let ops = loot_ops(
            std::slice::from_ref(&rule),
            loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
            &mut |bound| {
                bounds.push(bound);
                999
            },
        );

        assert_eq!(
            bounds,
            vec![CHANCE_STEPS],
            "one draw out of the chance steps"
        );
        assert!(ops.is_empty());
    }

    #[test]
    fn counts_are_rolled_between_min_and_max() {
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "drops": [{"item": "diamond", "min": 2, "max": 5}]}]"#,
        );
        let mut bounds = Vec::new();
        let ops = loot_ops(
            std::slice::from_ref(&rule),
            loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
            &mut |bound| {
                bounds.push(bound);
                2
            },
        );

        assert_eq!(bounds, vec![4], "the draw spans max - min + 1");
        assert_eq!(
            ops,
            vec![LootOp::Add(vec![LootStack { item: "minecraft:diamond".to_owned(), count: 4, nbt: None }])]
        );
    }

    #[test]
    fn an_add_leaves_the_rolled_drops_alone() {
        let rule = loot_one(r#"[{"mob": "minecraft:zombie", "drops": [{"item": "diamond"}]}]"#);

        assert_eq!(
            loot_ops(
                std::slice::from_ref(&rule),
                loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
                &mut no_draw,
            ),
            vec![LootOp::Add(vec![LootStack { item: "minecraft:diamond".to_owned(), count: 1, nbt: None }])],
            "only an add, never a clear"
        );
    }

    #[test]
    fn the_loot_position_keys_parse_into_their_fields() {
        // LootRule registers MINHEIGHT/MAXHEIGHT and MINSPAWNDIST/MAXSPAWNDIST
        // in the same condition factory the spawn rule uses.
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "minheight": 10, "maxheight": 90, "minspawndist": 5, "maxspawndist": 50}]"#,
        );

        assert_eq!(rule.min_height, Some(10));
        assert_eq!(rule.max_height, Some(90));
        assert_eq!(rule.min_spawn_dist, Some(5.0));
        assert_eq!(rule.max_spawn_dist, Some(50.0));
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
    }

    #[test]
    fn a_loot_min_height_bound_matches_at_or_above_it() {
        // Upstream compares the event position's block y inclusively.
        let rule = loot_one(r#"[{"mob": "minecraft:zombie", "minheight": 64, "drops": [{"item": "diamond"}]}]"#);
        let matches = |y: i32| {
            loot_ops(
                std::slice::from_ref(&rule),
                loot_query_at(Some("minecraft:zombie"), "minecraft:overworld", [0, y, 0], None),
                &mut no_draw,
            )
        };

        assert!(matches(63).is_empty(), "one below the bound is outside");
        assert_eq!(matches(64).len(), 1, "the bound itself is inclusive");
        assert_eq!(matches(100).len(), 1, "above the bound matches");
    }

    #[test]
    fn a_loot_max_height_bound_matches_at_or_below_it() {
        let rule = loot_one(r#"[{"mob": "minecraft:zombie", "maxheight": 64, "drops": [{"item": "diamond"}]}]"#);
        let matches = |y: i32| {
            loot_ops(
                std::slice::from_ref(&rule),
                loot_query_at(Some("minecraft:zombie"), "minecraft:overworld", [0, y, 0], None),
                &mut no_draw,
            )
        };

        assert_eq!(matches(63).len(), 1, "below the bound matches");
        assert_eq!(matches(64).len(), 1, "the bound itself is inclusive");
        assert!(matches(65).is_empty(), "one above the bound is outside");
    }

    #[test]
    fn a_loot_min_spawn_distance_bound_matches_at_or_beyond_it() {
        // Upstream's addMinSpawnDistCheck: `sqdist >= v*v` against the shared
        // world spawn.
        let rule = loot_one(r#"[{"mob": "minecraft:zombie", "minspawndist": 3, "drops": [{"item": "diamond"}]}]"#);
        let matches = |at: [i32; 3], shared: Option<[i32; 3]>| {
            loot_ops(
                std::slice::from_ref(&rule),
                loot_query_at(Some("minecraft:zombie"), "minecraft:overworld", at, shared),
                &mut no_draw,
            )
        };

        assert!(matches([2, 64, 0], Some([0, 64, 0])).is_empty(), "2 blocks is inside the minimum");
        assert_eq!(matches([3, 64, 0], Some([0, 64, 0])).len(), 1, "the bound itself is inclusive");
        assert_eq!(matches([10, 64, 0], Some([0, 64, 0])).len(), 1, "10 blocks is beyond the minimum");
        assert!(matches([10, 64, 0], None).is_empty(), "an unread shared spawn never matches");
    }

    #[test]
    fn a_loot_max_spawn_distance_bound_matches_at_or_within_it() {
        // Upstream's addMaxSpawnDistCheck: `sqdist <= v*v`.
        let rule = loot_one(r#"[{"mob": "minecraft:zombie", "maxspawndist": 3, "drops": [{"item": "diamond"}]}]"#);
        let matches = |at: [i32; 3], shared: Option<[i32; 3]>| {
            loot_ops(
                std::slice::from_ref(&rule),
                loot_query_at(Some("minecraft:zombie"), "minecraft:overworld", at, shared),
                &mut no_draw,
            )
        };

        assert_eq!(matches([2, 64, 0], Some([0, 64, 0])).len(), 1, "2 blocks is inside the maximum");
        assert_eq!(matches([3, 64, 0], Some([0, 64, 0])).len(), 1, "the bound itself is inclusive");
        assert!(matches([4, 64, 0], Some([0, 64, 0])).is_empty(), "4 blocks is beyond the maximum");
        assert!(matches([2, 64, 0], None).is_empty(), "an unread shared spawn never matches");
    }

    #[test]
    fn both_loot_spawn_distance_bounds_bracket_a_range() {
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "minspawndist": 3, "maxspawndist": 5, "drops": [{"item": "diamond"}]}]"#,
        );
        let matches = |x: i32| {
            loot_ops(
                std::slice::from_ref(&rule),
                loot_query_at(Some("minecraft:zombie"), "minecraft:overworld", [x, 64, 0], Some([0, 64, 0])),
                &mut no_draw,
            )
        };

        assert!(matches(2).is_empty(), "below the range");
        assert_eq!(matches(4).len(), 1, "inside the range");
        assert!(matches(6).is_empty(), "above the range");
    }

    #[test]
    fn the_loot_light_keys_parse_into_their_fields() {
        // LootRule registers the same light condition factory as the spawn rule.
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "minlight": 1, "maxlight": 7, "minlight_sky": 2, "maxlight_sky": 15}]"#,
        );

        assert_eq!(rule.min_light, Some(1));
        assert_eq!(rule.max_light, Some(7));
        assert_eq!(rule.min_light_sky, Some(2));
        assert_eq!(rule.max_light_sky, Some(15));
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
    }

    #[test]
    fn a_loot_min_light_bound_matches_at_or_above_it() {
        // Upstream's addMinLightCheck compares block light with `>=`.
        let rule = loot_one(r#"[{"mob": "minecraft:zombie", "minlight": 5, "drops": [{"item": "diamond"}]}]"#);
        let matches = |block: u8| {
            loot_ops(
                std::slice::from_ref(&rule),
                loot_query_light(Some("minecraft:zombie"), Some(Light { block, sky: 0 })),
                &mut no_draw,
            )
        };

        assert!(matches(4).is_empty(), "one below the bound is outside");
        assert_eq!(matches(5).len(), 1, "the bound itself is inclusive");
        assert_eq!(matches(15).len(), 1, "above the bound matches");
    }

    #[test]
    fn a_loot_max_light_bound_matches_at_or_below_it() {
        // Upstream's addMaxLightCheck compares block light with `<=`.
        let rule = loot_one(r#"[{"mob": "minecraft:zombie", "maxlight": 5, "drops": [{"item": "diamond"}]}]"#);
        let matches = |block: u8| {
            loot_ops(
                std::slice::from_ref(&rule),
                loot_query_light(Some("minecraft:zombie"), Some(Light { block, sky: 15 })),
                &mut no_draw,
            )
        };

        assert_eq!(matches(4).len(), 1, "below the bound matches");
        assert_eq!(matches(5).len(), 1, "the bound itself is inclusive");
        assert!(matches(6).is_empty(), "one above the bound is outside");
    }

    #[test]
    fn a_loot_sky_light_bound_reads_the_sky_layer_not_the_block() {
        // The glowstone case: block light 14, sky 0. A sky minimum of 5 must
        // miss it (the block is bright, the sky is not) and a sky maximum of 0
        // must match, the mirror of the block bounds.
        let min = loot_one(r#"[{"mob": "minecraft:zombie", "minlight_sky": 5, "drops": [{"item": "diamond"}]}]"#);
        let max = loot_one(r#"[{"mob": "minecraft:zombie", "maxlight_sky": 0, "drops": [{"item": "diamond"}]}]"#);
        let lit = Some(Light { block: 14, sky: 0 });

        assert!(
            loot_ops(std::slice::from_ref(&min), loot_query_light(Some("minecraft:zombie"), lit), &mut no_draw).is_empty(),
            "the sky minimum read the block layer"
        );
        assert_eq!(
            loot_ops(std::slice::from_ref(&max), loot_query_light(Some("minecraft:zombie"), lit), &mut no_draw).len(),
            1,
            "the sky maximum read the block layer"
        );
    }

    #[test]
    fn a_loot_light_rule_never_matches_an_unread_light() {
        // Upstream's invalid-chunk guard returns false from every light check,
        // so an unread light (a missing chunk read) matches no bound at all.
        for text in [
            r#"[{"mob": "minecraft:zombie", "minlight": 0, "drops": [{"item": "diamond"}]}]"#,
            r#"[{"mob": "minecraft:zombie", "maxlight": 15, "drops": [{"item": "diamond"}]}]"#,
            r#"[{"mob": "minecraft:zombie", "minlight_sky": 0, "drops": [{"item": "diamond"}]}]"#,
            r#"[{"mob": "minecraft:zombie", "maxlight_sky": 15, "drops": [{"item": "diamond"}]}]"#,
        ] {
            let rule = loot_one(text);
            assert!(
                loot_ops(std::slice::from_ref(&rule), loot_query_light(Some("minecraft:zombie"), None), &mut no_draw).is_empty(),
                "{text}"
            );
        }
    }

    #[test]
    fn the_loot_time_keys_parse_into_their_fields() {
        // LootRule registers the same time condition factory as the spawn rule.
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "time": "ge(12000)", "mintime": 0, "maxtime": 12000}]"#,
        );

        assert!(rule.time.is_some(), "the time expression was not parsed");
        assert_eq!(rule.min_time, Some(0));
        assert_eq!(rule.max_time, Some(12000));
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
    }

    #[test]
    fn a_loot_time_window_bounds_the_time_of_day_inclusively() {
        // Upstream's addMinTimeCheck/addMaxTimeCheck: `>= mintime` and
        // `<= maxtime` over `dayTime % 24000`.
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "mintime": 0, "maxtime": 12000, "drops": [{"item": "diamond"}]}]"#,
        );
        let matches = |day_time: Option<i64>| {
            !loot_ops(
                std::slice::from_ref(&rule),
                loot_query_time(day_time),
                &mut no_draw,
            )
            .is_empty()
        };

        assert!(matches(Some(0)), "the minimum is inclusive");
        assert!(matches(Some(12000)), "the maximum is inclusive");
        assert!(!matches(Some(12001)));
        assert!(!matches(Some(14000)), "night is outside the window");
        assert!(matches(Some(24000)), "the clock wraps to 0");
        assert!(!matches(None), "an unread clock never matches");
    }

    #[test]
    fn a_loot_time_expression_matches_the_time_of_day() {
        // Upstream's addTimeCheck parses `time` with Tools.parseExpression
        // (the `number` grammar) and tests `(int)(dayTime % 24000)`.
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "time": "ge(12000)", "drops": [{"item": "diamond"}]}]"#,
        );
        let matches = |day_time: Option<i64>| {
            !loot_ops(
                std::slice::from_ref(&rule),
                loot_query_time(day_time),
                &mut no_draw,
            )
            .is_empty()
        };

        assert!(!matches(Some(1000)));
        assert!(!matches(Some(11999)));
        assert!(matches(Some(12000)));
        assert!(matches(Some(14000)));
        assert!(!matches(Some(25000)), "25,000 ticks is 1,000 again");
        assert!(!matches(None), "an unread clock never matches");
    }

    #[test]
    fn a_malformed_loot_time_value_skips_the_rule_with_a_warning() {
        // The port's policy for a malformed rule: skipped with a warning,
        // where upstream drops the check and the rule then matches everything.
        for (text, marker) in [
            (r#"[{"time": "bigger(2)"}]"#, "bigger(2)"),
            (r#"[{"mintime": "noon"}]"#, "mintime"),
            (r#"[{"maxtime": true}]"#, "maxtime"),
        ] {
            let loaded = load_loot(text).expect("the file parses");

            assert!(loaded.rules.is_empty(), "{text}: {:?}", loaded.rules);
            assert!(
                loaded.warnings[0].contains(marker),
                "{text}: {:?}",
                loaded.warnings
            );
        }
    }

    #[test]
    fn the_loot_difficulty_keys_parse_into_their_fields() {
        // LootRule registers the same difficulty condition factory as the
        // spawn rule.
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "difficulty": "hard", "mindifficulty": 0.5, "maxdifficulty": 2.0}]"#,
        );

        assert_eq!(rule.difficulty, Difficulty::parse("hard"));
        assert_eq!(rule.min_difficulty, Some(0.5));
        assert_eq!(rule.max_difficulty, Some(2.0));
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
    }

    #[test]
    fn a_loot_difficulty_condition_matches_the_exact_level_difficulty() {
        // Upstream's addDifficultyCheck compares Level.getDifficulty exactly.
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "difficulty": "hard", "drops": [{"item": "diamond"}]}]"#,
        );
        let matches = |read: Option<Difficulty>| {
            !loot_ops(
                std::slice::from_ref(&rule),
                loot_query_difficulty(read, None),
                &mut no_draw,
            )
            .is_empty()
        };

        assert!(matches(Difficulty::parse("hard")), "hard matches hard");
        assert!(!matches(Difficulty::parse("normal")));
        assert!(!matches(None), "an unread difficulty never matches");
    }

    #[test]
    fn a_loot_min_difficulty_bound_matches_at_or_above_it() {
        // Upstream's addMinAdditionalDifficultyCheck compares the effective
        // difficulty with `>=`.
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "mindifficulty": 2.0, "drops": [{"item": "diamond"}]}]"#,
        );
        let matches = |read: Option<f32>| {
            !loot_ops(
                std::slice::from_ref(&rule),
                loot_query_difficulty(None, read),
                &mut no_draw,
            )
            .is_empty()
        };

        assert!(!matches(Some(1.9)), "below the bound is outside");
        assert!(matches(Some(2.0)), "the bound itself is inclusive");
        assert!(matches(Some(2.25)), "above the bound matches");
        assert!(!matches(None), "an unread value never matches");
    }

    #[test]
    fn a_loot_max_difficulty_bound_matches_at_or_below_it() {
        // Upstream's max form compares with `<=`.
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "maxdifficulty": 2.0, "drops": [{"item": "diamond"}]}]"#,
        );
        let matches = |read: Option<f32>| {
            !loot_ops(
                std::slice::from_ref(&rule),
                loot_query_difficulty(None, read),
                &mut no_draw,
            )
            .is_empty()
        };

        assert!(matches(Some(1.5)), "below the bound matches");
        assert!(matches(Some(2.0)), "the bound itself is inclusive");
        assert!(!matches(Some(2.25)), "above the bound is outside");
        assert!(!matches(None), "an unread value never matches");
    }

    #[test]
    fn both_loot_difficulty_bounds_bracket_a_range() {
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "mindifficulty": 1.0, "maxdifficulty": 2.0, "drops": [{"item": "diamond"}]}]"#,
        );
        let matches = |read: f32| {
            !loot_ops(
                std::slice::from_ref(&rule),
                loot_query_difficulty(None, Some(read)),
                &mut no_draw,
            )
            .is_empty()
        };

        assert!(!matches(0.5));
        assert!(matches(1.0), "the lower bound is inclusive");
        assert!(matches(1.5));
        assert!(matches(2.0), "the upper bound is inclusive");
        assert!(!matches(2.25));
    }

    #[test]
    fn an_unknown_loot_difficulty_word_makes_the_rule_inert() {
        // The spawn rule's policy: an unknown word is reported and the rule
        // never matches (upstream blanks every condition and matches all).
        let loaded = load_loot(
            r#"[{"mob": "minecraft:zombie", "difficulty": "brutal", "drops": [{"item": "diamond"}]}]"#,
        )
        .expect("the file parses");
        let rule = &loaded.rules[0];

        assert!(
            rule.unsupported.iter().any(|key| key.contains("difficulty")),
            "{:?}",
            rule.unsupported
        );
        assert!(
            loot_ops(
                std::slice::from_ref(rule),
                loot_query_difficulty(Difficulty::parse("hard"), Some(2.25)),
                &mut no_draw,
            )
            .is_empty()
        );
    }

    #[test]
    fn a_malformed_loot_difficulty_bound_skips_the_rule_with_a_warning() {
        // The port's malformed-rule policy: skipped with a warning.
        for (text, marker) in [
            (r#"[{"mindifficulty": "high"}]"#, "mindifficulty"),
            (r#"[{"maxdifficulty": true}]"#, "maxdifficulty"),
        ] {
            let loaded = load_loot(text).expect("the file parses");

            assert!(loaded.rules.is_empty(), "{text}: {:?}", loaded.rules);
            assert!(
                loaded.warnings[0].contains(marker),
                "{text}: {:?}",
                loaded.warnings
            );
        }
    }

    #[test]
    fn the_loot_random_key_parses_into_its_field() {
        // LootRule registers the same random condition factory as the spawn
        // rule (`RuleKeys.RANDOM`, a float).
        let rule = loot_one(r#"[{"mob": "minecraft:zombie", "random": 0.5}]"#);

        assert_eq!(rule.random, Some(0.5));
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
    }

    #[test]
    fn a_loot_random_bound_of_zero_never_matches_and_one_always_does() {
        // Upstream's addRandomCheck (GenericRuleEvaluator.java:448-450) is
        // `rnd.nextFloat() < r` and nextFloat() is in [0, 1): a 0 bound can
        // never pass and a 1 bound always does. The engine draws 24 bits,
        // nextFloat()'s own resolution.
        let zero = loot_one(
            r#"[{"mob": "minecraft:zombie", "random": 0, "drops": [{"item": "diamond"}]}]"#,
        );
        let one = loot_one(
            r#"[{"mob": "minecraft:zombie", "random": 1, "drops": [{"item": "diamond"}]}]"#,
        );
        let matches = |rule: &LootRule, draw: u32| {
            !loot_ops(
                std::slice::from_ref(rule),
                loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
                &mut |bound| {
                    assert_eq!(bound, 1 << 24, "the draw is nextFloat's 24 bits");
                    draw
                },
            )
            .is_empty()
        };

        for draw in [0, 1, (1 << 23) - 1, 1 << 23, (1 << 24) - 1] {
            assert!(!matches(&zero, draw), "a 0 bound never matches (draw {draw})");
            assert!(matches(&one, draw), "a 1 bound always matches (draw {draw})");
        }
    }

    #[test]
    fn a_loot_random_bound_compares_the_drawn_fraction_below_it() {
        // `nextFloat() < r` with r = 0.5: the boundary is half-open, so
        // 0.499999 matches and exactly 0.5 does not.
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "random": 0.5, "drops": [{"item": "diamond"}]}]"#,
        );
        let matches = |draw: u32| {
            !loot_ops(
                std::slice::from_ref(&rule),
                loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
                &mut |_| draw,
            )
            .is_empty()
        };

        assert!(matches((1 << 23) - 1), "just below a half");
        assert!(!matches(1 << 23), "exactly a half is not below it");
        assert!(!matches((1 << 24) - 1));
    }

    #[test]
    fn each_loot_random_rule_consumes_its_own_draw_in_order() {
        // One draw per evaluated rule: 0.6 fails the first 0.5 bound, then the
        // second rule reads 0.4 and matches.
        let loaded = load_loot(
            r#"[{"mob": "minecraft:zombie", "random": 0.5, "continue": true, "drops": [{"item": "diamond"}]},
                {"mob": "minecraft:zombie", "random": 0.5, "drops": [{"item": "emerald"}]}]"#,
        )
        .expect("the loot file parses");
        let ops = |draws: [u32; 2]| {
            let mut draws = draws.into_iter();
            loot_ops(
                &loaded.rules,
                loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
                &mut |_| draws.next().expect("one draw per rule"),
            )
        };

        assert_eq!(
            ops([(1 << 23) + 1, (1 << 23) - 1]),
            vec![LootOp::Add(vec![LootStack {
                item: "minecraft:emerald".to_owned(),
                count: 1,
                nbt: None,
            }])],
            "the second rule reads the second draw"
        );
        assert_eq!(
            ops([(1 << 23) - 1, (1 << 23) + 1]),
            vec![LootOp::Add(vec![LootStack {
                item: "minecraft:diamond".to_owned(),
                count: 1,
                nbt: None,
            }])],
            "swapped draws: the first rule matches, the second does not"
        );
    }

    #[test]
    fn a_failed_loot_condition_consumes_no_draw() {
        // The random check runs after the rule's other conditions: the cow
        // rule never reaches it, so the zombie rule reads the first draw.
        let loaded = load_loot(
            r#"[{"mob": "minecraft:cow", "random": 1, "drops": [{"item": "diamond"}]},
                {"mob": "minecraft:zombie", "random": 0.5, "drops": [{"item": "emerald"}]}]"#,
        )
        .expect("the loot file parses");
        let mut bounds = Vec::new();

        let ops = loot_ops(
            &loaded.rules,
            loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
            &mut |bound| {
                bounds.push(bound);
                (1 << 23) - 1
            },
        );

        assert_eq!(bounds, vec![1 << 24], "only the zombie rule drew");
        assert_eq!(
            ops,
            vec![LootOp::Add(vec![LootStack {
                item: "minecraft:emerald".to_owned(),
                count: 1,
                nbt: None,
            }])]
        );
    }

    #[test]
    fn a_non_number_loot_random_skips_the_rule_with_a_warning() {
        // The port's malformed-rule policy: skipped with a warning.
        let loaded = load_loot(r#"[{"random": "half"}]"#).expect("the file parses");

        assert!(loaded.rules.is_empty(), "{:?}", loaded.rules);
        assert!(
            loaded.warnings[0].contains("random"),
            "{:?}",
            loaded.warnings
        );
    }

    /// The same query with the hands the glue reads for a loot rule: the
    /// killer player's main and off hand item ids (upstream's
    /// `LootRule.EVENT_QUERY.getPlayer` is the attacking player).
    fn loot_query_hands<'a>(main: Option<&'a str>, off: Option<&'a str>) -> LootQuery<'a> {
        LootQuery {
            hands: Some(HandItems { main, off }),
            ..loot_query(Some("minecraft:zombie"), None, "minecraft:overworld")
        }
    }

    #[test]
    fn a_loot_held_item_key_is_only_a_condition() {
        // LootRule's factory registers the held-item condition keys
        // (RuleKeys.HELDITEM/PLAYER_HELDITEM/OFFHANDITEM/BOTHHANDSITEM); there
        // is no finalize action on a loot rule, so even `helditem` parses as a
        // hand check only.
        let rule = loot_one(
            r#"[{"helditem": "minecraft:diamond_sword", "playerhelditem": "minecraft:apple", "offhanditem": "minecraft:shield", "bothhandsitem": "minecraft:stick", "lackhelditem": "minecraft:emerald", "lackoffhanditem": "minecraft:arrow"}]"#,
        );

        assert_eq!(rule.main_hand.len(), 3, "helditem, playerhelditem, lackhelditem");
        assert_eq!(rule.off_hand.len(), 2, "offhanditem, lackoffhanditem");
        assert_eq!(rule.both_hands.len(), 1);
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
        // A stack description cannot be compared: the rule is kept but never
        // matches, and the warning names it (the spawn side's policy).
        let loaded = load_loot(r#"[{"helditem": "minecraft:diamond/sword"}]"#)
            .expect("the file parses");
        assert!(
            loaded.rules[0]
                .unsupported
                .iter()
                .any(|key| key.contains("helditem") && key.contains("stack description")),
            "{:?}",
            loaded.rules[0].unsupported
        );
        assert!(loaded.warnings[0].contains("helditem"), "{:?}", loaded.warnings);
    }

    #[test]
    fn a_loot_held_item_condition_reads_the_killer_hands() {
        // Upstream's addHeldItemCheck/addOffHandItemCheck/addBothHandsItemCheck
        // run for a loot rule too (a shared factory) over
        // LootRule.EVENT_QUERY.getPlayer - the ATTACKING player, not the
        // nearest one. The glue resolves that player's hands and the engine
        // compares them here; no player is upstream's null player, where the
        // positive forms fail and the `lack...` forms pass.
        let main = loot_one(
            r#"[{"mob": "minecraft:zombie", "helditem": "minecraft:diamond", "drops": [{"item": "diamond"}]}]"#,
        );
        let matches = |rule: &LootRule, held: Option<&str>, off: Option<&str>| {
            !loot_ops(
                std::slice::from_ref(rule),
                loot_query_hands(held, off),
                &mut no_draw,
            )
            .is_empty()
        };

        assert!(matches(&main, Some("minecraft:diamond"), None), "the main hand matches");
        assert!(!matches(&main, Some("minecraft:stick"), None), "another item does not");
        assert!(
            !matches(&main, None, Some("minecraft:diamond")),
            "the off hand is not the main hand"
        );
        assert!(!matches(&main, None, None), "empty hands do not match");

        let off = loot_one(
            r#"[{"mob": "minecraft:zombie", "offhanditem": "minecraft:diamond", "drops": [{"item": "diamond"}]}]"#,
        );

        assert!(!matches(&off, Some("minecraft:diamond"), None), "the main hand is not the off hand");
        assert!(matches(&off, None, Some("minecraft:diamond")), "the off hand matches");

        let both = loot_one(
            r#"[{"mob": "minecraft:zombie", "bothhandsitem": "minecraft:diamond", "drops": [{"item": "diamond"}]}]"#,
        );

        assert!(matches(&both, Some("minecraft:diamond"), None), "either hand: the main one");
        assert!(matches(&both, None, Some("minecraft:diamond")), "either hand: the off one");
        assert!(!matches(&both, Some("minecraft:stick"), Some("minecraft:apple")), "neither hand");

        let absent = loot_one(
            r#"[{"mob": "minecraft:zombie", "lackhelditem": "minecraft:diamond", "drops": [{"item": "diamond"}]}]"#,
        );

        assert!(matches(&absent, Some("minecraft:stick"), None), "the stick lacks the diamond");
        assert!(!matches(&absent, Some("minecraft:diamond"), None), "the diamond is not lacking");
        assert!(matches(&absent, None, None), "no player passes a lack form");
        assert!(!matches(&main, None, None), "no player fails a positive form");
    }

    #[test]
    fn a_loot_damage_source_key_is_only_a_condition() {
        // LootRule's factory registers the damage-source keys (RuleKeys.SOURCE
        // as a multi list, EXPLOSION/PROJECTILE/FIRE/MAGIC as booleans); none
        // is a finalize action, so they parse as conditions on the death.
        let rule = loot_one(
            r#"[{"source": ["player_attack", "minecraft:lava"], "explosion": true, "projectile": false, "fire": true, "magic": false}]"#,
        );

        assert_eq!(
            rule.sources,
            Some(vec!["player_attack".to_owned(), "minecraft:lava".to_owned()])
        );
        assert_eq!(rule.explosion, Some(true));
        assert_eq!(rule.projectile, Some(false));
        assert_eq!(rule.fire, Some(true));
        assert_eq!(rule.magic, Some(false));
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
        assert!(rule.names_damage(), "the glue must read the death's source");
        assert!(!loot_one(r#"[{"mob": "minecraft:zombie"}]"#).names_damage());
        // A flag must be a boolean: a string skips the rule with a warning.
        let loaded = load_loot(r#"[{"explosion": "yes"}]"#).expect("the file parses");
        assert!(loaded.rules.is_empty(), "{:?}", loaded.rules);
        assert!(loaded.warnings[0].contains("explosion"), "{:?}", loaded.warnings);
    }

    #[test]
    fn a_loot_damage_source_condition_reads_the_death() {
        // Upstream's LootRule registers SOURCE and the four flags over
        // LootRule.EVENT_QUERY.getSource (LootContextParams.DAMAGE_SOURCE):
        // `source` needs the damage type's message id in its list, and each
        // flag needs its kind - a null source fails every positive form and
        // passes every false one. `projectile` is the corrected read:
        // upstream's addProjectileCheck tests the explosion type in both
        // branches.
        let matches = |rule: &LootRule, damage: Option<(&str, bool)>| {
            !loot_ops(
                std::slice::from_ref(rule),
                LootQuery {
                    damage: damage.map(|(damage_type, projectile)| DamageInfo {
                        damage_type,
                        projectile,
                    }),
                    ..loot_query(Some("minecraft:zombie"), None, "minecraft:overworld")
                },
                &mut no_draw,
            )
            .is_empty()
        };
        let hit = |damage_type: &'static str, projectile: bool| Some((damage_type, projectile));

        let source = loot_one(
            r#"[{"mob": "minecraft:zombie", "source": "player_attack", "drops": [{"item": "diamond"}]}]"#,
        );
        assert!(matches(&source, hit("minecraft:player_attack", false)));
        assert!(!matches(&source, hit("minecraft:lava", false)));
        assert!(!matches(&source, None), "a null source never matches a source list");
        // An entry names a damage type by its path: the namespace is optional.
        let lava = loot_one(
            r#"[{"mob": "minecraft:zombie", "source": "minecraft:lava", "drops": [{"item": "diamond"}]}]"#,
        );
        assert!(matches(&lava, hit("minecraft:lava", false)));
        assert!(matches(&lava, hit("lava", false)));

        let explosion = loot_one(
            r#"[{"mob": "minecraft:zombie", "explosion": true, "drops": [{"item": "diamond"}]}]"#,
        );
        assert!(matches(&explosion, hit("minecraft:explosion", false)));
        assert!(!matches(&explosion, hit("minecraft:player_attack", false)));
        assert!(!matches(&explosion, hit("minecraft:arrow", true)), "an arrow is not an explosion");
        assert!(!matches(&explosion, None), "a null source fails a true flag");
        let not_explosion = loot_one(
            r#"[{"mob": "minecraft:zombie", "explosion": false, "drops": [{"item": "diamond"}]}]"#,
        );
        assert!(!matches(&not_explosion, hit("minecraft:explosion", false)));
        assert!(matches(&not_explosion, hit("minecraft:player_attack", false)));
        assert!(matches(&not_explosion, None), "a null source passes a false flag");

        let projectile = loot_one(
            r#"[{"mob": "minecraft:zombie", "projectile": true, "drops": [{"item": "diamond"}]}]"#,
        );
        assert!(matches(&projectile, hit("minecraft:arrow", true)));
        assert!(!matches(&projectile, hit("minecraft:player_attack", false)));
        // The upstream defect would match an explosion and miss an arrow.
        assert!(!matches(&projectile, hit("minecraft:explosion", false)));

        let fire = loot_one(
            r#"[{"mob": "minecraft:zombie", "fire": true, "drops": [{"item": "diamond"}]}]"#,
        );
        assert!(matches(&fire, hit("minecraft:in_fire", false)));
        assert!(!matches(&fire, hit("minecraft:on_fire", false)), "upstream tests in_fire exactly");

        let magic = loot_one(
            r#"[{"mob": "minecraft:zombie", "magic": true, "drops": [{"item": "diamond"}]}]"#,
        );
        assert!(matches(&magic, hit("minecraft:magic", false)));
        assert!(!matches(&magic, hit("minecraft:player_attack", false)));
    }

    #[test]
    fn the_loot_biome_keys_parse_into_their_fields() {
        // LootRule's factory registers BIOME and BIOMETAGS as multi attributes
        // (LootRule.java:146,164): the id list and the tag list, bare ids and
        // `#` tags normalised as the other condition ids are.
        let rule = loot_one(
            r##"[{"mob": "minecraft:zombie", "biome": ["minecraft:the_end", "plains"], "biometags": ["#minecraft:is_end", "is_forest"]}]"##,
        );

        assert_eq!(
            rule.biomes.as_deref(),
            Some(&["minecraft:the_end".to_owned(), "minecraft:plains".to_owned()][..])
        );
        assert_eq!(
            rule.biome_tags.as_deref(),
            Some(&["minecraft:is_end".to_owned(), "minecraft:is_forest".to_owned()][..])
        );
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
    }

    #[test]
    fn a_loot_biome_condition_reads_the_origin_biome() {
        // Upstream's addBiomesCheck (GenericRuleEvaluator.java:690-706)
        // compares the biome id at the query position with the rule's entries,
        // any of them; an unread biome never matches.
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "biome": ["minecraft:the_end"], "drops": [{"item": "diamond"}]}]"#,
        );
        let matches = |biome: Option<&str>| {
            !loot_ops(
                std::slice::from_ref(&rule),
                loot_query_biome(Some("minecraft:zombie"), biome, None),
                &mut no_draw,
            )
            .is_empty()
        };

        assert!(matches(Some("minecraft:the_end")), "the listed biome matches");
        assert!(!matches(Some("minecraft:plains")), "another biome does not");
        assert!(!matches(None), "an unread biome never matches");
    }

    #[test]
    fn a_loot_biometags_condition_matches_any_reaching_tag() {
        // Upstream's addBiomeTagCheck (GenericRuleEvaluator.java:595-610)
        // passes when the biome is in ANY one of the rule's tags (any-of, not
        // all-of); the glue resolves the named tags and hands the reached set
        // here, and an unresolved set never matches.
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "biometags": ["minecraft:is_end", "minecraft:is_forest"], "drops": [{"item": "diamond"}]}]"#,
        );
        let end = ["minecraft:is_end".to_owned()];
        let forest = ["minecraft:is_forest".to_owned()];
        let matches = |tags: Option<&[String]>| {
            !loot_ops(
                std::slice::from_ref(&rule),
                loot_query_biome(Some("minecraft:zombie"), Some("minecraft:the_end"), tags),
                &mut no_draw,
            )
            .is_empty()
        };

        assert!(matches(Some(&end)), "the first tag matches");
        assert!(matches(Some(&forest)), "the second tag matches too (any-of)");
        assert!(!matches(Some(&[])), "a biome in none of the tags does not");
        assert!(!matches(None), "an unresolved tag set never matches");
    }

    #[test]
    fn a_phases_json_biome_rule_is_skipped() {
        // Upstream's PhaseRule factory registers neither BIOME nor BIOMETAGS,
        // so a phases.json entry naming them is recorded unsupported and the
        // rule is skipped - the port's policy for unreadable conditions, which
        // leaves the phase set alone.
        let loaded = phase_rules(
            r#"[{"name": "biomelt", "conditions": {"biome": "minecraft:the_end", "biometags": "minecraft:is_end"}}]"#,
        );

        assert_eq!(
            loaded.rules[0].unsupported,
            vec![
                "conditions.biome".to_owned(),
                "conditions.biometags".to_owned()
            ]
        );
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&[]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&[]),
            "a skipped rule adds no phase"
        );
    }

    /// The same query with the structures reaching the roll origin, as the
    /// glue supplies them when a loot rule carries a `structure` or
    /// `hasstructure` condition.
    fn loot_query_structures<'a>(structures: Option<&'a [String]>) -> LootQuery<'a> {
        LootQuery {
            structures,
            ..loot_query(Some("minecraft:zombie"), None, "minecraft:the_end")
        }
    }

    #[test]
    fn the_loot_structure_keys_parse_into_their_fields() {
        // LootRule's factory registers STRUCTURE as a multi attribute and
        // HASSTRUCTURE as a boolean (LootRule.java:148-149): the id list is
        // read as written (the spawn rule adds no `minecraft:` either) and the
        // flag is a plain boolean.
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "structure": ["minecraft:end_city", "minecraft:stronghold"], "hasstructure": true}]"#,
        );

        assert_eq!(
            rule.structures.as_deref(),
            Some(&["minecraft:end_city".to_owned(), "minecraft:stronghold".to_owned()][..])
        );
        assert_eq!(rule.has_structure, Some(true));
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
        // A single entry is the same one-entry list.
        let single = loot_one(r#"[{"structure": "minecraft:end_city"}]"#);
        assert_eq!(
            single.structures.as_deref(),
            Some(&["minecraft:end_city".to_owned()][..])
        );
    }

    #[test]
    fn a_loot_structure_condition_matches_any_reaching_structure() {
        // Upstream's addStructureCheck (GenericRuleEvaluator.java:617-632)
        // matches any one of the named structures (a single entry is the
        // one-entry list); the pin reads the reaching ids at the position.
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "structure": ["minecraft:end_city", "minecraft:stronghold"], "drops": [{"item": "diamond"}]}]"#,
        );
        let matches = |reaching: Option<&[String]>| {
            !loot_ops(
                std::slice::from_ref(&rule),
                loot_query_structures(reaching),
                &mut no_draw,
            )
            .is_empty()
        };
        let city = ["minecraft:end_city".to_owned()];
        let hold = ["minecraft:stronghold".to_owned()];
        let other = ["minecraft:village_plains".to_owned()];

        assert!(matches(Some(&city)), "the first id matches");
        assert!(matches(Some(&hold)), "the second id matches too (any-of)");
        assert!(!matches(Some(&other)), "an unnamed structure does not");
        assert!(!matches(Some(&[])), "no reaching structure does not");
        assert!(!matches(None), "an unread position never matches");
    }

    #[test]
    fn a_loot_hasstructure_condition_reads_the_reaching_list_both_ways() {
        // Upstream's addHasStructureCheck is
        // `StructureCache.isInAnyStructure(...) == c`: true needs any reaching
        // structure, false needs none; an unread position never matches either
        // direction (upstream's null chunk reads false, a recorded deviation).
        let reaches = loot_one(
            r#"[{"mob": "minecraft:zombie", "hasstructure": true, "drops": [{"item": "diamond"}]}]"#,
        );
        let empty = loot_one(
            r#"[{"mob": "minecraft:zombie", "hasstructure": false, "drops": [{"item": "diamond"}]}]"#,
        );
        let applies = |rule: &LootRule, reaching: Option<&[String]>| {
            !loot_ops(
                std::slice::from_ref(rule),
                loot_query_structures(reaching),
                &mut no_draw,
            )
            .is_empty()
        };
        let city = ["minecraft:end_city".to_owned()];

        assert!(applies(&reaches, Some(&city)));
        assert!(!applies(&reaches, Some(&[])));
        assert!(applies(&empty, Some(&[])));
        assert!(!applies(&empty, Some(&city)));
        assert!(!applies(&reaches, None), "an unread position never matches");
        assert!(!applies(&empty, None), "an unread position never matches");
    }

    #[test]
    fn a_phases_json_loot_structure_rule_is_skipped() {
        // Upstream's PhaseRule factory registers neither STRUCTURE nor
        // HASSTRUCTURE, so a phases.json entry naming them is recorded
        // unsupported and the rule is skipped, leaving the phase set alone.
        let loaded = phase_rules(
            r#"[{"name": "structlt", "conditions": {"structure": "minecraft:end_city", "hasstructure": true}}]"#,
        );

        assert_eq!(
            loaded.rules[0].unsupported,
            vec![
                "conditions.structure".to_owned(),
                "conditions.hasstructure".to_owned()
            ]
        );
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&[]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&[]),
            "a skipped rule adds no phase"
        );
    }

    /// The same query with the structures reaching the roll origin and the
    /// rule-named structure tags at least one of them belongs to, as the glue
    /// resolves them for the `structuretags` condition.
    fn loot_query_structure_tags<'a>(
        structures: Option<&'a [String]>,
        tags: Option<&'a [String]>,
    ) -> LootQuery<'a> {
        LootQuery {
            structures,
            structure_tags: tags,
            ..loot_query(Some("minecraft:zombie"), None, "minecraft:the_end")
        }
    }

    #[test]
    fn the_loot_structure_tags_key_parses_into_its_field() {
        // LootRule's factory registers STRUCTURETAGS as a multi attribute
        // (LootRule.java:150, beside STRUCTURE and HASSTRUCTURE): one entry or
        // a list, kept as written as the spawn rule keeps its own.
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "structuretags": ["minecraft:eye_of_ender_located", "minecraft:village"]}]"#,
        );

        assert_eq!(
            rule.structure_tags.as_deref(),
            Some(
                &[
                    "minecraft:eye_of_ender_located".to_owned(),
                    "minecraft:village".to_owned()
                ][..]
            )
        );
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
        // A single entry is the same one-entry list.
        let single = loot_one(r#"[{"structuretags": "minecraft:village"}]"#);
        assert_eq!(
            single.structure_tags.as_deref(),
            Some(&["minecraft:village".to_owned()][..])
        );
    }

    #[test]
    fn a_loot_structure_tags_condition_matches_any_reaching_tag() {
        // Upstream's addStructureTagsCheck (GenericRuleEvaluator.java:634-661)
        // passes when ANY referenced structure of the chunk is in ANY one of
        // the rule's tags (any-of, not all-of). The glue resolves the reaching
        // ids through the registry and hands the reached tag names here; an
        // unread position or tag table never matches.
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "structuretags": ["minecraft:village", "minecraft:eye_of_ender_located"], "drops": [{"item": "diamond"}]}]"#,
        );
        let matches = |structures: Option<&[String]>, tags: Option<&[String]>| {
            !loot_ops(
                std::slice::from_ref(&rule),
                loot_query_structure_tags(structures, tags),
                &mut no_draw,
            )
            .is_empty()
        };
        let hold = ["minecraft:stronghold".to_owned()];
        let eye = ["minecraft:eye_of_ender_located".to_owned()];
        let village = ["minecraft:village".to_owned()];

        assert!(matches(Some(&hold), Some(&eye)), "the second entry matches");
        assert!(
            matches(Some(&hold), Some(&village)),
            "the first entry matches too (any-of)"
        );
        assert!(!matches(Some(&hold), Some(&[])), "no reached tag does not");
        assert!(!matches(None, None), "an unread position never matches");
        assert!(
            !matches(Some(&hold), None),
            "an unresolved tag table never matches"
        );
    }

    #[test]
    fn a_phases_json_loot_structure_tags_rule_is_skipped() {
        // Upstream's PhaseRule factory registers no STRUCTURETAGS key, so a
        // phases.json entry naming it is recorded unsupported and the rule is
        // skipped, leaving the phase set alone.
        let loaded = phase_rules(
            r#"[{"name": "lootstt", "conditions": {"structuretags": "minecraft:eye_of_ender_located"}}]"#,
        );

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["conditions.structuretags".to_owned()]
        );
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&[]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&[]),
            "a skipped rule adds no phase"
        );
    }

    #[test]
    fn the_item_key_is_an_alias_for_a_single_add() {
        let rule = loot_one(r#"[{"mob": "minecraft:zombie", "item": "diamond"}]"#);

        assert_eq!(
            rule.adds,
            vec![LootItem {
                item: "minecraft:diamond".to_owned(),
                chance: 1.0,
                min: 1,
                max: 1,
                counts: None,
            }]
        );
    }

    #[test]
    fn itemcount_tiers_scale_with_looting() {
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "item": "diamond", "itemcount": "5/7-10/20-30"}]"#,
        );
        let ops = |looting, roll: &mut dyn FnMut(u32) -> u32| {
            loot_ops(
                std::slice::from_ref(&rule),
                LootQuery {
                    mob: Some("minecraft:zombie"),
                    block: None,
                    dimension: "minecraft:overworld",
                    at: [0, 0, 0],
                    shared_spawn: None,
                    light: None,
                    day_time: None,
                    difficulty: None,
                    local_difficulty: None,
                    hands: None,
                    damage: None,
                    biome: None,
                    biome_tags: None,
                    structures: None,
                    structure_tags: None,
                    looting,
                    phases: &[],
                    numbers: &[],
                },
                roll,
            )
        };

        assert_eq!(
            ops(0, &mut no_draw),
            vec![LootOp::Add(vec![LootStack {
                item: "minecraft:diamond".to_owned(),
                count: 5,
                nbt: None,
            }])]
        );
        assert_eq!(
            ops(1, &mut |_| 0),
            vec![LootOp::Add(vec![LootStack {
                item: "minecraft:diamond".to_owned(),
                count: 7,
                nbt: None,
            }])]
        );
        assert_eq!(
            ops(1, &mut |bound| bound - 1),
            vec![LootOp::Add(vec![LootStack {
                item: "minecraft:diamond".to_owned(),
                count: 10,
                nbt: None,
            }])]
        );
        assert_eq!(
            ops(9, &mut |_| 0),
            vec![LootOp::Add(vec![LootStack {
                item: "minecraft:diamond".to_owned(),
                count: 20,
                nbt: None,
            }])],
            "the last tier repeats for a higher Looting level"
        );
    }

    #[test]
    fn a_rule_nbt_rides_on_every_added_stack() {
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "item": "diamond", "nbt": {"display": {"Name": "Gem"}}}]"#,
        );

        assert_eq!(
            loot_ops(
                std::slice::from_ref(&rule),
                loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
                &mut no_draw,
            ),
            vec![LootOp::Add(vec![LootStack {
                item: "minecraft:diamond".to_owned(),
                count: 1,
                nbt: Some(r#"{"display":{"Name":"Gem"}}"#.to_owned()),
            }])]
        );
    }

    #[test]
    fn block_tags_are_inert_until_block_tags_can_be_resolved() {
        let loaded = load_loot(r##"[{"block": "#minecraft:logs", "remove": true}]"##)
            .expect("the file parses");

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["block tag #minecraft:logs".to_owned()]
        );
    }

    #[test]
    fn an_unknown_item_is_dropped_with_a_warning() {
        let mut loaded = load_loot(
            r#"[{"mob": "minecraft:zombie", "remove": ["minecraft:no_such_item"], "drops": [{"item": "minecraft:no_such_item"}, {"item": "minecraft:diamond"}]}]"#,
        )
        .expect("the file parses");

        validate_loot_items(&mut loaded, |id| id == "minecraft:diamond");

        assert!(loaded.rules[0].remove.is_empty());
        assert_eq!(
            loaded.rules[0].adds,
            vec![LootItem {
                item: "minecraft:diamond".to_owned(),
                chance: 1.0,
                min: 1,
                max: 1,
                counts: None,
            }]
        );
        assert_eq!(loaded.warnings.len(), 2, "{:?}", loaded.warnings);
        assert!(
            loaded.warnings[0].contains("minecraft:no_such_item"),
            "{:?}",
            loaded.warnings
        );
    }

    #[test]
    fn a_reversed_count_range_is_rejected_with_the_rule_index() {
        let loaded = load_loot(
            r#"[{"mob": "minecraft:zombie", "drops": [{"item": "diamond", "min": 3, "max": 1}]}]"#,
        )
        .expect("the file parses");

        assert!(loaded.rules.is_empty(), "{:?}", loaded.rules);
        assert_eq!(loaded.warnings.len(), 1);
        assert!(
            loaded.warnings[0].contains("rule 0"),
            "{:?}",
            loaded.warnings
        );
        assert!(loaded.warnings[0].contains("min"), "{:?}", loaded.warnings);
    }

    #[test]
    fn empty_loot_lists_are_wildcards_as_upstreams_empty_attribute_sets() {
        let rule = loot_one(r#"[{"mob": [], "block": [], "dimension": [], "remove": true}]"#);

        assert_eq!(
            loot_ops(
                std::slice::from_ref(&rule),
                loot_query(Some("minecraft:cow"), None, "minecraft:the_end"),
                &mut no_draw,
            ),
            vec![LootOp::Clear]
        );
    }

    #[test]
    fn loot_mod_and_dimension_conditions_must_match() {
        let rule = loot_one(
            r#"[{"mod": "minecraft", "dimension": "minecraft:overworld", "remove": true}]"#,
        );
        let at = |mob: &str, dimension: &str| {
            loot_ops(
                std::slice::from_ref(&rule),
                loot_query(Some(mob), None, dimension),
                &mut no_draw,
            )
        };

        assert_eq!(
            at("minecraft:zombie", "minecraft:overworld"),
            vec![LootOp::Clear]
        );
        assert!(at("othermod:zombie", "minecraft:overworld").is_empty());
        assert!(at("minecraft:zombie", "minecraft:the_end").is_empty());
    }

    #[test]
    fn removeall_is_upstreams_alias_for_clearing() {
        let rule = loot_one(r#"[{"mob": "minecraft:zombie", "removeall": true}]"#);

        assert!(rule.clear);
    }

    #[test]
    fn a_loot_rule_without_conditions_is_a_wildcard() {
        let rule = loot_one(r#"[{"remove": true}]"#);

        assert_eq!(
            loot_ops(
                std::slice::from_ref(&rule),
                loot_query(None, Some("minecraft:stone"), "minecraft:the_end"),
                &mut no_draw,
            ),
            vec![LootOp::Clear]
        );
    }

    #[test]
    fn duplicate_loot_keys_use_the_last_value() {
        let rule =
            loot_one(r#"[{"mob": "minecraft:cow", "mob": "minecraft:zombie", "remove": true}]"#);

        assert_eq!(
            rule.mobs.as_deref(),
            Some(&["minecraft:zombie".to_owned()][..])
        );
    }

    #[test]
    fn an_unknown_result_word_makes_the_rule_inert() {
        let loaded =
            load_loot(r#"[{"mob": "minecraft:zombie", "result": "denny", "remove": true}]"#)
                .expect("the file parses");

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["result=denny".to_owned()],
            "a typo must not clear every drop"
        );
        assert!(
            loot_ops(
                &loaded.rules,
                loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
                &mut no_draw,
            )
            .is_empty()
        );
    }

    #[test]
    fn an_unknown_key_inside_a_drop_makes_the_rule_inert() {
        let loaded = load_loot(
            r#"[{"mob": "minecraft:zombie", "drops": [{"item": "minecraft:diamond", "count": 2}]}]"#,
        )
        .expect("the file parses");

        assert_eq!(loaded.rules[0].unsupported, vec!["drops.count".to_owned()]);
        assert!(
            loot_ops(
                &loaded.rules,
                loot_query(Some("minecraft:zombie"), None, "minecraft:overworld"),
                &mut no_draw,
            )
            .is_empty()
        );
    }

    #[test]
    fn despawn_when_is_parsed_not_inert() {
        let rule = load_one(
            "[{\"mob\": \"minecraft:zombie\", \"when\": \"despawn\", \"result\": \"allow\"}]",
        );

        assert_eq!(rule.when, When::Despawn);
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
    }

    #[test]
    fn a_despawn_rule_decides_only_a_despawn_check() {
        let rule = load_one(
            "[{\"mob\": \"minecraft:zombie\", \"when\": \"despawn\", \"result\": \"allow\"}]",
        );

        // The spawn paths never read a despawn rule...
        for decide_spawn in [decide_join, decide_position] {
            assert_eq!(
                decide_spawn(
                    std::slice::from_ref(&rule),
                    spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false),
                ),
                Decision::Allow
            );
        }
        // ...and the despawn path reads its answer.
        assert_eq!(
            decide_despawn(
                std::slice::from_ref(&rule),
                spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false),
            ),
            DespawnDecision::Allow
        );
    }

    #[test]
    fn a_spawn_rule_does_not_decide_a_despawn_check() {
        let onjoin = load_one(
            "[{\"mob\": \"minecraft:zombie\", \"when\": \"onjoin\", \"result\": \"deny\"}]",
        );
        let position = load_one("[{\"mob\": \"minecraft:zombie\", \"result\": \"deny\"}]");

        for rule in [&onjoin, &position] {
            assert_eq!(
                decide_despawn(
                    std::slice::from_ref(rule),
                    spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false),
                ),
                DespawnDecision::Default
            );
        }
    }

    #[test]
    fn no_despawn_rule_leaves_the_vanilla_decision() {
        assert_eq!(
            decide_despawn(
                &[],
                spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false),
            ),
            DespawnDecision::Default
        );
    }

    #[test]
    fn despawn_rules_keep_evaluating_on_continue_and_the_last_match_wins() {
        let chained = load(
            "[{\"mob\": \"minecraft:zombie\", \"when\": \"despawn\", \"result\": \"deny\", \"continue\": true}, {\"mob\": \"minecraft:zombie\", \"when\": \"despawn\", \"result\": \"allow\"}]",
        )
        .expect("the file parses")
        .rules;
        let stopped = load(
            "[{\"mob\": \"minecraft:zombie\", \"when\": \"despawn\", \"result\": \"deny\"}, {\"mob\": \"minecraft:zombie\", \"when\": \"despawn\", \"result\": \"allow\"}]",
        )
        .expect("the file parses")
        .rules;
        let query = spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false);

        // Upstream's despawn loop overwrites the result while `continue` runs,
        // so the last match wins there.
        assert_eq!(decide_despawn(&chained, query), DespawnDecision::Allow);
        // Without `continue` the first match decides.
        assert_eq!(decide_despawn(&stopped, query), DespawnDecision::Deny);
    }

    #[test]
    fn a_despawn_rule_reads_the_same_conditions_as_a_spawn_rule() {
        let rule = load_one(
            "[{\"mob\": \"minecraft:zombie\", \"dimension\": \"minecraft:the_nether\", \"maxheight\": 70, \"when\": \"despawn\", \"result\": \"deny\"}]",
        );

        assert_eq!(
            decide_despawn(
                std::slice::from_ref(&rule),
                spawn("minecraft:the_nether", "minecraft:zombie", [0.0, 64.0, 0.0], false),
            ),
            DespawnDecision::Deny
        );
        assert_eq!(
            decide_despawn(
                std::slice::from_ref(&rule),
                spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false),
            ),
            DespawnDecision::Default
        );
        assert_eq!(
            decide_despawn(
                std::slice::from_ref(&rule),
                spawn("minecraft:the_nether", "minecraft:zombie", [0.0, 80.0, 0.0], false),
            ),
            DespawnDecision::Default
        );
    }

    #[test]
    fn finalize_when_is_parsed_not_inert() {
        let rule = load_one(
            "[{\"mob\": \"minecraft:zombie\", \"when\": \"finalize\", \"result\": \"allow\"}]",
        );

        assert_eq!(rule.when, When::Finalize);
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
    }

    #[test]
    fn equipment_actions_parse_into_their_slots() {
        let rule = load_one(
            "[{\"when\": \"finalize\", \"armorhelmet\": \"minecraft:diamond_helmet\", \"armorchest\": [\"minecraft:diamond_chestplate\"], \"armorlegs\": [\"2.0=minecraft:diamond_leggings\"], \"armorboots\": [\"minecraft:diamond_boots\"], \"helditem\": [\"minecraft:diamond_sword\"]}]",
        );

        assert_eq!(
            rule.finalize.equipment,
            vec![
                (EquipSlot::Head, "minecraft:diamond_helmet".to_owned()),
                (EquipSlot::Chest, "minecraft:diamond_chestplate".to_owned()),
                (EquipSlot::Legs, "minecraft:diamond_leggings".to_owned()),
                (EquipSlot::Feet, "minecraft:diamond_boots".to_owned()),
                (EquipSlot::MainHand, "minecraft:diamond_sword".to_owned()),
            ]
        );
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
    }

    #[test]
    fn attribute_actions_parse_as_their_operations() {
        let rule = load_one(
            "[{\"when\": \"finalize\", \"speedset\": 0.5, \"damageadd\": 1.5, \"healthmultiply\": 2, \"armoradd\": 3, \"armortoughnessset\": 4, \"attackspeedmultiply\": 0.5, \"followrangeset\": 64, \"knockbackset\": 1, \"knockbackresistanceset\": 0.5}]",
        );

        assert_eq!(
            rule.finalize.attributes,
            vec![
                ("minecraft:movement_speed".to_owned(), AttrChange::Set(0.5)),
                ("minecraft:attack_damage".to_owned(), AttrChange::Add(1.5)),
                ("minecraft:max_health".to_owned(), AttrChange::Multiply(2.0)),
                ("minecraft:armor".to_owned(), AttrChange::Add(3.0)),
                ("minecraft:armor_toughness".to_owned(), AttrChange::Set(4.0)),
                ("minecraft:attack_speed".to_owned(), AttrChange::Multiply(0.5)),
                ("minecraft:follow_range".to_owned(), AttrChange::Set(64.0)),
                ("minecraft:attack_knockback".to_owned(), AttrChange::Set(1.0)),
                (
                    "minecraft:knockback_resistance".to_owned(),
                    AttrChange::Set(0.5),
                ),
            ]
        );
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
    }

    #[test]
    fn a_multiply_or_add_reads_the_mobs_base_first() {
        assert_eq!(AttrChange::Set(7.0).apply(10.0), 7.0);
        assert_eq!(AttrChange::Multiply(2.0).apply(10.0), 20.0);
        assert_eq!(AttrChange::Add(5.0).apply(10.0), 15.0);
    }

    #[test]
    fn custom_name_and_tags_parse() {
        let rule = load_one(
            "[{\"when\": \"finalize\", \"customname\": \"RuleZombie\", \"addscoreboardtags\": [\"a\", \"b\"]}]",
        );

        assert_eq!(rule.finalize.custom_name.as_deref(), Some("RuleZombie"));
        assert_eq!(rule.finalize.tags, vec!["a".to_owned(), "b".to_owned()]);
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
    }

    #[test]
    fn a_finalize_rule_is_read_only_at_the_finalize_moment() {
        let rule = load_one(
            "[{\"mob\": \"minecraft:zombie\", \"when\": \"finalize\", \"result\": \"allow\"}]",
        );
        let query = spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false);

        // The spawn and despawn paths never read a finalize rule...
        for decide_spawn in [decide_join, decide_position] {
            assert_eq!(decide_spawn(std::slice::from_ref(&rule), query), Decision::Allow);
        }
        assert_eq!(
            decide_despawn(std::slice::from_ref(&rule), query),
            DespawnDecision::Default
        );
        // ...and the finalize path reads its answer.
        assert_eq!(
            decide_finalize(std::slice::from_ref(&rule), query).decision,
            FinalizeDecision::Allow
        );
    }

    #[test]
    fn a_spawn_rule_does_not_decide_a_finalize_check() {
        let onjoin = load_one(
            "[{\"mob\": \"minecraft:zombie\", \"when\": \"onjoin\", \"result\": \"allow\"}]",
        );
        let position = load_one("[{\"mob\": \"minecraft:zombie\", \"result\": \"allow\"}]");

        for rule in [&onjoin, &position] {
            assert_eq!(
                decide_finalize(
                    std::slice::from_ref(rule),
                    spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false),
                )
                .decision,
                FinalizeDecision::Default
            );
        }
    }

    #[test]
    fn finalize_results_map_to_the_game_answers() {
        let query = spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false);
        let case = |text: &str| {
            let rule = load_one(text);
            decide_finalize(std::slice::from_ref(&rule), query).decision
        };

        assert_eq!(case("[{\"when\": \"finalize\"}]"), FinalizeDecision::Default);
        assert_eq!(
            case("[{\"when\": \"finalize\", \"result\": \"default\"}]"),
            FinalizeDecision::Default
        );
        assert_eq!(
            case("[{\"when\": \"finalize\", \"result\": \"allow\"}]"),
            FinalizeDecision::Allow
        );
        assert_eq!(
            case("[{\"when\": \"finalize\", \"result\": \"deny\"}]"),
            FinalizeDecision::Deny
        );
        // Upstream's deny does not run actions; deny_with_actions collapses to it.
        let deny = load_one(
            "[{\"when\": \"finalize\", \"result\": \"deny\", \"armorhelmet\": [\"minecraft:diamond_helmet\"]}]",
        );
        assert!(
            decide_finalize(std::slice::from_ref(&deny), query)
                .actions
                .is_empty()
        );
    }

    #[test]
    fn finalize_actions_run_in_order_and_continue_keeps_evaluating() {
        let chained = load(
            "[{\"when\": \"finalize\", \"mob\": \"minecraft:zombie\", \"continue\": true, \"healthadd\": 20}, {\"when\": \"finalize\", \"mob\": \"minecraft:zombie\", \"armorhelmet\": [\"minecraft:diamond_helmet\"]}]",
        )
        .expect("the file parses")
        .rules;
        let stopped = load(
            "[{\"when\": \"finalize\", \"mob\": \"minecraft:zombie\", \"healthadd\": 20}, {\"when\": \"finalize\", \"mob\": \"minecraft:zombie\", \"armorhelmet\": [\"minecraft:diamond_helmet\"]}]",
        )
        .expect("the file parses")
        .rules;
        let query = spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false);

        let plan = decide_finalize(&chained, query);
        assert_eq!(plan.actions.len(), 2, "continue keeps evaluating");
        assert_eq!(plan.actions[0].attributes.len(), 1);
        assert_eq!(plan.actions[1].equipment.len(), 1);
        // Without `continue` the first match stops the loop.
        assert_eq!(decide_finalize(&stopped, query).actions.len(), 1);
    }

    #[test]
    fn a_finalize_deny_stays_final_under_continue() {
        // Upstream sets the event's flags per matching rule and never clears
        // them: a later default or allow cannot undo the stop.
        let rules = load(
            "[{\"when\": \"finalize\", \"result\": \"deny\", \"continue\": true}, {\"when\": \"finalize\", \"result\": \"allow\"}]",
        )
        .expect("the file parses")
        .rules;

        assert_eq!(
            decide_finalize(
                &rules,
                spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false),
            )
            .decision,
            FinalizeDecision::Deny
        );
    }

    #[test]
    fn no_finalize_rule_leaves_the_game_alone() {
        let plan = decide_finalize(
            &[],
            spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false),
        );

        assert_eq!(plan.decision, FinalizeDecision::Default);
        assert!(plan.actions.is_empty());
    }

    #[test]
    fn a_finalize_rule_reads_the_same_conditions_as_a_spawn_rule() {
        let rule = load_one(
            "[{\"mob\": \"minecraft:zombie\", \"dimension\": \"minecraft:the_nether\", \"maxheight\": 70, \"when\": \"finalize\"}]",
        );

        assert_eq!(
            decide_finalize(
                std::slice::from_ref(&rule),
                spawn("minecraft:the_nether", "minecraft:zombie", [0.0, 64.0, 0.0], false),
            )
            .actions
            .len(),
            1
        );
        for query in [
            spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false),
            spawn("minecraft:the_nether", "minecraft:zombie", [0.0, 80.0, 0.0], false),
            spawn("minecraft:the_nether", "minecraft:cow", [0.0, 64.0, 0.0], false),
        ] {
            assert_eq!(decide_finalize(std::slice::from_ref(&rule), query).actions.len(), 0);
        }
    }

    #[test]
    fn an_unexpressible_finalize_action_makes_the_rule_inert() {
        let rule = load_one(
            "[{\"when\": \"finalize\", \"nbt\": {\"Health\": 40}, \"armorhelmet\": [\"minecraft:diamond_helmet\"]}]",
        );

        assert!(
            rule.unsupported.iter().any(|key| key == "nbt"),
            "{:?}",
            rule.unsupported
        );
        let plan = decide_finalize(
            std::slice::from_ref(&rule),
            spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false),
        );
        assert_eq!(plan.decision, FinalizeDecision::Default);
        assert!(plan.actions.is_empty(), "an inert rule applies nothing");
    }

    #[test]
    fn the_join_moment_reads_onjoin_rules_only() {
        let onjoin = load_one(
            "[{\"mob\": \"minecraft:zombie\", \"when\": \"onjoin\", \"result\": \"deny\"}]",
        );
        let position = load_one("[{\"mob\": \"minecraft:zombie\", \"result\": \"deny\"}]");
        let query = spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false);

        assert_eq!(
            decide_join(std::slice::from_ref(&onjoin), query),
            Decision::Deny { rule: 0 }
        );
        assert_eq!(
            decide_join(std::slice::from_ref(&position), query),
            Decision::Allow,
            "a position rule belongs to the position check, not the join"
        );
    }

    #[test]
    fn the_position_check_reads_position_rules_only() {
        let onjoin = load_one(
            "[{\"mob\": \"minecraft:zombie\", \"when\": \"onjoin\", \"result\": \"deny\"}]",
        );
        let position = load_one("[{\"mob\": \"minecraft:zombie\", \"result\": \"deny\"}]");
        let query = spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false);

        assert_eq!(
            decide_position(std::slice::from_ref(&position), query),
            Decision::Deny { rule: 0 }
        );
        assert_eq!(
            decide_position(std::slice::from_ref(&onjoin), query),
            Decision::Allow,
            "a join rule belongs to the join, not the position check"
        );
    }

    #[test]
    fn a_disk_join_is_not_a_fresh_join() {
        let rule = load_one(
            "[{\"mob\": \"minecraft:zombie\", \"when\": \"onjoin\", \"result\": \"deny\"}]",
        );
        let mut query = spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false);

        // A chunk's saved mobs join again on every load: upstream's newer
        // `firstjoin`, and this port since 0.1.0, does not re-decide those.
        query.loaded_from_disk = true;
        assert_eq!(decide_join(std::slice::from_ref(&rule), query), Decision::Allow);
        query.loaded_from_disk = false;
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), query),
            Decision::Deny { rule: 0 }
        );
    }

    #[test]
    fn the_position_check_reads_light_and_height_at_the_attempt() {
        let dark = load_one("[{\"mob\": \"minecraft:zombie\", \"maxlight\": 0, \"result\": \"deny\"}]");
        let at = |light: Light| {
            decide_position(
                std::slice::from_ref(&dark),
                Spawn {
                    areas: &[],
                    dimension: "minecraft:overworld",
                    mob: "minecraft:zombie",
                    enemy: None,
                    animal: None,
                    baby: None,
                    pos: [0.0, 64.0, 0.0],
                    light: Some(light),
                    seesky: None,
                    cave: None,
                    slime: None,
                    structures: None,
                    structure_tags: None,
                    entity_tags: None,
                    hands: None,
                    armor: None,
                    loaded_from_disk: false,
                    phases: &[],
                    numbers: &[],
                    weather: Weather::default(),
                    difficulty: None,
                    local_difficulty: None,
                    day_time: None,
                    randoms: &[],
                    counts: Counts::default(),
                    nearest_player: None,
                    block_column: &[],
                    shared_spawn: None,
                },
            )
        };

        assert_eq!(
            at(Light { block: 0, sky: 0 }),
            Decision::Deny { rule: 0 },
            "a dark attempt matches maxlight 0"
        );
        assert_eq!(
            at(Light { block: 14, sky: 0 }),
            Decision::Allow,
            "a lit attempt does not"
        );
        let low = load_one("[{\"maxheight\": 64, \"result\": \"deny\"}]");
        assert_eq!(
            decide_position(
                std::slice::from_ref(&low),
                spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false),
            ),
            Decision::Deny { rule: 0 }
        );
        let high = load_one("[{\"minheight\": 65, \"result\": \"deny\"}]");
        assert_eq!(
            decide_position(
                std::slice::from_ref(&high),
                spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false),
            ),
            Decision::Allow
        );
    }

    /// The active phase set, as the glue holds it.
    fn phases(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn spawn_in_phases<'a>(mob: &'a str, active: &'a [String]) -> Spawn<'a> {
        Spawn {
            areas: &[],
            dimension: "minecraft:overworld",
            mob,
            enemy: None,
            animal: None,
            baby: None,
            pos: [0.0, 64.0, 0.0],
            light: Some(Light { block: 0, sky: 0 }),
            seesky: None,
            cave: None,
            slime: None,
            structures: None,
            structure_tags: None,
            entity_tags: None,
            hands: None,
            armor: None,
            loaded_from_disk: false,
            phases: active,
            numbers: &[],
            weather: Weather::default(),
            difficulty: None,
            local_difficulty: None,
            day_time: None,
            randoms: &[],
            counts: Counts::default(),
            nearest_player: None,
            block_column: &[],
            shared_spawn: None,
        }
    }

    #[test]
    fn a_phase_condition_matches_only_while_every_named_phase_is_active() {
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "phase": ["one", "two"], "when": "onjoin", "result": "deny"}]"#,
        );
        let decide = |names: &[&str]| {
            let active = phases(names);
            decide_join(
                std::slice::from_ref(&rule),
                spawn_in_phases("minecraft:zombie", &active),
            )
        };

        assert_eq!(decide(&[]), Decision::Allow, "no phase is active");
        assert_eq!(decide(&["one"]), Decision::Allow, "one of the two");
        assert_eq!(
            decide(&["one", "two"]),
            Decision::Deny { rule: 0 },
            "both named phases are active"
        );
        // An extra active phase changes nothing: the rule needs a subset.
        assert_eq!(decide(&["one", "two", "three"]), Decision::Deny { rule: 0 });
    }

    #[test]
    fn a_numeric_phase_is_read_as_its_name() {
        // Upstream reads every phase with Gson's `getAsString`, so the number 2
        // is the phase name "2" (the brief's `"phase": 2` form).
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "phase": 2, "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(rule.phases, vec!["2".to_owned()]);
        let active = phases(&["2"]);
        assert_eq!(
            decide_join(
                std::slice::from_ref(&rule),
                spawn_in_phases("minecraft:zombie", &active)
            ),
            Decision::Deny { rule: 0 }
        );
        let other = phases(&["1"]);
        assert_eq!(
            decide_join(
                std::slice::from_ref(&rule),
                spawn_in_phases("minecraft:zombie", &other)
            ),
            Decision::Allow
        );
    }

    #[test]
    fn a_rule_without_a_phase_applies_in_every_phase() {
        let rule = load_one(r#"[{"mob": "minecraft:zombie", "when": "onjoin", "result": "deny"}]"#);

        for names in [vec![], vec!["hard"], vec!["hard", "2"]] {
            let active = phases(&names);
            assert_eq!(
                decide_join(
                    std::slice::from_ref(&rule),
                    spawn_in_phases("minecraft:zombie", &active)
                ),
                Decision::Deny { rule: 0 },
                "active {names:?}"
            );
        }
    }

    #[test]
    fn a_phase_gates_a_loot_rule_too() {
        let rule = loot_one(r#"[{"mob": "minecraft:zombie", "phase": "hard", "remove": true}]"#);
        let ops = |names: &[&str]| {
            let active = phases(names);
            loot_ops(
                std::slice::from_ref(&rule),
                LootQuery {
                    mob: Some("minecraft:zombie"),
                    block: None,
                    dimension: "minecraft:overworld",
                    at: [0, 0, 0],
                    shared_spawn: None,
                    light: None,
                    day_time: None,
                    difficulty: None,
                    local_difficulty: None,
                    hands: None,
                    damage: None,
                    biome: None,
                    biome_tags: None,
                    structures: None,
                    structure_tags: None,
                    looting: 0,
                    phases: &active,
                    numbers: &[],
                },
                &mut no_draw,
            )
        };

        assert!(ops(&[]).is_empty(), "the phase is not active");
        assert_eq!(ops(&["hard"]), vec![LootOp::Clear]);
    }

    /// One parsed `phases.json` file, as the glue loads it.
    fn phase_rules(text: &str) -> PhaseLoaded {
        load_phases(text).expect("the phase rules parse")
    }

    fn phase_query(day_time: i64, day_counter: i32) -> PhaseQuery {
        PhaseQuery {
            day_time,
            day_counter,
            weather: Weather::default(),
            difficulty: None,
        }
    }

    /// The active set after one evaluation of `rules` at `query`.
    fn phases_after(rules: &[PhaseRule], mut active: Vec<String>, query: PhaseQuery) -> Vec<String> {
        apply_phase_rules(rules, &mut active, query);
        active
    }

    #[test]
    fn a_time_window_adds_and_removes_its_phase() {
        // Upstream's PhaseRule with mintime/maxtime: the phase is active only
        // inside the window, because a non-matching rule removes it.
        let loaded = phase_rules(r#"[{"name": "day", "conditions": {"mintime": 0, "maxtime": 12000}}]"#);

        assert_eq!(
            phases_after(&loaded.rules, phases(&[]), phase_query(1000, 0)),
            phases(&["day"]),
            "inside the window"
        );
        assert_eq!(
            phases_after(&loaded.rules, phases(&["day"]), phase_query(13000, 0)),
            phases(&[]),
            "outside the window"
        );
    }

    #[test]
    fn a_time_expression_uses_the_shared_grammar() {
        // `time` is Tools.parseExpression over the time of day, the same
        // grammar as a rule's `number` condition.
        let loaded = phase_rules(r#"[{"name": "night", "conditions": {"time": "ge(12000)"}}]"#);
        let at = |day_time: i64| phases_after(&loaded.rules, phases(&[]), phase_query(day_time, 0));

        assert_eq!(at(13000), phases(&["night"]), "night matches ge(12000)");
        assert_eq!(at(1000), phases(&[]), "day does not");
        // The time of day wraps at 24000, as upstream's `% 24000` does.
        assert_eq!(at(25000), phases(&[]), "25000 is 1000");
        assert_eq!(at(37000), phases(&["night"]), "37000 is 13000");
    }

    #[test]
    fn the_day_clock_counts_day_edges_like_upstream() {
        // Upstream's DataStorage.tickTime: the day state is observed every
        // tick, and the day counter moves only when it flips to day.
        let mut clock = PhaseClock::new();
        assert_eq!(clock.is_day(), None, "nothing observed yet");
        clock.observe(6000);
        assert_eq!(
            (clock.is_day(), clock.day_counter()),
            (Some(true), 0),
            "the first observation only records the state"
        );
        clock.observe(18000);
        assert_eq!(
            (clock.is_day(), clock.day_counter()),
            (Some(false), 0),
            "night does not count"
        );
        clock.observe(23000);
        assert_eq!(clock.day_counter(), 0, "still the same night");
        clock.observe(1000);
        assert_eq!(
            (clock.is_day(), clock.day_counter()),
            (Some(true), 1),
            "a new day"
        );
        // The time of day wraps past 24000, and a negative time is night.
        clock.observe(25000);
        assert_eq!(clock.day_counter(), 1, "25000 is still the same day");
        clock.observe(-1000);
        assert_eq!(clock.is_day(), Some(false), "-1000 is night");
        clock.observe(1000);
        assert_eq!(clock.day_counter(), 2, "another day edge");
    }

    #[test]
    fn the_day_counter_can_be_set_as_the_days_command_does() {
        // Upstream's `/incontrol days <number>` writes DataStorage.daycounter
        // directly: the same field tickTime moves and the day-count conditions
        // read, so a set value both reads back and shifts the next edge.
        let mut clock = PhaseClock::new();
        clock.observe(6000);
        clock.set_day_counter(5);
        assert_eq!(clock.day_counter(), 5, "the set value reads back");
        clock.observe(18000);
        clock.observe(1000);
        assert_eq!(
            clock.day_counter(),
            6,
            "the next night -> day edge counts from the set value"
        );
        clock.set_day_counter(-1);
        assert_eq!(clock.day_counter(), -1, "a negative value is kept");
        // The day-count conditions read the same counter the command writes.
        clock.set_day_counter(2);
        let loaded = phase_rules(r#"[{"name": "dc", "conditions": {"mindaycount": 2}}]"#);
        assert_eq!(
            phases_after(&loaded.rules, phases(&[]), phase_query(0, clock.day_counter())),
            phases(&["dc"]),
            "a mindaycount rule reads the set value"
        );
    }

    #[test]
    fn a_phase_pass_is_due_every_ten_ticks() {
        // Upstream's checkCounter: 0 at load, so the first tick evaluates,
        // then every tenth.
        let mut clock = PhaseClock::new();
        assert!(clock.due(), "the first tick after a load evaluates");
        for tick in 1..10 {
            assert!(!clock.due(), "tick {tick} of the ten is not due");
        }
        assert!(clock.due(), "the tenth tick after evaluates again");
    }

    #[test]
    fn a_day_count_rule_reads_the_bounds_and_the_modulo_form() {
        let loaded = phase_rules(
            r#"[{"name": "floor", "conditions": {"mindaycount": 2}},
                {"name": "cap", "conditions": {"maxdaycount": 3}},
                {"name": "even", "conditions": {"daycount": 2}},
                {"name": "gt1", "conditions": {"daycount": "gt(1)"}}]"#,
        );
        let at = |day_counter: i32| phases_after(&loaded.rules, phases(&[]), phase_query(0, day_counter));

        assert_eq!(
            at(1),
            phases(&["cap"]),
            "1 is below the floor, below the cap, odd, and not above 1"
        );
        assert_eq!(
            at(2),
            phases(&["cap", "even", "floor", "gt1"]),
            "2 is at the floor, even, above 1, and still below the cap"
        );
        assert_eq!(
            at(3),
            phases(&["floor", "gt1"]),
            "the cap is strict (< 3): 3 fails it, passes the floor and is above 1"
        );
    }

    #[test]
    fn a_phase_rule_removes_even_a_manually_set_phase() {
        // Upstream's tickPhases removes a rule's name whenever the rule does
        // not match: the set does not remember how a phase got there.
        let loaded = phase_rules(r#"[{"name": "manual", "conditions": {"mintime": 0, "maxtime": 12000}}]"#);

        assert_eq!(
            phases_after(&loaded.rules, phases(&["manual"]), phase_query(13000, 0)),
            phases(&[]),
            "night removes the phase that was set by hand"
        );
    }

    #[test]
    fn a_phase_rule_with_an_unreadable_condition_is_skipped_entirely() {
        // Upstream drops the unknown condition (the rule then matches every
        // time); the port skips the rule, so it neither adds nor removes.
        let loaded = phase_rules(r#"[{"name": "summer", "conditions": {"summer": true}}]"#);

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["conditions.summer".to_owned()]
        );
        assert_eq!(
            phases_after(&loaded.rules, phases(&["summer"]), phase_query(1000, 0)),
            phases(&["summer"]),
            "not removed while unreadable"
        );
        assert_eq!(
            phases_after(&loaded.rules, phases(&[]), phase_query(1000, 0)),
            phases(&[]),
            "not added while unreadable"
        );
    }

    #[test]
    fn no_phase_rules_leave_the_set_alone() {
        let mut active = phases(&["manual"]);
        assert!(!apply_phase_rules(&[], &mut active, phase_query(13000, 5)));
        assert_eq!(active, phases(&["manual"]));
    }

    #[test]
    fn a_phase_rule_needs_a_name_and_reads_a_numeric_one() {
        // Upstream's `object.get("name").getAsString()`: a number is its text.
        let loaded = phase_rules(r#"[{"name": 2, "conditions": {}}]"#);
        assert_eq!(loaded.rules[0].name, "2");

        let missing = phase_rules(r#"[{"conditions": {}}]"#);
        assert!(missing.rules.is_empty(), "a rule without a name is skipped");
        assert!(
            missing.warnings[0].contains("name"),
            "the warning names the missing field: {:?}",
            missing.warnings
        );
    }

    /// The counter map, as the glue holds it (sorted by name).
    fn counters(entries: &[(&str, i32)]) -> Vec<(String, i32)> {
        entries
            .iter()
            .map(|(name, value)| ((*name).to_owned(), *value))
            .collect()
    }

    fn spawn_in_numbers<'a>(mob: &'a str, active: &'a [(String, i32)]) -> Spawn<'a> {
        Spawn {
            areas: &[],
            dimension: "minecraft:overworld",
            mob,
            enemy: None,
            animal: None,
            baby: None,
            pos: [0.0, 64.0, 0.0],
            light: Some(Light { block: 0, sky: 0 }),
            seesky: None,
            cave: None,
            slime: None,
            structures: None,
            structure_tags: None,
            entity_tags: None,
            hands: None,
            armor: None,
            loaded_from_disk: false,
            phases: &[],
            numbers: active,
            weather: Weather::default(),
            difficulty: None,
            local_difficulty: None,
            day_time: None,
            randoms: &[],
            counts: Counts::default(),
            nearest_player: None,
            block_column: &[],
            shared_spawn: None,
        }
    }

    #[test]
    fn a_number_condition_matches_only_when_the_counter_passes_the_expression() {
        // Upstream's `number` object: a named counter and an expression.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "number": {"name": "wave", "expression": ">=2"}, "when": "onjoin", "result": "deny"}]"#,
        );
        let decide = |entries: &[(&str, i32)]| {
            let active = counters(entries);
            decide_join(
                std::slice::from_ref(&rule),
                spawn_in_numbers("minecraft:zombie", &active),
            )
        };

        assert_eq!(decide(&[("wave", 1)]), Decision::Allow, "below the bound");
        assert_eq!(
            decide(&[("wave", 2)]),
            Decision::Deny { rule: 0 },
            "at the bound"
        );
        assert_eq!(
            decide(&[("wave", 7)]),
            Decision::Deny { rule: 0 },
            "above the bound"
        );
    }

    #[test]
    fn an_unset_counter_reads_zero() {
        // Upstream's `getNumber` is `getOrDefault(name, 0)`.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "number": {"name": "absent", "expression": "eq(0)"}, "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(
            decide_join(
                std::slice::from_ref(&rule),
                spawn_in_numbers("minecraft:zombie", &[])
            ),
            Decision::Deny { rule: 0 }
        );
    }

    #[test]
    fn the_number_expression_grammar_is_upstreams() {
        // Every form of Tools.parseExpression, plus the comparison operators
        // this port adds as a documented extension (the brief's `>=2`).
        let cases = [
            ("greater(2)", 3, true),
            ("gt(2)", 2, false),
            ("greaterOrEqual(2)", 2, true),
            ("ge(2)", 1, false),
            ("smaller(2)", 1, true),
            ("lt(2)", 2, false),
            ("smallerOrEqual(2)", 2, true),
            ("le(2)", 3, false),
            ("equal(2)", 2, true),
            ("eq(2)", 3, false),
            ("notEqual(2)", 3, true),
            ("ne(2)", 2, false),
            ("range(2,4)", 2, true),
            ("range(2,4)", 5, false),
            ("outsideRange(2,4)", 5, true),
            ("outsideRange(2,4)", 3, false),
            ("repeat(3,1,2)", 4, true),
            ("repeat(3,1,2)", 3, false),
            // The comparison operators are this port's extension.
            (">=2", 2, true),
            (">=2", 1, false),
            (">2", 3, true),
            (">2", 2, false),
            ("<=2", 2, true),
            ("<=2", 3, false),
            ("<2", 1, true),
            ("<2", 2, false),
            ("==2", 2, true),
            ("==2", 1, false),
            ("!=2", 1, true),
            ("!=2", 2, false),
        ];

        for (text, value, want) in cases {
            assert_eq!(
                parse_expression(text).unwrap().matches(value),
                want,
                "{text} on {value}"
            );
        }
    }

    #[test]
    fn an_unknown_number_expression_is_refused() {
        assert!(parse_expression("bigger(2)").is_err());
        assert!(parse_expression("greater(two)").is_err());
        assert!(parse_expression("ge(").is_err());
        assert!(parse_expression("").is_err());
    }

    #[test]
    fn a_number_gates_a_loot_rule_too() {
        let rule = loot_one(
            r#"[{"mob": "minecraft:zombie", "number": {"name": "wave", "expression": "ge(2)"}, "remove": true}]"#,
        );
        let ops = |entries: &[(&str, i32)]| {
            let active = counters(entries);
            loot_ops(
                std::slice::from_ref(&rule),
                LootQuery {
                    mob: Some("minecraft:zombie"),
                    block: None,
                    dimension: "minecraft:overworld",
                    at: [0, 0, 0],
                    shared_spawn: None,
                    light: None,
                    day_time: None,
                    difficulty: None,
                    local_difficulty: None,
                    hands: None,
                    damage: None,
                    biome: None,
                    biome_tags: None,
                    structures: None,
                    structure_tags: None,
                    looting: 0,
                    phases: &[],
                    numbers: &active,
                },
                &mut no_draw,
            )
        };

        assert!(ops(&[("wave", 1)]).is_empty(), "the number is below the bound");
        assert_eq!(ops(&[("wave", 2)]), vec![LootOp::Clear]);
    }

    #[test]
    fn a_changenumber_action_updates_the_named_counter() {
        // Upstream's `RuleBase.addChangeNumberAction`: "<name>=<expr>",
        // applied by `NumberAction.perform` when the rule's actions run.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "when": "onjoin", "result": "allow", "changenumber": "wave=+1"}]"#,
        );
        let first = decide_join_acted(
            std::slice::from_ref(&rule),
            spawn_in_numbers("minecraft:zombie", &[]),
        );
        assert_eq!(first.decision, Decision::Allow);
        assert_eq!(first.numbers, counters(&[("wave", 1)]));
        // The next event starts from the map the last one left.
        let second = decide_join_acted(
            std::slice::from_ref(&rule),
            spawn_in_numbers("minecraft:zombie", &first.numbers),
        );
        assert_eq!(second.numbers, counters(&[("wave", 2)]));
    }

    #[test]
    fn the_space_spelling_of_a_change_is_accepted_too() {
        // The slice sketch writes "wave +1"; upstream's own form is "wave=+1".
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "when": "onjoin", "result": "allow", "changenumber": "wave +1"}]"#,
        );

        let acted = decide_join_acted(
            std::slice::from_ref(&rule),
            spawn_in_numbers("minecraft:zombie", &[]),
        );
        assert_eq!(acted.numbers, counters(&[("wave", 1)]));
    }

    #[test]
    fn a_deny_rule_runs_no_change() {
        // Upstream's DENY branch cancels without calling `rule.action`.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "when": "onjoin", "result": "deny", "changenumber": "wave=+1"}]"#,
        );

        let acted = decide_join_acted(
            std::slice::from_ref(&rule),
            spawn_in_numbers("minecraft:zombie", &[]),
        );
        assert_eq!(acted.decision, Decision::Deny { rule: 0 });
        assert!(acted.numbers.is_empty());
    }

    #[test]
    fn a_later_continue_rule_reads_the_changed_value() {
        // Upstream updates the world's map inside its loop, so the second rule
        // sees wave=2 after the first rule's +1 from 1.
        let loaded = load(
            r#"[
                {"mob": "minecraft:zombie", "when": "onjoin", "result": "allow", "continue": true, "changenumber": "wave=+1"},
                {"mob": "minecraft:zombie", "when": "onjoin", "result": "deny", "number": {"name": "wave", "expression": "ge(2)"}}
            ]"#,
        )
        .expect("the rule file parses");

        let acted = decide_join_acted(
            &loaded.rules,
            spawn_in_numbers("minecraft:zombie", &counters(&[("wave", 1)])),
        );
        assert_eq!(acted.decision, Decision::Deny { rule: 1 });
        assert_eq!(acted.numbers, counters(&[("wave", 2)]));
    }

    #[test]
    fn the_change_operator_grammar_is_upstreams() {
        // NumberAction.parseActions: [<operator><number>]+ with + - * / %,
        // and a leading digit meaning SET.
        let cases = [
            ("wave=+1", 0, 1),
            ("wave=-1", 5, 4),
            ("wave=*2", 3, 6),
            ("wave=/2", 5, 2),
            ("wave=%2", 5, 1),
            ("wave=60-1", 7, 59),
            ("wave=*30+2", 2, 62),
            ("wave +1", 0, 1),
        ];

        for (text, before, after) in cases {
            let action = parse_number_action(text).expect("the action parses");
            assert_eq!(action.apply(before), after, "{text} on {before}");
        }
    }

    #[test]
    fn an_invalid_change_expression_is_refused() {
        // Upstream errors and drops the action; the port refuses the rule.
        assert!(parse_number_action("wave=+").is_err());
        assert!(parse_number_action("wave=x2").is_err());
        assert!(parse_number_action("wave").is_err());
        assert!(parse_number_action("=+1").is_err());
    }

    #[test]
    fn a_change_dividing_by_zero_keeps_the_value() {
        // Upstream throws on Java integer division by zero; the port keeps
        // the value instead of crashing the server.
        let action = parse_number_action("wave=/0").expect("the action parses");

        assert_eq!(action.apply(7), 7);
    }

    #[test]
    fn a_setphase_action_adds_the_named_phase_keeping_the_set_sorted() {
        // Upstream's `RuleBase.addSetPhaseAction`: DataStorage.setPhase(name,
        // true) when the rule's actions run.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "when": "onjoin", "result": "allow", "setphase": "hard"}]"#,
        );
        let acted = decide_join_acted(
            std::slice::from_ref(&rule),
            spawn_in_phases("minecraft:zombie", &[]),
        );
        assert_eq!(acted.decision, Decision::Allow);
        assert_eq!(acted.phases, phases(&["hard"]));
        // The set stays sorted: a new name is inserted at its place.
        let active = phases(&["zeta"]);
        let sorted = decide_join_acted(
            std::slice::from_ref(&rule),
            spawn_in_phases("minecraft:zombie", &active),
        );
        assert_eq!(sorted.phases, phases(&["hard", "zeta"]));
    }

    #[test]
    fn a_clearphase_action_removes_the_named_phase() {
        // Upstream's `RuleBase.addClearPhaseAction`: setPhase(name, false).
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "when": "onjoin", "result": "allow", "clearphase": "hard"}]"#,
        );
        let active = phases(&["hard", "soft"]);
        let acted = decide_join_acted(
            std::slice::from_ref(&rule),
            spawn_in_phases("minecraft:zombie", &active),
        );
        assert_eq!(acted.phases, phases(&["soft"]));
    }

    #[test]
    fn a_togglephase_action_flips_the_named_phase() {
        // Upstream's `RuleBase.addTogglePhaseAction`: DataStorage.togglePhase.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "when": "onjoin", "result": "allow", "togglephase": "hard"}]"#,
        );
        let off = decide_join_acted(
            std::slice::from_ref(&rule),
            spawn_in_phases("minecraft:zombie", &[]),
        );
        assert_eq!(off.phases, phases(&["hard"]), "absent becomes present");
        let active = phases(&["hard", "soft"]);
        let on = decide_join_acted(
            std::slice::from_ref(&rule),
            spawn_in_phases("minecraft:zombie", &active),
        );
        assert_eq!(on.phases, phases(&["soft"]), "present becomes absent");
    }

    #[test]
    fn a_phase_action_gates_a_later_rule_in_the_same_walk() {
        // Upstream writes the world's set inside its loop, so the deny rule
        // that follows a `continue` setphase reads the changed set.
        let loaded = load(
            r#"[
                {"mob": "minecraft:zombie", "when": "onjoin", "result": "allow", "continue": true, "setphase": "hard"},
                {"mob": "minecraft:zombie", "phase": "hard", "when": "onjoin", "result": "deny"}
            ]"#,
        )
        .expect("the rule file parses");
        let acted = decide_join_acted(&loaded.rules, spawn_in_phases("minecraft:zombie", &[]));
        assert_eq!(acted.decision, Decision::Deny { rule: 1 });
        assert_eq!(acted.phases, phases(&["hard"]));
    }

    #[test]
    fn a_deny_rule_runs_no_phase_action() {
        // Upstream's DENY branch cancels without calling `rule.action`.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "when": "onjoin", "result": "deny", "setphase": "hard"}]"#,
        );
        let acted = decide_join_acted(
            std::slice::from_ref(&rule),
            spawn_in_phases("minecraft:zombie", &[]),
        );
        assert_eq!(acted.decision, Decision::Deny { rule: 0 });
        assert!(acted.phases.is_empty());
    }

    #[test]
    fn a_phase_action_at_despawn_or_finalize_makes_the_rule_inert() {
        // The port runs actions at the join and position moments only; a rule
        // that would need one elsewhere never matches instead of half-applying.
        let despawn = load_one(
            r#"[{"mob": "minecraft:zombie", "when": "despawn", "result": "deny", "setphase": "hard"}]"#,
        );
        assert!(
            despawn
                .unsupported
                .iter()
                .any(|key| key == "phase action at this moment"),
            "unsupported: {:?}",
            despawn.unsupported
        );
        let finalize = load_one(
            r#"[{"mob": "minecraft:zombie", "when": "finalize", "result": "allow", "togglephase": "hard"}]"#,
        );
        assert!(
            finalize
                .unsupported
                .iter()
                .any(|key| key == "phase action at this moment"),
            "unsupported: {:?}",
            finalize.unsupported
        );
    }

    /// The weather a `weather` condition reads, as the glue supplies it.
    fn weather(raining: Option<bool>, thundering: Option<bool>) -> Weather {
        Weather {
            raining,
            thundering,
        }
    }

    fn spawn_in_weather<'a>(mob: &'a str, weather: Weather) -> Spawn<'a> {
        Spawn {
            areas: &[],
            dimension: "minecraft:overworld",
            mob,
            enemy: None,
            animal: None,
            baby: None,
            pos: [0.0, 64.0, 0.0],
            light: Some(Light { block: 0, sky: 0 }),
            seesky: None,
            cave: None,
            slime: None,
            structures: None,
            structure_tags: None,
            entity_tags: None,
            hands: None,
            armor: None,
            loaded_from_disk: false,
            phases: &[],
            numbers: &[],
            weather,
            difficulty: None,
            local_difficulty: None,
            day_time: None,
            randoms: &[],
            counts: Counts::default(),
            nearest_player: None,
            block_column: &[],
            shared_spawn: None,
        }
    }

    #[test]
    fn a_weather_condition_matches_rain_and_thunder_by_prefix() {
        // Upstream's addWeatherCheck (GenericRuleEvaluator.java:543-563):
        // `rain…` asks Level.isRaining, `thunder…` asks Level.isThundering,
        // both by case-insensitive prefix.
        let rain = load_one(
            r#"[{"mob": "minecraft:zombie", "weather": "rain", "when": "onjoin", "result": "deny"}]"#,
        );
        let decide = |query: Weather| {
            decide_join(
                std::slice::from_ref(&rain),
                spawn_in_weather("minecraft:zombie", query),
            )
        };

        assert_eq!(
            decide(weather(Some(true), Some(false))),
            Decision::Deny { rule: 0 },
            "raining matches a rain rule"
        );
        assert_eq!(
            decide(weather(Some(false), Some(true))),
            Decision::Allow,
            "thundering only does not"
        );
        assert_eq!(
            decide(weather(Some(false), Some(false))),
            Decision::Allow,
            "a clear sky matches neither"
        );
        // The prefix read is case-insensitive, as upstream's toLowerCase is.
        for text in ["Rain", "raining"] {
            let rule = load_one(&format!(
                r#"[{{"mob": "minecraft:zombie", "weather": "{text}", "when": "onjoin", "result": "deny"}}]"#
            ));
            assert_eq!(
                decide_join(
                    std::slice::from_ref(&rule),
                    spawn_in_weather("minecraft:zombie", weather(Some(true), None))
                ),
                Decision::Deny { rule: 0 },
                "weather {text} asks for rain"
            );
        }
        // The thunder branch reads its own flag.
        let thunder = load_one(
            r#"[{"mob": "minecraft:zombie", "weather": "thunder", "when": "onjoin", "result": "deny"}]"#,
        );
        assert_eq!(
            decide_join(
                std::slice::from_ref(&thunder),
                spawn_in_weather("minecraft:zombie", weather(Some(false), Some(true)))
            ),
            Decision::Deny { rule: 0 }
        );
        assert_eq!(
            decide_join(
                std::slice::from_ref(&thunder),
                spawn_in_weather("minecraft:zombie", weather(Some(true), Some(false)))
            ),
            Decision::Allow
        );
    }

    #[test]
    fn an_unknown_weather_word_makes_the_rule_inert() {
        // Upstream reports an unknown weather and drops the check, so the rule
        // then matches everything; the port keeps its conservative policy:
        // the rule is inert and reported.
        let loaded = load(
            r#"[{"mob": "minecraft:zombie", "weather": "snow", "when": "onjoin", "result": "deny"}]"#,
        )
        .expect("the file parses");

        assert_eq!(loaded.rules[0].unsupported, vec!["weather=snow".to_owned()]);
        assert_eq!(
            decide_join(
                &loaded.rules,
                spawn_in_weather("minecraft:zombie", weather(Some(true), Some(true)))
            ),
            Decision::Allow,
            "an inert rule never matches, whatever the weather"
        );
    }

    #[test]
    fn an_unread_weather_never_matches() {
        // A level that cannot answer leaves the read unknown; upstream's
        // non-Level world fails the check, so the port fails it too.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "weather": "rain", "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(
            decide_join(
                std::slice::from_ref(&rule),
                spawn_in_weather("minecraft:zombie", Weather::default())
            ),
            Decision::Allow
        );
    }

    #[test]
    fn a_weather_condition_gates_a_phase_rule() {
        // The same key in a phases.json condition object: PhaseRule.parse uses
        // the shared attribute factory, so it reads the same weather.
        let loaded = phase_rules(r#"[{"name": "wet", "conditions": {"weather": "rain"}}]"#);
        let at = |query: Weather| {
            phases_after(
                &loaded.rules,
                phases(&[]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: query,
                    difficulty: None,
                },
            )
        };

        assert_eq!(
            at(weather(Some(true), Some(false))),
            phases(&["wet"]),
            "raining adds the phase"
        );
        assert_eq!(
            at(weather(Some(false), Some(true))),
            phases(&[]),
            "not raining removes it"
        );
        // An unknown condition word skips the rule entirely: neither adds nor removes.
        let unknown = phase_rules(r#"[{"name": "wet", "conditions": {"weather": "snow"}}]"#);
        assert_eq!(
            phases_after(
                &unknown.rules,
                phases(&["wet"]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: weather(Some(true), Some(false)),
                    difficulty: None,
                },
            ),
            phases(&["wet"]),
            "a skipped rule leaves the phase alone"
        );
    }

    /// The level's difficulty a `difficulty` condition reads, as the glue
    /// supplies it (`Host::level_difficulty` parsed).
    fn difficulty(text: &str) -> Option<Difficulty> {
        Difficulty::parse(text)
    }

    fn spawn_in_difficulty<'a>(mob: &'a str, read: Option<Difficulty>) -> Spawn<'a> {
        Spawn {
            areas: &[],
            dimension: "minecraft:overworld",
            mob,
            enemy: None,
            animal: None,
            baby: None,
            pos: [0.0, 64.0, 0.0],
            light: Some(Light { block: 0, sky: 0 }),
            seesky: None,
            cave: None,
            slime: None,
            structures: None,
            structure_tags: None,
            entity_tags: None,
            hands: None,
            armor: None,
            loaded_from_disk: false,
            phases: &[],
            numbers: &[],
            weather: Weather::default(),
            difficulty: read,
            local_difficulty: None,
            day_time: None,
            randoms: &[],
            counts: Counts::default(),
            nearest_player: None,
            block_column: &[],
            shared_spawn: None,
        }
    }

    #[test]
    fn a_difficulty_condition_matches_the_exact_level_difficulty() {
        // Upstream's addDifficultyCheck (GenericRuleEvaluator.java:532-541):
        // the lowercased text goes through Difficulty.byName, then
        // `world.getDifficulty() == diff`.
        let hard = load_one(
            r#"[{"mob": "minecraft:zombie", "difficulty": "hard", "when": "onjoin", "result": "deny"}]"#,
        );
        let decide = |read: Option<Difficulty>| {
            decide_join(
                std::slice::from_ref(&hard),
                spawn_in_difficulty("minecraft:zombie", read),
            )
        };

        assert_eq!(
            decide(difficulty("hard")),
            Decision::Deny { rule: 0 },
            "hard matches hard"
        );
        assert_eq!(
            decide(difficulty("normal")),
            Decision::Allow,
            "normal does not match hard"
        );
        assert_eq!(decide(difficulty("peaceful")), Decision::Allow);
        assert_eq!(
            decide(None),
            Decision::Allow,
            "an unread difficulty never matches"
        );
        // The read is case-insensitive, as upstream's toLowerCase is.
        for text in ["Hard", "HARD"] {
            let rule = load_one(&format!(
                r#"[{{"mob": "minecraft:zombie", "difficulty": "{text}", "when": "onjoin", "result": "deny"}}]"#
            ));
            assert_eq!(
                decide_join(
                    std::slice::from_ref(&rule),
                    spawn_in_difficulty("minecraft:zombie", difficulty("hard"))
                ),
                Decision::Deny { rule: 0 },
                "difficulty {text} asks for hard"
            );
        }
    }

    #[test]
    fn an_unknown_difficulty_word_makes_the_rule_inert() {
        // Upstream reports an unknown difficulty and drops the check, so the
        // rule then matches everything; the port keeps its conservative
        // policy: the rule is inert and reported.
        let loaded = load(
            r#"[{"mob": "minecraft:zombie", "difficulty": "impossible", "when": "onjoin", "result": "deny"}]"#,
        )
        .expect("the file parses");

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["difficulty=impossible".to_owned()]
        );
        assert_eq!(
            decide_join(
                &loaded.rules,
                spawn_in_difficulty("minecraft:zombie", difficulty("hard"))
            ),
            Decision::Allow,
            "an inert rule never matches, whatever the difficulty"
        );
    }

    #[test]
    fn a_difficulty_condition_gates_a_phase_rule() {
        // The same key in a phases.json condition object: PhaseRule.parse uses
        // the shared attribute factory, so it reads the same difficulty.
        let loaded = phase_rules(r#"[{"name": "brutal", "conditions": {"difficulty": "hard"}}]"#);
        let at = |read: Option<Difficulty>| {
            phases_after(
                &loaded.rules,
                phases(&[]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: read,
                },
            )
        };

        assert_eq!(
            at(difficulty("hard")),
            phases(&["brutal"]),
            "hard adds the phase"
        );
        assert_eq!(
            at(difficulty("normal")),
            phases(&[]),
            "normal removes it"
        );
        // An unknown condition word skips the rule entirely.
        let unknown = phase_rules(r#"[{"name": "brutal", "conditions": {"difficulty": "impossible"}}]"#);
        assert_eq!(
            phases_after(
                &unknown.rules,
                phases(&["brutal"]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: difficulty("hard"),
                },
            ),
            phases(&["brutal"]),
            "a skipped rule leaves the phase alone"
        );
    }

    fn spawn_in_local_difficulty<'a>(mob: &'a str, read: Option<f32>) -> Spawn<'a> {
        Spawn {
            areas: &[],
            dimension: "minecraft:overworld",
            mob,
            enemy: None,
            animal: None,
            baby: None,
            pos: [0.0, 64.0, 0.0],
            light: Some(Light { block: 0, sky: 0 }),
            seesky: None,
            cave: None,
            slime: None,
            structures: None,
            structure_tags: None,
            entity_tags: None,
            hands: None,
            armor: None,
            loaded_from_disk: false,
            phases: &[],
            numbers: &[],
            weather: Weather::default(),
            difficulty: None,
            local_difficulty: read,
            day_time: None,
            randoms: &[],
            counts: Counts::default(),
            nearest_player: None,
            block_column: &[],
            shared_spawn: None,
        }
    }

    #[test]
    fn a_min_difficulty_bound_matches_at_or_above_it() {
        // Upstream's addMinAdditionalDifficultyCheck
        // (GenericRuleEvaluator.java:912-914): the local effective
        // difficulty at the rule's position must be >= the float bound.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "mindifficulty": 2.0, "when": "onjoin", "result": "deny"}]"#,
        );
        let decide = |read: Option<f32>| {
            decide_join(
                std::slice::from_ref(&rule),
                spawn_in_local_difficulty("minecraft:zombie", read),
            )
        };

        assert_eq!(
            decide(Some(2.25)),
            Decision::Deny { rule: 0 },
            "above the bound"
        );
        assert_eq!(
            decide(Some(2.0)),
            Decision::Deny { rule: 0 },
            "the bound itself is inclusive"
        );
        assert_eq!(decide(Some(1.99)), Decision::Allow, "below the bound");
        assert_eq!(
            decide(None),
            Decision::Allow,
            "an unread difficulty never matches"
        );
        // A malformed rule is skipped with a warning, as every other
        // condition's parse error is (the port's policy, not a load error).
        let loaded = load(r#"[{"mindifficulty": "high"}]"#).expect("the file parses");
        assert!(loaded.rules.is_empty(), "{:?}", loaded.rules);
        assert!(
            loaded.warnings[0].contains("mindifficulty"),
            "{:?}",
            loaded.warnings
        );
    }

    #[test]
    fn a_max_difficulty_bound_matches_at_or_below_it() {
        // Upstream's addMaxAdditionalDifficultyCheck
        // (GenericRuleEvaluator.java:916-918): <= the float bound.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "maxdifficulty": 2.0, "when": "onjoin", "result": "deny"}]"#,
        );
        let decide = |read: Option<f32>| {
            decide_join(
                std::slice::from_ref(&rule),
                spawn_in_local_difficulty("minecraft:zombie", read),
            )
        };

        assert_eq!(
            decide(Some(1.5)),
            Decision::Deny { rule: 0 },
            "below the bound"
        );
        assert_eq!(
            decide(Some(2.0)),
            Decision::Deny { rule: 0 },
            "the bound itself is inclusive"
        );
        assert_eq!(decide(Some(2.01)), Decision::Allow, "above the bound");
        assert_eq!(
            decide(None),
            Decision::Allow,
            "an unread difficulty never matches"
        );
    }

    #[test]
    fn both_difficulty_bounds_bracket_a_range() {
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "mindifficulty": 1.0, "maxdifficulty": 2.0, "when": "onjoin", "result": "deny"}]"#,
        );
        let decide = |read: Option<f32>| {
            decide_join(
                std::slice::from_ref(&rule),
                spawn_in_local_difficulty("minecraft:zombie", read),
            )
        };

        assert_eq!(decide(Some(0.5)), Decision::Allow, "below the range");
        assert_eq!(
            decide(Some(1.5)),
            Decision::Deny { rule: 0 },
            "inside the range"
        );
        assert_eq!(decide(Some(2.5)), Decision::Allow, "above the range");
    }

    #[test]
    fn a_phase_rule_does_not_read_the_local_difficulty_bounds() {
        // Upstream's PhaseRule factory registers neither key and its event
        // query has no position (PhaseRule.java:70-88, :24-29), so a
        // phases.json entry naming one is skipped with a warning - the port's
        // conservative policy for unreadable conditions.
        let loaded = phase_rules(
            r#"[{"name": "brutal", "conditions": {"mindifficulty": 1.0, "maxdifficulty": 2.0}}]"#,
        );

        let unsupported = &loaded.rules[0].unsupported;

        assert_eq!(unsupported.len(), 2);
        assert_eq!(unsupported[0], "conditions.mindifficulty");
        assert_eq!(unsupported[1], "conditions.maxdifficulty");
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&["brutal"]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&["brutal"]),
            "a skipped rule leaves the phase alone"
        );
    }

    /// A spawn with the nearest player's block position, as the glue supplies
    /// it (`mindist`/`maxdist` read it).
    fn spawn_near_player<'a>(pos: [f64; 3], player: Option<[i32; 3]>) -> Spawn<'a> {
        Spawn {
            nearest_player: player,
            block_column: &[],
            ..spawn("minecraft:overworld", "minecraft:zombie", pos, false)
        }
    }

    #[test]
    fn a_min_distance_bound_matches_at_or_beyond_it() {
        // Upstream's addMinDistCheck (GenericRuleEvaluator.java:800-812):
        // `sqdist >= v*v`, and no player passes the check.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "mindist": 3, "when": "onjoin", "result": "deny"}]"#,
        );
        let decide = |pos: [f64; 3], player: Option<[i32; 3]>| {
            decide_join(std::slice::from_ref(&rule), spawn_near_player(pos, player))
        };

        assert_eq!(
            decide([2.0, 64.0, 0.0], Some([0, 64, 0])),
            Decision::Allow,
            "2 blocks is inside the minimum"
        );
        assert_eq!(
            decide([3.0, 64.0, 0.0], Some([0, 64, 0])),
            Decision::Deny { rule: 0 },
            "the bound itself is inclusive (9 >= 9)"
        );
        assert_eq!(
            decide([10.0, 64.0, 0.0], Some([0, 64, 0])),
            Decision::Deny { rule: 0 },
            "10 blocks is beyond the minimum"
        );
        assert_eq!(
            decide([2.0, 64.0, 0.0], None),
            Decision::Deny { rule: 0 },
            "no player passes the minimum"
        );
    }

    #[test]
    fn a_max_distance_bound_matches_at_or_within_it() {
        // Upstream's addMaxDistCheck (GenericRuleEvaluator.java:813-825):
        // `sqdist <= v*v`, and no player fails the check.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "maxdist": 3, "when": "onjoin", "result": "deny"}]"#,
        );
        let decide = |pos: [f64; 3], player: Option<[i32; 3]>| {
            decide_join(std::slice::from_ref(&rule), spawn_near_player(pos, player))
        };

        assert_eq!(
            decide([2.0, 64.0, 0.0], Some([0, 64, 0])),
            Decision::Deny { rule: 0 },
            "2 blocks is inside the maximum"
        );
        assert_eq!(
            decide([3.0, 64.0, 0.0], Some([0, 64, 0])),
            Decision::Deny { rule: 0 },
            "the bound itself is inclusive (9 <= 9)"
        );
        assert_eq!(
            decide([4.0, 64.0, 0.0], Some([0, 64, 0])),
            Decision::Allow,
            "4 blocks is beyond the maximum"
        );
        assert_eq!(
            decide([2.0, 64.0, 0.0], None),
            Decision::Allow,
            "no player fails the maximum"
        );
    }

    #[test]
    fn a_distance_rule_brackets_a_range() {
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "mindist": 3, "maxdist": 5, "when": "onjoin", "result": "deny"}]"#,
        );
        let decide = |pos: [f64; 3]| {
            decide_join(
                std::slice::from_ref(&rule),
                spawn_near_player(pos, Some([0, 64, 0])),
            )
        };

        assert_eq!(decide([2.0, 64.0, 0.0]), Decision::Allow, "below the range");
        assert_eq!(
            decide([4.0, 64.0, 0.0]),
            Decision::Deny { rule: 0 },
            "inside the range"
        );
        assert_eq!(decide([6.0, 64.0, 0.0]), Decision::Allow, "above the range");
    }

    #[test]
    fn distance_bounds_compare_block_positions() {
        // Upstream compares `pos.distSqr(player.blockPosition())`, both
        // BlockPos: the spawn position is truncated to its block first (the
        // same `(int)` cast the height and light checks use), so 2.9 blocks
        // reads as 2 and 4, not 8.41.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "maxdist": 2, "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(
            decide_join(
                std::slice::from_ref(&rule),
                spawn_near_player([2.9, 64.0, 0.0], Some([0, 64, 0]))
            ),
            Decision::Deny { rule: 0 },
            "the block position 2 is within the bound"
        );
        assert_eq!(
            decide_join(
                std::slice::from_ref(&rule),
                spawn_near_player([3.0, 64.0, 0.0], Some([0, 64, 0]))
            ),
            Decision::Allow,
            "the block position 3 is outside the bound"
        );
    }

    /// A spawn with the shared world spawn's block position, as the glue
    /// supplies it (`minspawndist`/`maxspawndist` read it).
    fn spawn_near_shared<'a>(pos: [f64; 3], shared: Option<[i32; 3]>) -> Spawn<'a> {
        Spawn {
            shared_spawn: shared,
            block_column: &[],
            ..spawn("minecraft:overworld", "minecraft:zombie", pos, false)
        }
    }

    #[test]
    fn the_shared_spawn_distance_keys_parse_into_their_fields() {
        // RuleKeys.MINSPAWNDIST/MAXSPAWNDIST are Key<Float> (RuleKeys.java:36-37)
        // and SpawnRule registers both (SpawnRule.java:268-269): with the
        // shared spawn readable at this pin the rule is no longer inert.
        let rule = load_one(
            r#"[{"minspawndist": 5, "maxspawndist": 50, "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(rule.min_spawn_dist, Some(5.0));
        assert_eq!(rule.max_spawn_dist, Some(50.0));
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
    }

    #[test]
    fn a_min_spawn_distance_bound_matches_at_or_beyond_it() {
        // Upstream's addMinSpawnDistCheck (GenericRuleEvaluator.java:852-860):
        // `sqdist >= v*v` against `level.getSharedSpawnPos()`.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "minspawndist": 3, "when": "onjoin", "result": "deny"}]"#,
        );
        let decide = |pos: [f64; 3], shared: Option<[i32; 3]>| {
            decide_join(std::slice::from_ref(&rule), spawn_near_shared(pos, shared))
        };

        assert_eq!(
            decide([2.0, 64.0, 0.0], Some([0, 64, 0])),
            Decision::Allow,
            "2 blocks is inside the minimum"
        );
        assert_eq!(
            decide([3.0, 64.0, 0.0], Some([0, 64, 0])),
            Decision::Deny { rule: 0 },
            "the bound itself is inclusive (9 >= 9)"
        );
        assert_eq!(
            decide([10.0, 64.0, 0.0], Some([0, 64, 0])),
            Decision::Deny { rule: 0 },
            "10 blocks is beyond the minimum"
        );
        assert_eq!(
            decide([2.0, 64.0, 0.0], None),
            Decision::Allow,
            "an unread shared spawn never matches"
        );
    }

    #[test]
    fn a_max_spawn_distance_bound_matches_at_or_within_it() {
        // Upstream's addMaxSpawnDistCheck (GenericRuleEvaluator.java:862-870):
        // `sqdist <= v*v` against `level.getSharedSpawnPos()`.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "maxspawndist": 3, "when": "onjoin", "result": "deny"}]"#,
        );
        let decide = |pos: [f64; 3], shared: Option<[i32; 3]>| {
            decide_join(std::slice::from_ref(&rule), spawn_near_shared(pos, shared))
        };

        assert_eq!(
            decide([2.0, 64.0, 0.0], Some([0, 64, 0])),
            Decision::Deny { rule: 0 },
            "2 blocks is inside the maximum"
        );
        assert_eq!(
            decide([3.0, 64.0, 0.0], Some([0, 64, 0])),
            Decision::Deny { rule: 0 },
            "the bound itself is inclusive (9 <= 9)"
        );
        assert_eq!(
            decide([4.0, 64.0, 0.0], Some([0, 64, 0])),
            Decision::Allow,
            "4 blocks is beyond the maximum"
        );
        assert_eq!(
            decide([2.0, 64.0, 0.0], None),
            Decision::Allow,
            "an unread shared spawn never matches"
        );
    }

    #[test]
    fn both_spawn_distance_bounds_bracket_a_range() {
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "minspawndist": 3, "maxspawndist": 5, "when": "onjoin", "result": "deny"}]"#,
        );
        let decide = |pos: [f64; 3]| {
            decide_join(
                std::slice::from_ref(&rule),
                spawn_near_shared(pos, Some([0, 64, 0])),
            )
        };

        assert_eq!(decide([2.0, 64.0, 0.0]), Decision::Allow, "below the range");
        assert_eq!(
            decide([4.0, 64.0, 0.0]),
            Decision::Deny { rule: 0 },
            "inside the range"
        );
        assert_eq!(decide([6.0, 64.0, 0.0]), Decision::Allow, "above the range");
    }

    #[test]
    fn spawn_distance_bounds_compare_block_positions() {
        // Upstream compares `pos.distSqr(sharedSpawnPos)`, both BlockPos: the
        // spawn position is truncated to its block first (the same `(int)`
        // cast the player distance uses), so 2.9 blocks reads as 2 and 4.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "maxspawndist": 2, "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(
            decide_join(
                std::slice::from_ref(&rule),
                spawn_near_shared([2.9, 64.0, 0.0], Some([0, 64, 0]))
            ),
            Decision::Deny { rule: 0 },
            "the block position 2 is within the bound"
        );
        assert_eq!(
            decide_join(
                std::slice::from_ref(&rule),
                spawn_near_shared([3.0, 64.0, 0.0], Some([0, 64, 0]))
            ),
            Decision::Allow,
            "the block position 3 is outside the bound"
        );
    }

    #[test]
    fn spawn_distance_reads_the_shared_spawn_not_the_nearest_player() {
        // The differential: the nearest player is 100 blocks east while the
        // shared spawn is 2 blocks away. The maximum must deny (4 <= 9) even
        // though the player is far, and the minimum must allow (4 < 9) even
        // though the player is near - a check reading the player would flip
        // both.
        let max = load_one(
            r#"[{"mob": "minecraft:zombie", "maxspawndist": 3, "when": "onjoin", "result": "deny"}]"#,
        );
        let min = load_one(
            r#"[{"mob": "minecraft:zombie", "minspawndist": 3, "when": "onjoin", "result": "deny"}]"#,
        );
        let near = || Spawn {
            nearest_player: Some([100, 64, 0]),
            shared_spawn: Some([0, 64, 0]),
            ..spawn("minecraft:overworld", "minecraft:zombie", [2.0, 64.0, 0.0], false)
        };

        assert_eq!(
            decide_join(std::slice::from_ref(&max), near()),
            Decision::Deny { rule: 0 },
            "the maximum reads the shared spawn, not the player"
        );
        assert_eq!(
            decide_join(std::slice::from_ref(&min), near()),
            Decision::Allow,
            "the minimum reads the shared spawn, not the player"
        );
    }

    #[test]
    fn a_phases_json_spawn_distance_condition_is_skipped() {
        // Upstream's PhaseRule factory registers neither MINDIST nor MAXDIST
        // (PhaseRule.java:70-88) - nor the spawn pair - so the entry is
        // skipped with a warning and the set is left alone, the port's policy
        // for unreadable conditions.
        let loaded = phase_rules(
            r#"[{"name": "spdist", "conditions": {"minspawndist": 3, "maxspawndist": 50}}]"#,
        );

        let unsupported = &loaded.rules[0].unsupported;
        assert_eq!(unsupported[0], "conditions.minspawndist");
        assert_eq!(unsupported[1], "conditions.maxspawndist");
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&["spdist"]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&["spdist"]),
            "a skipped rule leaves the phase alone"
        );
    }

    #[test]
    fn a_phases_json_distance_condition_is_skipped() {
        // Upstream's PhaseRule factory registers neither MINDIST nor MAXDIST
        // (PhaseRule.java:70-88), so the entry is skipped with a warning and
        // the set is left alone - the port's policy for unreadable conditions.
        let loaded =
            phase_rules(r#"[{"name": "far", "conditions": {"mindist": 3, "maxdist": 50}}]"#);

        let unsupported = &loaded.rules[0].unsupported;
        assert_eq!(unsupported[0], "conditions.mindist");
        assert_eq!(unsupported[1], "conditions.maxdist");
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&["far"]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&["far"]),
            "a skipped rule leaves the phase alone"
        );
    }

    #[test]
    fn a_phases_json_light_condition_is_skipped() {
        // Upstream's PhaseRule factory registers no light key either, so the
        // entry is skipped with a warning and the set is left alone.
        let loaded = phase_rules(
            r#"[{"name": "lootlight", "conditions": {"minlight": 5, "maxlight_sky": 3}}]"#,
        );

        let unsupported = &loaded.rules[0].unsupported;
        assert_eq!(unsupported[0], "conditions.minlight");
        assert_eq!(unsupported[1], "conditions.maxlight_sky");
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&["lootlight"]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&["lootlight"]),
            "a skipped rule leaves the phase alone"
        );
    }

    /// A spawn whose position can (or cannot) see the sky, as the glue
    /// supplies it (`seesky` reads it).
    fn spawn_under_sky<'a>(read: Option<bool>) -> Spawn<'a> {
        Spawn {
            seesky: read,
            cave: None,
            ..spawn("minecraft:the_end", "minecraft:zombie", [0.0, 64.0, 0.0], false)
        }
    }

    /// A spawn whose position is (or is not) a cave, as the glue supplies it
    /// (`cave` reads it).
    fn spawn_in_cave<'a>(read: Option<bool>) -> Spawn<'a> {
        Spawn {
            cave: read,
            ..spawn("minecraft:the_end", "minecraft:zombie", [0.0, 64.0, 0.0], false)
        }
    }

    #[test]
    fn a_seesky_condition_matches_the_read_direction() {
        // Upstream's addSeeSkyCheck (GenericRuleEvaluator.java:486-505)
        // compares Level.canSeeSkyFromBelowWater(pos) with the rule's
        // boolean; an invalid chunk fails the check whichever way it asks.
        let open = load_one(
            r#"[{"mob": "minecraft:zombie", "seesky": true, "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(open.seesky, Some(true));
        let decide = |rule: &Rule, read: Option<bool>| {
            decide_join(std::slice::from_ref(rule), spawn_under_sky(read))
        };

        assert_eq!(
            decide(&open, Some(true)),
            Decision::Deny { rule: 0 },
            "open sky matches"
        );
        assert_eq!(decide(&open, Some(false)), Decision::Allow, "a roof does not");
        assert_eq!(
            decide(&open, None),
            Decision::Allow,
            "an unread position never matches"
        );

        let roofed = load_one(r#"[{"seesky": false, "when": "onjoin", "result": "deny"}]"#);

        assert_eq!(
            decide(&roofed, Some(false)),
            Decision::Deny { rule: 0 },
            "a roof matches the inverse"
        );
        assert_eq!(decide(&roofed, Some(true)), Decision::Allow);
        assert_eq!(
            decide(&roofed, None),
            Decision::Allow,
            "an unread position never matches the inverse either"
        );
    }

    #[test]
    fn a_non_boolean_seesky_skips_the_rule_with_a_warning() {
        // `seesky` is a boolean key (`RuleKeys.SEESKY`); any other JSON type
        // is malformed, and the port's policy is to skip the rule with a
        // warning rather than guess a truthiness.
        for text in [r#"[{"seesky": "true"}]"#, r#"[{"seesky": 1}]"#] {
            let loaded = load(text).expect("the file parses");

            assert!(loaded.rules.is_empty(), "{text}: {:?}", loaded.rules);
            assert!(
                loaded.warnings[0].contains("seesky"),
                "{text}: {:?}",
                loaded.warnings
            );
        }
    }

    #[test]
    fn a_phases_json_seesky_rule_is_skipped() {
        // Upstream's PhaseRule factory registers no SEESKY key
        // (PhaseRule.java:70-88), so a phases.json entry naming it is
        // recorded unsupported and the rule is skipped - the port's policy
        // for unreadable conditions, which leaves the phase set alone.
        let loaded = phase_rules(r#"[{"name": "skylt", "conditions": {"seesky": true}}]"#);

        assert_eq!(loaded.rules[0].unsupported, vec!["conditions.seesky".to_owned()]);
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&[]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&[]),
            "a skipped rule adds no phase"
        );
    }

    #[test]
    fn a_cave_condition_matches_the_scan() {
        // Upstream's addCaveCheck (GenericRuleEvaluator.java:452-459)
        // compares checkCave(world, pos) with the rule's boolean; an invalid
        // chunk fails the check whichever way it asks.
        let cave = load_one(
            r#"[{"mob": "minecraft:zombie", "cave": true, "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(cave.cave, Some(true));
        let decide = |rule: &Rule, read: Option<bool>| {
            decide_join(std::slice::from_ref(rule), spawn_in_cave(read))
        };

        assert_eq!(
            decide(&cave, Some(true)),
            Decision::Deny { rule: 0 },
            "a cave matches"
        );
        assert_eq!(
            decide(&cave, Some(false)),
            Decision::Allow,
            "open ground does not"
        );
        assert_eq!(
            decide(&cave, None),
            Decision::Allow,
            "an unread position never matches"
        );

        let surface = load_one(r#"[{"cave": false, "when": "onjoin", "result": "deny"}]"#);

        assert_eq!(
            decide(&surface, Some(false)),
            Decision::Deny { rule: 0 },
            "the inverse matches open ground"
        );
        assert_eq!(decide(&surface, Some(true)), Decision::Allow);
        assert_eq!(
            decide(&surface, None),
            Decision::Allow,
            "an unread position never matches the inverse either"
        );
    }

    #[test]
    fn check_cave_scans_six_rays() {
        // Upstream's checkCave (GenericRuleEvaluator.java:461-484): an
        // open-sky position is never a cave; otherwise each of the six
        // directions scans up to 50 blocks through air, water or lava and
        // counts one hit when it reaches a cave-tag block before anything
        // else; six hits make a cave (the comment says six of eight, the
        // loop is six directions and requires all six - the code wins).
        let wall = |p: [i32; 3]| {
            let distance = p[0].abs() + p[1].abs() + p[2].abs();
            if distance == 2 {
                CaveStep::Cave
            } else {
                CaveStep::Passable
            }
        };
        assert!(
            check_cave([0, 0, 0], false, wall),
            "a wall two blocks out on all six rays is a cave"
        );
        assert!(
            !check_cave([0, 0, 0], true, wall),
            "open sky is never a cave, however close the walls"
        );
        let five = |p: [i32; 3]| {
            if p == [0, 0, 2] {
                CaveStep::Blocked
            } else {
                wall(p)
            }
        };
        assert!(
            !check_cave([0, 0, 0], false, five),
            "five hits are not six: one blocked ray is not a cave"
        );
        let deep = |p: [i32; 3]| {
            let distance = p[0].abs() + p[1].abs() + p[2].abs();
            if (distance == 1 && p != [1, 0, 0]) || p == [50, 0, 0] {
                CaveStep::Cave
            } else {
                CaveStep::Passable
            }
        };
        assert!(
            check_cave([0, 0, 0], false, deep),
            "air keeps a ray scanning up to its 50th block"
        );
        let past = |p: [i32; 3]| {
            if p == [51, 0, 0] {
                CaveStep::Cave
            } else if p == [50, 0, 0] {
                CaveStep::Passable
            } else {
                deep(p)
            }
        };
        assert!(
            !check_cave([0, 0, 0], false, past),
            "the scan stops at 50: the 51st block is never read"
        );
    }

    #[test]
    fn a_cave_step_reads_air_water_and_lava_as_passable() {
        // Upstream's `!state.isAir() && !state.is(WATER) && !state.is(LAVA)`:
        // the three air states and the two fluid blocks let the ray continue,
        // anything else stops it (a waterlogged block is not WATER).
        for id in [
            "minecraft:air",
            "minecraft:cave_air",
            "minecraft:void_air",
            "minecraft:water",
            "minecraft:lava",
        ] {
            assert_eq!(CaveStep::from_block_id(id), CaveStep::Passable, "{id}");
        }
        for id in [
            "minecraft:stone",
            "minecraft:oak_planks",
            "minecraft:glass",
            "minecraft:oak_stairs",
        ] {
            assert_eq!(CaveStep::from_block_id(id), CaveStep::Blocked, "{id}");
        }
    }

    #[test]
    fn a_non_boolean_cave_skips_the_rule_with_a_warning() {
        // `cave` is a boolean key (`RuleKeys.CAVE`); any other JSON type is
        // malformed, and the port's policy is to skip the rule with a warning
        // rather than guess a truthiness.
        for text in [r#"[{"cave": "true"}]"#, r#"[{"cave": 1}]"#] {
            let loaded = load(text).expect("the file parses");

            assert!(loaded.rules.is_empty(), "{text}: {:?}", loaded.rules);
            assert!(
                loaded.warnings[0].contains("cave"),
                "{text}: {:?}",
                loaded.warnings
            );
        }
    }

    #[test]
    fn a_phases_json_cave_rule_is_skipped() {
        // Upstream's PhaseRule factory registers no CAVE key
        // (PhaseRule.java:70-88), so a phases.json entry naming it is
        // recorded unsupported and the rule is skipped - the port's policy
        // for unreadable conditions, which leaves the phase set alone.
        let loaded = phase_rules(r#"[{"name": "cavelt", "conditions": {"cave": true}}]"#);

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["conditions.cave".to_owned()]
        );
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&[]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&[]),
            "a skipped rule adds no phase"
        );
    }

    /// A spawn in a chunk that is (or is not) a slime chunk, as the glue
    /// supplies it (`slime` reads it).
    fn spawn_in_chunk<'a>(read: Option<bool>) -> Spawn<'a> {
        Spawn {
            slime: read,
            ..spawn("minecraft:the_end", "minecraft:zombie", [0.0, 64.0, 0.0], false)
        }
    }

    #[test]
    fn a_slime_condition_matches_the_chunk_read() {
        // Upstream's addSlimeChunkCheck (GenericRuleEvaluator.java:504-510)
        // compares TestingTools.isSlimeChunk(new ChunkPos(pos), world) with
        // the rule's boolean: true asks for a slime chunk, false for any
        // other.
        let slime = load_one(
            r#"[{"mob": "minecraft:zombie", "slime": true, "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(slime.slime, Some(true));
        let decide = |rule: &Rule, read: Option<bool>| {
            decide_join(std::slice::from_ref(rule), spawn_in_chunk(read))
        };

        assert_eq!(
            decide(&slime, Some(true)),
            Decision::Deny { rule: 0 },
            "a slime chunk matches"
        );
        assert_eq!(
            decide(&slime, Some(false)),
            Decision::Allow,
            "another chunk does not"
        );
        assert_eq!(
            decide(&slime, None),
            Decision::Allow,
            "an unread chunk never matches"
        );

        let not_slime = load_one(r#"[{"slime": false, "when": "onjoin", "result": "deny"}]"#);

        assert_eq!(
            decide(&not_slime, Some(false)),
            Decision::Deny { rule: 0 },
            "the inverse matches a non-slime chunk"
        );
        assert_eq!(decide(&not_slime, Some(true)), Decision::Allow);
        assert_eq!(
            decide(&not_slime, None),
            Decision::Allow,
            "an unread chunk never matches the inverse either"
        );
    }

    #[test]
    fn a_non_boolean_slime_skips_the_rule_with_a_warning() {
        // `slime` is a boolean key (`RuleKeys.SLIME`); any other JSON type is
        // malformed, and the port's policy is to skip the rule with a warning
        // rather than guess a truthiness.
        for text in [r#"[{"slime": "true"}]"#, r#"[{"slime": 1}]"#] {
            let loaded = load(text).expect("the file parses");

            assert!(loaded.rules.is_empty(), "{text}: {:?}", loaded.rules);
            assert!(
                loaded.warnings[0].contains("slime"),
                "{text}: {:?}",
                loaded.warnings
            );
        }
    }

    #[test]
    fn a_phases_json_slime_rule_is_skipped() {
        // Upstream's PhaseRule factory registers no SLIME key
        // (PhaseRule.java:70-88), so a phases.json entry naming it is
        // recorded unsupported and the rule is skipped - the port's policy
        // for unreadable conditions, which leaves the phase set alone.
        let loaded = phase_rules(r#"[{"name": "slmelt", "conditions": {"slime": true}}]"#);

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["conditions.slime".to_owned()]
        );
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&[]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&[]),
            "a skipped rule adds no phase"
        );
    }

    /// A spawn at a position whose chunk reaches these structures, as the
    /// glue supplies it (`structure` reads it).
    fn spawn_in_structures<'a>(reaching: Option<&'a [String]>) -> Spawn<'a> {
        Spawn {
            structures: reaching,
            structure_tags: None,
            entity_tags: None,
            hands: None,
            armor: None,
            ..spawn("minecraft:the_end", "minecraft:zombie", [0.0, 64.0, 0.0], false)
        }
    }

    #[test]
    fn a_structure_condition_matches_any_reaching_structure() {
        // Upstream's addStructureCheck (GenericRuleEvaluator.java:617-632)
        // asks StructureCache.isInStructure for each name: one name must be
        // reached, a list matches any of them, and the id is compared as the
        // raw string the structure registry id is.
        let one = load_one(
            r#"[{"mob": "minecraft:zombie", "structure": "minecraft:end_city", "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(
            one.structures.as_deref(),
            Some(&["minecraft:end_city".to_owned()][..])
        );
        let decide = |rule: &Rule, read: Option<&[String]>| {
            decide_join(std::slice::from_ref(rule), spawn_in_structures(read))
        };
        let city = ["minecraft:end_city".to_owned()];
        let stronghold = ["minecraft:stronghold".to_owned()];

        assert_eq!(
            decide(&one, Some(&city)),
            Decision::Deny { rule: 0 },
            "the named structure matches"
        );
        assert_eq!(
            decide(&one, Some(&stronghold)),
            Decision::Allow,
            "another structure does not"
        );
        assert_eq!(
            decide(&one, Some(&[])),
            Decision::Allow,
            "no structure reaching the position does not"
        );
        assert_eq!(
            decide(&one, None),
            Decision::Allow,
            "an unread position never matches"
        );

        let many = load_one(
            r#"[{"structure": ["minecraft:stronghold", "minecraft:end_city"], "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(
            decide(&many, Some(&stronghold)),
            Decision::Deny { rule: 0 },
            "a list matches any of its entries"
        );
        assert_eq!(
            decide(&many, Some(&city)),
            Decision::Deny { rule: 0 },
            "a list matches its other entry too"
        );

        // Upstream compares the raw string with the registry id, so a bare
        // name never matches (it is not `minecraft:`-prefixed there).
        let bare = load_one(r#"[{"structure": "end_city", "when": "onjoin", "result": "deny"}]"#);

        assert_eq!(
            decide(&bare, Some(&city)),
            Decision::Allow,
            "a bare id is not normalized, as upstream does not normalize it"
        );
    }

    #[test]
    fn a_has_structure_condition_reads_the_reaching_list() {
        // Upstream's addHasStructureCheck (GenericRuleEvaluator.java:613-615)
        // is `StructureCache.isInAnyStructure(world, pos) == c`: true asks for
        // any structure reaching the position, false for none. The port reads
        // the same reaching list as `structure` (the pin's position-based
        // structures_at); an unread position matches neither direction, while
        // upstream's null chunk reads false (notes.md records the deviation).
        let present = load_one(
            r#"[{"mob": "minecraft:zombie", "hasstructure": true, "when": "onjoin", "result": "deny"}]"#,
        );
        let absent = load_one(
            r#"[{"mob": "minecraft:zombie", "hasstructure": false, "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(present.has_structure, Some(true));
        assert_eq!(absent.has_structure, Some(false));
        let decide = |rule: &Rule, read: Option<&[String]>| {
            decide_join(std::slice::from_ref(rule), spawn_in_structures(read))
        };
        let city = ["minecraft:end_city".to_owned()];

        assert_eq!(
            decide(&present, Some(&city)),
            Decision::Deny { rule: 0 },
            "true matches a reaching structure"
        );
        assert_eq!(
            decide(&present, Some(&[])),
            Decision::Allow,
            "true does not match when none reaches"
        );
        assert_eq!(
            decide(&absent, Some(&[])),
            Decision::Deny { rule: 0 },
            "false matches when none reaches"
        );
        assert_eq!(
            decide(&absent, Some(&city)),
            Decision::Allow,
            "false does not match a reaching structure"
        );
        for rule in [&present, &absent] {
            assert_eq!(
                decide(rule, None),
                Decision::Allow,
                "an unread position never matches"
            );
        }

        // A value that is not a boolean skips the rule with a warning.
        let loaded =
            load(r#"[{"hasstructure": "yes", "when": "onjoin"}]"#).expect("the file parses");
        assert!(loaded.rules.is_empty(), "{:?}", loaded.rules);
        assert!(
            loaded.warnings[0].contains("hasstructure"),
            "{:?}",
            loaded.warnings
        );
    }

    #[test]
    fn a_phases_json_has_structure_rule_is_skipped() {
        // Upstream's PhaseRule factory registers no HASSTRUCTURE key
        // (PhaseRule.java:70-88), so a phases.json entry naming it is recorded
        // unsupported and the rule is skipped - the port's policy for
        // unreadable conditions, which leaves the phase set alone.
        let loaded = phase_rules(r#"[{"name": "hslt", "conditions": {"hasstructure": true}}]"#);

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["conditions.hasstructure".to_owned()]
        );
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&[]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&[]),
            "a skipped rule adds no phase"
        );
    }

    #[test]
    fn a_phases_json_structure_rule_is_skipped() {
        // Upstream's PhaseRule factory registers no STRUCTURE key
        // (PhaseRule.java:70-88), so a phases.json entry naming it is
        // recorded unsupported and the rule is skipped - the port's policy
        // for unreadable conditions, which leaves the phase set alone.
        let loaded = phase_rules(
            r#"[{"name": "stlt", "conditions": {"structure": "minecraft:end_city"}}]"#,
        );

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["conditions.structure".to_owned()]
        );
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&[]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&[]),
            "a skipped rule adds no phase"
        );
    }

    /// A spawn at a position whose reaching structures belong to these tags,
    /// as the glue resolves them (`structuretags` reads it).
    fn spawn_in_structure_tags<'a>(tags: Option<&'a [String]>) -> Spawn<'a> {
        Spawn {
            structure_tags: tags,
            ..spawn("minecraft:the_end", "minecraft:zombie", [0.0, 64.0, 0.0], false)
        }
    }

    #[test]
    fn a_structure_tags_condition_matches_any_reaching_tag() {
        // Upstream's addStructureTagsCheck (GenericRuleEvaluator.java:634-657)
        // collects the rule's tag keys and passes when ANY referenced
        // structure of the chunk is in ANY one of them (any-of, not all-of).
        // The port resolves the reaching ids through the registry in the glue
        // and hands the reached tag names here; an unread position or tag
        // table never matches.
        let one = load_one(
            r#"[{"mob": "minecraft:zombie", "structuretags": "minecraft:eye_of_ender_located", "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(
            one.structure_tags.as_deref(),
            Some(&["minecraft:eye_of_ender_located".to_owned()][..])
        );
        let decide = |rule: &Rule, read: Option<&[String]>| {
            decide_join(std::slice::from_ref(rule), spawn_in_structure_tags(read))
        };
        let stronghold = ["minecraft:eye_of_ender_located".to_owned()];
        let village = ["minecraft:village".to_owned()];

        assert_eq!(
            decide(&one, Some(&stronghold)),
            Decision::Deny { rule: 0 },
            "a reached tag matches"
        );
        assert_eq!(
            decide(&one, Some(&village)),
            Decision::Allow,
            "another tag does not"
        );
        assert_eq!(
            decide(&one, Some(&[])),
            Decision::Allow,
            "no reached tag does not"
        );
        assert_eq!(
            decide(&one, None),
            Decision::Allow,
            "an unread position never matches"
        );

        let many = load_one(
            r#"[{"structuretags": ["minecraft:village", "minecraft:eye_of_ender_located"], "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(
            decide(&many, Some(&village)),
            Decision::Deny { rule: 0 },
            "a list matches its other entry too"
        );

        // A non-string entry skips the rule with a warning.
        let loaded = load(r#"[{"structuretags": 5, "when": "onjoin"}]"#).expect("the file parses");
        assert!(loaded.rules.is_empty(), "{:?}", loaded.rules);
        assert!(
            loaded.warnings[0].contains("structuretags"),
            "{:?}",
            loaded.warnings
        );
    }

    #[test]
    fn a_phases_json_structure_tags_rule_is_skipped() {
        // Upstream's PhaseRule factory registers no STRUCTURETAGS key, so a
        // phases.json entry naming it is recorded unsupported and the rule is
        // skipped - the port's policy for unreadable conditions, which leaves
        // the phase set alone.
        let loaded = phase_rules(
            r#"[{"name": "sttlt", "conditions": {"structuretags": "minecraft:eye_of_ender_located"}}]"#,
        );

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["conditions.structuretags".to_owned()]
        );
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&[]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&[]),
            "a skipped rule adds no phase"
        );
    }

    /// A spawn whose nearest player's hands hold these item ids, as the glue
    /// resolves them (`helditem` and its family read it).
    fn spawn_in_hands<'a>(main: Option<&'a str>, off: Option<&'a str>) -> Spawn<'a> {
        Spawn {
            hands: Some(HandItems { main, off }),
            ..spawn("minecraft:the_end", "minecraft:zombie", [0.0, 64.0, 0.0], false)
        }
    }

    #[test]
    fn a_held_item_condition_matches_the_nearest_players_hands() {
        // Upstream's addHeldItemCheck / addOffHandItemCheck /
        // addBothHandsItemCheck (GenericRuleEvaluator.java:992-1046) read the
        // closest player's hands (SpawnRule.java:229, perPlayerRadius default
        // 100), never the event entity's. The port resolves the hand ids in
        // the glue and hands them here; no player in range is upstream's null
        // player, where the positive forms fail and the `lack...` forms pass.
        let main = load_one(
            r#"[{"mob": "minecraft:zombie", "helditem": "minecraft:diamond", "when": "onjoin", "result": "deny"}]"#,
        );
        let decide = |rule: &Rule, held: Option<&str>, off: Option<&str>| {
            decide_join(std::slice::from_ref(rule), spawn_in_hands(held, off))
        };

        assert_eq!(
            decide(&main, Some("minecraft:diamond"), None),
            Decision::Deny { rule: 0 },
            "the main hand matches"
        );
        assert_eq!(
            decide(&main, Some("minecraft:stick"), None),
            Decision::Allow,
            "another item does not"
        );
        assert_eq!(
            decide(&main, None, Some("minecraft:diamond")),
            Decision::Allow,
            "the off hand is not the main hand"
        );
        assert_eq!(
            decide(&main, None, None),
            Decision::Allow,
            "an empty main hand does not match"
        );

        let absent = load_one(
            r#"[{"mob": "minecraft:zombie", "lackhelditem": "minecraft:diamond", "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(
            decide(&absent, Some("minecraft:stick"), None),
            Decision::Deny { rule: 0 },
            "the stick lacks the diamond"
        );
        assert_eq!(
            decide(&absent, Some("minecraft:diamond"), None),
            Decision::Allow,
            "the diamond is not lacking"
        );
        // No player in range: upstream's null player answers `lacking`, so a
        // lack form passes and a positive form fails.
        let no_player = Spawn {
            hands: None,
            armor: None,
            ..spawn("minecraft:the_end", "minecraft:zombie", [0.0, 64.0, 0.0], false)
        };
        assert_eq!(
            decide_join(std::slice::from_ref(&absent), no_player),
            Decision::Deny { rule: 0 },
            "no player passes a lack form"
        );
        assert_eq!(
            decide_join(std::slice::from_ref(&main), no_player),
            Decision::Allow,
            "no player fails a positive form"
        );

        let off = load_one(
            r#"[{"mob": "minecraft:zombie", "offhanditem": "minecraft:diamond", "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(
            decide(&off, Some("minecraft:diamond"), None),
            Decision::Allow,
            "the main hand is not the off hand"
        );
        assert_eq!(
            decide(&off, None, Some("minecraft:diamond")),
            Decision::Deny { rule: 0 },
            "the off hand matches"
        );

        let both = load_one(
            r#"[{"mob": "minecraft:zombie", "bothhandsitem": "minecraft:diamond", "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(
            decide(&both, Some("minecraft:diamond"), None),
            Decision::Deny { rule: 0 },
            "either hand: the main one"
        );
        assert_eq!(
            decide(&both, None, Some("minecraft:diamond")),
            Decision::Deny { rule: 0 },
            "either hand: the off one"
        );
        assert_eq!(
            decide(&both, Some("minecraft:stick"), Some("minecraft:apple")),
            Decision::Allow,
            "neither hand"
        );
        assert_eq!(
            decide_join(std::slice::from_ref(&both), no_player),
            Decision::Allow,
            "no player matches neither hand"
        );
    }

    #[test]
    fn hand_conditions_parse_their_aliases_and_refuse_stack_descriptions() {
        // `playerhelditem` is upstream's second registration of the same
        // main-hand check (GenericRuleEvaluator.java:118-119), so both keys
        // are kept as separate checks; a bare id is `minecraft:`-namespaced.
        let rule = load_one(
            r#"[{"helditem": ["minecraft:diamond", "stick"], "playerhelditem": "minecraft:apple", "bothhandsitem": "minecraft:diamond"}]"#,
        );

        assert_eq!(
            rule.main_hand,
            vec![
                SlotRule {
                    items: vec!["minecraft:diamond".to_owned(), "minecraft:stick".to_owned()],
                    lacking: false,
                },
                SlotRule { items: vec!["minecraft:apple".to_owned()], lacking: false },
            ]
        );
        assert_eq!(
            rule.both_hands,
            vec![SlotRule { items: vec!["minecraft:diamond".to_owned()], lacking: false }]
        );
        // A stack description (`id/components`, `id@damage`) cannot be compared
        // by this port: the rule is kept but never matches, and reported.
        let loaded = load(r#"[{"helditem": "minecraft:diamond/sword", "when": "onjoin"}]"#)
            .expect("the file parses");
        assert_eq!(loaded.rules.len(), 1);
        assert!(
            loaded.rules[0]
                .unsupported
                .iter()
                .any(|key| key.contains("helditem") && key.contains("stack description")),
            "{:?}",
            loaded.rules[0].unsupported
        );
        assert!(
            loaded.warnings[0].contains("helditem"),
            "{:?}",
            loaded.warnings
        );
    }

    #[test]
    fn a_phases_json_held_item_rule_is_skipped() {
        // Upstream's PhaseRule factory registers no held-item key, so a
        // phases.json entry naming one is recorded unsupported and the rule is
        // skipped - the port's policy for unreadable conditions, which leaves
        // the phase set alone.
        let loaded = phase_rules(
            r#"[{"name": "helditem", "conditions": {"helditem": "minecraft:diamond"}}]"#,
        );

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["conditions.helditem".to_owned()]
        );
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&[]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&[]),
            "a skipped rule adds no phase"
        );
    }

    /// A spawn whose nearest player wears these armor item ids, as the glue
    /// resolves them (`helmet` and its family read them).
    fn spawn_in_armor<'a>(
        head: Option<&'a str>,
        chest: Option<&'a str>,
        legs: Option<&'a str>,
        feet: Option<&'a str>,
    ) -> Spawn<'a> {
        Spawn {
            armor: Some(ArmorItems { head, chest, legs, feet }),
            ..spawn("minecraft:the_end", "minecraft:zombie", [0.0, 64.0, 0.0], false)
        }
    }

    #[test]
    fn armor_conditions_match_the_nearest_players_slots() {
        // Upstream's addHelmetCheck / addChestplateCheck / addLeggingsCheck /
        // addBootsCheck and their `...Lacking` forms all call addArmorCheck
        // (GenericRuleEvaluator.java): the closest player's slot
        // (`getItemBySlot`) must hold one of the ids, and a null player, an
        // empty slot or no match answers `lacking` - so a positive form fails
        // there and a `lack...` form passes. Same nearest-player query as the
        // hand conditions.
        let decide = |rule: &Rule,
                      head: Option<&str>,
                      chest: Option<&str>,
                      legs: Option<&str>,
                      feet: Option<&str>| {
            decide_join(
                std::slice::from_ref(rule),
                spawn_in_armor(head, chest, legs, feet),
            )
        };

        let helmet = load_one(
            r#"[{"mob": "minecraft:zombie", "helmet": "minecraft:diamond_helmet", "when": "onjoin", "result": "deny"}]"#,
        );
        assert_eq!(
            decide(&helmet, Some("minecraft:diamond_helmet"), None, None, None),
            Decision::Deny { rule: 0 },
            "the helmet matches the head slot"
        );
        assert_eq!(
            decide(&helmet, Some("minecraft:stick"), None, None, None),
            Decision::Allow,
            "another head item does not match"
        );
        assert_eq!(
            decide(&helmet, None, Some("minecraft:diamond_helmet"), None, None),
            Decision::Allow,
            "the chest is not the head"
        );
        assert_eq!(
            decide(&helmet, None, None, None, None),
            Decision::Allow,
            "an empty head slot does not match a positive form"
        );

        let absent = load_one(
            r#"[{"mob": "minecraft:zombie", "lackhelmet": "minecraft:diamond_helmet", "when": "onjoin", "result": "deny"}]"#,
        );
        assert_eq!(
            decide(&absent, Some("minecraft:stick"), None, None, None),
            Decision::Deny { rule: 0 },
            "the stick lacks the helmet"
        );
        assert_eq!(
            decide(&absent, Some("minecraft:diamond_helmet"), None, None, None),
            Decision::Allow,
            "the helmet is not lacking"
        );
        assert_eq!(
            decide(&absent, None, None, None, None),
            Decision::Deny { rule: 0 },
            "an empty slot is lacking, as upstream's empty stack answers"
        );
        // No player in range: upstream's null player answers `lacking`, so a
        // lack form passes and a positive form fails.
        let no_player = Spawn {
            armor: None,
            ..spawn("minecraft:the_end", "minecraft:zombie", [0.0, 64.0, 0.0], false)
        };
        assert_eq!(
            decide_join(std::slice::from_ref(&absent), no_player),
            Decision::Deny { rule: 0 },
            "no player passes a lack form"
        );
        assert_eq!(
            decide_join(std::slice::from_ref(&helmet), no_player),
            Decision::Allow,
            "no player fails a positive form"
        );

        // Each key reads its own slot.
        let chest = load_one(
            r#"[{"mob": "minecraft:zombie", "chestplate": "minecraft:diamond_chestplate", "when": "onjoin", "result": "deny"}]"#,
        );
        assert_eq!(
            decide(&chest, None, Some("minecraft:diamond_chestplate"), None, None),
            Decision::Deny { rule: 0 },
            "the chestplate matches the chest slot"
        );
        assert_eq!(
            decide(&chest, Some("minecraft:diamond_chestplate"), None, None, None),
            Decision::Allow,
            "the helmet is not the chestplate"
        );
        let legs = load_one(
            r#"[{"mob": "minecraft:zombie", "leggings": "minecraft:diamond_leggings", "when": "onjoin", "result": "deny"}]"#,
        );
        assert_eq!(
            decide(&legs, None, None, Some("minecraft:diamond_leggings"), None),
            Decision::Deny { rule: 0 },
            "the leggings match the legs slot"
        );
        let boots = load_one(
            r#"[{"mob": "minecraft:zombie", "boots": "minecraft:diamond_boots", "when": "onjoin", "result": "deny"}]"#,
        );
        assert_eq!(
            decide(&boots, None, None, None, Some("minecraft:diamond_boots")),
            Decision::Deny { rule: 0 },
            "the boots match the feet slot"
        );
        assert_eq!(
            decide(&boots, None, None, Some("minecraft:diamond_boots"), None),
            Decision::Allow,
            "the leggings are not the boots"
        );

        // A list matches any entry, and two keys must both pass.
        let list = load_one(
            r#"[{"helmet": ["minecraft:golden_helmet", "minecraft:diamond_helmet"], "chestplate": "minecraft:diamond_chestplate", "when": "onjoin", "result": "deny"}]"#,
        );
        assert_eq!(
            decide(&list, Some("minecraft:diamond_helmet"), Some("minecraft:diamond_chestplate"), None, None),
            Decision::Deny { rule: 0 },
            "the list matches its second entry and both keys pass"
        );
        assert_eq!(
            decide(&list, Some("minecraft:diamond_helmet"), None, None, None),
            Decision::Allow,
            "the chestplate key still needs its slot"
        );
    }

    #[test]
    fn armor_conditions_parse_their_keys_and_refuse_stack_descriptions() {
        let rule = load_one(
            r#"[{"helmet": ["minecraft:diamond_helmet", "golden_helmet"], "lackchestplate": "minecraft:netherite_chestplate", "boots": "minecraft:diamond_boots"}]"#,
        );

        assert_eq!(
            rule.helmet,
            vec![SlotRule {
                items: vec![
                    "minecraft:diamond_helmet".to_owned(),
                    "minecraft:golden_helmet".to_owned()
                ],
                lacking: false,
            }]
        );
        assert_eq!(
            rule.chestplate,
            vec![SlotRule {
                items: vec!["minecraft:netherite_chestplate".to_owned()],
                lacking: true,
            }]
        );
        assert_eq!(
            rule.boots,
            vec![SlotRule {
                items: vec!["minecraft:diamond_boots".to_owned()],
                lacking: false,
            }]
        );
        assert_eq!(rule.leggings, Vec::new(), "an absent key adds no check");
        // A stack description (`id/components`, `id@damage`) cannot be compared
        // by this port: the rule is kept but never matches, and reported.
        let loaded = load(r#"[{"boots": "minecraft:diamond_boots@1", "when": "onjoin"}]"#)
            .expect("the file parses");
        assert_eq!(loaded.rules.len(), 1);
        assert!(
            loaded.rules[0]
                .unsupported
                .iter()
                .any(|key| key.contains("boots") && key.contains("stack description")),
            "{:?}",
            loaded.rules[0].unsupported
        );
        assert!(
            loaded.warnings[0].contains("boots"),
            "{:?}",
            loaded.warnings
        );
    }

    #[test]
    fn a_phases_json_armor_rule_is_skipped() {
        // Upstream's PhaseRule factory registers no armor key, so a phases.json
        // entry naming one is recorded unsupported and the rule is skipped -
        // the port's policy for unreadable conditions, which leaves the phase
        // set alone.
        let loaded = phase_rules(
            r#"[{"name": "helmet", "conditions": {"helmet": "minecraft:diamond_helmet"}}]"#,
        );

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["conditions.helmet".to_owned()]
        );
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&[]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&[]),
            "a skipped rule adds no phase"
        );
    }

    /// One named area, as `areas.json` supplies it.
    fn area(name: &str, dim: &str, shape: AreaShape, center: [i32; 3], half: [i32; 3]) -> Area {
        Area {
            name: name.to_owned(),
            dimension: dim.to_owned(),
            shape,
            center,
            half,
        }
    }

    /// A spawn at a position with these loaded areas (`area` reads them).
    fn spawn_in_areas<'a>(dimension: &'a str, pos: [f64; 3], areas: &'a [Area]) -> Spawn<'a> {
        Spawn { dimension, pos, areas, ..spawn(dimension, "minecraft:zombie", pos, false) }
    }

    #[test]
    fn an_area_condition_reads_its_shape_and_dimension() {
        // Upstream's addAreaCheck (GenericRuleEvaluator.java:1385-1398): the
        // named area must exist, the event's dimension must be the area's, and
        // the position must be inside the shape. A missing area adds no check
        // upstream (the rule then matches everything); this port keeps the
        // rule inert instead (notes.md records the deviation).
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "area": "spawn", "when": "onjoin", "result": "deny"}]"#,
        );
        assert_eq!(rule.area.as_deref(), Some("spawn"));
        let areas = [
            area("spawn", "minecraft:the_end", AreaShape::Box, [0, 64, 0], [5, 5, 5]),
            area("other", "minecraft:the_end", AreaShape::Box, [0, 64, 0], [5, 5, 5]),
        ];
        let decide = |dimension: &str, pos: [f64; 3]| {
            decide_join(std::slice::from_ref(&rule), spawn_in_areas(dimension, pos, &areas))
        };

        assert_eq!(
            decide("minecraft:the_end", [2.0, 64.0, 0.0]),
            Decision::Deny { rule: 0 },
            "inside the box"
        );
        assert_eq!(
            decide("minecraft:the_end", [2.0, 64.0, 5.0]),
            Decision::Deny { rule: 0 },
            "the half-extents are inclusive"
        );
        assert_eq!(
            decide("minecraft:the_end", [2.0, 64.0, 6.0]),
            Decision::Allow,
            "outside the box"
        );
        assert_eq!(
            decide("minecraft:the_end", [22.0, 64.0, 0.0]),
            Decision::Allow,
            "20 blocks away"
        );
        assert_eq!(
            decide("minecraft:overworld", [2.0, 64.0, 0.0]),
            Decision::Allow,
            "another dimension never matches"
        );

        let unknown = load_one(
            r#"[{"mob": "minecraft:zombie", "area": "nosuch", "when": "onjoin", "result": "deny"}]"#,
        );
        assert_eq!(
            decide_join(
                std::slice::from_ref(&unknown),
                spawn_in_areas("minecraft:the_end", [2.0, 64.0, 0.0], &areas),
            ),
            Decision::Allow,
            "an unknown area name leaves the rule inert"
        );

        // A value that is not a string skips the rule with a warning.
        let text = r#"[{"area": ["spawn"], "when": "onjoin"}]"#;
        let loaded = load(text).expect("the file parses");
        assert!(loaded.rules.is_empty(), "{:?}", loaded.rules);
        assert!(loaded.warnings[0].contains("area"), "{:?}", loaded.warnings);
    }

    #[test]
    fn area_shapes_follow_upstream_integer_math() {
        // Upstream's Area.isInArea: BOX compares each axis with its
        // half-extent; SPHERE (the default for upstream's Type) and CYLINDER
        // compare normalised squared offsets summed to 1 or less, in Java
        // *integer* division (`(dx * dx) / (dimx * dimx)` truncates).
        fn point(shape: AreaShape, at: [i32; 3]) -> bool {
            area("a", "minecraft:overworld", shape, [0, 0, 0], [2, 2, 2]).contains(at)
        }

        assert!(point(AreaShape::Box, [2, 2, 2]), "the box corner is inside");
        assert!(!point(AreaShape::Box, [3, 0, 0]), "one past it is outside");
        assert!(point(AreaShape::Sphere, [2, 0, 0]), "on the axis: 4/4 = 1");
        assert!(!point(AreaShape::Sphere, [2, 2, 2]), "the corner sums to 3");
        assert!(point(AreaShape::Sphere, [1, 1, 1]), "1/4 truncates to 0");
        assert!(!point(AreaShape::Cylinder, [2, 0, 2]), "the x/z corner sums to 2");
        assert!(point(AreaShape::Cylinder, [1, 0, 1]), "1/4 + 1/4 truncates to 0");
        assert!(point(AreaShape::Cylinder, [0, 2, 0]), "dy is at its bound");
        assert!(!point(AreaShape::Cylinder, [0, 3, 0]), "dy one past it");
    }

    #[test]
    fn load_areas_reads_the_config_shape_and_skips_bad_entries() {
        // Upstream's Area.parse requires dimension, name, type, x/y/z and
        // dimx/dimy/dimz; a missing one is an error and AreaParser drops the
        // area. A later duplicate name replaces the earlier
        // (AreaSystem.addArea is a Map.put). A zero half-extent on a shape
        // that divides is upstream's ArithmeticException; the port skips it
        // with a warning (recorded deviation).
        let loaded = load_areas(
            r#"[
                {"dimension": "minecraft:the_end", "name": "spawn", "type": "box", "x": 0, "y": 64, "z": 0, "dimx": 5, "dimy": 5, "dimz": 5},
                {"dimension": "the_nether", "name": "spawn", "type": "SPHERE", "x": 1, "y": 2, "z": 3, "dimx": 4, "dimy": 5, "dimz": 6},
                {"dimension": "minecraft:the_end", "name": "broken", "type": "box", "x": 0, "y": 64, "z": 0, "dimx": 1},
                {"dimension": "minecraft:the_end", "name": "odd", "type": "pyramid", "x": 0, "y": 64, "z": 0, "dimx": 1, "dimy": 1, "dimz": 1},
                {"dimension": "minecraft:the_end", "name": "zero", "type": "sphere", "x": 0, "y": 64, "z": 0, "dimx": 0, "dimy": 1, "dimz": 1}
            ]"#,
        )
        .expect("the file parses");

        assert_eq!(loaded.areas.len(), 1, "one name survives: {:?}", loaded.areas);
        let spawn = &loaded.areas[0];
        assert_eq!(
            spawn.dimension, "minecraft:the_nether",
            "the later duplicate replaced the earlier entry"
        );
        assert_eq!(spawn.shape, AreaShape::Sphere);
        assert_eq!(spawn.center, [1, 2, 3]);
        assert_eq!(spawn.half, [4, 5, 6]);
        assert_eq!(loaded.warnings.len(), 3, "{:?}", loaded.warnings);
    }

    #[test]
    fn area_at_names_the_first_area_holding_the_position_in_its_dimension() {
        // Upstream's CmdArea (/incontrol area) reads the player's block position
        // and asks AreaSystem.isInArea, which ignores the level it is handed and
        // returns the first match from a HashMap. This port checks the dimension
        // and scans the areas in file order, so the answer is deterministic
        // (notes.md records the deviation).
        let areas = [
            area("spawn", "minecraft:the_end", AreaShape::Box, [0, 64, 0], [5, 5, 5]),
            area("overlap", "minecraft:the_end", AreaShape::Box, [0, 64, 0], [10, 10, 10]),
            area("nether", "minecraft:the_nether", AreaShape::Box, [0, 64, 0], [10, 10, 10]),
        ];

        assert_eq!(
            area_at(&areas, "minecraft:the_end", [2, 64, 0]),
            Some("spawn"),
            "the first area in file order that holds the position"
        );
        assert_eq!(
            area_at(&areas, "minecraft:the_end", [7, 64, 0]),
            Some("overlap"),
            "outside the first box, inside the second"
        );
        assert_eq!(
            area_at(&areas, "minecraft:the_end", [22, 64, 0]),
            None,
            "outside every box"
        );
        assert_eq!(
            area_at(&areas, "minecraft:overworld", [2, 64, 0]),
            None,
            "another dimension never matches"
        );
        assert_eq!(area_at(&[], "minecraft:the_end", [2, 64, 0]), None);
    }

    #[test]
    fn a_phases_json_area_rule_is_skipped() {
        // Upstream's PhaseRule factory registers no AREA key
        // (PhaseRule.java:70-88), so a phases.json entry naming it is
        // recorded unsupported and the rule is skipped, leaving the phase set
        // alone.
        let loaded = phase_rules(r#"[{"name": "arealt", "conditions": {"area": "spawn"}}]"#);

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["conditions.area".to_owned()]
        );
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&[]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&[]),
            "a skipped rule adds no phase"
        );
    }

    /// The pre-drawn random values a `random` condition consumes, as the glue
    /// supplies them from the level's own stream.
    fn spawn_in_random<'a>(mob: &'a str, randoms: &'a [f32]) -> Spawn<'a> {
        Spawn {
            areas: &[],
            dimension: "minecraft:overworld",
            mob,
            enemy: None,
            animal: None,
            baby: None,
            pos: [0.0, 64.0, 0.0],
            light: Some(Light { block: 0, sky: 0 }),
            seesky: None,
            cave: None,
            slime: None,
            structures: None,
            structure_tags: None,
            entity_tags: None,
            hands: None,
            armor: None,
            loaded_from_disk: false,
            phases: &[],
            numbers: &[],
            weather: Weather::default(),
            difficulty: None,
            local_difficulty: None,
            day_time: None,
            randoms,
            counts: Counts::default(),
            nearest_player: None,
            block_column: &[],
            shared_spawn: None,
        }
    }

    #[test]
    fn a_random_bound_of_zero_never_matches_and_one_always_does() {
        // Upstream's addRandomCheck (GenericRuleEvaluator.java:448-450) is
        // `rnd.nextFloat() < r` on a private java.util.Random: a 0 bound can
        // never pass (the draw is in [0, 1)) and a 1 bound always does. The
        // pair discriminates the draw without depending on its value.
        let zero = load_one(
            r#"[{"mob": "minecraft:zombie", "random": 0.0, "when": "onjoin", "result": "deny"}]"#,
        );
        let one = load_one(
            r#"[{"mob": "minecraft:zombie", "random": 1.0, "when": "onjoin", "result": "deny"}]"#,
        );

        for draw in [0.0_f32, 0.5, 0.999_999] {
            assert_eq!(
                decide_join(
                    std::slice::from_ref(&zero),
                    spawn_in_random("minecraft:zombie", &[draw])
                ),
                Decision::Allow,
                "a 0 bound never matches (draw {draw})"
            );
            assert_eq!(
                decide_join(
                    std::slice::from_ref(&one),
                    spawn_in_random("minecraft:zombie", &[draw])
                ),
                Decision::Deny { rule: 0 },
                "a 1 bound always matches (draw {draw})"
            );
        }
    }

    #[test]
    fn each_random_rule_consumes_its_own_draw_in_order() {
        // One draw per evaluated rule, as upstream's `rnd.nextFloat()` runs
        // inside each rule's check: 0.6 fails the first 0.5 bound, then the
        // second rule reads 0.4 and matches.
        let loaded = load(
            r#"[{"mob": "minecraft:zombie", "random": 0.5, "when": "onjoin", "result": "deny", "continue": true},
                {"mob": "minecraft:zombie", "random": 0.5, "when": "onjoin", "result": "deny"}]"#,
        )
        .expect("the file parses");

        assert_eq!(
            decide_join(&loaded.rules, spawn_in_random("minecraft:zombie", &[0.6, 0.4])),
            Decision::Deny { rule: 1 },
            "the second rule reads the second draw"
        );
        assert_eq!(
            decide_join(&loaded.rules, spawn_in_random("minecraft:zombie", &[0.4, 0.6])),
            Decision::Deny { rule: 0 },
            "swapped draws: the first rule matches, the second does not"
        );
    }

    #[test]
    fn a_failed_condition_consumes_no_draw() {
        // The random check runs after the rule's other conditions: the cow
        // rule never reaches it, so the zombie rule reads the first draw.
        let loaded = load(
            r#"[{"mob": "minecraft:cow", "random": 1.0, "when": "onjoin", "result": "deny"},
                {"mob": "minecraft:zombie", "random": 0.5, "when": "onjoin", "result": "deny"}]"#,
        )
        .expect("the file parses");

        assert_eq!(
            decide_join(&loaded.rules, spawn_in_random("minecraft:zombie", &[0.9, 0.1])),
            Decision::Allow,
            "the zombie rule read 0.9, not the 0.1 a cow-rule draw would leave"
        );
    }

    #[test]
    fn an_exhausted_draw_sequence_never_matches() {
        let one = load_one(
            r#"[{"mob": "minecraft:zombie", "random": 1.0, "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(
            decide_join(
                std::slice::from_ref(&one),
                spawn_in_random("minecraft:zombie", &[])
            ),
            Decision::Allow,
            "no draw to compare: the condition fails closed"
        );
    }

    #[test]
    fn a_non_number_random_skips_the_rule_with_a_warning() {
        let loaded = load(r#"[{"random": "half"}]"#).expect("the file parses");

        assert!(loaded.rules.is_empty(), "{:?}", loaded.rules);
        assert!(loaded.warnings[0].contains("random"), "{:?}", loaded.warnings);
    }

    #[test]
    fn a_random_rule_at_a_read_only_moment_is_inert_and_reported() {
        // Only the join hook lends a writable random stream
        // (`LevelRandomHost`): a position/despawn/finalize rule carrying
        // `random` cannot draw, so it is kept inert and reported - the
        // policy every unreadable condition follows.
        for moment in ["position", "despawn", "finalize"] {
            let loaded = load(&format!(
                r#"[{{"mob": "minecraft:zombie", "random": 0.5, "when": "{moment}", "result": "deny"}}]"#
            ))
            .expect("the file parses");

            assert_eq!(
                loaded.rules[0].unsupported,
                vec!["random at this moment".to_owned()],
                "{moment}"
            );
        }
        // At the join moment the same key is read.
        let joined = load(
            r#"[{"mob": "minecraft:zombie", "random": 0.5, "when": "onjoin", "result": "deny"}]"#,
        )
        .expect("the file parses");
        assert!(joined.rules[0].unsupported.is_empty());
    }

    #[test]
    fn a_phases_json_random_condition_is_skipped() {
        // PhaseRule registers no RANDOM key (PhaseRule.java:76-88), so an
        // entry naming it is unsupported and the rule is skipped.
        let loaded = phase_rules(r#"[{"name": "rnd", "conditions": {"random": 0.5}}]"#);

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["conditions.random".to_owned()]
        );
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&[]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&[]),
            "a skipped rule leaves the phase alone"
        );
    }

    // ---- counts (mincount / maxcount) ----

    /// One mob the level holds, as the glue gathers it.
    fn nearby(kind: &str, enemy: bool, animal: bool) -> NearbyMob {
        NearbyMob {
            kind: kind.to_owned(),
            enemy,
            animal,
        }
    }

    /// `n` nearby mobs of one kind with its class flags.
    fn nearby_many(kind: &str, enemy: bool, animal: bool, n: usize) -> Vec<NearbyMob> {
        (0..n).map(|_| nearby(kind, enemy, animal)).collect()
    }

    /// A join query carrying the counted mobs and the two scaling numbers.
    fn spawn_in_count<'a>(
        mob: &'a str,
        mobs: &'a [NearbyMob],
        players: Option<i32>,
        chunks: Option<i32>,
    ) -> Spawn<'a> {
        Spawn {
            counts: Counts { mobs: Some(mobs), players, chunks },
            ..spawn("minecraft:overworld", mob, [0.0, 64.0, 0.0], false)
        }
    }

    /// The join decision of a one-rule file carrying `condition` on `mobs`.
    fn decide_count(condition: &str, mobs: &[NearbyMob]) -> Decision {
        let text = format!(
            r#"[{{"mob": "minecraft:zombie", {condition}, "when": "onjoin", "result": "deny"}}]"#
        );
        let loaded = load(&text).expect("the file parses");
        decide_join(
            &loaded.rules,
            spawn_in_count("minecraft:zombie", mobs, Some(1), Some(289)),
        )
    }

    #[test]
    fn a_min_count_matches_at_or_above_its_bound() {
        // Upstream's addMinCountCheck is `count >= amount`
        // (GenericRuleEvaluator.java:1233-1249): three zombies match a 3
        // bound and a 2 bound, not a 4.
        let mobs = nearby_many("minecraft:zombie", true, false, 3);

        assert_eq!(
            decide_count(r#""mincount": 3"#, &mobs),
            Decision::Deny { rule: 0 },
            "at the bound"
        );
        assert_eq!(
            decide_count(r#""mincount": 2"#, &mobs),
            Decision::Deny { rule: 0 },
            "above the bound"
        );
        assert_eq!(
            decide_count(r#""mincount": 4"#, &mobs),
            Decision::Allow,
            "below the bound"
        );
    }

    #[test]
    fn a_max_count_is_strict() {
        // Upstream's addMaxCountCheck compares `count < amount`
        // (GenericRuleEvaluator.java:1251-1264): three zombies do not match a
        // 3 bound (a maxcount denies below it) and do match a 4.
        let mobs = nearby_many("minecraft:zombie", true, false, 3);

        assert_eq!(
            decide_count(r#""maxcount": 3"#, &mobs),
            Decision::Allow,
            "at the bound is not below it"
        );
        assert_eq!(
            decide_count(r#""maxcount": 4"#, &mobs),
            Decision::Deny { rule: 0 },
            "below the bound"
        );
        assert_eq!(
            decide_count(r#""maxcount": 2"#, &mobs),
            Decision::Allow,
            "above the bound"
        );
    }

    #[test]
    fn the_count_is_scoped_to_the_rules_own_mob_by_default() {
        // A CountInfo that names no mob counts the event entity's own type
        // (CountInfo.java:58-64).
        let mobs = [
            nearby("minecraft:zombie", true, false),
            nearby("minecraft:zombie", true, false),
            nearby("minecraft:cow", false, true),
        ];
        let at = |kind: &str, condition: &str| {
            let text = format!(
                r#"[{{"mob": "{kind}", {condition}, "when": "onjoin", "result": "deny"}}]"#
            );
            let loaded = load(&text).expect("the file parses");
            decide_join(
                &loaded.rules,
                spawn_in_count(kind, &mobs, Some(1), Some(289)),
            )
        };

        assert_eq!(
            at("minecraft:zombie", r#""mincount": 2"#),
            Decision::Deny { rule: 0 },
            "two zombies"
        );
        assert_eq!(
            at("minecraft:zombie", r#""mincount": 3"#),
            Decision::Allow,
            "the cow is not a zombie"
        );
        assert_eq!(
            at("minecraft:cow", r#""mincount": 1"#),
            Decision::Deny { rule: 0 },
            "one cow"
        );
        assert_eq!(
            at("minecraft:cow", r#""mincount": 2"#),
            Decision::Allow,
            "the zombies are not cows"
        );
    }

    #[test]
    fn a_count_spec_names_its_own_mobs() {
        // CountInfo with `mob`: the listed types are summed
        // (CountInfo.java:65-78).
        let mobs = [
            nearby("minecraft:cow", false, true),
            nearby("minecraft:pig", false, true),
            nearby("minecraft:zombie", true, false),
        ];

        assert_eq!(
            decide_count(
                r#""mincount": {"amount": 2, "mob": ["minecraft:cow", "minecraft:pig"]}"#,
                &mobs
            ),
            Decision::Deny { rule: 0 },
            "the cow and the pig"
        );
        assert_eq!(
            decide_count(
                r#""mincount": {"amount": 3, "mob": ["minecraft:cow", "minecraft:pig"]}"#,
                &mobs
            ),
            Decision::Allow,
            "the zombie is not named"
        );
    }

    #[test]
    fn the_old_count_syntax_names_amount_and_mob() {
        // The pre-object syntax is the string "amount,mob"
        // (CountInfo.java:99-117); an id the game does not have counts
        // nothing (upstream drops the check instead, see notes.md).
        let mobs = nearby_many("minecraft:zombie", true, false, 2);

        assert_eq!(
            decide_count(r#""mincount": "2,minecraft:zombie""#, &mobs),
            Decision::Deny { rule: 0 }
        );
        assert_eq!(
            decide_count(r#""mincount": "3,minecraft:zombie""#, &mobs),
            Decision::Allow
        );
        assert_eq!(
            decide_count(r#""mincount": "2,minecraft:not_a_mob""#, &mobs),
            Decision::Allow,
            "an unknown id counts nothing"
        );
    }

    #[test]
    fn a_mod_count_counts_that_namespace() {
        // CountInfo with `mod` counts every mob of that namespace
        // (CountInfo.java:41-50).
        let mobs = [
            nearby("minecraft:zombie", true, false),
            nearby("minecraft:cow", false, true),
            nearby("incontrol:keeper", false, false),
        ];

        assert_eq!(
            decide_count(r#""mincount": {"amount": 2, "mod": "minecraft"}"#, &mobs),
            Decision::Deny { rule: 0 }
        );
        assert_eq!(
            decide_count(r#""mincount": {"amount": 3, "mod": "minecraft"}"#, &mobs),
            Decision::Allow,
            "the incontrol mob is another namespace"
        );
        assert_eq!(
            decide_count(r#""mincount": {"amount": 1, "mod": "incontrol"}"#, &mobs),
            Decision::Deny { rule: 0 }
        );
    }

    #[test]
    fn hostile_passive_and_all_select_by_class() {
        // CountInfo's hostile/passive/all forms use `instanceof Enemy`,
        // `instanceof Animal` and every mob (CountInfo.java:51-56).
        let mobs = [
            nearby("minecraft:zombie", true, false),
            nearby("minecraft:zombie", true, false),
            nearby("minecraft:cow", false, true),
        ];

        assert_eq!(
            decide_count(r#""mincount": {"amount": 2, "hostile": true}"#, &mobs),
            Decision::Deny { rule: 0 }
        );
        assert_eq!(
            decide_count(r#""mincount": {"amount": 3, "hostile": true}"#, &mobs),
            Decision::Allow,
            "the cow is not hostile"
        );
        assert_eq!(
            decide_count(r#""mincount": {"amount": 1, "passive": true}"#, &mobs),
            Decision::Deny { rule: 0 }
        );
        assert_eq!(
            decide_count(r#""mincount": {"amount": 2, "passive": true}"#, &mobs),
            Decision::Allow,
            "the zombies are not animals"
        );
        assert_eq!(
            decide_count(r#""mincount": {"amount": 3, "all": true}"#, &mobs),
            Decision::Deny { rule: 0 }
        );
        assert_eq!(
            decide_count(r#""mincount": {"amount": 4, "all": true}"#, &mobs),
            Decision::Allow
        );
    }

    #[test]
    fn per_player_and_per_chunk_scale_the_amount() {
        // CountInfo.getAmountAdjuster (CountInfo.java:83-93): perplayer
        // multiplies by the players, perchunk by the loaded chunks / 289.
        let mobs = nearby_many("minecraft:zombie", true, false, 6);
        let at = |condition: &str, players: Option<i32>, chunks: Option<i32>| {
            let text = format!(r#"[{{{condition}, "when": "onjoin", "result": "deny"}}]"#);
            let loaded = load(&text).expect("the file parses");
            decide_join(
                &loaded.rules,
                spawn_in_count("minecraft:zombie", &mobs, players, chunks),
            )
        };

        assert_eq!(
            at(r#""mincount": {"amount": 2, "perplayer": true}"#, Some(3), None),
            Decision::Deny { rule: 0 },
            "2 * 3 = 6"
        );
        assert_eq!(
            at(r#""mincount": {"amount": 2, "perplayer": true}"#, Some(4), None),
            Decision::Allow,
            "2 * 4 = 8"
        );
        assert_eq!(
            at(r#""mincount": {"amount": 2, "perchunk": true}"#, None, Some(578)),
            Decision::Deny { rule: 0 },
            "2 * 578 / 289 = 4"
        );
        assert_eq!(
            at(r#""mincount": {"amount": 2, "perchunk": true}"#, None, Some(1012)),
            Decision::Allow,
            "2 * 1012 / 289 = 7"
        );
    }

    #[test]
    fn an_unread_count_fails_closed() {
        // A scaling number that was not read makes the condition fail, never
        // count as 0 (which a 0 bound would match).
        let mobs = nearby_many("minecraft:zombie", true, false, 6);
        let scaled = load(
            r#"[{"mincount": {"amount": 0, "perplayer": true}, "result": "deny"}]"#,
        )
        .expect("the file parses");

        assert_eq!(
            decide_position(
                &scaled.rules,
                spawn_in_count("minecraft:zombie", &mobs, None, None)
            ),
            Decision::Allow,
            "no player count was read"
        );
        // Same for the mob list itself: an unread list never matches even a
        // 0 bound, while a read empty list does (0 >= 0).
        let zero = load(r#"[{"mincount": 0, "result": "deny"}]"#).expect("the file parses");
        let unread = Spawn {
            counts: Counts::default(),
            ..spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false)
        };

        assert_eq!(
            decide_position(&zero.rules, unread),
            Decision::Allow,
            "an unread mob list fails closed"
        );
        assert_eq!(
            decide_position(
                &zero.rules,
                spawn_in_count("minecraft:zombie", &[], None, None)
            ),
            Decision::Deny { rule: 0 },
            "a read empty list matches the 0 bound"
        );
    }

    #[test]
    fn a_malformed_count_is_skipped_with_a_warning() {
        // Upstream reports the error and adds no check, so the rule then
        // matches everything; the port skips the rule instead (deviation 2),
        // which can only deny less.
        for text in [
            r#"[{"mincount": "x"}]"#,
            r#"[{"mincount": {"perplayer": true}}]"#,
            r#"[{"mincount": {"amount": 1, "perplayer": true, "perchunk": true}}]"#,
            r#"[{"mincount": {"amount": 1, "mod": "minecraft", "mob": "minecraft:zombie"}}]"#,
            r#"[{"maxcount": {"amount": 1, "hostile": true, "passive": true}}]"#,
            r#"[{"maxcount": {"amount": 1, "all": true, "mob": "minecraft:zombie"}}]"#,
        ] {
            let loaded = load(text).expect("the file parses");
            assert!(loaded.rules.is_empty(), "{text}: {:?}", loaded.rules);
            assert!(
                loaded.warnings[0].contains("count"),
                "{text}: {:?}",
                loaded.warnings
            );
        }
    }

    #[test]
    fn a_count_is_read_at_every_moment() {
        // Upstream registers the count checks on the shared evaluator, so the
        // position and despawn rules read them too.
        let mobs = nearby_many("minecraft:zombie", true, false, 2);
        let position = load_one(
            r#"[{"mob": "minecraft:zombie", "maxcount": 3, "result": "deny"}]"#,
        );

        assert_eq!(
            decide_position(
                std::slice::from_ref(&position),
                spawn_in_count("minecraft:zombie", &mobs, Some(1), Some(289))
            ),
            Decision::Deny { rule: 0 }
        );
        let despawn = load_one(
            r#"[{"mob": "minecraft:zombie", "mincount": 2, "when": "despawn", "result": "deny"}]"#,
        );

        assert_eq!(
            decide_despawn(
                std::slice::from_ref(&despawn),
                spawn_in_count("minecraft:zombie", &mobs, Some(1), Some(289))
            ),
            DespawnDecision::Deny
        );
    }

    #[test]
    fn count_needs_names_what_to_gather() {
        let loaded = load(
            r#"[{"mincount": 2, "when": "onjoin"},
                {"maxcount": {"amount": 2, "perplayer": true}, "when": "onjoin"},
                {"mincount": {"amount": 2, "perchunk": true}, "when": "onjoin"},
                {"mincount": 2, "when": "despawn"}]"#,
        )
        .expect("the file parses");

        assert_eq!(
            count_needs(&loaded.rules, When::OnJoin),
            CountNeeds { mobs: true, players: true, chunks: true }
        );
        assert_eq!(
            count_needs(&loaded.rules, When::Despawn),
            CountNeeds { mobs: true, players: false, chunks: false }
        );
        assert_eq!(
            count_needs(&loaded.rules, When::Position),
            CountNeeds::default()
        );
    }

    #[test]
    fn a_count_condition_on_a_phases_rule_is_skipped() {
        // PhaseRule registers neither count key (its factory has no position
        // query either), so an entry naming one is unsupported and skipped.
        let loaded = phase_rules(r#"[{"name": "many", "conditions": {"mincount": 2}}]"#);

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["conditions.mincount".to_owned()]
        );
        assert_eq!(
            phases_after(&loaded.rules, phases(&[]), phase_query(0, 0)),
            phases(&[]),
            "a skipped rule leaves the phase alone"
        );
    }

    #[test]
    fn mob_counts_lists_one_row_per_type_sorted_by_id() {
        // Upstream's CmdList (/incontrol list) counts every Mob of the
        // player's own dimension by entity type and prints
        // "Mob <id>: <count>" per type; its Counter iterates a HashMap, so the
        // port sorts by id to keep the readout deterministic (notes.md records
        // the deviation). Several mobs of one type are one row with their sum.
        let mobs = [
            nearby("minecraft:zombie", true, false),
            nearby("minecraft:cow", false, true),
            nearby("minecraft:zombie", true, false),
            nearby("minecraft:sheep", false, true),
            nearby("minecraft:zombie", true, false),
        ];

        assert_eq!(
            mob_counts(&mobs),
            vec![
                ("minecraft:cow".to_owned(), 1),
                ("minecraft:sheep".to_owned(), 1),
                ("minecraft:zombie".to_owned(), 3),
            ],
            "one row per type, summed, sorted by id"
        );
        assert_eq!(mob_counts(&[]), Vec::new(), "an empty level lists nothing");
    }

    // ---- info (the /incontrol info command) ----

    #[test]
    fn info_lines_report_the_readable_reads() {
        // Upstream's CmdInfo (/incontrol info) prints the chunk's structure
        // references, "Light: <block>, sky: <sky>, full: <full>", the day
        // counter and "Current time is <t> (daytime: <t % 24000>)". The
        // structure lines and the `full` light are blocked at this pin (no
        // chunk-reference count read, no skyDarken probe), so the light line
        // carries the two readable layers and nothing is faked.
        assert_eq!(
            info_lines(Some(Light { block: 0, sky: 0 }), 4, Some(6000)),
            vec![
                "Light: 0, sky: 0".to_owned(),
                "Current day is 4".to_owned(),
                "Current time is 6000 (daytime: 6000)".to_owned(),
            ]
        );
        // The raw time keeps counting past 24000 (the clock does not wrap);
        // the daytime is Java's remainder of it.
        assert_eq!(
            info_lines(Some(Light { block: 14, sky: 0 }), 5, Some(30000)),
            vec![
                "Light: 14, sky: 0".to_owned(),
                "Current day is 5".to_owned(),
                "Current time is 30000 (daytime: 6000)".to_owned(),
            ]
        );
        // An unread light or clock is said so, never faked: a stale level
        // answers nothing, and the day counter is port state that always reads.
        assert_eq!(
            info_lines(None, 0, None),
            vec![
                "Light: unread, sky: unread".to_owned(),
                "Current day is 0".to_owned(),
                "Current time is unread".to_owned(),
            ]
        );
    }

    // ---- kill (the /incontrol kill command) ----

    /// One entity the kill filter reads, as the glue gathers it.
    fn killable(kind: &str, player: bool, enemy: bool, animal: bool) -> KillCandidate {
        KillCandidate {
            kind: kind.to_owned(),
            player,
            enemy,
            animal,
        }
    }

    #[test]
    fn kill_all_takes_every_entity_but_a_player() {
        // Upstream's `all` is `!(input instanceof Player)`
        // (CmdKillMobs.java:run): the player survives and every other entity -
        // mob or not, hostile or passive - is taken.
        let all = KillFilter::parse("all");

        assert!(all.matches(&killable("minecraft:zombie", false, true, false)));
        assert!(all.matches(&killable("minecraft:cow", false, false, true)));
        assert!(
            all.matches(&killable("minecraft:item", false, false, false)),
            "an item entity is an entity too"
        );
        assert!(
            !all.matches(&killable("minecraft:player", true, false, false)),
            "the player is spared"
        );
    }

    #[test]
    fn kill_hostile_and_passive_split_by_class() {
        // Upstream reads `input instanceof Enemy` for hostile and
        // `input instanceof Animal && !(input instanceof Enemy)` for passive
        // (CmdKillMobs.java:run): a mob that is both is hostile only.
        let hostile = KillFilter::parse("hostile");
        let passive = KillFilter::parse("passive");
        let hoglin = killable("minecraft:hoglin", false, true, true);

        assert!(hostile.matches(&killable("minecraft:zombie", false, true, false)));
        assert!(!passive.matches(&killable("minecraft:zombie", false, true, false)));
        assert!(passive.matches(&killable("minecraft:cow", false, false, true)));
        assert!(!hostile.matches(&killable("minecraft:cow", false, false, true)));
        assert!(hostile.matches(&hoglin), "an Enemy animal is hostile");
        assert!(!passive.matches(&hoglin), "passive excludes an Enemy");
        assert!(!hostile.matches(&killable("minecraft:item", false, false, false)));
        assert!(!passive.matches(&killable("minecraft:item", false, false, false)));
    }

    #[test]
    fn kill_entity_is_the_rest_but_never_a_player() {
        // Upstream's `entity` is `!(input instanceof Animal) &&
        // !(input instanceof Player)` (CmdKillMobs.java:run): monsters and
        // the non-mob entities, never an animal, never the player.
        let entity = KillFilter::parse("entity");

        assert!(entity.matches(&killable("minecraft:zombie", false, true, false)));
        assert!(entity.matches(&killable("minecraft:item", false, false, false)));
        assert!(!entity.matches(&killable("minecraft:cow", false, false, true)));
        assert!(!entity.matches(&killable("minecraft:player", true, false, false)));
    }

    #[test]
    fn kill_type_matches_the_full_entity_id_only() {
        // Upstream compares the registry key's full string with `equals`
        // (CmdKillMobs.java:run), so a bare name never matches.
        let cow = killable("minecraft:cow", false, false, true);

        assert!(KillFilter::parse("minecraft:cow").matches(&cow));
        assert!(!KillFilter::parse("cow").matches(&cow));
        assert!(!KillFilter::parse("minecraft:pig").matches(&cow));
    }

    fn block_facts(
        id: &str,
        properties: &[(&str, &str)],
        defaults: &[(&str, &str)],
        in_tags: &[&str],
    ) -> BlockFacts {
        BlockFacts {
            present: true,
            id: id.to_owned(),
            properties: properties
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            defaults: defaults
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            in_tags: in_tags.iter().map(|tag| (*tag).to_owned()).collect(),
        }
    }

    /// A vertical column as the blocktest scan reads it: y offsets become
    /// `Offset([0, y, 0])` keys.
    fn vertical(column: &[(i32, BlockFacts)]) -> Vec<(BlockReadKey, BlockFacts)> {
        column
            .iter()
            .map(|(offset, facts)| (BlockReadKey::Offset([0, *offset, 0]), facts.clone()))
            .collect()
    }

    fn spawn_at_block<'a>(column: &'a [(BlockReadKey, BlockFacts)]) -> Spawn<'a> {
        Spawn {
            block_column: column,
            ..spawn(
                "minecraft:overworld",
                "minecraft:zombie",
                [0.0, 64.0, 0.0],
                false,
            )
        }
    }

    #[test]
    fn a_block_rule_matches_the_block_below_the_position() {
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "block": "minecraft:stone", "when": "onjoin", "result": "deny"}]"#,
        );
        let stone = [(0, block_facts("minecraft:stone", &[], &[], &[]))];
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&vertical(&stone))),
            Decision::Deny { rule: 0 }
        );
        let glass = [(0, block_facts("minecraft:glass", &[], &[], &[]))];
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&vertical(&glass))),
            Decision::Allow
        );
        // An unread position never matches.
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&vertical(&[]))),
            Decision::Allow
        );
    }

    #[test]
    fn a_block_offset_moves_the_read_position() {
        let column = [
            (
                BlockReadKey::Offset([0, 0, 0]),
                block_facts("minecraft:glass", &[], &[], &[]),
            ),
            (
                BlockReadKey::Offset([0, -1, 0]),
                block_facts("minecraft:stone", &[], &[], &[]),
            ),
        ];
        // No offset: the valid position is the glass, so a stone rule allows.
        let plain = load_one(
            r#"[{"mob": "minecraft:zombie", "block": "minecraft:stone", "when": "onjoin", "result": "deny"}]"#,
        );
        assert_eq!(
            decide_join(std::slice::from_ref(&plain), spawn_at_block(&column)),
            Decision::Allow
        );
        // The offset reaches the stone one below, so the same rule denies.
        let shifted = load_one(
            r#"[{"mob": "minecraft:zombie", "block": "minecraft:stone", "blockoffset": {"y": -1}, "when": "onjoin", "result": "deny"}]"#,
        );
        assert_eq!(
            decide_join(std::slice::from_ref(&shifted), spawn_at_block(&column)),
            Decision::Deny { rule: 0 }
        );
        // Upstream reads the axes from an `offset` object when it has one.
        let nested = load_one(
            r#"[{"mob": "minecraft:zombie", "block": "minecraft:stone", "blockoffset": {"offset": {"y": -1}}, "when": "onjoin", "result": "deny"}]"#,
        );
        assert_eq!(
            decide_join(std::slice::from_ref(&nested), spawn_at_block(&column)),
            Decision::Deny { rule: 0 }
        );
    }

    #[test]
    fn a_block_offset_reads_each_axis() {
        let rule = load_one(
            r#"[{"block": "minecraft:stone", "blockoffset": {"offset": {"x": 2, "z": -3}}, "when": "onjoin", "result": "deny"}]"#,
        );
        let shifted = [(
            BlockReadKey::Offset([2, 0, -3]),
            block_facts("minecraft:stone", &[], &[], &[]),
        )];
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&shifted)),
            Decision::Deny { rule: 0 }
        );
        let unshifted = [(
            BlockReadKey::Offset([0, 0, 0]),
            block_facts("minecraft:stone", &[], &[], &[]),
        )];
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&unshifted)),
            Decision::Allow
        );
    }

    #[test]
    fn a_block_offset_look_reads_the_view_ray_key() {
        let rule = load_one(
            r#"[{"block": "minecraft:stone", "blockoffset": {"look": true, "y": -1}, "when": "onjoin", "result": "deny"}]"#,
        );
        // The Look entry holds the stone while the plain offset holds glass:
        // only the view-ray entry may decide.
        let column = [
            (
                BlockReadKey::Offset([0, -1, 0]),
                block_facts("minecraft:glass", &[], &[], &[]),
            ),
            (
                BlockReadKey::Look([0, -1, 0]),
                block_facts("minecraft:stone", &[], &[], &[]),
            ),
        ];
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&column)),
            Decision::Deny { rule: 0 }
        );
        let plain_only = [(
            BlockReadKey::Offset([0, -1, 0]),
            block_facts("minecraft:stone", &[], &[], &[]),
        )];
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&plain_only)),
            Decision::Allow,
            "a look rule never reads the plain offset entry"
        );
    }

    #[test]
    fn a_block_offset_does_not_move_a_blocktest_scan() {
        // Upstream consumes BLOCKOFFSET inside the BLOCK handler only
        // (`addBlocksCheck`), so a blocktest scan keeps its own distbelow.
        let rule = load_one(
            r#"[{"blocktest": [{"block": "minecraft:stone", "distbelow": 1}], "blockoffset": {"y": -5}, "when": "onjoin", "result": "deny"}]"#,
        );
        let column = [
            (
                BlockReadKey::Offset([0, -1, 0]),
                block_facts("minecraft:air", &[], &[], &[]),
            ),
            (
                BlockReadKey::Offset([0, -5, 0]),
                block_facts("minecraft:stone", &[], &[], &[]),
            ),
        ];
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&column)),
            Decision::Allow
        );
    }

    #[test]
    fn a_block_offset_without_a_block_condition_is_ignored() {
        // Upstream consumes BLOCKOFFSET inside the BLOCK handler, so a rule
        // with no `block` never reads it (AttributeMap leaves it unconsumed).
        let loaded = load(
            r#"[{"mob": "minecraft:zombie", "blockoffset": {"y": -1}, "when": "onjoin", "result": "deny"}]"#,
        )
        .expect("the file parses");
        assert!(loaded.rules[0].unsupported.is_empty());
        assert_eq!(
            decide_join(&loaded.rules, spawn_at_block(&[])),
            Decision::Deny { rule: 0 }
        );
    }

    #[test]
    fn a_malformed_block_offset_skips_the_rule_with_a_warning() {
        for (text, reason) in [
            (
                r#"[{"block": "minecraft:stone", "blockoffset": "0,-1,0"}]"#,
                "`blockoffset` must be an object",
            ),
            (
                r#"[{"block": "minecraft:stone", "blockoffset": 5}]"#,
                "`blockoffset` must be an object",
            ),
            (
                r#"[{"block": "minecraft:stone", "blockoffset": {"y": "down"}}]"#,
                "`y` must be a number",
            ),
            (
                r#"[{"block": "minecraft:stone", "blockoffset": {"offset": 2}}]"#,
                "`blockoffset.offset` must be an object",
            ),
        ] {
            let loaded = load(text).expect("the file parses");
            assert!(loaded.rules.is_empty(), "{text}: {:?}", loaded.rules);
            assert!(
                loaded.warnings[0].contains(reason),
                "{text}: {:?}",
                loaded.warnings
            );
        }
    }

    #[test]
    fn a_block_list_matches_any_of_its_entries() {
        let rule = load_one(
            r#"[{"block": ["minecraft:stone", "minecraft:glass"], "when": "onjoin", "result": "deny"}]"#,
        );
        let glass = [(0, block_facts("minecraft:glass", &[], &[], &[]))];
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&vertical(&glass))),
            Decision::Deny { rule: 0 }
        );
        let dirt = [(0, block_facts("minecraft:dirt", &[], &[], &[]))];
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&vertical(&dirt))),
            Decision::Allow
        );
    }

    #[test]
    fn a_block_tag_matches_its_members() {
        let rule = load_one(
            r#"[{"block": "tag:minecraft:base_stone_overworld", "when": "onjoin", "result": "deny"}]"#,
        );
        let member = [(
            0,
            block_facts(
                "minecraft:stone",
                &[],
                &[],
                &["minecraft:base_stone_overworld"],
            ),
        )];
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&vertical(&member))),
            Decision::Deny { rule: 0 }
        );
        let stranger = [(0, block_facts("minecraft:glass", &[], &[], &[]))];
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&vertical(&stranger))),
            Decision::Allow
        );
        // The object form reads the same tag, and a bare tag gains
        // `minecraft:`.
        let object = load_one(
            r#"[{"block": {"tag": "base_stone_overworld"}, "when": "onjoin", "result": "deny"}]"#,
        );
        assert_eq!(
            decide_join(std::slice::from_ref(&object), spawn_at_block(&vertical(&member))),
            Decision::Deny { rule: 0 }
        );
    }

    #[test]
    fn a_block_state_compares_the_whole_state() {
        let rule = load_one(
            r#"[{"block": {"block": "minecraft:oak_stairs", "properties": [{"name": "facing", "value": "east"}]}, "when": "onjoin", "result": "deny"}]"#,
        );
        let stairs = |facing: &str, half: &str| {
            [(
                0,
                block_facts(
                    "minecraft:oak_stairs",
                    &[("facing", facing), ("half", half)],
                    &[("facing", "north"), ("half", "bottom")],
                    &[],
                ),
            )]
        };
        let exact = stairs("east", "bottom");
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&vertical(&exact))),
            Decision::Deny { rule: 0 }
        );
        // The named property matches but the rest of the state is not the
        // default state upstream builds: no match.
        let other_half = stairs("east", "top");
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&vertical(&other_half))),
            Decision::Allow
        );
        let other_facing = stairs("west", "bottom");
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&vertical(&other_facing))),
            Decision::Allow
        );
        // A named property the block does not have is ignored, as upstream's
        // loop over the block's own properties ignores it.
        let extra = load_one(
            r#"[{"block": {"block": "minecraft:oak_stairs", "properties": [{"name": "bogus", "value": "x"}, {"name": "facing", "value": "east"}]}, "when": "onjoin", "result": "deny"}]"#,
        );
        assert_eq!(
            decide_join(std::slice::from_ref(&extra), spawn_at_block(&vertical(&exact))),
            Decision::Deny { rule: 0 }
        );
    }

    #[test]
    fn a_block_mod_filter_reads_the_namespace() {
        let rule = load_one(
            r#"[{"block": {"block": "stone", "mod": "minecraft"}, "when": "onjoin", "result": "deny"}]"#,
        );
        let stone = [(0, block_facts("minecraft:stone", &[], &[], &[]))];
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&vertical(&stone))),
            Decision::Deny { rule: 0 }
        );
        let other = load_one(
            r#"[{"block": {"block": "stone", "mod": "other"}, "when": "onjoin", "result": "deny"}]"#,
        );
        assert_eq!(
            decide_join(std::slice::from_ref(&other), spawn_at_block(&vertical(&stone))),
            Decision::Allow
        );
    }

    #[test]
    fn a_blocktest_scans_its_distance_settings() {
        let rule = load_one(
            r#"[{"blocktest": [{"block": "minecraft:stone", "distbelow": 1}], "when": "onjoin", "result": "deny"}]"#,
        );
        let below_stone = [(-1, block_facts("minecraft:stone", &[], &[], &[]))];
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&vertical(&below_stone))),
            Decision::Deny { rule: 0 }
        );
        // Offset 0 is skipped: the valid position itself never counts.
        let at_zero = [(0, block_facts("minecraft:stone", &[], &[], &[]))];
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&vertical(&at_zero))),
            Decision::Allow
        );
        let below_air = [(-1, block_facts("minecraft:air", &[], &[], &[]))];
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&vertical(&below_air))),
            Decision::Allow
        );
        // distabove scans upward.
        let above = load_one(
            r#"[{"blocktest": [{"block": "minecraft:stone", "distbelow": 0, "distabove": 2}], "when": "onjoin", "result": "deny"}]"#,
        );
        let two_up = [(2, block_facts("minecraft:stone", &[], &[], &[]))];
        assert_eq!(
            decide_join(std::slice::from_ref(&above), spawn_at_block(&vertical(&two_up))),
            Decision::Deny { rule: 0 }
        );
    }

    #[test]
    fn a_blocktest_onlyair_stops_at_a_solid_block() {
        let column = [
            (-2, block_facts("minecraft:dirt", &[], &[], &[])),
            (-1, block_facts("minecraft:stone", &[], &[], &[])),
        ];
        let only = load_one(
            r#"[{"blocktest": [{"block": "minecraft:stone", "distbelow": 2, "onlyair": true}], "when": "onjoin", "result": "deny"}]"#,
        );
        assert_eq!(
            decide_join(std::slice::from_ref(&only), spawn_at_block(&vertical(&column))),
            Decision::Allow,
            "the dirt at -2 stops the scan before the stone at -1"
        );
        let plain = load_one(
            r#"[{"blocktest": [{"block": "minecraft:stone", "distbelow": 2}], "when": "onjoin", "result": "deny"}]"#,
        );
        assert_eq!(
            decide_join(std::slice::from_ref(&plain), spawn_at_block(&vertical(&column))),
            Decision::Deny { rule: 0 }
        );
    }

    #[test]
    fn a_block_is_read_at_its_own_moment() {
        let rule =
            load_one(r#"[{"block": "minecraft:stone", "when": "despawn", "result": "deny"}]"#);
        let stone = [(0, block_facts("minecraft:stone", &[], &[], &[]))];
        assert_eq!(
            decide_despawn(std::slice::from_ref(&rule), spawn_at_block(&vertical(&stone))),
            DespawnDecision::Deny
        );
        assert_eq!(
            decide_join(std::slice::from_ref(&rule), spawn_at_block(&vertical(&stone))),
            Decision::Allow
        );
    }

    #[test]
    fn block_needs_names_what_a_moment_reads() {
        let loaded = load(
            r#"[{"block": "minecraft:stone", "when": "onjoin"},
                {"blocktest": [{"block": "minecraft:stone", "distbelow": 3, "distabove": 1}], "when": "onjoin"},
                {"block": "minecraft:stone", "blockoffset": {"y": -2}, "when": "onjoin"},
                {"block": "minecraft:stone", "when": "despawn"},
                {"some_unknown_key": 1, "block": "minecraft:stone", "when": "onjoin"}]"#,
        )
        .expect("the file parses");
        assert_eq!(
            block_needs(&loaded.rules, When::OnJoin),
            BlockNeeds {
                reads: vec![
                    BlockReadKey::Offset([0, 0, 0]),
                    BlockReadKey::Offset([0, -2, 0])
                ],
                below: -3,
                above: 1
            }
        );
        assert_eq!(
            block_needs(&loaded.rules, When::Despawn),
            BlockNeeds {
                reads: vec![BlockReadKey::Offset([0, 0, 0])],
                below: 0,
                above: 0
            }
        );
        assert_eq!(
            block_needs(&loaded.rules, When::Finalize),
            BlockNeeds::default()
        );
    }

    #[test]
    fn block_tags_collects_both_keys_sorted() {
        let loaded = load(
            r#"[{"block": "tag:minecraft:base_stone_overworld", "when": "onjoin"},
                {"blocktest": [{"tag": "minecraft:ores"}], "when": "onjoin"},
                {"block": ["tag:minecraft:base_stone_overworld"], "when": "onjoin"},
                {"block": "tag:minecraft:ores", "when": "despawn"}]"#,
        )
        .expect("the file parses");
        assert_eq!(
            block_tags(&loaded.rules, When::OnJoin),
            vec![
                "minecraft:base_stone_overworld".to_owned(),
                "minecraft:ores".to_owned()
            ]
        );
        assert_eq!(
            block_tags(&loaded.rules, When::Despawn),
            vec!["minecraft:ores".to_owned()]
        );
    }

    #[test]
    fn a_block_condition_on_a_phases_rule_is_skipped() {
        let loaded = phase_rules(
            r#"[{"name": "blk", "conditions": {"block": "minecraft:stone"}},
                {"name": "bt", "conditions": {"blocktest": [{"block": "minecraft:stone"}]}}]"#,
        );

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["conditions.block".to_owned()]
        );
        assert_eq!(
            loaded.rules[1].unsupported,
            vec!["conditions.blocktest".to_owned()]
        );
    }

    #[test]
    fn a_malformed_block_entry_skips_the_rule_with_a_warning() {
        for text in [
            r#"[{"block": 5}]"#,
            r#"[{"block": [5]}]"#,
            r#"[{"blocktest": [5]}]"#,
            r#"[{"block": {"block": "minecraft:stone", "properties": "east"}}]"#,
        ] {
            let loaded = load(text).expect("the file parses");
            assert!(loaded.rules.is_empty(), "{text}: {:?}", loaded.rules);
            assert!(
                loaded.warnings[0].contains("block"),
                "{text}: {:?}",
                loaded.warnings
            );
        }
    }

    #[test]
    fn a_block_energy_or_contains_filter_makes_the_rule_inert() {
        let loaded = load(
            r#"[{"block": {"block": "minecraft:stone", "energy": ">0"}, "when": "onjoin"},
                {"block": {"block": "minecraft:stone", "contains": "minecraft:diamond"}, "when": "onjoin"}]"#,
        )
        .expect("the file parses");

        assert_eq!(
            loaded.rules[0].unsupported,
            vec!["block energy (no block-entity energy read)".to_owned()]
        );
        assert_eq!(
            loaded.rules[1].unsupported,
            vec!["block contains (no block-entity inventory read)".to_owned()]
        );
        // An inert rule never matches, even with a matching block.
        let stone = [(0, block_facts("minecraft:stone", &[], &[], &[]))];
        assert_eq!(
            decide_join(&loaded.rules, spawn_at_block(&vertical(&stone))),
            Decision::Allow
        );
    }

    /// A spawn whose event entity carries these tags, as the glue reads them
    /// (`scoreboardtags_all`/`scoreboardtags_any` read it).
    fn spawn_in_tags<'a>(tags: Option<&'a [String]>) -> Spawn<'a> {
        Spawn {
            entity_tags: tags,
            ..spawn("minecraft:the_end", "minecraft:zombie", [0.0, 64.0, 0.0], false)
        }
    }

    #[test]
    fn a_scoreboard_tags_all_condition_needs_every_named_tag() {
        // Upstream's addAllScoreboardTagsCheck (GenericRuleEvaluator.java:590-600):
        // for a LivingEntity, `living.getTags().containsAll(tags)`; any other
        // entity answers false. The glue reads the event entity's tags and
        // hands them here; an unread entity never matches.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "scoreboardtags_all": ["incontrol-a", "incontrol-b"], "when": "onjoin", "result": "deny"}]"#,
        );

        assert_eq!(
            rule.scoreboard_tags_all.as_deref(),
            Some(&["incontrol-a".to_owned(), "incontrol-b".to_owned()][..])
        );
        let decide = |read: Option<&[String]>| {
            decide_join(std::slice::from_ref(&rule), spawn_in_tags(read))
        };
        let both = ["incontrol-a".to_owned(), "incontrol-b".to_owned()];
        let one = ["incontrol-a".to_owned()];
        let more = [
            "incontrol-a".to_owned(),
            "incontrol-b".to_owned(),
            "incontrol-c".to_owned(),
        ];

        assert_eq!(
            decide(Some(&both)),
            Decision::Deny { rule: 0 },
            "every named tag matches"
        );
        assert_eq!(
            decide(Some(&one)),
            Decision::Allow,
            "a missing tag does not"
        );
        assert_eq!(
            decide(Some(&more)),
            Decision::Deny { rule: 0 },
            "an extra tag is harmless"
        );
        assert_eq!(decide(Some(&[])), Decision::Allow, "no tag does not");
        assert_eq!(
            decide(None),
            Decision::Allow,
            "an unread entity never matches"
        );

        // An empty list is vacuously contained (upstream's containsAll).
        let empty =
            load_one(r#"[{"scoreboardtags_all": [], "when": "onjoin", "result": "deny"}]"#);
        assert_eq!(
            decide_join(std::slice::from_ref(&empty), spawn_in_tags(Some(&[]))),
            Decision::Deny { rule: 0 }
        );
    }

    #[test]
    fn a_scoreboard_tags_any_condition_needs_one_named_tag() {
        // Upstream's addAnyScoreboardTagsCheck (GenericRuleEvaluator.java:601-611):
        // for a LivingEntity, any of its tags in the rule's set; any other
        // entity answers false.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "scoreboardtags_any": ["incontrol-a", "incontrol-b"], "when": "onjoin", "result": "deny"}]"#,
        );
        let decide = |read: Option<&[String]>| {
            decide_join(std::slice::from_ref(&rule), spawn_in_tags(read))
        };
        let first = ["incontrol-a".to_owned()];
        let second = ["incontrol-b".to_owned()];
        let other = ["incontrol-c".to_owned()];

        assert_eq!(
            decide(Some(&first)),
            Decision::Deny { rule: 0 },
            "the first named tag matches"
        );
        assert_eq!(
            decide(Some(&second)),
            Decision::Deny { rule: 0 },
            "the second named tag matches"
        );
        assert_eq!(
            decide(Some(&other)),
            Decision::Allow,
            "another tag does not"
        );
        assert_eq!(decide(Some(&[])), Decision::Allow, "no tag does not");
        assert_eq!(
            decide(None),
            Decision::Allow,
            "an unread entity never matches"
        );
    }

    #[test]
    fn a_malformed_scoreboard_tags_value_skips_the_rule_with_a_warning() {
        for text in [
            r#"[{"scoreboardtags_all": 5}]"#,
            r#"[{"scoreboardtags_any": [5]}]"#,
        ] {
            let loaded = load(text).expect("the file parses");
            assert!(loaded.rules.is_empty(), "{text}: {:?}", loaded.rules);
            assert!(
                loaded.warnings[0].contains("scoreboardtags"),
                "{text}: {:?}",
                loaded.warnings
            );
        }
    }

    #[test]
    fn a_phases_json_scoreboard_tags_rule_is_skipped() {
        // Upstream's PhaseRule factory registers no SCOREBOARDTAGS key, so a
        // phases.json entry naming one is recorded unsupported and the rule
        // is skipped - the port's policy for unreadable conditions.
        let loaded = phase_rules(
            r#"[{"name": "sblt", "conditions": {"scoreboardtags_all": ["incontrol-a"], "scoreboardtags_any": ["incontrol-b"]}}]"#,
        );

        assert_eq!(
            loaded.rules[0].unsupported,
            vec![
                "conditions.scoreboardtags_all".to_owned(),
                "conditions.scoreboardtags_any".to_owned()
            ]
        );
        assert_eq!(
            phases_after(
                &loaded.rules,
                phases(&[]),
                PhaseQuery {
                    day_time: 0,
                    day_counter: 0,
                    weather: Weather::default(),
                    difficulty: None,
                },
            ),
            phases(&[]),
            "a skipped rule adds no phase"
        );
    }

    /// A spawn with the event entity's class and baby facts set, as the glue
    /// reads them for the `hostile`/`passive`/`baby` conditions.
    fn spawn_as<'a>(
        mob: &'a str,
        enemy: Option<bool>,
        animal: Option<bool>,
        baby: Option<bool>,
    ) -> Spawn<'a> {
        Spawn {
            enemy,
            animal,
            baby,
            ..spawn("minecraft:overworld", mob, [0.0, 64.0, 0.0], false)
        }
    }

    #[test]
    fn mob_class_conditions_parse_as_booleans() {
        // Upstream's HOSTILE, PASSIVE and BABY are boolean attributes
        // (GenericRuleEvaluator.addHostileCheck/addPassiveCheck/addBabyCheck).
        let rule = load_one(r#"[{"hostile": true, "passive": false, "baby": true}]"#);

        assert_eq!(rule.hostile, Some(true));
        assert_eq!(rule.passive, Some(false));
        assert_eq!(rule.baby, Some(true));
        assert!(rule.unsupported.is_empty(), "{:?}", rule.unsupported);
    }

    #[test]
    fn a_non_boolean_mob_class_condition_skips_the_rule_with_a_warning() {
        // `hostile`, `passive` and `baby` are boolean keys; any other JSON
        // type is malformed, and the port's policy is to skip the rule with a
        // warning rather than guess a truthiness.
        for text in [
            r#"[{"hostile": "yes"}]"#,
            r#"[{"passive": 1}]"#,
            r#"[{"baby": "true"}]"#,
        ] {
            let loaded = load(text).expect("the file parses");

            assert!(loaded.rules.is_empty(), "{text}: {:?}", loaded.rules);
            assert!(
                loaded.warnings[0].contains("must be true or false"),
                "{text}: {:?}",
                loaded.warnings
            );
        }
    }

    #[test]
    fn hostile_and_passive_follow_the_enemy_and_animal_classes() {
        // Upstream reads `instanceof Enemy` for hostile and
        // `instanceof Animal && !instanceof Enemy` for passive
        // (GenericRuleEvaluator.addHostileCheck/addPassiveCheck): a mob that is
        // both (a hoglin) is hostile and never passive.
        let hostile = load_one(r#"[{"hostile": true, "when": "onjoin", "result": "deny"}]"#);
        let not_hostile = load_one(r#"[{"hostile": false, "when": "onjoin", "result": "deny"}]"#);
        let passive = load_one(r#"[{"passive": true, "when": "onjoin", "result": "deny"}]"#);
        let not_passive = load_one(r#"[{"passive": false, "when": "onjoin", "result": "deny"}]"#);
        let denies = |rule: &Rule, (enemy, animal)| {
            matches!(
                decide_join(
                    std::slice::from_ref(rule),
                    spawn_as("minecraft:zombie", enemy, animal, None),
                ),
                Decision::Deny { .. }
            )
        };
        let zombie = (Some(true), Some(false));
        let cow = (Some(false), Some(true));
        let hoglin = (Some(true), Some(true));
        let item = (Some(false), Some(false));
        let unread = (None, None);

        assert!(denies(&hostile, zombie));
        assert!(!denies(&not_hostile, zombie));
        assert!(!denies(&passive, zombie));
        assert!(denies(&not_passive, zombie));
        assert!(!denies(&hostile, cow));
        assert!(denies(&not_hostile, cow));
        assert!(denies(&passive, cow));
        assert!(!denies(&not_passive, cow));
        assert!(denies(&hostile, hoglin), "an Enemy animal is hostile");
        assert!(!denies(&passive, hoglin), "passive excludes an Enemy");
        // A non-animal, non-enemy entity (an item): both negations match.
        assert!(!denies(&hostile, item));
        assert!(denies(&not_hostile, item));
        assert!(!denies(&passive, item));
        assert!(denies(&not_passive, item));
        // An unread class never matches either direction (the port's rule
        // for every unread condition).
        for rule in [&hostile, &not_hostile, &passive, &not_passive] {
            assert!(!denies(rule, unread));
        }
    }

    #[test]
    fn baby_matches_only_a_read_baby_state() {
        // Upstream's addBabyCheck is `entity instanceof LivingEntity living ?
        // living.isBaby() == baby : false`: a non-living (or unread) entity
        // matches neither direction.
        let wants_baby = load_one(r#"[{"baby": true, "when": "onjoin", "result": "deny"}]"#);
        let wants_adult = load_one(r#"[{"baby": false, "when": "onjoin", "result": "deny"}]"#);
        let denies = |rule: &Rule, baby: Option<bool>| {
            matches!(
                decide_join(
                    std::slice::from_ref(rule),
                    spawn_as("minecraft:zombie", Some(true), Some(false), baby),
                ),
                Decision::Deny { .. }
            )
        };

        assert!(denies(&wants_baby, Some(true)));
        assert!(!denies(&wants_baby, Some(false)));
        assert!(!denies(&wants_baby, None));
        assert!(denies(&wants_adult, Some(false)));
        assert!(!denies(&wants_adult, Some(true)));
        assert!(
            !denies(&wants_adult, None),
            "a non-living entity matches neither direction"
        );
    }

    #[test]
    fn a_phases_json_mob_class_rule_is_skipped() {
        // Upstream's PhaseRule factory registers none of HOSTILE, PASSIVE or
        // BABY, so an entry naming them is recorded unsupported and skipped -
        // the port's policy for unreadable conditions.
        let loaded = phase_rules(
            r#"[{"name": "classes", "conditions": {"hostile": true, "passive": true, "baby": true}}]"#,
        );

        assert_eq!(
            loaded.rules[0].unsupported,
            vec![
                "conditions.hostile".to_owned(),
                "conditions.passive".to_owned(),
                "conditions.baby".to_owned()
            ]
        );
        assert_eq!(
            phases_after(&loaded.rules, phases(&[]), phase_query(0, 0)),
            phases(&[]),
            "a skipped rule adds no phase"
        );
    }

    /// A spawn carrying one clock read, for the `time`/`mintime`/`maxtime`
    /// conditions.
    fn spawn_at_time(day_time: Option<i64>) -> Spawn<'static> {
        Spawn {
            day_time,
            ..spawn("minecraft:overworld", "minecraft:zombie", [0.0, 64.0, 0.0], false)
        }
    }

    #[test]
    fn a_time_expression_matches_the_time_of_day() {
        // Upstream's addTimeCheck parses `time` with Tools.parseExpression
        // (the `number` grammar) and tests `(int)(dayTime % 24000)`.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "time": "ge(12000)", "when": "onjoin", "result": "deny"}]"#,
        );
        let at = |day: Option<i64>| decide_join(std::slice::from_ref(&rule), spawn_at_time(day));

        assert_eq!(at(Some(1000)), Decision::Allow);
        assert_eq!(at(Some(11999)), Decision::Allow);
        assert_eq!(at(Some(12000)), Decision::Deny { rule: 0 });
        assert_eq!(at(Some(14000)), Decision::Deny { rule: 0 });
        // The clock wraps to the day: 25,000 ticks is 1,000.
        assert_eq!(at(Some(25000)), Decision::Allow);
        assert_eq!(at(None), Decision::Allow, "an unread clock never matches");
    }

    #[test]
    fn min_and_max_time_bound_the_window_inclusively() {
        // Upstream's addMinTimeCheck/addMaxTimeCheck: `>= mintime` and
        // `<= maxtime` over `dayTime % 24000`.
        let rule = load_one(
            r#"[{"mob": "minecraft:zombie", "mintime": 0, "maxtime": 12000, "when": "onjoin", "result": "deny"}]"#,
        );
        let at = |day: Option<i64>| decide_join(std::slice::from_ref(&rule), spawn_at_time(day));

        assert_eq!(at(Some(0)), Decision::Deny { rule: 0 });
        assert_eq!(
            at(Some(12000)),
            Decision::Deny { rule: 0 },
            "the maximum is inclusive"
        );
        assert_eq!(at(Some(12001)), Decision::Allow);
        assert_eq!(at(Some(14000)), Decision::Allow);
        // The clock wraps: 24,000 is time 0 again.
        assert_eq!(at(Some(24000)), Decision::Deny { rule: 0 });
        assert_eq!(at(Some(26000)), Decision::Deny { rule: 0 });
        assert_eq!(at(None), Decision::Allow);
    }

    #[test]
    fn a_malformed_time_value_skips_the_rule_with_a_warning() {
        // The port's policy for a malformed rule: skipped with a warning,
        // where upstream drops the check and the rule then matches everything
        // (addTimeCheck adds no check when Tools.parseExpression returns null).
        for (text, marker) in [
            (r#"[{"time": "bigger(2)"}]"#, "bigger(2)"),
            (r#"[{"mintime": "noon"}]"#, "mintime"),
            (r#"[{"maxtime": true}]"#, "maxtime"),
        ] {
            let loaded = load(text).expect("the file parses");

            assert!(loaded.rules.is_empty(), "{text}: {:?}", loaded.rules);
            assert!(
                loaded.warnings[0].contains(marker),
                "{text}: {:?}",
                loaded.warnings
            );
        }
    }

    #[test]
    fn a_time_condition_is_read_at_every_moment() {
        // The level clock is readable at every moment: one rule per moment
        // with a matching window decides at each, and the same rules at night
        // decide nothing.
        let loaded = load(
            r#"[
                {"mob": "minecraft:zombie", "mintime": 0, "maxtime": 12000, "when": "onjoin", "result": "deny"},
                {"mob": "minecraft:zombie", "mintime": 0, "maxtime": 12000, "when": "position", "result": "deny"},
                {"mob": "minecraft:zombie", "mintime": 0, "maxtime": 12000, "when": "despawn", "result": "deny"},
                {"mob": "minecraft:zombie", "mintime": 0, "maxtime": 12000, "when": "finalize", "result": "deny"}
            ]"#,
        )
        .expect("the file parses");
        let day = Some(1000);
        let night = Some(14000);

        assert_eq!(decide_join(&loaded.rules, spawn_at_time(day)), Decision::Deny { rule: 0 });
        assert_eq!(
            decide_position(&loaded.rules, spawn_at_time(day)),
            Decision::Deny { rule: 1 }
        );
        assert_eq!(decide_despawn(&loaded.rules, spawn_at_time(day)), DespawnDecision::Deny);
        assert_eq!(
            decide_finalize(&loaded.rules, spawn_at_time(day)).decision,
            FinalizeDecision::Deny
        );
        assert_eq!(decide_join(&loaded.rules, spawn_at_time(night)), Decision::Allow);
        assert_eq!(
            decide_despawn(&loaded.rules, spawn_at_time(night)),
            DespawnDecision::Default
        );
    }
}
