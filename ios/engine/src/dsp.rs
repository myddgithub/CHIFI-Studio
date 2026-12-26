//! 10-band EQ, volume and ReplayGain for the phone player.

pub const EQ_BANDS: usize = 10;
pub const EQ_FREQS: [f32; EQ_BANDS] = [
    32.0, 64.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

#[derive(Clone, Debug)]
pub struct DspSettings {
    pub eq_on: bool,
    pub eq_gains_db: [f32; EQ_BANDS],
    pub volume: f32,
    pub replaygain: bool,
    pub rg_gain_db: f32,
    pub rg_peak: f32,
}

impl Default for DspSettings {
    fn default() -> Self {
        Self {
            eq_on: false,
            eq_gains_db: [0.0; EQ_BANDS],
            volume: 0.85,
            replaygain: false,
            rg_gain_db: 0.0,
            rg_peak: 1.0,
        }
    }
}

#[derive(Clone, Copy)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn passthrough() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    fn peaking(sr: f32, f0: f32, q: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = 2.0 * std::f32::consts::PI * f0 / sr;
        let alpha = w0.sin() / (2.0 * q);
        let cosw = w0.cos();
        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cosw;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: (-2.0 * cosw) / a0,
            a2: (1.0 - alpha / a) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn lowshelf(sr: f32, f0: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = 2.0 * std::f32::consts::PI * f0 / sr;
        let cosw = w0.cos();
        let sinw = w0.sin();
        let alpha = sinw / 2.0 * ((a + 1.0 / a) * (1.0 / 0.707 - 1.0) + 2.0).sqrt();
        let b0 = a * ((a + 1.0) - (a - 1.0) * cosw + 2.0 * a.sqrt() * alpha);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cosw);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cosw - 2.0 * a.sqrt() * alpha);
        let a0 = (a + 1.0) + (a - 1.0) * cosw + 2.0 * a.sqrt() * alpha;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cosw);
        let a2 = (a + 1.0) + (a - 1.0) * cosw - 2.0 * a.sqrt() * alpha;
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn highshelf(sr: f32, f0: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = 2.0 * std::f32::consts::PI * f0 / sr;
        let cosw = w0.cos();
        let sinw = w0.sin();
        let alpha = sinw / 2.0 * ((a + 1.0 / a) * (1.0 / 0.707 - 1.0) + 2.0).sqrt();
        let b0 = a * ((a + 1.0) + (a - 1.0) * cosw + 2.0 * a.sqrt() * alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cosw);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cosw - 2.0 * a.sqrt() * alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cosw + 2.0 * a.sqrt() * alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cosw);
        let a2 = (a + 1.0) - (a - 1.0) * cosw - 2.0 * a.sqrt() * alpha;
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }
}

pub struct DspChain {
    sample_rate: f32,
    settings: DspSettings,
    eq_l: [Biquad; EQ_BANDS],
    eq_r: [Biquad; EQ_BANDS],
}

impl DspChain {
    pub fn new(sample_rate: f32) -> Self {
        let mut chain = Self {
            sample_rate,
            settings: DspSettings::default(),
            eq_l: [Biquad::passthrough(); EQ_BANDS],
            eq_r: [Biquad::passthrough(); EQ_BANDS],
        };
        chain.rebuild();
        chain
    }

    pub fn set_settings(&mut self, settings: DspSettings) {
        self.settings = settings;
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let sr = self.sample_rate.max(1.0);
        for i in 0..EQ_BANDS {
            let g = if self.settings.eq_on {
                self.settings.eq_gains_db[i]
            } else {
                0.0
            };
            let b = if i == 0 {
                Biquad::lowshelf(sr, EQ_FREQS[i], g)
            } else if i + 1 == EQ_BANDS {
                Biquad::highshelf(sr, EQ_FREQS[i], g)
            } else {
                Biquad::peaking(sr, EQ_FREQS[i], 1.0, g)
            };
            self.eq_l[i] = b;
            self.eq_r[i] = b;
        }
    }

    pub fn process_interleaved(&mut self, frames: &mut [f32]) {
        let mut rg = 1.0;
        if self.settings.replaygain {
            rg = db_to_gain(self.settings.rg_gain_db);
            let peak = self.settings.rg_peak.max(0.01);
            if rg * peak > 1.0 {
                rg = 1.0 / peak;
            }
        }
        let gain = self.settings.volume.clamp(0.0, 1.0) * rg;
        for pair in frames.chunks_exact_mut(2) {
            let mut l = pair[0];
            let mut r = pair[1];
            if self.settings.eq_on {
                for band in &mut self.eq_l {
                    l = band.process(l);
                }
                for band in &mut self.eq_r {
                    r = band.process(r);
                }
            }
            pair[0] = (l * gain).clamp(-1.0, 1.0);
            pair[1] = (r * gain).clamp(-1.0, 1.0);
        }
    }
}

fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}
