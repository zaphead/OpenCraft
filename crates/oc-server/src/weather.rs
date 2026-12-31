//! Rain and wind over the islands.

use oc_protocol::{ServerMsg, Weather};
use serde::{Deserialize, Serialize};

use crate::{DAY_LENGTH_TICKS, Server, TICK_RATE};

const MINUTE: u64 = 60 * TICK_RATE as u64;
/// Time a spell takes to build up, and to blow over.
const RAMP: u64 = MINUTE;

/// The spell of weather that is on, or on its way.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Sky {
    /// World time it starts and ends.
    from: u64,
    to: u64,
    /// How hard it rains and blows at its height.
    peak: (f32, f32),
    #[serde(skip)]
    pub now: Weather,
    #[serde(skip)]
    sent: Weather,
    /// Somebody asked for this spell, or for the winter's to let up until
    /// then.
    #[serde(skip)]
    asked: bool,
    #[serde(skip)]
    fair_until: u64,
}

impl Default for Sky {
    fn default() -> Self {
        // The first days of a world are fair.
        let from = DAY_LENGTH_TICKS * 2;
        Self { from, to: from + 5 * MINUTE, peak: (0.6, 0.3), now: Weather::default(), sent: Weather::default(), asked: false, fair_until: 0 }
    }
}

impl Sky {
    fn at(&self, t: u64) -> Weather {
        if t <= self.from || t >= self.to {
            return Weather::default();
        }
        let k = ((t - self.from).min(self.to - t) as f32 / RAMP as f32).min(1.0);
        let k = k * k * (3.0 - 2.0 * k);
        // The wind gets up before the rain comes.
        let early = ((t - self.from) as f32 / (RAMP / 2) as f32).min(1.0);
        Weather { rain: self.peak.0 * k * k, wind: self.peak.1 * k.max(early * k.sqrt()), cloud: 0.0 }
    }

    /// Brings a spell on now, well under way.
    pub fn force(&mut self, t: u64, peak: (f32, f32)) {
        (self.asked, self.fair_until) = (true, 0);
        self.from = t.saturating_sub(RAMP);
        self.to = t + 6 * MINUTE;
        self.peak = peak;
    }

    pub fn clear(&mut self, t: u64) {
        self.to = self.to.min(t);
        self.fair_until = t + DAY_LENGTH_TICKS / 2;
    }
}

impl Server {
    pub(crate) fn tick_weather(&mut self) {
        let t = self.meta.time_ticks;
        if t >= self.sim.sky.to {
            // Fair for a day or two, then rain, and now and then a storm.
            let mut roll = || self.items.random();
            let from = t + (DAY_LENGTH_TICKS as f64 * (0.8 + 1.4 * roll())) as u64;
            let storm = roll() < 0.35;
            let peak = if storm { (1.0, 1.0) } else { (0.6, 0.3) };
            let to = from + MINUTE * 3 + (roll() * 5.0 * MINUTE as f64) as u64;
            self.sim.sky = Sky { from, to, peak, now: Weather::default(), sent: self.sim.sky.sent, asked: false, fair_until: self.sim.sky.fair_until };
        }
        // Winter has a mind of its own.
        let winter = if self.world.seasons { self.winter().sky(t as f64) } else { None };
        let sky = &mut self.sim.sky;
        sky.now = match winter {
            Some(w) if !sky.asked || t >= sky.to => match t < sky.fair_until {
                true => Weather::default(),
                false => Weather { rain: w.snow, wind: w.wind, cloud: w.cloud },
            },
            _ => sky.at(t),
        };
        let (now, was) = (sky.now, sky.sent);
        let step = |a: f32, b: f32| (a - b).abs() > 0.02 || (a == 0.0) != (b == 0.0);
        if step(now.rain, was.rain) || step(now.wind, was.wind) || step(now.cloud, was.cloud) {
            sky.sent = now;
            self.broadcast(ServerMsg::Weather(now));
            for c in &mut self.clients {
                c.state.wind = (now.wind * 255.0) as u8;
            }
        }
    }
}
