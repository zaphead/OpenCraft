//! The controls of whatever you're doing, for the card that a key brings up
//! and for the field guide.

use oc_core::{ItemId, RideKind};

use crate::card::{Bit, Card, line_width, text};
use crate::gui;
use crate::render::ui::icon;
use crate::settings::{Action, Settings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Topic {
    Walking,
    Spectating,
    Inventory,
    /// Looking at one of them, and working it.
    Balloon,
    InBalloon,
    Cannon,
    AtCannon,
    /// Flying out of one.
    Shot,
    Lift,
    OnLift,
    Skiff,
    OnSkiff,
    /// Along for the ride.
    Passenger,
    Bag,
}

/// A key, by what it does or as it's drawn.
#[derive(Clone, Copy)]
enum Key {
    Of(Action),
    Drawn(&'static str),
    Is(char),
}
use Key::{Drawn, Is, Of};

const MOVE: [Key; 4] = [Of(Action::Forward), Of(Action::Left), Of(Action::Back), Of(Action::Right)];

impl Topic {
    /// The name its hints are counted under. Hints come where there's
    /// something new to work.
    pub fn hint(self) -> Option<&'static str> {
        Some(match self {
            Topic::Walking => "walking",
            Topic::InBalloon | Topic::Balloon => "balloon",
            Topic::AtCannon | Topic::Cannon => "cannon",
            Topic::OnLift | Topic::Lift => "lift",
            Topic::OnSkiff | Topic::Skiff => "skiff",
            _ => return None,
        })
    }

    pub fn title(self) -> &'static str {
        match self {
            Topic::Walking => "Controls",
            Topic::Spectating => "Spectator",
            Topic::Inventory => "Inventory",
            Topic::Balloon | Topic::InBalloon => "Balloon",
            Topic::Cannon | Topic::AtCannon => "Cannon",
            Topic::Shot => "In flight",
            Topic::Lift | Topic::OnLift => "Lift",
            Topic::Skiff | Topic::OnSkiff | Topic::Passenger => "Hover skiff",
            Topic::Bag => "Bag",
        }
    }

    fn lines(self) -> Vec<(Vec<Key>, &'static str)> {
        let use_ = Of(Action::Use);
        let (sneak, jump) = (Of(Action::Sneak), Of(Action::Jump));
        let cargo = (vec![Of(Action::Inventory)], "Cargo");
        let out = |what| (vec![Of(Action::GetOut)], what);
        let apart = (vec![Of(Action::Attack)], "Pack up");
        match self {
            Topic::Walking => vec![
                (MOVE.to_vec(), "Move"),
                (vec![jump], "Jump"),
                (vec![Of(Action::Sprint)], "Sprint"),
                (vec![sneak], "Sneak"),
                (vec![Of(Action::Attack)], "Break, attack"),
                (vec![use_], "Place, use, eat"),
                (vec![Is(icon::WHEEL)], "Switch item"),
                (vec![Of(Action::Drop)], "Drop item"),
                (vec![Of(Action::Inventory)], "Inventory"),
                (vec![Of(Action::Guide)], "Field guide"),
                (vec![Of(Action::Zoom)], "Zoom"),
                (vec![Of(Action::CycleCamera)], "Camera"),
                (vec![Of(Action::Chat)], "Chat"),
            ],
            Topic::Spectating => vec![(MOVE.to_vec(), "Fly"), (vec![jump], "Up"), (vec![sneak], "Down"), (vec![Is(icon::WHEEL)], "Speed"), (vec![Of(Action::ToggleSpectator)], "Leave")],
            Topic::Inventory => vec![
                (vec![Is(icon::CLICK)], "Take or place a stack"),
                (vec![Is(icon::USE)], "Take half, place one"),
                (vec![Drawn("Shift"), Is(icon::CLICK)], "Move across"),
                (vec![Drawn("1"), Drawn("9")], "Send to hotbar"),
                (vec![Of(Action::Drop)], "Drop"),
                (vec![Of(Action::Guide)], "Look up"),
            ],
            Topic::Balloon => vec![(vec![use_], "Climb in"), (vec![sneak, use_], "Cargo"), apart],
            Topic::InBalloon => vec![(vec![jump], "Burner on or off"), (vec![sneak], "Sink"), cargo, out("Climb out")],
            Topic::Cannon => vec![(vec![use_], "Aim"), (vec![sneak, use_], "Load"), (vec![Of(Action::FireBag)], "Fire the bag in it"), apart],
            Topic::AtCannon => vec![
                (vec![Is(icon::MOUSE)], "Aim"),
                (vec![Is(icon::WHEEL)], "Power"),
                (vec![Drawn("1"), Drawn("0")], "Power, 10% to 100%"),
                (MOVE.to_vec(), "Nudge the target"),
                (vec![jump], "Light or put out the fuse"),
                (vec![Of(Action::LockCannon)], "Lock the aim"),
                (vec![Of(Action::Zoom)], "Zoom"),
                (vec![sneak], "Look around"),
                (vec![Of(Action::ZoomIn), Of(Action::ZoomOut)], "Zoom the map"),
                (vec![Of(Action::Inventory)], "Load"),
                out("Step away"),
            ],
            Topic::Shot => vec![(vec![jump], "Open parachute"), (vec![Is(icon::MOUSE)], "Look around")],
            Topic::Lift => vec![(vec![use_], "Down, stop, up"), (vec![sneak, use_], "Cargo"), apart],
            Topic::OnLift => vec![(vec![jump], "Up"), (vec![sneak], "Down"), (vec![use_], "Stop"), cargo, out("Step off")],
            Topic::Skiff => vec![(vec![use_], "Get on"), (vec![Of(Action::Attack)], "Pack up, losing its charge")],
            Topic::OnSkiff => vec![(MOVE.to_vec(), "Drive"), (vec![jump], "Lift off"), (vec![sneak], "Set down"), out("Get off")],
            Topic::Passenger => vec![out("Get off")],
            Topic::Bag => vec![(vec![use_], "Open")],
        }
    }

    /// The card with its controls, under the keys you have for them.
    pub fn card(self, st: &Settings) -> Card {
        let mut c = Card::default();
        c.line([text(gui::ACCENT, self.title())]);
        for l in self.rows(st) {
            c.line(l);
        }
        c
    }

    pub fn rows(self, st: &Settings) -> Vec<Vec<Bit>> {
        let key = |k: Key| match k {
            Of(a) => gui::key_text(st.binding(a)),
            Drawn(t) => t.into(),
            Is(c) => c.into(),
        };
        let mut rows: Vec<(Vec<Bit>, &str)> = self.lines().into_iter().map(|(keys, what)| (keys.into_iter().map(|k| Bit::Key(key(k))).collect(), what)).collect();
        // What they do stands in a column of its own.
        let wide = rows.iter().map(|(keys, _)| line_width(keys, 1.0)).fold(0.0, f32::max);
        for (keys, _) in &mut rows {
            let short = wide - line_width(keys, 1.0);
            keys.push(Bit::Gap(short));
        }
        rows.into_iter().map(|(keys, what)| keys.into_iter().chain([text(gui::TEXT, what)]).collect()).collect()
    }
}

/// What the field guide has to say on how to work something.
pub fn of_item(item: ItemId) -> &'static [Topic] {
    match RideKind::of(item) {
        Some(RideKind::Balloon) => &[Topic::Balloon, Topic::InBalloon],
        Some(RideKind::Cannon | RideKind::ElectricCannon) => &[Topic::Cannon, Topic::AtCannon],
        Some(RideKind::Lift) => &[Topic::Lift, Topic::OnLift],
        Some(RideKind::Skiff) => &[Topic::Skiff, Topic::OnSkiff],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_you_can_ride_has_its_controls() {
        for i in ItemId::all().filter(|i| RideKind::of(*i).is_some()) {
            assert!(!of_item(i).is_empty(), "{}", i.def().name);
        }
        let st = Settings::default();
        let words = Topic::OnLift.card(&st).words();
        assert_eq!(words, ["Lift", "[Space] Up", &format!("[{}] Down", st.binding(Action::Sneak).short()), &format!("[{}] Stop", icon::USE), "[E] Cargo", &format!("[{}] Step off", st.binding(Action::GetOut).label())]);
    }
}
