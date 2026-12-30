//! The window of a running server: how to join it, its rules, who's on, and
//! what's happening.

use std::net::IpAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crossbeam_channel::Receiver;
use oc_core::GameMode;
use oc_protocol::{ChatKind, Role};
use oc_server::Present;
use oc_server::access::{Person, Rules};
use oc_update::Status;

use crate::gui::{self, Color, Gui, Rect, TextEdit};
use crate::hosting::Hosting;
use crate::menu::{BUTTON_H, GAP, MenuAction, MenuContext, Screen, column, heading, relative_time, wrap_text};
use crate::platform;

const GOOD: Color = [130, 210, 130, 255];
const ROW: f32 = 13.0;

pub struct ServerScreen {
    address: TextEdit,
    port: TextEdit,
    /// While it's being changed.
    password: Option<TextEdit>,
    say: TextEdit,
    selected: Option<String>,
    scroll: usize,
    at_login: bool,
    /// The answer to what this network's address is.
    finding: Option<Receiver<Option<IpAddr>>>,
    /// How the last thing done went.
    note: Option<(String, bool)>,
}

/// Somebody in the list of people.
struct Line {
    name: String,
    text: String,
    color: Color,
    person: Option<Person>,
    on: bool,
    asking: bool,
}

impl ServerScreen {
    pub fn new(hosting: &Hosting) -> Self {
        let rules = hosting.door.access.rules();
        Self {
            address: TextEdit::new(&rules.address, 100),
            port: TextEdit::new(&rules.port.to_string(), 5),
            password: None,
            say: TextEdit::new("", 200),
            selected: None,
            scroll: 0,
            at_login: platform::starts_at_login(&hosting.name),
            finding: None,
            note: None,
        }
    }
}

fn mode_name(m: GameMode) -> &'static str {
    match m {
        GameMode::Survival => "Survival",
        GameMode::Creative => "Creative",
        GameMode::Spectator => "Spectator",
    }
}

fn role_name(r: Role) -> &'static str {
    match r {
        Role::Player => "Player",
        Role::Trusted => "Trusted",
        Role::Owner => "Owner",
    }
}

fn span(d: Duration) -> String {
    let m = d.as_secs() / 60;
    match m {
        0 => "less than a minute".into(),
        1..=59 => format!("{m} min"),
        60..=2879 => format!("{} h {} min", m / 60, m % 60),
        _ => format!("{} days", m / 1440),
    }
}

/// Everyone there is to see: those asking to join, those who are on, and then
/// whoever was on last.
fn people(asking: Vec<(String, bool)>, here: &[Present], rules: &Rules) -> Vec<Line> {
    let mut out: Vec<Line> = asking
        .into_iter()
        .map(|(name, has_things)| {
            let text = if has_things { "wants to join, and has the name of somebody from before" } else { "wants to join" };
            Line { name, text: text.into(), color: gui::WARN, person: None, on: false, asking: true }
        })
        .collect();
    for p in here {
        let mut text = format!("{}, {}", role_name(p.role), mode_name(p.mode));
        match p.delay {
            Some(d) => text += &format!(", {} ms", d.as_millis()),
            None => text += ", at this computer",
        }
        let person = p.delay.and_then(|_| rules.people.get(&p.name).cloned());
        out.push(Line { name: p.name.clone(), text, color: GOOD, person, on: true, asking: false });
    }
    let mut away: Vec<(&String, &Person)> = rules.people.iter().filter(|(n, _)| !here.iter().any(|h| &h.name == *n && h.delay.is_some())).collect();
    away.sort_by_key(|(_, p)| std::cmp::Reverse(p.last_on));
    for (name, p) in away {
        let when = if p.last_on == 0 { "not here yet".to_string() } else { format!("on {}", relative_time(UNIX_EPOCH + Duration::from_secs(p.last_on))) };
        let (text, color) = if p.banned { ("banned".into(), gui::ERROR) } else { (format!("{}, {when}", role_name(p.role)), gui::MUTED) };
        out.push(Line { name: name.clone(), text, color, person: Some(p.clone()), on: false, asking: false });
    }
    out
}

pub fn server(sc: &mut ServerScreen, g: &mut Gui, ctx: &mut MenuContext) -> MenuAction {
    let s = g.s;
    let Some(h) = ctx.hosting.take() else { return MenuAction::QuitToTitle };
    let rules = h.door.access.rules();
    let here = h.door.board.here();
    let m = 10.0 * s;

    // What it is and how it's doing.
    let name = g.fit(&h.name, 2.0, g.w * 0.6);
    g.label(m, m, &name, gui::WHITE, 2.0);
    let (state, color) = match &h.shut {
        Some(_) => ("Closed to others", gui::ERROR),
        None => ("Open", GOOD),
    };
    let w = g.text_w(state, 1.0);
    g.label(g.w - m - w, m, state, color, 1.0);
    let version = format!("OpenCraft {}", oc_update::VERSION);
    let w = g.text_w(&version, 1.0);
    g.label(g.w - m - w, m + 11.0 * s, &version, gui::MUTED, 1.0);
    let on = if here.len() == 1 { "1 player on".to_string() } else { format!("{} players on", here.len()) };
    let line = format!("{on}, running for {}, {:.1} ms a tick", span(h.opened.elapsed()), h.door.stats.mspt());
    let line = g.fit(&line, 1.0, g.w - 2.0 * m);
    g.label(m, m + 21.0 * s, &line, gui::MUTED, 1.0);

    let top = m + 38.0 * s;
    let left_w = ((g.w - 3.0 * m) * 0.5).min(400.0 * s);
    let left = Rect::new(m, top, left_w, g.h - top - m);
    let right = Rect::new(left.x + left.w + m, top, g.w - left.w - 3.0 * m, left.h);
    let action = settings(sc, g, h, &rules, left, ctx);
    let lines = people(h.door.access.asking().into_iter().map(|a| (a.name, a.has_things)).collect(), &here, &rules);
    let half = Rect { h: (right.h * 0.52).round(), ..right };
    list(sc, g, h, lines, half);
    let y = half.y + half.h + m;
    news(sc, g, h, Rect { y, h: right.y + right.h - y, ..right });
    ctx.hosting = Some(h);
    action
}

/// The left side: the invite, the rules, and everything to do with the server
/// itself.
fn settings(sc: &mut ServerScreen, g: &mut Gui, h: &mut Hosting, rules: &Rules, at: Rect, ctx: &mut MenuContext) -> MenuAction {
    let s = g.s;
    let mut action = MenuAction::None;
    let mut y = at.y;
    let cols = (at.w / (8.0 * s)) as usize;
    let row = |y: f32| Rect::new(at.x, y, at.w, BUTTON_H * s);
    let step = (BUTTON_H + GAP) * s;
    let access = &h.door.access;

    let (invite, everywhere) = h.invite();
    g.label(at.x, y, "Invite: send this to friends", gui::MUTED, 1.0);
    y += 11.0 * s;
    let r = row(y);
    let copy = Rect { x: r.x + r.w - 64.0 * s, w: 64.0 * s, ..r };
    let field = Rect { w: r.w - copy.w - GAP * s, ..r };
    g.panel(field);
    let text = g.fit(&invite.to_string(), 1.0, field.w - 10.0 * s);
    g.label(field.x + 5.0 * s, field.y + 6.0 * s, &text, gui::TEXT, 1.0);
    if g.button("copy-invite", copy, "Copy") {
        g.state.clipboard.set(&invite.to_string());
        sc.note = Some(("Copied. It has no password in it: tell them that yourself.".into(), true));
    }
    y += step;
    let hint = match (&h.shut, everywhere) {
        (Some(why), _) => (why.clone(), gui::ERROR),
        (None, true) => (format!("Your router has to pass port {} on to this computer.", rules.port), gui::MUTED),
        (None, false) => ("For now it only works in your own network. For anyone elsewhere, put your internet address below.".into(), gui::WARN),
    };
    for l in wrap_text(&hint.0, cols) {
        g.label(at.x, y, &l, hint.1, 1.0);
        y += 10.0 * s;
    }
    y += 4.0 * s;

    // Address and port.
    let r = row(y);
    g.label(r.x, r.y + 6.0 * s, "Address", gui::MUTED, 1.0);
    let field = Rect { x: r.x + 64.0 * s, w: r.w - 64.0 * s - 68.0 * s, ..r };
    if g.text_field("address", field, &mut sc.address, "none").changed {
        let clean: String = sc.address.text.chars().filter(|c| c.is_ascii_alphanumeric() || ".-:".contains(*c)).collect();
        access.change(|r| r.address = clean);
    }
    let find = Rect { x: r.x + r.w - 64.0 * s, w: 64.0 * s, ..r };
    if g.button_ex("find-address", find, if sc.finding.is_some() { "..." } else { "Find" }, sc.finding.is_none()) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send(oc_update::public_address().inspect_err(|e| tracing::warn!("finding the address: {e:#}")).ok());
        });
        sc.finding = Some(rx);
    }
    if let Some(found) = sc.finding.as_ref().and_then(|f| f.try_recv().ok()) {
        sc.finding = None;
        sc.note = Some(match found {
            Some(ip) => {
                sc.address.set(&ip.to_string());
                access.change(|r| r.address = ip.to_string());
                ("Found it. It may change now and then, unless your provider says otherwise.".into(), true)
            }
            None => ("Couldn't find out. Is this computer online?".into(), false),
        });
    }
    y += step;
    let r = row(y);
    g.label(r.x, r.y + 6.0 * s, "Port", gui::MUTED, 1.0);
    let field = Rect { x: r.x + 64.0 * s, w: 60.0 * s, ..r };
    let typed = g.text_field("port", field, &mut sc.port, "4747");
    let port = sc.port.text.parse::<u16>().ok().filter(|p| *p > 0);
    let after = Rect { x: field.x + field.w + GAP * s, w: 64.0 * s, ..r };
    if port != Some(rules.port) && (g.button_ex("set-port", after, "Change", port.is_some()) || typed.submitted)
        && let Some(port) = port
    {
        access.change(|r| r.port = port);
        h.open_door();
    }
    #[cfg(windows)]
    {
        let r = Rect { x: at.x + at.w - 140.0 * s, w: 140.0 * s, ..r };
        if g.button("firewall", r, "Allow in Firewall") {
            sc.note = Some(match platform::open_firewall(rules.port) {
                Ok(()) => ("Windows lets players through its firewall now, if you said yes.".into(), true),
                Err(e) => (format!("{e:#}"), false),
            });
        }
    }
    y += step + 6.0 * s;

    // The rules.
    let access = &h.door.access;
    let r = row(y);
    match &mut sc.password {
        None => {
            let label = if rules.wants_password() { "Password: Set. Change..." } else { "Password: None. Set One..." };
            if g.button("password", r, label) {
                sc.password = Some(TextEdit::new("", 64));
                g.state.focus("new-password");
            }
        }
        Some(p) => {
            let field = Rect { w: r.w - 136.0 * s, ..r };
            let typed = g.text_field("new-password", field, p, "New password");
            let save = Rect { x: field.x + field.w + GAP * s, w: 64.0 * s, ..r };
            let none = Rect { x: save.x + save.w + GAP * s, ..save };
            let done = g.button_ex("save-password", save, "Save", !p.text.is_empty()) || typed.submitted;
            let to = if g.button("no-password", none, if rules.wants_password() { "Remove" } else { "Cancel" }) {
                Some(None)
            } else {
                (done && !p.text.is_empty()).then(|| Some(p.text.clone()))
            };
            if let Some(to) = to {
                sc.note = Some(match access.set_password(to.as_deref()) {
                    Ok(()) if to.is_some() => ("New players need the password from now on.".into(), true),
                    Ok(()) => ("There's no password: anyone with the invite can join.".into(), true),
                    Err(e) => (format!("{e:#}"), false),
                });
                sc.password = None;
            }
        }
    }
    y += step;
    let (l, r) = row(y).split_h(GAP * s);
    let mut invited = rules.invited_only;
    if g.toggle("ask-first", l, "Ask Me First", &mut invited) {
        access.change(|r| r.invited_only = invited);
        sc.note = Some(if invited {
            ("New people have to wait until you allow them, on the right.".into(), true)
        } else {
            ("Anyone with the invite, and the password if there is one, can join.".into(), true)
        });
    }
    if g.button("new-mode", r, &format!("Start In: {}", mode_name(rules.new_mode))) {
        let next = if rules.new_mode == GameMode::Survival { GameMode::Creative } else { GameMode::Survival };
        access.change(|r| r.new_mode = next);
    }
    y += step;
    let (l, r) = row(y).split_h(GAP * s);
    const PLAYERS: f32 = 31.0;
    let mut t = (rules.most_players.max(1) - 1) as f32 / PLAYERS;
    if g.slider("most-players", l, &format!("Room For: {}", rules.most_players), &mut t) {
        access.change(|r| r.most_players = 1 + (t * PLAYERS).round() as usize);
    }
    let (lo, hi) = (4.0, 24.0);
    let mut t = (rules.most_view.horizontal as f32 - lo) / (hi - lo);
    if g.slider("most-view", r, &format!("View Up To: {}", rules.most_view.horizontal), &mut t) {
        access.change(|r| r.most_view.horizontal = (lo + t * (hi - lo)).round() as u8);
    }
    y += step + 6.0 * s;

    // The program.
    let mut by_itself = rules.update_when_empty;
    if g.toggle("self-update", row(y), "Update When Nobody's On", &mut by_itself) {
        access.change(|r| r.update_when_empty = by_itself);
    }
    y += step;
    let mut login = sc.at_login;
    if g.toggle("at-login", row(y), "Start When I Log In", &mut login) {
        let mut args: Vec<String> = ctx.data_dir.iter().flat_map(|d| ["--data-dir".to_string(), d.display().to_string()]).collect();
        args.extend(["--serve".into(), h.argument(&ctx.paths.worlds())]);
        let stuck = ctx.updater.stuck().filter(|_| login);
        let done = match stuck {
            Some(why) => Err(anyhow::anyhow!("{why}")),
            None => platform::start_at_login(&h.name, login.then_some(&args[..])),
        };
        sc.note = Some(match done {
            Ok(()) if login => ("This server will start whenever you log in to this computer.".into(), true),
            Ok(()) => ("It won't start by itself any more.".into(), true),
            Err(e) => (format!("{e:#}"), false),
        });
        sc.at_login = platform::starts_at_login(&h.name);
    }
    y += step;
    let update = match ctx.updater.status() {
        Status::Quiet => None,
        Status::Downloading(done) => Some(format!("Downloading Update: {:.0}%", done * 100.0)),
        _ => ctx.updater.news().map(|n| format!("Update to {}", n.version)),
    };
    let (l, r) = row(y).split_h(GAP * s);
    if g.button("backups", if update.is_some() { l } else { row(y) }, "Backups...") {
        action = MenuAction::Push(Screen::Backups(BackupsScreen::new(h)));
    }
    if let Some(u) = update
        && g.button("server-update", r, &u)
    {
        action = MenuAction::Push(Screen::Update);
    }
    y += step;

    if let Some((text, good)) = &sc.note {
        y += 2.0 * s;
        for l in wrap_text(text, cols) {
            g.label(at.x, y, &l, if *good { GOOD } else { gui::ERROR }, 1.0);
            y += 10.0 * s;
        }
    }

    let (l, r) = row(at.y + at.h - BUTTON_H * s).split_h(GAP * s);
    if g.button("play-hosted", l, "Play") {
        action = MenuAction::PlayHosted;
    }
    if g.button("stop-server", r, "Stop Server") {
        let others = h.door.board.here().iter().any(|p| p.delay.is_some());
        action = if others { MenuAction::Push(Screen::StopServer) } else { MenuAction::StopServer };
    }
    action
}

fn list(sc: &mut ServerScreen, g: &mut Gui, h: &Hosting, lines: Vec<Line>, at: Rect) {
    let s = g.s;
    g.label(at.x, at.y, "People", gui::MUTED, 1.0);
    let panel = Rect::new(at.x, at.y + 11.0 * s, at.w, at.h - (11.0 + BUTTON_H + GAP) * s);
    g.panel(panel);
    if lines.is_empty() {
        g.label_centered(panel.center_x(), panel.y + panel.h / 2.0 - 4.0 * s, "Nobody has been here yet", gui::MUTED, 1.0);
    }
    let fit = ((panel.h - 4.0 * s) / (ROW * s)).floor().max(1.0) as usize;
    if g.hovered(panel) && g.input.scroll != 0.0 {
        sc.scroll = if g.input.scroll > 0.0 { sc.scroll.saturating_sub(1) } else { sc.scroll + 1 };
    }
    sc.scroll = sc.scroll.min(lines.len().saturating_sub(fit));
    let longest = lines.iter().map(|l| l.name.len()).max().unwrap_or(0);
    for (i, l) in lines.iter().skip(sc.scroll).take(fit).enumerate() {
        let r = Rect::new(panel.x + 2.0 * s, panel.y + (2.0 + i as f32 * ROW) * s, panel.w - 4.0 * s, ROW * s);
        if g.row(r, sc.selected.as_ref() == Some(&l.name)) && g.input.mouse_pressed[0] {
            sc.selected = Some(l.name.clone());
        }
        let ty = r.y + 3.0 * s;
        g.batch.rect(r.x + 4.0 * s, ty + 2.0 * s, 3.0 * s, 3.0 * s, l.color);
        g.label(r.x + 12.0 * s, ty, &l.name, gui::TEXT, 1.0);
        let x = r.x + (12.0 + 8.0 * (longest + 1) as f32) * s;
        let text = g.fit(&l.text, 1.0, r.x + r.w - x);
        g.label(x, ty, &text, l.color, 1.0);
    }

    // What can be done about whoever is chosen.
    let row = Rect::new(at.x, at.y + at.h - BUTTON_H * s, at.w, BUTTON_H * s);
    let chosen = sc.selected.as_ref().and_then(|n| lines.iter().find(|l| &l.name == n));
    let Some(l) = chosen else {
        if !lines.is_empty() {
            g.label(row.x, row.y + 6.0 * s, "Click a name to change what they may do", gui::MUTED, 1.0);
        }
        return;
    };
    let w = (row.w - 3.0 * GAP * s) / 4.0;
    let part = |i: usize, n: usize| Rect::new(row.x + i as f32 * (w + GAP * s), row.y, w * n as f32 + GAP * s * (n - 1) as f32, row.h);
    let name = &l.name;
    if l.asking {
        if g.button("allow", part(0, 2), "Let Them In") {
            h.command(format!("allow {name}"));
        }
        if g.button("turn-down", part(2, 2), "Not Now") {
            h.door.access.turn_down(name);
        }
        return;
    }
    let Some(p) = &l.person else {
        g.label(row.x, row.y + 6.0 * s, "Whoever plays at this computer is an owner", gui::MUTED, 1.0);
        return;
    };
    if g.button_ex("role", part(0, 2), &format!("Role: {}", role_name(p.role)), !p.banned) {
        let next = match p.role {
            Role::Player => "trusted",
            Role::Trusted => "owner",
            Role::Owner => "player",
        };
        h.command(format!("role {next} {name}"));
    }
    if l.on {
        if g.button("kick", part(2, 1), "Kick") {
            h.command(format!("kick {name}"));
        }
    } else if g.button("forget", part(2, 1), "Forget") {
        // They may have a new computer, and with it a new key.
        let done = h.door.access.forget(name).map(|n| format!("Forgot {n}. Whoever comes by that name next has to wait for your yes."));
        sc.note = Some(done.map_or_else(|e| (e, false), |t| (t, true)));
    }
    if g.button("ban", part(3, 1), if p.banned { "Unban" } else { "Ban" }) {
        h.command(format!("{} {name}", if p.banned { "unban" } else { "ban" }));
    }
}

fn news(sc: &mut ServerScreen, g: &mut Gui, h: &Hosting, at: Rect) {
    let s = g.s;
    let panel = Rect { h: at.h - (BUTTON_H + GAP) * s, ..at };
    g.panel(panel);
    let cols = ((panel.w - 10.0 * s) / (8.0 * s)).max(10.0) as usize;
    let fit = ((panel.h - 6.0 * s) / (10.0 * s)).floor().max(1.0) as usize;
    let mut lines: Vec<(String, Color)> = Vec::new();
    for (kind, text) in h.door.board.news(0).1.iter().rev() {
        let plain: String = text.chars().filter(|c| (' '..='~').contains(c)).collect();
        let color = match kind {
            ChatKind::Error => gui::ERROR,
            ChatKind::Info => gui::MUTED,
            _ => gui::TEXT,
        };
        lines.extend(wrap_text(&plain, cols).into_iter().rev().map(|l| (l, color)));
        if lines.len() >= fit {
            break;
        }
    }
    lines.truncate(fit);
    for (i, (l, color)) in lines.iter().rev().enumerate() {
        g.label(panel.x + 5.0 * s, panel.y + (4.0 + i as f32 * 10.0) * s, l, *color, 1.0);
    }
    let field = Rect::new(at.x, at.y + at.h - BUTTON_H * s, at.w, BUTTON_H * s);
    let typed = g.text_field("say", field, &mut sc.say, "Say something, or type / and a command");
    let text = sc.say.text.trim().to_string();
    if typed.submitted && !text.is_empty() {
        h.command(if text.starts_with('/') { text } else { format!("say {text}") });
        sc.say.clear();
    }
}

pub fn confirm_stop(g: &mut Gui, ctx: &mut MenuContext) -> MenuAction {
    let s = g.s;
    let cy = g.h * 0.35;
    let n = ctx.hosting.as_ref().map_or(0, |h| h.door.board.here().iter().filter(|p| p.delay.is_some()).count());
    heading(g, "Stop the server?", cy);
    let who = if n == 1 { "Somebody is still playing.".to_string() } else { format!("{n} people are still playing.") };
    g.label_centered(g.w / 2.0, cy + 26.0 * s, &who, gui::TEXT, 1.0);
    g.label_centered(g.w / 2.0, cy + 38.0 * s, "The world is saved, and they'll be told.", gui::MUTED, 1.0);
    let (l, r) = column(g, cy + 60.0 * s, 0).split_h(GAP * s);
    if g.button("stop-yes", l, "Stop") {
        return MenuAction::StopServer;
    }
    if g.button("stop-no", r, "Cancel") {
        return MenuAction::Pop;
    }
    MenuAction::None
}

// ----------------------------------------------------------------------------
// Backups
// ----------------------------------------------------------------------------

pub struct BackupsScreen {
    names: Vec<String>,
    /// When each was made.
    made: Vec<Option<SystemTime>>,
    selected: Option<usize>,
    scroll: usize,
    sure: bool,
    read: SystemTime,
}

impl BackupsScreen {
    pub fn new(h: &Hosting) -> Self {
        let names = oc_server::storage::backups::list(&h.dir);
        let made = names.iter().map(|n| h.dir.join("backups").join(n).metadata().and_then(|m| m.modified()).ok()).collect();
        Self { names, made, selected: None, scroll: 0, sure: false, read: SystemTime::now() }
    }
}

pub fn backups(sc: &mut BackupsScreen, g: &mut Gui, ctx: &mut MenuContext) -> MenuAction {
    let s = g.s;
    let Some(h) = ctx.hosting.as_deref() else { return MenuAction::Pop };
    if sc.read.elapsed().is_ok_and(|t| t > Duration::from_secs(1)) {
        let chosen = sc.selected.and_then(|i| sc.names.get(i)).cloned();
        let new = BackupsScreen::new(h);
        (sc.names, sc.made, sc.read) = (new.names, new.made, new.read);
        sc.selected = chosen.and_then(|c| sc.names.iter().position(|n| *n == c));
    }
    heading(g, "Backups", 16.0 * s);
    let list = Rect::new(g.w / 2.0 - 160.0 * s, 62.0 * s, 320.0 * s, g.h - 62.0 * s - 76.0 * s);
    g.label_centered(g.w / 2.0, 40.0 * s, "Made every two hours of play, and before every update", gui::MUTED, 1.0);
    g.panel(list);
    if sc.names.is_empty() {
        g.label_centered(g.w / 2.0, list.y + list.h / 2.0 - 4.0 * s, "None yet", gui::MUTED, 1.0);
    }
    let fit = ((list.h - 4.0 * s) / (ROW * s)).floor().max(1.0) as usize;
    if g.hovered(list) && g.input.scroll != 0.0 {
        sc.scroll = if g.input.scroll > 0.0 { sc.scroll.saturating_sub(1) } else { sc.scroll + 1 };
    }
    sc.scroll = sc.scroll.min(sc.names.len().saturating_sub(fit));
    for i in sc.scroll..(sc.scroll + fit).min(sc.names.len()) {
        let r = Rect::new(list.x + 2.0 * s, list.y + (2.0 + (i - sc.scroll) as f32 * ROW) * s, list.w - 4.0 * s, ROW * s);
        if g.row(r, sc.selected == Some(i)) && g.input.mouse_pressed[0] {
            (sc.selected, sc.sure) = (Some(i), false);
        }
        let name = match sc.names[i].as_str() {
            n if n.starts_with("format-") || n.starts_with("generator-") => format!("Before an update ({n})"),
            n => n.to_string(),
        };
        let age = sc.made[i].map(relative_time).unwrap_or_default();
        let w = g.text_w(&age, 1.0);
        let name = g.fit(&name, 1.0, r.w - w - 16.0 * s);
        g.label(r.x + 4.0 * s, r.y + 3.0 * s, &name, gui::TEXT, 1.0);
        g.label(r.x + r.w - 4.0 * s - w, r.y + 3.0 * s, &age, gui::MUTED, 1.0);
    }
    if sc.sure {
        let text = "Everyone is sent off, and what was built since is set aside.";
        g.label_centered(g.w / 2.0, g.h - 70.0 * s, text, gui::WARN, 1.0);
    }
    let wide = Rect::new(list.x, g.h - 56.0 * s, list.w, BUTTON_H * s);
    let (l, r) = wide.split_h(GAP * s);
    if g.button("back-up", l, "Back Up Now") {
        h.command("backup");
    }
    let chosen = sc.selected.and_then(|i| sc.names.get(i)).cloned();
    if g.button_ex("go-back", r, if sc.sure { "Yes, Go Back" } else { "Go Back to This" }, chosen.is_some())
        && let Some(name) = chosen
    {
        if sc.sure {
            return MenuAction::GoBack(name);
        }
        sc.sure = true;
    }
    if g.button("backups-done", Rect { y: wide.y + (BUTTON_H + GAP) * s, ..wide }, "Done") {
        return MenuAction::Pop;
    }
    MenuAction::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whoever_needs_an_answer_comes_first() {
        let mut rules = Rules::default();
        let person = |last_on, banned| Person { last_on, banned, ..Default::default() };
        rules.people = [("Ann".to_string(), person(50, false)), ("Bob".to_string(), person(90, true)), ("Cy".to_string(), person(70, false))].into();
        let here = [Present { name: "Ann".into(), role: Role::Trusted, mode: GameMode::Creative, delay: Some(Duration::from_millis(40)) }];
        let lines = people(vec![("Di".into(), false)], &here, &rules);
        let names: Vec<_> = lines.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["Di", "Ann", "Bob", "Cy"]);
        assert!(lines[0].asking && lines[1].on && lines[1].text == "Trusted, Creative, 40 ms" && lines[2].text == "banned");
    }
}
