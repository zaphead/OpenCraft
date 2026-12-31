//! The command grammar, shared by client and server.
//!
//! Commands form a tree of literal and argument nodes. The server
//! parses with it to execute; the client walks the same tree to offer
//! completions and usage hints, so suggestions always match what the server
//! accepts.

use std::sync::OnceLock;

use glam::IVec3;
use oc_core::{BlockId, ItemId};

use crate::Role;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ArgKind {
    /// One axis of a position: `12`, `-3.5`, `~` or `~2` (relative).
    Coord,
    Int { min: i64, max: i64 },
    Block,
    Item,
    Player,
    Word,
    /// The rest of the line, spaces included.
    Greedy,
}

#[derive(Clone, Debug)]
pub struct Node {
    /// Literal text to type, or the argument's name.
    pub name: &'static str,
    /// `None` for a literal.
    pub arg: Option<ArgKind>,
    /// Typing the path up to here forms a complete command.
    pub executes: bool,
    pub children: Vec<Node>,
}

impl Node {
    fn lit(name: &'static str) -> Self {
        Self { name, arg: None, executes: false, children: Vec::new() }
    }
    fn arg(name: &'static str, kind: ArgKind) -> Self {
        Self { name, arg: Some(kind), executes: false, children: Vec::new() }
    }
    fn exec(mut self) -> Self {
        self.executes = true;
        self
    }
    fn then(mut self, child: Node) -> Self {
        self.children.push(child);
        self
    }
    /// Chains `x y z` coordinate arguments, then `tail` under `z`.
    fn coords(prefix: [&'static str; 3], tail: impl FnOnce(Node) -> Node) -> Node {
        Node::arg(prefix[0], ArgKind::Coord)
            .then(Node::arg(prefix[1], ArgKind::Coord).then(tail(Node::arg(prefix[2], ArgKind::Coord))))
    }

    fn accepts(&self, token: &str) -> bool {
        match self.arg {
            None => self.name.eq_ignore_ascii_case(token),
            Some(kind) => parse_value(kind, token).is_ok(),
        }
    }

    fn usage(&self) -> String {
        match self.arg {
            None => self.name.to_string(),
            Some(_) => format!("<{}>", self.name),
        }
    }
}

pub struct CommandDef {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub help: &'static str,
    /// Who may use it.
    pub role: Role,
    pub root: Node,
}

pub fn commands() -> &'static [CommandDef] {
    static COMMANDS: OnceLock<Vec<CommandDef>> = OnceLock::new();
    COMMANDS.get_or_init(build)
}

fn build() -> Vec<CommandDef> {
    use ArgKind::*;
    let ticks = || Node::arg("ticks", Int { min: 0, max: 1 << 40 });
    vec![
        CommandDef {
            name: "help",
            aliases: &["?"],
            help: "List commands or explain one",
            role: Role::Player,
            root: Node::lit("help").exec().then(Node::arg("command", Word).exec()),
        },
        CommandDef {
            name: "tp",
            aliases: &["teleport"],
            help: "Teleport to a position or a player",
            role: Role::Trusted,
            root: Node::lit("tp")
                .then(Node::coords(["x", "y", "z"], |z| z.exec()))
                .then(Node::arg("player", Player).exec()),
        },
        CommandDef {
            name: "spawn",
            aliases: &[],
            help: "Teleport to the world spawn",
            role: Role::Trusted,
            root: Node::lit("spawn").exec(),
        },
        CommandDef {
            name: "setspawn",
            aliases: &[],
            help: "Set the world spawn to your position",
            role: Role::Owner,
            root: Node::lit("setspawn").exec(),
        },
        CommandDef {
            name: "time",
            aliases: &[],
            help: "Show or change the time of day and the season, or how fast it passes",
            role: Role::Trusted,
            root: Node::lit("time")
                .then(
                    Node::lit("set")
                        .then(Node::lit("day").exec())
                        .then(Node::lit("noon").exec())
                        .then(Node::lit("sunset").exec())
                        .then(Node::lit("night").exec())
                        .then(Node::lit("midnight").exec())
                        .then(Node::lit("spring").exec())
                        .then(Node::lit("summer").exec())
                        .then(Node::lit("fall").exec())
                        .then(Node::lit("winter").exec())
                        .then(ticks().exec()),
                )
                .then(Node::lit("add").then(ticks().exec()))
                .then(Node::lit("speed").then(Node::arg("times", Int { min: 1, max: 1000 }).exec()))
                .then(Node::lit("query").exec()),
        },
        CommandDef {
            name: "gamemode",
            aliases: &["gm"],
            help: "Switch between survival, creative and spectator",
            role: Role::Trusted,
            root: ["survival", "creative", "spectator"]
                .into_iter()
                .fold(Node::lit("gamemode"), |n, m| n.then(Node::lit(m).exec().then(Node::arg("player", Player).exec()))),
        },
        CommandDef {
            name: "give",
            aliases: &[],
            help: "Give yourself items",
            role: Role::Trusted,
            root: Node::lit("give")
                .then(Node::arg("item", Item).exec().then(Node::arg("count", Int { min: 1, max: 100 * 36 }).exec())),
        },
        CommandDef { name: "clear", aliases: &[], help: "Empty your inventory", role: Role::Trusted, root: Node::lit("clear").exec() },
        CommandDef {
            name: "spectator",
            aliases: &[],
            help: "Toggle spectator mode (fly through everything)",
            role: Role::Trusted,
            root: Node::lit("spectator").exec(),
        },
        CommandDef {
            name: "setblock",
            aliases: &[],
            help: "Place a block at a position",
            role: Role::Trusted,
            root: Node::lit("setblock").then(Node::coords(["x", "y", "z"], |z| z.then(Node::arg("block", Block).exec()))),
        },
        CommandDef {
            name: "fill",
            aliases: &[],
            help: "Fill a box with a block (up to 32768 blocks)",
            role: Role::Trusted,
            root: Node::lit("fill").then(Node::coords(["x1", "y1", "z1"], |z1| {
                z1.then(Node::coords(["x2", "y2", "z2"], |z2| z2.then(Node::arg("block", Block).exec())))
            })),
        },
        CommandDef {
            name: "weather",
            aliases: &[],
            help: "Change the weather",
            role: Role::Trusted,
            root: ["clear", "rain", "storm"].into_iter().fold(Node::lit("weather"), |n, w| n.then(Node::lit(w).exec())),
        },
        CommandDef {
            name: "summon",
            aliases: &[],
            help: "Summon an animal or vehicle",
            role: Role::Trusted,
            root: oc_core::entity::Animal::ALL
                .into_iter()
                .map(|a| a.name())
                .chain(oc_core::RideKind::ALL.into_iter().filter(|r| r.stands_alone()).map(|r| r.def().name))
                .fold(Node::lit("summon"), |n, name| n.then(Node::lit(name).exec())),
        },
        CommandDef {
            name: "aim",
            aliases: &[],
            help: "Aim the cannon you're at",
            role: Role::Trusted,
            root: Node::lit("aim").then(Node::arg("turn", Int { min: 0, max: 359 }).then(
                Node::arg("tilt", Int { min: 10, max: 90 }).then(Node::arg("power", Int { min: 0, max: oc_core::cannon::FULL as i64 }).exec()),
            )),
        },
        CommandDef {
            name: "goto",
            aliases: &[],
            help: "Teleport to a landmark or biome",
            role: Role::Trusted,
            root: ["home", "mill", "lighthouse", "orchard", "falls", "island", "stony", "plains", "terraces", "vents", "gloom", "crater", "cracks", "meadow", "wildwood", "amberwood", "mesa", "frostpeaks", "toadstool", "crystal", "cloud"]
                .into_iter()
                .fold(Node::lit("goto"), |n, p| n.then(Node::lit(p).exec())),
        },
        CommandDef { name: "seed", aliases: &[], help: "Show the world seed", role: Role::Trusted, root: Node::lit("seed").exec() },
        CommandDef {
            name: "say",
            aliases: &[],
            help: "Send a message to everyone",
            role: Role::Trusted,
            root: Node::lit("say").then(Node::arg("message", Greedy).exec()),
        },
        CommandDef { name: "list", aliases: &[], help: "List online players", role: Role::Player, root: Node::lit("list").exec() },
        CommandDef { name: "save", aliases: &[], help: "Save the world now", role: Role::Owner, root: Node::lit("save").exec() },
        CommandDef { name: "backup", aliases: &[], help: "Back up the world", role: Role::Owner, root: Node::lit("backup").exec() },
        CommandDef {
            name: "kick",
            aliases: &[],
            help: "Remove a player. They can rejoin.",
            role: Role::Owner,
            root: Node::lit("kick").then(Node::arg("player", Player).exec()),
        },
        CommandDef {
            name: "ban",
            aliases: &[],
            help: "Ban a player",
            role: Role::Owner,
            root: Node::lit("ban").then(Node::arg("player", Player).exec()),
        },
        CommandDef {
            name: "unban",
            aliases: &[],
            help: "Let a banned player back in",
            role: Role::Owner,
            root: Node::lit("unban").then(Node::arg("name", Word).exec()),
        },
        CommandDef {
            name: "allow",
            aliases: &[],
            help: "Let a new player join",
            role: Role::Owner,
            root: Node::lit("allow").then(Node::arg("name", Word).exec()),
        },
        CommandDef {
            name: "role",
            aliases: &[],
            help: "Change what a player can do",
            role: Role::Owner,
            root: Role::ALL
                .into_iter()
                .fold(Node::lit("role"), |n, r| n.then(Node::lit(r.name()).then(Node::arg("name", Player).exec()))),
        },
    ]
}

pub fn find(name: &str) -> Option<&'static CommandDef> {
    commands()
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(name) || c.aliases.iter().any(|a| a.eq_ignore_ascii_case(name)))
}

// ----------------------------------------------------------------------------
// Values
// ----------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Coord { relative: bool, value: f64 },
    Int(i64),
    Block(BlockId),
    Item(ItemId),
    Text(String),
}

/// The farthest a command may name, on any axis: well inside `i32` block
/// coordinates, so arithmetic on them can't overflow.
pub const MAX_COORD: f64 = 30_000_000.0;

fn parse_value(kind: ArgKind, token: &str) -> Result<Value, String> {
    match kind {
        ArgKind::Coord => {
            if let Some(rest) = token.strip_prefix('~') {
                let value = if rest.is_empty() { 0.0 } else { rest.parse::<f64>().map_err(|_| format!("bad coordinate '{token}'"))? };
                if !value.is_finite() || value.abs() > MAX_COORD {
                    return Err(format!("coordinate out of range: {token}"));
                }
                Ok(Value::Coord { relative: true, value })
            } else {
                let value: f64 = token.parse().map_err(|_| format!("expected a coordinate, got '{token}'"))?;
                if !value.is_finite() || value.abs() > MAX_COORD {
                    return Err(format!("coordinate out of range: {token}"));
                }
                Ok(Value::Coord { relative: false, value })
            }
        }
        ArgKind::Int { min, max } => {
            let v: i64 = token.parse().map_err(|_| format!("expected a number, got '{token}'"))?;
            if v < min || v > max {
                return Err(format!("{v} is out of range ({min}..{max})"));
            }
            Ok(Value::Int(v))
        }
        ArgKind::Block => BlockId::by_name(token)
            .filter(|b| !b.is_air() || token == "air")
            .map(Value::Block)
            .ok_or_else(|| format!("unknown block '{token}'")),
        ArgKind::Item => ItemId::by_name(token).map(Value::Item).ok_or_else(|| format!("unknown item '{token}'")),
        ArgKind::Player | ArgKind::Word | ArgKind::Greedy => {
            // Players and words are bare names; numbers and `~` are coordinates.
            if kind == ArgKind::Player && (token.starts_with('~') || token.parse::<f64>().is_ok()) {
                return Err(format!("expected a player name, got '{token}'"));
            }
            Ok(Value::Text(token.to_string()))
        }
    }
}

// ----------------------------------------------------------------------------
// Parsing
// ----------------------------------------------------------------------------

/// A successfully parsed command.
#[derive(Clone, Debug)]
pub struct Parsed {
    pub command: &'static str,
    /// Literal words after the command name, e.g. `["set", "day"]`.
    pub literals: Vec<&'static str>,
    pub args: Vec<(&'static str, Value)>,
}

impl Parsed {
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.args.iter().find(|(n, _)| *n == name).map(|(_, v)| v)
    }
    pub fn int(&self, name: &str) -> Option<i64> {
        match self.get(name) {
            Some(Value::Int(v)) => Some(*v),
            _ => None,
        }
    }
    pub fn text(&self, name: &str) -> Option<&str> {
        match self.get(name) {
            Some(Value::Text(t)) => Some(t),
            _ => None,
        }
    }
    pub fn block(&self, name: &str) -> Option<BlockId> {
        match self.get(name) {
            Some(Value::Block(b)) => Some(*b),
            _ => None,
        }
    }
    pub fn item(&self, name: &str) -> Option<ItemId> {
        match self.get(name) {
            Some(Value::Item(i)) => Some(*i),
            _ => None,
        }
    }
    /// Resolves an `x y z` triple against `origin` for relative axes.
    pub fn position(&self, names: [&str; 3], origin: [f64; 3]) -> Option<[f64; 3]> {
        let mut out = [0.0; 3];
        for i in 0..3 {
            match self.get(names[i])? {
                Value::Coord { relative: true, value } => {
                    out[i] = origin[i] + value;
                    if !out[i].is_finite() || out[i].abs() > MAX_COORD {
                        return None;
                    }
                }
                Value::Coord { relative: false, value } => out[i] = *value,
                _ => return None,
            }
        }
        Some(out)
    }
    /// Like [`position`](Self::position) but snapped to a block.
    pub fn block_pos(&self, names: [&str; 3], origin: [f64; 3]) -> Option<IVec3> {
        let p = self.position(names, origin)?;
        Some(IVec3::new(p[0].floor() as i32, p[1].floor() as i32, p[2].floor() as i32))
    }
    pub fn is(&self, literals: &[&str]) -> bool {
        self.literals == literals
    }
}

/// Splits on whitespace, returning `(start_byte, token)` pairs.
fn tokens(line: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, ch) in line.char_indices() {
        if ch.is_whitespace() {
            if let Some(s) = start.take() {
                out.push((s, &line[s..i]));
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        out.push((s, &line[s..]));
    }
    out
}

/// Parses a command line (without the leading `/`).
pub fn parse(line: &str) -> Result<Parsed, String> {
    let toks = tokens(line);
    let Some(&(_, name)) = toks.first() else { return Err("type a command".into()) };
    let def = find(name).ok_or_else(|| format!("unknown command '{name}' (try /help)"))?;
    let mut parsed = Parsed { command: def.name, literals: Vec::new(), args: Vec::new() };
    let mut node = &def.root;
    let mut i = 1;
    while i < toks.len() {
        let (start, tok) = toks[i];
        let mut next = None;
        let mut error = None;
        for child in &node.children {
            if child.arg == Some(ArgKind::Greedy) {
                parsed.args.push((child.name, Value::Text(line[start..].trim_end().to_string())));
                i = toks.len();
                next = Some(child);
                break;
            }
            if child.accepts(tok) {
                match child.arg {
                    None => parsed.literals.push(child.name),
                    Some(kind) => parsed.args.push((child.name, parse_value(kind, tok).unwrap())),
                }
                next = Some(child);
                i += 1;
                break;
            }
            if let Some(kind) = child.arg
                && error.is_none() {
                    error = parse_value(kind, tok).err();
                }
        }
        match next {
            Some(n) => node = n,
            None if node.children.is_empty() => return Err(format!("too many arguments; usage: {}", usage(def))),
            None => {
                return Err(error.unwrap_or_else(|| format!("unexpected '{tok}'; expected {}", expected(node))));
            }
        }
    }
    if !node.executes {
        return Err(format!("incomplete command; expected {}", expected(node)));
    }
    Ok(parsed)
}

fn expected(node: &Node) -> String {
    node.children.iter().map(Node::usage).collect::<Vec<_>>().join(" | ")
}

/// One line per way to call the command, e.g. `/tp <x> <y> <z>`.
pub fn usage_lines(def: &CommandDef) -> Vec<String> {
    fn walk(node: &Node, prefix: String, out: &mut Vec<String>) {
        let here = if prefix.is_empty() { format!("/{}", node.name) } else { format!("{prefix} {}", node.usage()) };
        if node.executes {
            out.push(here.clone());
        }
        // Collapse literal alternatives (`day|noon|...`) into one line.
        let lits: Vec<&Node> = node.children.iter().filter(|c| c.arg.is_none() && c.children.is_empty()).collect();
        if lits.len() > 1 {
            out.push(format!("{here} {}", lits.iter().map(|c| c.name).collect::<Vec<_>>().join("|")));
        }
        for c in &node.children {
            if lits.len() > 1 && c.arg.is_none() && c.children.is_empty() {
                continue;
            }
            walk(c, here.clone(), out);
        }
    }
    let mut out = Vec::new();
    walk(&def.root, String::new(), &mut out);
    out
}

fn usage(def: &CommandDef) -> String {
    usage_lines(def).join("  or  ")
}

// ----------------------------------------------------------------------------
// Suggestions
// ----------------------------------------------------------------------------

/// What the client knows for completing arguments.
#[derive(Default, Clone, Debug)]
pub struct SuggestContext {
    pub players: Vec<String>,
    /// The block under the crosshair, offered for coordinates.
    pub target: Option<IVec3>,
    /// Commands for anyone above this aren't offered.
    pub role: Role,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    /// Byte offset in the line where `text` replaces the partial token.
    pub from: usize,
    pub text: String,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Suggestions {
    pub items: Vec<Suggestion>,
    /// What can follow the typed text, e.g. `<x> <y> <z>`.
    pub hint: Option<String>,
    /// The line can't parse as typed.
    pub error: Option<String>,
}

/// Completions for `line` (without the leading `/`) with the cursor at its end.
pub fn suggest(line: &str, ctx: &SuggestContext) -> Suggestions {
    let toks = tokens(line);
    let ends_with_space = line.ends_with(char::is_whitespace);
    let (partial_from, partial) = match (ends_with_space, toks.last()) {
        (false, Some(&(s, t))) => (s, t),
        _ => (line.len(), ""),
    };
    let complete = if ends_with_space || toks.is_empty() { &toks[..] } else { &toks[..toks.len() - 1] };

    let mut out = Suggestions::default();
    if complete.is_empty() {
        // Completing the command name.
        let mut names: Vec<(&str, &CommandDef)> = Vec::new();
        for c in commands().iter().filter(|c| c.role <= ctx.role) {
            for n in std::iter::once(&c.name).chain(c.aliases.iter()) {
                if n.starts_with(&partial.to_ascii_lowercase()) {
                    names.push((n, c));
                }
            }
        }
        names.sort_by_key(|(n, c)| (*n != c.name, *n));
        out.items = names
            .into_iter()
            .filter(|(n, _)| *n != partial)
            .map(|(n, c)| Suggestion { from: partial_from, text: n.to_string(), detail: Some(c.help.to_string()) })
            .collect();
        if let Some(def) = find(partial).filter(|d| d.role <= ctx.role) {
            out.hint = Some(def.help.to_string());
        } else if out.items.is_empty() && !partial.is_empty() {
            out.error = Some(format!("unknown command '{partial}'"));
        }
        return out;
    }

    let Some(def) = find(complete[0].1).filter(|d| d.role <= ctx.role) else {
        out.error = Some(format!("unknown command '{}'", complete[0].1));
        return out;
    };
    // Walk the complete tokens.
    let mut node = &def.root;
    let mut chain: Vec<&Node> = Vec::new();
    for &(_, tok) in &complete[1..] {
        if node.children.iter().any(|c| c.arg == Some(ArgKind::Greedy)) {
            return out; // free text: nothing to suggest
        }
        match node.children.iter().find(|c| c.accepts(tok)) {
            Some(c) => {
                chain.push(c);
                node = c;
            }
            None => {
                out.error = Some(match node.children.iter().find_map(|c| c.arg.and_then(|k| parse_value(k, tok).err())) {
                    Some(e) => e,
                    None if node.children.is_empty() => "too many arguments".into(),
                    None => format!("unexpected '{tok}'; expected {}", expected(node)),
                });
                return out;
            }
        }
    }

    let lower = partial.to_ascii_lowercase();
    for child in &node.children {
        match child.arg {
            None => {
                if child.name.starts_with(&lower) && child.name != lower {
                    out.items.push(Suggestion { from: partial_from, text: child.name.to_string(), detail: None });
                }
            }
            Some(ArgKind::Block) => {
                for b in BlockId::all().filter(|b| !b.is_air() && b.heap_heights().is_none()) {
                    let n = b.def().name;
                    if n.starts_with(&lower) && n != lower {
                        out.items.push(Suggestion { from: partial_from, text: n.to_string(), detail: None });
                    }
                }
            }
            Some(ArgKind::Item) => {
                for i in ItemId::all() {
                    let n = i.def().name;
                    if n.starts_with(&lower) && n != lower {
                        out.items.push(Suggestion { from: partial_from, text: n.to_string(), detail: None });
                    }
                }
            }
            Some(ArgKind::Player) => {
                for p in &ctx.players {
                    if p.to_ascii_lowercase().starts_with(&lower) && *p != partial {
                        out.items.push(Suggestion { from: partial_from, text: p.clone(), detail: Some("player".into()) });
                    }
                }
            }
            Some(ArgKind::Coord) if partial.is_empty() || partial == "~" => {
                // Offer the whole remaining triple: relative, or the targeted block.
                let remaining = coord_run(child);
                let axis = 3 - remaining;
                let rel = vec!["~"; remaining].join(" ");
                if partial.is_empty() || rel != partial {
                    out.items.push(Suggestion { from: partial_from, text: rel, detail: Some("relative to you".into()) });
                }
                if let Some(t) = ctx.target {
                    let a = t.to_array();
                    let abs = a[axis..axis + remaining].iter().map(|v| v.to_string()).collect::<Vec<_>>().join(" ");
                    out.items.push(Suggestion { from: partial_from, text: abs, detail: Some("targeted block".into()) });
                }
            }
            _ => {}
        }
    }
    out.hint = hint_from(node, partial.is_empty());
    out
}

/// Number of consecutive coordinate arguments starting at `node`.
fn coord_run(node: &Node) -> usize {
    let mut n = 0;
    let mut cur = Some(node);
    while let Some(c) = cur {
        if c.arg != Some(ArgKind::Coord) || n == 3 {
            break;
        }
        n += 1;
        cur = c.children.iter().find(|k| k.arg == Some(ArgKind::Coord));
    }
    n.min(3)
}

/// Usage for what may follow `node`, following single-child paths.
fn hint_from(node: &Node, at_boundary: bool) -> Option<String> {
    let _ = at_boundary;
    if node.children.is_empty() {
        return None;
    }
    let alternatives: Vec<String> = node
        .children
        .iter()
        .map(|c| {
            let mut parts = vec![c.usage()];
            let mut cur = c;
            while cur.children.len() == 1 && !cur.executes {
                cur = &cur.children[0];
                parts.push(cur.usage());
            }
            if cur.children.len() > 1 {
                parts.push("...".into());
            }
            parts.join(" ")
        })
        .collect();
    Some(alternatives.join("  |  "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> SuggestContext {
        SuggestContext { players: vec!["Alice".into(), "Bob".into()], target: Some(IVec3::new(10, 64, -3)), role: Role::Owner }
    }

    #[test]
    fn parses_relative_and_absolute_coordinates() {
        let p = parse("tp ~ ~5 -20.5").unwrap();
        assert_eq!(p.command, "tp");
        assert_eq!(p.position(["x", "y", "z"], [1.0, 2.0, 3.0]), Some([1.0, 7.0, -20.5]));
        let p = parse("teleport Bob").unwrap();
        assert_eq!(p.text("player"), Some("Bob"));
    }

    #[test]
    fn rejects_coordinates_out_of_range() {
        for bad in ["tp nan 0 0", "tp inf 0 0", "tp 1e300 0 0", "tp ~nan 0 0", "tp ~1e300 0 0", "tp 0 ~-inf 0", "tp 40000000 0 0"] {
            assert!(parse(bad).unwrap_err().contains("coordinate"), "{bad}");
        }
        // In range by itself, but too far from where the player stands.
        let p = parse("tp ~29000000 0 0").unwrap();
        assert_eq!(p.position(["x", "y", "z"], [2_000_000.0, 0.0, 0.0]), None);
    }

    #[test]
    fn parses_literals_and_ints() {
        let p = parse("time set night").unwrap();
        assert!(p.is(&["set", "night"]));
        let p = parse("time add 600").unwrap();
        assert!(p.is(&["add"]));
        assert_eq!(p.int("ticks"), Some(600));
        assert!(parse("time set").unwrap_err().contains("expected"));
        assert!(parse("time add -5").unwrap_err().contains("out of range"));
    }

    #[test]
    fn parses_blocks_and_greedy_text() {
        let p = parse("fill 0 0 0 ~1 ~1 ~1 glass").unwrap();
        assert_eq!(p.block("block"), BlockId::by_name("glass"));
        assert!(parse("setblock 0 0 0 unobtainium").unwrap_err().contains("unknown block"));
        let p = parse("say hello   there world").unwrap();
        assert_eq!(p.text("message"), Some("hello   there world"));
    }

    #[test]
    fn rejects_unknown_and_extra() {
        assert!(parse("frobnicate").unwrap_err().contains("unknown command"));
        assert!(parse("seed now").unwrap_err().contains("too many"));
        assert!(parse("").is_err());
    }

    #[test]
    fn suggests_command_names_by_prefix() {
        let s = suggest("t", &ctx());
        let names: Vec<_> = s.items.iter().map(|i| i.text.as_str()).collect();
        assert!(names.contains(&"tp") && names.contains(&"time") && names.contains(&"teleport"));
        assert_eq!(s.items[0].from, 0);
        assert!(suggest("", &ctx()).items.len() >= commands().len());
    }

    #[test]
    fn suggests_literals_blocks_players_and_coords() {
        let s = suggest("time set n", &ctx());
        let names: Vec<_> = s.items.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(names, ["noon", "night"]);
        assert_eq!(s.items[0].from, 9);

        let s = suggest("setblock 1 2 3 gr", &ctx());
        let names: Vec<_> = s.items.iter().map(|i| i.text.as_str()).collect();
        assert!(names.contains(&"grass") && names.contains(&"gravel"));

        let s = suggest("tp A", &ctx());
        assert_eq!(s.items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), ["Alice"]);

        let s = suggest("tp ", &ctx());
        let names: Vec<_> = s.items.iter().map(|i| i.text.as_str()).collect();
        assert!(names.contains(&"~ ~ ~") && names.contains(&"10 64 -3") && names.contains(&"Alice"));
        // After one coordinate, only the remaining two are offered.
        let s = suggest("setblock 5 ", &ctx());
        let names: Vec<_> = s.items.iter().map(|i| i.text.as_str()).collect();
        assert!(names.contains(&"~ ~") && names.contains(&"64 -3"));
        assert!(s.hint.unwrap().starts_with("<y> <z> <block>"));
    }

    #[test]
    fn players_are_only_offered_what_they_may_use() {
        let player = SuggestContext { role: Role::Player, ..ctx() };
        let names: Vec<_> = suggest("", &player).items.into_iter().map(|i| i.text).collect();
        assert!(names.contains(&"help".to_string()) && !names.contains(&"give".to_string()) && !names.contains(&"kick".to_string()));
        assert!(suggest("give ", &player).error.is_some());
        assert!(suggest("give ", &SuggestContext { role: Role::Trusted, ..ctx() }).error.is_none());
    }

    #[test]
    fn reports_errors_while_typing() {
        assert!(suggest("nope ", &ctx()).error.is_some());
        assert!(suggest("time sett ", &ctx()).error.is_some());
        assert!(suggest("tp 1 2 3 4 ", &ctx()).error.is_some());
    }

    #[test]
    fn every_command_has_usage() {
        for c in commands() {
            assert!(!usage_lines(c).is_empty(), "{} has no executable form", c.name);
        }
        assert!(usage_lines(find("time").unwrap()).iter().any(|l| l.contains("day|noon")));
    }
}
