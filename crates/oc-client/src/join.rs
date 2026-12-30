//! Joining servers: the ones you know, and the screens for it.

use std::path::Path;
use std::time::Instant;

use crossbeam_channel::{Receiver, TryRecvError};
use oc_net::{Invite, Joined, KeyPair, NoEntry};
use oc_server::access::Refusal;
use serde::{Deserialize, Serialize};

use crate::gui::{self, Gui, Rect, TextEdit};
use crate::menu::{self, BUTTON_H, GAP, MenuAction, MenuContext, Screen, column, heading, wrap_text};
use crate::settings::Paths;

/// A server you've been to, or mean to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Known {
    /// What its world is called, once that's known.
    pub name: String,
    pub invite: String,
    pub password: Option<String>,
}

impl Known {
    /// What to call it on the screen.
    fn shown(&self) -> String {
        let plain: String = self.name.chars().filter(|c| (' '..='~').contains(c)).take(40).collect();
        if plain.trim().is_empty() { self.place() } else { plain }
    }

    fn place(&self) -> String {
        self.invite.rsplit_once('/').map_or(self.invite.as_str(), |i| i.0).to_string()
    }
}

/// The servers you know, the last one joined first.
pub fn known(file: &Path) -> Vec<Known> {
    let Ok(text) = std::fs::read(file) else { return Vec::new() };
    serde_json::from_slice(&text).unwrap_or_else(|e| {
        tracing::warn!("reading {}: {e}", file.display());
        Vec::new()
    })
}

fn write(file: &Path, all: &[Known]) {
    let done = serde_json::to_vec_pretty(all).map_err(std::io::Error::from).and_then(|t| oc_net::write_private(file, &t));
    if let Err(e) = done {
        tracing::error!("writing {}: {e}", file.display());
    }
}

/// Puts a server at the top of the list, in place of what was known of it.
pub fn remember(file: &Path, server: Known) {
    let mut all = known(file);
    all.retain(|k| k.invite != server.invite);
    all.insert(0, server);
    write(file, &all);
}

fn forget(file: &Path, server: &Known) {
    let mut all = known(file);
    all.retain(|k| k != server);
    write(file, &all);
}

// ----------------------------------------------------------------------------
// The list
// ----------------------------------------------------------------------------

pub struct ServersScreen {
    all: Vec<Known>,
    selected: usize,
    scroll: usize,
    last_click: Option<(usize, Instant)>,
}

impl ServersScreen {
    pub fn new(paths: &Paths) -> Self {
        Self { all: known(&paths.servers()), selected: 0, scroll: 0, last_click: None }
    }
}

pub fn servers(sc: &mut ServersScreen, g: &mut Gui, ctx: &mut MenuContext) -> MenuAction {
    let s = g.s;
    heading(g, "Play With Others", 16.0 * s);
    let list = Rect::new(g.w / 2.0 - 160.0 * s, 40.0 * s, 320.0 * s, g.h - 40.0 * s - 64.0 * s);
    g.panel(list);
    let mut action = MenuAction::None;
    if sc.all.is_empty() {
        let y = list.y + list.h / 2.0 - 14.0 * s;
        for (i, line) in ["No servers yet.", "Join one with an invite from a friend,", "or host a world of your own."].iter().enumerate() {
            g.label_centered(g.w / 2.0, y + i as f32 * 12.0 * s, line, gui::MUTED, 1.0);
        }
    }
    let row_h = 30.0 * s;
    let fit = ((list.h - 2.0 * s) / row_h).floor().max(1.0) as usize;
    let most = sc.all.len().saturating_sub(fit);
    if g.hovered(list) && g.input.scroll != 0.0 {
        sc.scroll = if g.input.scroll > 0.0 { sc.scroll.saturating_sub(1) } else { sc.scroll + 1 };
    }
    sc.scroll = sc.scroll.min(most);
    for (i, k) in sc.all.iter().enumerate().skip(sc.scroll).take(fit) {
        let y = list.y + 2.0 * s + (i - sc.scroll) as f32 * row_h;
        let r = Rect::new(list.x + 2.0 * s, y, list.w - 4.0 * s, row_h - 2.0 * s);
        let hover = g.row(r, sc.selected == i);
        let name = g.fit(&k.shown(), 1.0, r.w - 8.0 * s);
        g.label(r.x + 4.0 * s, r.y + 5.0 * s, &name, gui::TEXT, 1.0);
        let place = g.fit(&k.place(), 1.0, r.w - 8.0 * s);
        g.label(r.x + 4.0 * s, r.y + 16.0 * s, &place, gui::MUTED, 1.0);
        if hover && g.input.mouse_pressed[0] {
            let double = sc.last_click.is_some_and(|(j, t)| j == i && t.elapsed().as_millis() < 400);
            sc.selected = i;
            sc.last_click = Some((i, Instant::now()));
            if double {
                action = MenuAction::Join(k.clone());
            }
        }
    }

    let chosen = sc.all.get(sc.selected).cloned();
    let wide = Rect::new(list.x, g.h - 56.0 * s, list.w, BUTTON_H * s);
    let (l, r) = wide.split_h(GAP * s);
    if g.button_ex("join", l, "Join", chosen.is_some())
        && let Some(k) = &chosen
    {
        action = MenuAction::Join(k.clone());
    }
    if g.button("add-server", r, "Enter an Invite...") {
        action = MenuAction::Push(Screen::AddServer(AddScreen::new(g)));
    }
    let below = Rect { y: wide.y + (BUTTON_H + GAP) * s, ..wide };
    let (l, r) = below.split_h(GAP * s);
    let (forget_it, host) = l.split_h(GAP * s);
    if g.button_ex("forget-server", forget_it, "Forget", chosen.is_some())
        && let Some(k) = &chosen
    {
        forget(&ctx.paths.servers(), k);
        *sc = ServersScreen { selected: sc.selected.min(sc.all.len().saturating_sub(2)), ..ServersScreen::new(ctx.paths) };
    }
    if g.button("host", host, "Host...") {
        action = MenuAction::Push(Screen::Worlds(menu::WorldsScreen::to_host(ctx.paths)));
    }
    if g.button("back", r, "Back") {
        action = MenuAction::Pop;
    }
    action
}

// ----------------------------------------------------------------------------
// A new one
// ----------------------------------------------------------------------------

pub struct AddScreen {
    invite: TextEdit,
    error: Option<String>,
}

impl AddScreen {
    /// Already filled in if there's an invite on the clipboard.
    fn new(g: &mut Gui) -> Self {
        g.state.focus("invite");
        let copied = g.state.clipboard.get().filter(|t| t.len() < 400).and_then(|t| t.parse::<Invite>().ok());
        Self { invite: TextEdit::new(&copied.map(|i| i.to_string()).unwrap_or_default(), 300), error: None }
    }
}

pub fn add_server(sc: &mut AddScreen, g: &mut Gui) -> MenuAction {
    let s = g.s;
    heading(g, "Join a Server", 16.0 * s);
    let w = (400.0 * s).min(g.w - 16.0 * s);
    let x = g.w / 2.0 - w / 2.0;
    let mut y = g.h * 0.34;
    g.label(x, y, "Invite, as the server's owner sent it", gui::MUTED, 1.0);
    y += 12.0 * s;
    let typed = g.text_field("invite", Rect::new(x, y, w, BUTTON_H * s), &mut sc.invite, "address:port/key");
    if typed.changed {
        sc.error = None;
    }
    y += (BUTTON_H + 8.0) * s;
    if let Some(e) = &sc.error {
        for line in wrap_text(e, (w / (8.0 * s)) as usize) {
            g.label(x, y, &line, gui::ERROR, 1.0);
            y += 11.0 * s;
        }
    }
    y += 8.0 * s;
    let (l, r) = column(g, y, 0).split_h(GAP * s);
    let join = g.button("join-invite", l, "Join");
    if g.button("cancel-invite", r, "Cancel") {
        return MenuAction::Pop;
    }
    if join || typed.submitted {
        match sc.invite.text.parse::<Invite>() {
            Ok(i) => return MenuAction::Join(Known { invite: i.to_string(), ..Default::default() }),
            Err(e) => sc.error = Some(e),
        }
    }
    MenuAction::None
}

// ----------------------------------------------------------------------------
// On the way in
// ----------------------------------------------------------------------------

/// Waits for a server's answer.
pub struct Joining {
    server: Known,
    answer: Receiver<Result<Joined, NoEntry>>,
    since: Instant,
}

impl Joining {
    pub fn start(server: Known, me: KeyPair, name: String) -> Result<Self, String> {
        let invite: Invite = server.invite.parse()?;
        let (tx, answer) = crossbeam_channel::bounded(1);
        let password = server.password.clone();
        std::thread::Builder::new()
            .name("joining".into())
            .spawn(move || {
                let _ = tx.send(oc_net::visit(&invite, &me, &name, oc_update::VERSION, password.as_deref()));
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { server, answer, since: Instant::now() })
    }
}

pub fn joining(sc: &mut Joining, g: &mut Gui, ctx: &mut MenuContext) -> MenuAction {
    let s = g.s;
    let y = g.h * 0.36;
    heading(g, "Joining", y);
    let shown = g.fit(&sc.server.shown(), 1.0, g.w * 0.8);
    g.label_centered(g.w / 2.0, y + 24.0 * s, &shown, gui::MUTED, 1.0);
    let dots = ".".repeat(1 + (sc.since.elapsed().as_millis() / 400 % 3) as usize);
    g.label_centered(g.w / 2.0, y + 38.0 * s, &dots, gui::TEXT, 1.0);
    if g.button("stop-joining", column(g, y + 58.0 * s, 0), "Cancel") {
        return MenuAction::Pop;
    }
    match sc.answer.try_recv() {
        Err(TryRecvError::Empty) => MenuAction::None,
        Err(TryRecvError::Disconnected) => MenuAction::Pop,
        Ok(Ok(joined)) => {
            let server = Known { name: joined.world.clone(), ..sc.server.clone() };
            remember(&ctx.paths.servers(), server);
            MenuAction::Joined(Box::new(joined))
        }
        Ok(Err(NoEntry::Refused(Refusal::Password { wrong }))) => {
            g.state.focus("server-password");
            MenuAction::Replace(Screen::Password(PasswordScreen { server: sc.server.clone(), password: TextEdit::new("", 64), wrong }))
        }
        Ok(Err(why)) => {
            if matches!(why, NoEntry::Refused(Refusal::Asked)) {
                // They'll want to try again later.
                remember(&ctx.paths.servers(), sc.server.clone());
            }
            if matches!(why, NoEntry::Version { server_is_older: false, .. }) {
                ctx.updater.check();
            }
            MenuAction::Replace(Screen::Message { title: "Couldn't join".into(), body: why.to_string() })
        }
    }
}

pub struct PasswordScreen {
    server: Known,
    password: TextEdit,
    wrong: bool,
}

pub fn password(sc: &mut PasswordScreen, g: &mut Gui) -> MenuAction {
    let s = g.s;
    let mut y = g.h * 0.3;
    heading(g, "Password", y);
    y += 26.0 * s;
    let shown = g.fit(&sc.server.shown(), 1.0, g.w * 0.8);
    g.label_centered(g.w / 2.0, y, &format!("{shown} has a password"), gui::MUTED, 1.0);
    y += 18.0 * s;
    let typed = g.text_field("server-password", column(g, y, 0), &mut sc.password, "Password");
    sc.wrong &= !typed.changed;
    y += (BUTTON_H + 6.0) * s;
    if sc.wrong {
        g.label_centered(g.w / 2.0, y, "That isn't the password", gui::ERROR, 1.0);
    }
    y += 16.0 * s;
    let (l, r) = column(g, y, 0).split_h(GAP * s);
    let join = g.button_ex("password-join", l, "Join", !sc.password.text.is_empty());
    if g.button("password-cancel", r, "Cancel") {
        return MenuAction::Pop;
    }
    if (join || typed.submitted) && !sc.password.text.is_empty() {
        // Taken along only once it's let us in: see `joining`.
        return MenuAction::Join(Known { password: Some(sc.password.text.clone()), ..sc.server.clone() });
    }
    MenuAction::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_server_joined_comes_first() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("servers.json");
        assert!(known(&file).is_empty());
        let at = |name: &str, invite: &str| Known { name: name.into(), invite: invite.into(), password: None };
        remember(&file, at("A", "a:1/k"));
        remember(&file, at("B", "b:1/k"));
        remember(&file, Known { password: Some("x".into()), ..at("A2", "a:1/k") });
        let all = known(&file);
        assert_eq!(all.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), ["A2", "B"]);
        assert_eq!((all[0].password.as_deref(), at("", "b:47/k").shown().as_str()), (Some("x"), "b:47"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o77, 0, "there may be passwords in it");
        }
        forget(&file, &all[0]);
        assert_eq!(known(&file).len(), 1);
    }
}
