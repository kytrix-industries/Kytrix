#[cfg(feature = "audio")]
use std::{
    error::Error,
    num::NonZero,
    sync::{
        OnceLock,
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[cfg(feature = "audio")]
use rodio::{buffer::SamplesBuffer, stream::DeviceSinkBuilder};

pub const CALENDAR_SOUND_COOLDOWN: Duration = Duration::from_millis(800);
pub const CALENDAR_SOUND_COOLDOWN_MS: i64 = 800;

#[cfg(feature = "audio")]
const DEVICE_THREAD_NAME: &str = "economic-calendar-audio";

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CalendarTone {
    PreRelease,
    LiveRelease,
}

pub trait CalendarSoundPlayer: Send + Sync {
    fn play_pre_release(&self);
    fn play_live_release(&self);
}

#[derive(Clone)]
pub struct CalendarSoundPlayerHandle(Arc<dyn CalendarSoundPlayer>);

impl CalendarSoundPlayerHandle {
    pub fn new<P: CalendarSoundPlayer + 'static>(player: P) -> Self {
        Self(Arc::new(player))
    }

    pub fn from_arc(player: Arc<dyn CalendarSoundPlayer>) -> Self {
        Self(player)
    }

    pub fn play(&self, tone: CalendarTone) {
        match tone {
            CalendarTone::PreRelease => self.0.play_pre_release(),
            CalendarTone::LiveRelease => self.0.play_live_release(),
        }
    }
}

impl CalendarSoundPlayer for CalendarSoundPlayerHandle {
    fn play_pre_release(&self) {
        self.0.play_pre_release();
    }

    fn play_live_release(&self) {
        self.0.play_live_release();
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SilentCalendarSoundPlayer;

impl CalendarSoundPlayer for SilentCalendarSoundPlayer {
    fn play_pre_release(&self) {}

    fn play_live_release(&self) {}
}

pub struct RodioCalendarSoundPlayer {
    #[cfg(feature = "audio")]
    requests: OnceLock<SyncSender<CalendarTone>>,
    #[cfg(feature = "audio")]
    throttle: std::sync::Mutex<CalendarSoundThrottle>,
}

impl Default for RodioCalendarSoundPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl RodioCalendarSoundPlayer {
    pub const fn new() -> Self {
        Self {
            #[cfg(feature = "audio")]
            requests: OnceLock::new(),
            #[cfg(feature = "audio")]
            throttle: std::sync::Mutex::new(CalendarSoundThrottle::new()),
        }
    }

    #[cfg(feature = "audio")]
    fn send_tone(&self, tone: CalendarTone) {
        {
            let Ok(mut throttle) = self.throttle.lock() else {
                return;
            };
            if !throttle.allows(Instant::now()) {
                return;
            }
        }
        let sender = self.requests.get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel(4);
            if let Err(error) = thread::Builder::new()
                .name(DEVICE_THREAD_NAME.to_owned())
                .spawn(move || serve_audio(rx))
            {
                log::warn!("economic calendar audio thread could not spawn: {error}");
            }
            tx
        });
        let _ = sender.try_send(tone);
    }
}

#[cfg(feature = "audio")]
impl CalendarSoundPlayer for RodioCalendarSoundPlayer {
    fn play_pre_release(&self) {
        self.send_tone(CalendarTone::PreRelease);
    }

    fn play_live_release(&self) {
        self.send_tone(CalendarTone::LiveRelease);
    }
}

#[cfg(not(feature = "audio"))]
impl CalendarSoundPlayer for RodioCalendarSoundPlayer {
    fn play_pre_release(&self) {}

    fn play_live_release(&self) {}
}

#[cfg(feature = "audio")]
struct AudioDevice {
    sink: rodio::MixerDeviceSink,
    channels: rodio::ChannelCount,
    sample_rate: rodio::SampleRate,
    pre_release: Vec<f32>,
    live_release: Vec<f32>,
}

#[cfg(feature = "audio")]
impl AudioDevice {
    fn play(&self, tone: CalendarTone) {
        let samples = match tone {
            CalendarTone::PreRelease => &self.pre_release,
            CalendarTone::LiveRelease => &self.live_release,
        };
        self.sink.mixer().add(SamplesBuffer::new(
            self.channels,
            self.sample_rate,
            samples.clone(),
        ));
    }
}

#[cfg(feature = "audio")]
fn serve_audio(requests: Receiver<CalendarTone>) {
    let device = match open_device() {
        Ok(device) => device,
        Err(error) => {
            log::warn!("economic calendar audio unavailable: {error}");
            return;
        }
    };
    while let Ok(tone) = requests.recv() {
        device.play(tone);
    }
}

#[cfg(feature = "audio")]
fn open_device() -> Result<AudioDevice, Box<dyn Error>> {
    let mut sink = DeviceSinkBuilder::open_default_sink()?;
    sink.log_on_drop(false);
    let (channels, sample_rate, pre_release) = synthesize_chime_samples(CalendarTone::PreRelease);
    let (_, _, live_release) = synthesize_chime_samples(CalendarTone::LiveRelease);
    Ok(AudioDevice {
        sink,
        channels,
        sample_rate,
        pre_release,
        live_release,
    })
}

#[cfg(feature = "audio")]
pub fn synthesize_chime_samples(
    tone: CalendarTone,
) -> (rodio::ChannelCount, rodio::SampleRate, Vec<f32>) {
    const SAMPLE_RATE: u32 = 44_100;
    let (duration_ms, f1, f2, gain, decay) = match tone {
        CalendarTone::PreRelease => (190u32, 659.25_f32, 783.99_f32, 0.13_f32, 16.0_f32),
        CalendarTone::LiveRelease => (210u32, 880.00_f32, 1_318.51_f32, 0.17_f32, 20.0_f32),
    };
    let frames = ((SAMPLE_RATE * duration_ms) / 1_000) as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    let tau = std::f32::consts::TAU;
    for frame in 0..frames {
        let t = frame as f32 / SAMPLE_RATE as f32;
        let attack = (t / 0.005).min(1.0);
        let tone_a = (tau * f1 * t).sin() * (-t * decay).exp();
        let tone_b = if t >= 0.060 {
            let tb = t - 0.060;
            let attack_b = (tb / 0.005).min(1.0);
            (tau * f2 * tb).sin() * (-tb * (decay + 2.0)).exp() * attack_b * 0.85
        } else {
            0.0
        };
        let sample = ((tone_a + tone_b) * attack * gain).clamp(-1.0, 1.0);
        samples.push(sample);
        samples.push(sample);
    }
    let channels = NonZero::new(2u16).expect("non-zero stereo channel count");
    let rate = NonZero::new(SAMPLE_RATE).expect("non-zero sample rate");
    (channels, rate, samples)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CalendarSoundThrottle {
    last_instant: Option<Instant>,
    last_ms: Option<i64>,
}

impl CalendarSoundThrottle {
    pub const fn new() -> Self {
        Self {
            last_instant: None,
            last_ms: None,
        }
    }

    pub fn allows(&mut self, now: Instant) -> bool {
        match self.last_instant {
            Some(prev) if now.saturating_duration_since(prev) < CALENDAR_SOUND_COOLDOWN => false,
            _ => {
                self.last_instant = Some(now);
                true
            }
        }
    }

    pub fn allows_ms(&mut self, now_ms: i64) -> bool {
        match self.last_ms {
            Some(prev) if now_ms.saturating_sub(prev) < CALENDAR_SOUND_COOLDOWN_MS => false,
            _ => {
                self.last_ms = Some(now_ms);
                true
            }
        }
    }

    pub fn reset(&mut self) {
        self.last_instant = None;
        self.last_ms = None;
    }
}
