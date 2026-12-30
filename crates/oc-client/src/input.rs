//! Keyboard/mouse state with per-frame edge detection, typed text for UI,
//! and queries through the player's key bindings.

use std::time::{Duration, Instant};

use rustc_hash::FxHashSet;
use winit::keyboard::KeyCode;

use crate::settings::{Action, Binding, Settings};

const DOUBLE_TAP: Duration = Duration::from_millis(280);
pub const MOUSE_BUTTONS: usize = 5;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    /// Cmd on macOS.
    pub logo: bool,
}

impl Modifiers {
    /// The platform's shortcut modifier (Cmd on macOS, Ctrl elsewhere).
    pub fn shortcut(&self) -> bool {
        if cfg!(target_os = "macos") { self.logo } else { self.ctrl }
    }
}

#[derive(Default)]
pub struct Input {
    held: FxHashSet<KeyCode>,
    /// Keys pressed this frame (no auto-repeat).
    pressed: Vec<KeyCode>,
    /// Key presses this frame including auto-repeat, for text editing.
    typed_keys: Vec<KeyCode>,
    /// Printable text typed this frame.
    pub text: String,
    pub modifiers: Modifiers,
    pub mouse_held: [bool; MOUSE_BUTTONS],
    pub mouse_pressed: [bool; MOUSE_BUTTONS],
    pub mouse_released: [bool; MOUSE_BUTTONS],
    /// Cursor position in physical pixels.
    pub cursor: (f32, f32),
    pub mouse_delta: (f64, f64),
    pub scroll: f32,
    /// Clicks of a wheel, or how far (in pixels) somebody swiped instead.
    pub clicks: f32,
    pub swipe: f32,
    last_tap: Option<(KeyCode, Instant)>,
    double_tapped: Vec<KeyCode>,
}

impl Input {
    pub fn key(&mut self, code: KeyCode, down: bool, repeat: bool) {
        if down {
            self.typed_keys.push(code);
            if !repeat {
                self.pressed.push(code);
                let now = Instant::now();
                match self.last_tap {
                    Some((k, t)) if k == code && now - t < DOUBLE_TAP => {
                        self.double_tapped.push(code);
                        self.last_tap = None;
                    }
                    _ => self.last_tap = Some((code, now)),
                }
            }
            self.held.insert(code);
        } else {
            self.held.remove(&code);
        }
    }

    pub fn typed(&mut self, text: &str) {
        self.text.extend(text.chars().filter(|c| !c.is_control()));
    }

    pub fn mouse(&mut self, button: usize, down: bool) {
        if button < MOUSE_BUTTONS {
            if down && !self.mouse_held[button] {
                self.mouse_pressed[button] = true;
            }
            if !down && self.mouse_held[button] {
                self.mouse_released[button] = true;
            }
            self.mouse_held[button] = down;
        }
    }

    pub fn held(&self, code: KeyCode) -> bool {
        self.held.contains(&code)
    }

    pub fn pressed(&self, code: KeyCode) -> bool {
        self.pressed.contains(&code)
    }

    /// Pressed this frame, counting auto-repeat (for text editing keys).
    pub fn typed_key(&self, code: KeyCode) -> bool {
        self.typed_keys.contains(&code)
    }

    pub fn pressed_keys(&self) -> &[KeyCode] {
        &self.pressed
    }

    pub fn double_tapped(&self, code: KeyCode) -> bool {
        self.double_tapped.contains(&code)
    }

    pub fn binding_held(&self, b: Binding) -> bool {
        match b {
            Binding::Key(k) => self.held(k),
            Binding::Mouse(m) => self.mouse_held.get(m as usize).copied().unwrap_or(false),
            Binding::Unbound => false,
        }
    }

    pub fn binding_pressed(&self, b: Binding) -> bool {
        match b {
            Binding::Key(k) => self.pressed(k),
            Binding::Mouse(m) => self.mouse_pressed.get(m as usize).copied().unwrap_or(false),
            Binding::Unbound => false,
        }
    }

    pub fn action_held(&self, s: &Settings, a: Action) -> bool {
        self.binding_held(s.binding(a))
    }

    pub fn action_pressed(&self, s: &Settings, a: Action) -> bool {
        self.binding_pressed(s.binding(a))
    }

    pub fn action_double_tapped(&self, s: &Settings, a: Action) -> bool {
        match s.binding(a) {
            Binding::Key(k) => self.double_tapped(k),
            _ => false,
        }
    }

    /// Releases everything (e.g. on focus loss) so keys don't stick.
    pub fn release_all(&mut self) {
        self.held.clear();
        self.mouse_held = [false; MOUSE_BUTTONS];
    }

    /// Clears per-frame edges. Call after everything consumed them.
    pub fn end_frame(&mut self) {
        self.pressed.clear();
        self.typed_keys.clear();
        self.text.clear();
        self.double_tapped.clear();
        self.mouse_pressed = [false; MOUSE_BUTTONS];
        self.mouse_released = [false; MOUSE_BUTTONS];
        self.mouse_delta = (0.0, 0.0);
        self.scroll = 0.0;
        self.clicks = 0.0;
        self.swipe = 0.0;
    }
}
