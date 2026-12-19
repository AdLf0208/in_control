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
        dimensions: None,
        phases: Vec::new(),
        number: None,
        weather: None,
        difficulty: None,
        min_difficulty: None,
        max_difficulty: None,
        min_count: None,
        max_count: None,
        random: None,
        min_dist: None,
        max_dist: None,
        min_height: None,
        max_height: None,
        min_light: None,
        max_light: None,
        min_light_sky: None,
        max_light_sky: None,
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
            // The shared-spawn pair compares against
            // `ServerLevel.getSharedSpawnPos` (`GenericRuleEvaluator.java:827-853`),
            // which no host read at this pin exposes: the rule is inert and the
            // reload report says why.
            "minspawndist" | "maxspawndist" => rule
                .unsupported
                .push(format!("{key} (no shared spawn position read)")),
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
            "helditem" => push_equipment(&mut rule, EquipSlot::MainHand, &key, value)?,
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

/// What one set of rolled drops looks like to the loot engine.
#[derive(Debug, Clone, Copy)]
pub struct LootQuery<'a> {
    /// The mob that died (`minecraft:zombie`), when a mob dropped these.
    pub mob: Option<&'a str>,
    /// The block that broke (`minecraft:stone`), when a block dropped these.
    pub block: Option<&'a str>,
    /// The dimension id (`minecraft:overworld`).
    pub dimension: &'a str,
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
/// The largest count a drop entry may ask for, a guard against a typo.
const MAX_COUNT: u32 = 1_000_000;

fn parse_loot_rule(index: usize, keys: Vec<(String, Json)>) -> Result<LootRule, String> {
    let mut rule = LootRule {
        index,
        mobs: None,
        mods: None,
        blocks: None,
        dimensions: None,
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
    /// Whether every condition of this rule matches `query`.
    fn matches(&self, query: LootQuery<'_>) -> bool {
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
        true
    }
}

/// The operations of every matching loot rule, in file order.
///
/// The first matching rule decides and later rules are skipped unless it says
/// `continue`; `roll(bound)` must return a value below `bound` and is the only
/// source of randomness, so a seeded or fixed function makes the outcome
/// deterministic.
#[must_use]
pub fn loot_ops(
    rules: &[LootRule],
    query: LootQuery<'_>,
    roll: &mut dyn FnMut(u32) -> u32,
) -> Vec<LootOp> {
    let mut ops = Vec::new();
    for rule in rules {
        if !rule.matches(query) {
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
            "[{\"minlight_full\": 1, \"maxlight_full\": 7, \"hostile\": true, \"result\": \"deny\"}]",
        )
        .expect("the file parses");

        let unsupported = &loaded.rules[0].unsupported;
        for key in ["minlight_full", "maxlight_full", "hostile"] {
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
            dimension,
            mob,
            pos,
            loaded_from_disk,
            light: Some(Light { block: 0, sky: 0 }),
            phases: &[],
            numbers: &[],
            weather: Weather::default(),
            difficulty: None,
            local_difficulty: None,
            randoms: &[],
            counts: Counts::default(),
            nearest_player: None,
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
            dimension,
            mob,
            pos,
            loaded_from_disk,
            light,
            phases: &[],
            numbers: &[],
            weather: Weather::default(),
            difficulty: None,
            local_difficulty: None,
            randoms: &[],
            counts: Counts::default(),
            nearest_player: None,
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
            looting: 0,
            phases: &[],
            numbers: &[],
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
                    dimension: "minecraft:overworld",
                    mob: "minecraft:zombie",
                    pos: [0.0, 64.0, 0.0],
                    light: Some(light),
                    loaded_from_disk: false,
                    phases: &[],
                    numbers: &[],
                    weather: Weather::default(),
                    difficulty: None,
                    local_difficulty: None,
                    randoms: &[],
                    counts: Counts::default(),
                    nearest_player: None,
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
            dimension: "minecraft:overworld",
            mob,
            pos: [0.0, 64.0, 0.0],
            light: Some(Light { block: 0, sky: 0 }),
            loaded_from_disk: false,
            phases: active,
            numbers: &[],
            weather: Weather::default(),
            difficulty: None,
            local_difficulty: None,
            randoms: &[],
            counts: Counts::default(),
            nearest_player: None,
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
            dimension: "minecraft:overworld",
            mob,
            pos: [0.0, 64.0, 0.0],
            light: Some(Light { block: 0, sky: 0 }),
            loaded_from_disk: false,
            phases: &[],
            numbers: active,
            weather: Weather::default(),
            difficulty: None,
            local_difficulty: None,
            randoms: &[],
            counts: Counts::default(),
            nearest_player: None,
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
            dimension: "minecraft:overworld",
            mob,
            pos: [0.0, 64.0, 0.0],
            light: Some(Light { block: 0, sky: 0 }),
            loaded_from_disk: false,
            phases: &[],
            numbers: &[],
            weather,
            difficulty: None,
            local_difficulty: None,
            randoms: &[],
            counts: Counts::default(),
            nearest_player: None,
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
            dimension: "minecraft:overworld",
            mob,
            pos: [0.0, 64.0, 0.0],
            light: Some(Light { block: 0, sky: 0 }),
            loaded_from_disk: false,
            phases: &[],
            numbers: &[],
            weather: Weather::default(),
            difficulty: read,
            local_difficulty: None,
            randoms: &[],
            counts: Counts::default(),
            nearest_player: None,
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
            dimension: "minecraft:overworld",
            mob,
            pos: [0.0, 64.0, 0.0],
            light: Some(Light { block: 0, sky: 0 }),
            loaded_from_disk: false,
            phases: &[],
            numbers: &[],
            weather: Weather::default(),
            difficulty: None,
            local_difficulty: read,
            randoms: &[],
            counts: Counts::default(),
            nearest_player: None,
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

    #[test]
    fn the_shared_spawn_distance_keys_are_inert() {
        // minspawndist/maxspawndist compare against
        // `ServerLevel.getSharedSpawnPos` (GenericRuleEvaluator.java:827-853),
        // which no host read at this pin exposes: the rule stays inert and the
        // reload report says why.
        let loaded = load(
            r#"[{"minspawndist": 5, "maxspawndist": 50, "when": "onjoin", "result": "deny"}]"#,
        )
        .expect("the file parses");

        let unsupported = &loaded.rules[0].unsupported;
        for key in ["minspawndist", "maxspawndist"] {
            assert!(
                unsupported.iter().any(|item| item.starts_with(key)),
                "{unsupported:?}"
            );
            assert!(loaded.warnings[0].contains(key), "{:?}", loaded.warnings);
        }
        assert_eq!(
            decide_join(&loaded.rules, spawn_near_player([0.0, 64.0, 0.0], Some([0, 64, 0]))),
            Decision::Allow,
            "an inert rule never matches"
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

    /// The pre-drawn random values a `random` condition consumes, as the glue
    /// supplies them from the level's own stream.
    fn spawn_in_random<'a>(mob: &'a str, randoms: &'a [f32]) -> Spawn<'a> {
        Spawn {
            dimension: "minecraft:overworld",
            mob,
            pos: [0.0, 64.0, 0.0],
            light: Some(Light { block: 0, sky: 0 }),
            loaded_from_disk: false,
            phases: &[],
            numbers: &[],
            weather: Weather::default(),
            difficulty: None,
            local_difficulty: None,
            randoms,
            counts: Counts::default(),
            nearest_player: None,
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
}
