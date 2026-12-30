//! The sounds of menus, slots and dials. They're made here out of a few
//! ringing tones and a little noise, as if small things of wood, felt, brass
//! and glass were touched, so there are no files to load.

use std::f32::consts::TAU;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sfx {
    /// The mouse comes over something that can be pressed.
    Hover,
    /// A button goes down, and comes back up.
    Press,
    Release,
    /// A switch.
    On,
    Off,
    /// One step of a dial, a slider or the hotbar.
    Tick,
    Type,
    /// A screen, and a page or tab of one.
    Open,
    Close,
    Page,
    /// A stack in a slot.
    Take,
    Put,
    Craft,
    /// That can't be done.
    Deny,
    /// Something to read turned up.
    Notice,
    Lock,
    Unlock,
    /// A cannon finds a beacon.
    Snap,
}

impl Sfx {
    const ALL: [Sfx; 18] = [
        Sfx::Hover,
        Sfx::Press,
        Sfx::Release,
        Sfx::On,
        Sfx::Off,
        Sfx::Tick,
        Sfx::Type,
        Sfx::Open,
        Sfx::Close,
        Sfx::Page,
        Sfx::Take,
        Sfx::Put,
        Sfx::Craft,
        Sfx::Deny,
        Sfx::Notice,
        Sfx::Lock,
        Sfx::Unlock,
        Sfx::Snap,
    ];

    /// How loud its loudest moment is.
    fn peak(self) -> f32 {
        match self {
            Sfx::Hover => 0.05,
            Sfx::Type => 0.09,
            Sfx::Tick | Sfx::Release => 0.13,
            Sfx::Open | Sfx::Close | Sfx::Page => 0.17,
            Sfx::Notice | Sfx::Snap => 0.2,
            Sfx::Take | Sfx::Put | Sfx::On | Sfx::Off => 0.24,
            Sfx::Press | Sfx::Deny | Sfx::Craft | Sfx::Lock | Sfx::Unlock => 0.3,
        }
    }

    fn make(self) -> Vec<f32> {
        // The tones of a small bar of wood, at `f`.
        let wood = |f: f32, long: f32| vec![(f, 1.0, long), (f * 2.76, 0.34, long * 0.45), (f * 5.4, 0.12, long * 0.2)];
        let brass = |f: f32, long: f32| vec![(f, 1.0, long), (f * 1.59, 0.6, long * 0.7), (f * 2.64, 0.4, long * 0.5), (f * 4.1, 0.2, long * 0.3)];
        let glass = |f: f32, long: f32| vec![(f, 1.0, long), (f * 2.0, 0.22, long * 0.6), (f * 3.01, 0.1, long * 0.35)];
        let mut s = Shaper::default();
        match self {
            Sfx::Hover => s.ring(0.0, 1.0, &wood(1250.0, 0.010)),
            Sfx::Press => {
                s.ring(0.0, 1.0, &wood(330.0, 0.034));
                s.thud(0.0, 0.8, 150.0, 0.03);
                s.rub(0.0, 0.5, 0.004, 2600.0);
            }
            Sfx::Release => {
                s.ring(0.0, 1.0, &wood(520.0, 0.020));
                s.rub(0.0, 0.3, 0.003, 3200.0);
            }
            Sfx::On => {
                s.ring(0.0, 0.7, &wood(392.0, 0.05));
                s.ring(0.055, 1.0, &wood(587.0, 0.075));
            }
            Sfx::Off => {
                s.ring(0.0, 0.8, &wood(523.0, 0.05));
                s.ring(0.055, 1.0, &wood(349.0, 0.07));
            }
            Sfx::Tick => {
                s.ring(0.0, 1.0, &wood(760.0, 0.014));
                s.rub(0.0, 0.4, 0.002, 3000.0);
            }
            Sfx::Type => {
                s.ring(0.0, 1.0, &wood(640.0, 0.010));
                s.rub(0.0, 0.8, 0.004, 2200.0);
            }
            Sfx::Open => {
                s.brush(0.0, 1.0, 0.13, 500.0, 1500.0);
                s.ring(0.05, 0.55, &wood(294.0, 0.05));
                s.thud(0.05, 0.4, 130.0, 0.04);
            }
            Sfx::Close => {
                s.brush(0.0, 0.8, 0.10, 1300.0, 450.0);
                s.ring(0.06, 0.8, &wood(220.0, 0.045));
                s.thud(0.06, 0.6, 110.0, 0.04);
            }
            Sfx::Page => {
                s.brush(0.0, 1.0, 0.07, 1500.0, 3600.0);
                s.brush(0.06, 0.6, 0.06, 2800.0, 1500.0);
            }
            Sfx::Take => s.pop(0.0, 1.0, 340.0, 610.0, 0.045),
            Sfx::Put => {
                s.pop(0.0, 1.0, 460.0, 250.0, 0.045);
                s.rub(0.0, 0.25, 0.004, 1800.0);
            }
            Sfx::Craft => {
                s.ring(0.0, 0.9, &wood(294.0, 0.03));
                s.rub(0.0, 0.5, 0.005, 2000.0);
                for (i, f) in [392.0, 494.0, 587.0].into_iter().enumerate() {
                    s.ring(0.07 + 0.045 * i as f32, 0.7, &wood(f, 0.11));
                }
            }
            Sfx::Deny => {
                s.thud(0.0, 1.0, 165.0, 0.045);
                s.thud(0.09, 0.9, 131.0, 0.06);
                s.ring(0.0, 0.2, &wood(330.0, 0.015));
            }
            Sfx::Notice => {
                s.ring(0.0, 0.8, &glass(784.0, 0.12));
                s.ring(0.08, 0.7, &glass(1175.0, 0.16));
            }
            Sfx::Lock => {
                s.ring(0.0, 0.5, &brass(1150.0, 0.018));
                s.thud(0.04, 1.0, 140.0, 0.05);
                s.ring(0.04, 0.8, &brass(690.0, 0.06));
                s.rub(0.04, 0.6, 0.005, 2400.0);
            }
            Sfx::Unlock => {
                s.ring(0.0, 0.7, &brass(690.0, 0.03));
                s.thud(0.0, 0.5, 170.0, 0.03);
                s.ring(0.05, 0.8, &brass(1150.0, 0.045));
            }
            Sfx::Snap => {
                s.ring(0.0, 0.8, &glass(988.0, 0.14));
                s.ring(0.05, 0.8, &glass(1480.0, 0.22));
            }
        }
        s.done(self.peak())
    }
}

const RATE: f32 = 48_000.0;

/// Puts a sound together. Times are in seconds, and each part has its own
/// loudness.
#[derive(Default)]
struct Shaper {
    out: Vec<f32>,
    seed: u32,
}

impl Shaper {
    fn add(&mut self, at: f32, secs: f32, mut f: impl FnMut(f32) -> f32) {
        let (from, n) = ((at * RATE) as usize, (secs * RATE) as usize);
        self.out.resize(self.out.len().max(from + n), 0.0);
        for i in 0..n {
            let t = i as f32 / RATE;
            // No clicks at either end.
            let edge = (t / 0.0008).min((secs - t) / 0.004).clamp(0.0, 1.0);
            self.out[from + i] += f(t) * edge;
        }
    }

    fn noise(&mut self) -> f32 {
        self.seed = self.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.seed >> 8) as f32 / (1 << 23) as f32 - 1.0
    }

    /// Tones that die away: how high, how loud, and how long each lasts.
    fn ring(&mut self, at: f32, loud: f32, tones: &[(f32, f32, f32)]) {
        let long = tones.iter().map(|t| t.2).fold(0.0, f32::max) * 6.0;
        self.add(at, long, |t| tones.iter().map(|(f, a, d)| (t * f * TAU).sin() * a * (-t / d).exp()).sum::<f32>() * loud);
    }

    /// A dull knock that drops a little as it goes.
    fn thud(&mut self, at: f32, loud: f32, f: f32, long: f32) {
        self.add(at, long * 6.0, |t| (TAU * f * (t + 0.012 * (1.0 - (-t / 0.02).exp()))).sin() * (-t / long).exp() * loud);
    }

    /// A tone that slides from one height to another.
    fn pop(&mut self, at: f32, loud: f32, from: f32, to: f32, long: f32) {
        let mut turn = 0.0;
        self.add(at, long * 4.0, |t| {
            turn += (to + (from - to) * (-t / (long * 0.4)).exp()) / RATE * TAU;
            (turn.sin() + 0.18 * (turn * 2.0).sin()) * (-t / long).exp() * loud
        });
    }

    /// The instant two things touch: noise about as high as `f`.
    fn rub(&mut self, at: f32, loud: f32, long: f32, f: f32) {
        self.band(at, long * 6.0, |t| (f, (-t / long).exp() * loud));
    }

    /// Cloth or paper drawn over something, from one height to another.
    fn brush(&mut self, at: f32, loud: f32, secs: f32, from: f32, to: f32) {
        self.band(at, secs, |t| {
            let k = t / secs;
            (from + (to - from) * k, (k * std::f32::consts::PI).sin().powi(2) * loud)
        });
    }

    /// Noise let through round a height, with a loudness, both given by `f`.
    fn band(&mut self, at: f32, secs: f32, f: impl Fn(f32) -> (f32, f32)) {
        let noise: Vec<f32> = (0..(secs * RATE) as usize + 1).map(|_| self.noise()).collect();
        let (mut low, mut mid, mut soft, mut i) = (0.0, 0.0, 0.0, 0);
        self.add(at, secs, |t| {
            let (height, loud) = f(t);
            let k = 2.0 * (std::f32::consts::PI * height / RATE).sin();
            low += k * mid;
            mid += k * (noise[i] - low - 0.9 * mid);
            i += 1;
            // Softer still above it, or it hisses.
            soft += (k * 0.75).min(1.0) * (mid - soft);
            soft * loud
        });
    }

    fn done(mut self, peak: f32) -> Vec<f32> {
        let top = self.out.iter().fold(0.0f32, |a, v| a.max(v.abs())).max(1e-6);
        self.out.iter_mut().for_each(|v| *v *= peak / top);
        self.out
    }
}

struct Voice {
    samples: Arc<[f32]>,
    at: f32,
    step: f32,
    gain: f32,
}

/// What's playing.
struct Mixer {
    started: Receiver<Voice>,
    voices: Vec<Voice>,
    /// Samples a second that go out.
    rate: f32,
}

/// More at once than this only makes a noise.
const VOICES: usize = 12;

impl Mixer {
    fn next(&mut self) -> f32 {
        let mut sum = 0.0;
        self.voices.retain_mut(|v| {
            let i = v.at as usize;
            let Some(b) = v.samples.get(i + 1) else { return false };
            sum += (v.samples[i] + (b - v.samples[i]) * (v.at - i as f32)) * v.gain;
            v.at += v.step;
            true
        });
        // Rounded off rather than cut off where many come together.
        sum.tanh()
    }

    fn fill<T: cpal::SizedSample + cpal::FromSample<f32>>(&mut self, out: &mut [T], channels: usize) {
        while let Ok(mut v) = self.started.try_recv() {
            v.step *= RATE / self.rate;
            if self.voices.len() >= VOICES {
                self.voices.swap_remove(0);
            }
            self.voices.push(v);
        }
        for frame in out.chunks_mut(channels.max(1)) {
            let v = T::from_sample(self.next());
            frame.fill(v);
        }
    }
}

struct Player {
    made: Vec<Arc<[f32]>>,
    out: Sender<Voice>,
    /// For small differences between one time and the next.
    count: AtomicU32,
}

static PLAYER: OnceLock<Player> = OnceLock::new();
/// How loud it's set, as the bits of a number from 0 to 1.
static VOLUME: AtomicU32 = AtomicU32::new(0);

/// Opens the speakers. Until then everything is quiet, as it stays in tests
/// and when pictures are taken.
pub fn start() {
    let (out, started) = bounded(64);
    let made = Sfx::ALL.iter().map(|s| s.make().into()).collect();
    if PLAYER.set(Player { made, out, count: AtomicU32::new(0) }).is_err() {
        return;
    }
    let run = move || {
        let mut said = false;
        loop {
            let (lost, gone) = unbounded();
            match open(started.clone(), lost) {
                Ok(_stream) => {
                    said = false;
                    // It plays until it can't.
                    if gone.recv().is_err() {
                        return;
                    }
                }
                Err(e) if !said => {
                    tracing::warn!("no sound: {e}");
                    said = true;
                }
                Err(_) => {}
            }
            // Perhaps something is plugged in by then. What was asked for
            // meanwhile is long past.
            std::thread::sleep(Duration::from_secs(3));
            while started.try_recv().is_ok() {}
        }
    };
    if let Err(e) = std::thread::Builder::new().name("sound".into()).spawn(run) {
        tracing::warn!("no sound: {e}");
    }
}

fn open(started: Receiver<Voice>, lost: Sender<()>) -> anyhow::Result<cpal::Stream> {
    let device = cpal::default_host().default_output_device().ok_or_else(|| anyhow::anyhow!("nothing to play it on"))?;
    let config = device.default_output_config()?;
    let format = config.sample_format();
    let config: cpal::StreamConfig = config.into();
    let channels = config.channels as usize;
    let mut mixer = Mixer { started, voices: Vec::with_capacity(VOICES), rate: config.sample_rate as f32 };
    let failed = move |e: cpal::Error| {
        use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
        if !matches!(e.kind(), DeviceChanged | RealtimeDenied | Xrun) {
            tracing::info!("the sound stopped: {e}");
            let _ = lost.send(());
        }
    };
    let stream = match format {
        cpal::SampleFormat::F32 => device.build_output_stream(config, move |d: &mut [f32], _: &_| mixer.fill(d, channels), failed, None)?,
        cpal::SampleFormat::I16 => device.build_output_stream(config, move |d: &mut [i16], _: &_| mixer.fill(d, channels), failed, None)?,
        cpal::SampleFormat::I32 => device.build_output_stream(config, move |d: &mut [i32], _: &_| mixer.fill(d, channels), failed, None)?,
        other => anyhow::bail!("it wants samples as {other}"),
    };
    stream.play()?;
    Ok(stream)
}

pub fn set_volume(v: f32) {
    VOLUME.store(v.to_bits(), Ordering::Relaxed);
}

pub fn play(sfx: Sfx) {
    play_at(sfx, 1.0);
}

/// Plays it higher or lower than it is.
pub fn play_at(sfx: Sfx, pitch: f32) {
    let Some(p) = PLAYER.get() else { return };
    let volume = f32::from_bits(VOLUME.load(Ordering::Relaxed));
    if volume <= 0.0 {
        return;
    }
    // Never twice quite alike.
    let n = p.count.fetch_add(1, Ordering::Relaxed);
    let wobble = 1.0 + (n.wrapping_mul(0x9E37_79B9) >> 24) as f32 / 255.0 * 0.05 - 0.025;
    // Loudness is heard as the square of what's sent, more or less.
    let gain = volume * volume;
    let _ = p.out.try_send(Voice { samples: Arc::clone(&p.made[sfx as usize]), at: 0.0, step: pitch * wobble, gain });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_are_short_and_clean() {
        for (i, s) in Sfx::ALL.into_iter().enumerate() {
            assert_eq!(s as usize, i, "they're found by their number");
            let v = s.make();
            let top = v.iter().fold(0.0f32, |a, v| a.max(v.abs()));
            assert!((top - s.peak()).abs() < 1e-4 && v.iter().all(|v| v.is_finite()), "{s:?} peaks at {top}");
            assert!(v.len() < (1.4 * RATE) as usize, "{s:?} lasts {} s", v.len() as f32 / RATE);
            // Nothing that clicks at the start or the end.
            assert!(v[0].abs() < 1e-3 && v[v.len() - 1].abs() < 0.01 * top.max(0.1), "{s:?}");
            let mean = v.iter().sum::<f32>() / v.len() as f32;
            assert!(mean.abs() < top * 0.02, "{s:?} leans to one side by {mean}");
        }
    }

    #[test]
    fn many_at_once_stay_in_range() {
        let (tx, started) = unbounded();
        let mut m = Mixer { started, voices: Vec::new(), rate: 44_100.0 };
        for s in Sfx::ALL.into_iter().chain(Sfx::ALL) {
            tx.send(Voice { samples: s.make().into(), at: 0.0, step: 1.0, gain: 1.0 }).unwrap();
        }
        let mut out = vec![0.0f32; 2 * 88_200];
        m.fill(&mut out, 2);
        assert!(out.iter().all(|v| v.abs() < 1.0) && out.chunks(2).all(|f| f[0] == f[1]));
        assert!(m.voices.is_empty(), "they end");
    }

    /// Writes them to files, to listen to: `SOUNDS=folder cargo test
    /// write_sounds -- --ignored`.
    #[test]
    #[ignore]
    fn write_sounds() {
        let dir = std::path::PathBuf::from(std::env::var("SOUNDS").expect("a folder"));
        for s in Sfx::ALL {
            let v = s.make();
            let bytes = v.len() as u32 * 2;
            let mut f = b"RIFF".to_vec();
            f.extend((36 + bytes).to_le_bytes());
            f.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
            f.extend((RATE as u32).to_le_bytes());
            f.extend((RATE as u32 * 2).to_le_bytes());
            f.extend(b"\x02\0\x10\0data");
            f.extend(bytes.to_le_bytes());
            v.iter().for_each(|v| f.extend(((v * 32767.0) as i16).to_le_bytes()));
            std::fs::write(dir.join(format!("{s:?}.wav")), f).unwrap();
        }
    }

    /// Opens the real speakers and plays nothing on them. Not every computer
    /// that runs tests has any.
    #[test]
    #[ignore]
    fn the_speakers_open() {
        let ((out, started), (lost, gone)) = (bounded(4), unbounded());
        let _stream = open(started, lost).expect("speakers");
        out.send(Voice { samples: vec![0.0; 480].into(), at: 0.0, step: 1.0, gain: 1.0 }).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(gone.try_recv().is_err(), "it stopped");
        assert!(out.is_empty(), "nothing asked for what to play");
    }
}
