//! **Égaliseur 5 bandes** appliqué à un son remplacé avant son encodage.
//!
//! Bande 1 : plateau grave, bandes 2 à 4 : cloches, bande 5 : plateau aigu. Filtres
//! biquadratiques classiques (« Audio EQ Cookbook » de R. Bristow-Johnson), en série.
//! Le son est filtré comme une boucle : l'état des filtres est amorcé avec la fin du son,
//! si bien que la jonction de bouclage reste propre (sons moteur).

use serde::{Deserialize, Serialize};

pub const BANDS: usize = 5;
/// Gain d'une bande (dB).
pub const GAIN_RANGE: (f32, f32) = (-18., 18.);
/// Fréquence d'une bande (Hz).
pub const FREQ_RANGE: (f32, f32) = (20., 20_000.);
/// Largeur (facteur de qualité) d'une bande.
pub const Q_RANGE: (f32, f32) = (0.1, 10.);

/// Position (0..1) d'une fréquence sur une échelle logarithmique de 20 Hz à 20 kHz.
pub fn x_of(freq: f32) -> f32 {
    ((freq.max(1.) / FREQ_RANGE.0).log10() / (FREQ_RANGE.1 / FREQ_RANGE.0).log10()).clamp(0., 1.)
}

/// Fréquence à la position `x` (0..1) de l'échelle logarithmique.
pub fn freq_at(x: f32) -> f32 {
    FREQ_RANGE.0 * (FREQ_RANGE.1 / FREQ_RANGE.0).powf(x.clamp(0., 1.))
}

/// Fréquence arrondie à 2 chiffres significatifs au-dessus de 100 Hz (réglage au glisser).
pub fn round_freq(f: f32) -> f32 {
    let step = if f < 100. { 1. } else { 10f32.powf(f.log10().floor() - 1.) };
    ((f / step).round() * step).clamp(FREQ_RANGE.0, FREQ_RANGE.1)
}

/// Forme d'une bande.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    LowShelf,
    Peak,
    HighShelf,
}

impl Shape {
    pub fn of(band: usize) -> Self {
        match band {
            0 => Shape::LowShelf,
            b if b + 1 == BANDS => Shape::HighShelf,
            _ => Shape::Peak,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Band {
    pub freq: f32,
    pub gain_db: f32,
    pub q: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Equalizer {
    pub bands: [Band; BANDS],
    /// Contourné : le son est rendu sans égaliseur (comparaison avant / après).
    #[serde(default)]
    pub bypass: bool,
}

impl Default for Equalizer {
    fn default() -> Self {
        let band = |freq, q| Band { freq, gain_db: 0., q };
        Self {
            bands: [band(80., 0.71), band(250., 1.), band(1_000., 1.), band(4_000., 1.), band(12_000., 0.71)],
            bypass: false,
        }
    }
}

impl Equalizer {
    /// Sans effet sur le son.
    pub fn is_flat(&self) -> bool {
        self.bypass || self.bands.iter().all(|b| b.gain_db.abs() < 0.05)
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Filtres actifs à la fréquence d'échantillonnage `rate`.
    fn filters(&self, rate: u32) -> Vec<Biquad> {
        if self.bypass {
            return Vec::new();
        }
        self.bands.iter().enumerate().filter_map(|(i, b)| Biquad::new(Shape::of(i), *b, rate)).collect()
    }

    /// Réponse de l'égaliseur (dB) à la fréquence `freq`.
    pub fn response_db(&self, freq: f32, rate: u32) -> f32 {
        self.filters(rate).iter().map(|f| f.response_db(freq, rate)).sum()
    }

    /// Réponse de l'égaliseur (dB) en fonction de la fréquence, filtres calculés une fois
    /// (tracé de courbes).
    pub fn curve(&self, rate: u32) -> impl Fn(f32) -> f32 {
        let filters = self.filters(rate);
        move |f| filters.iter().map(|b| b.response_db(f, rate)).sum()
    }

    /// Réponse d'une seule bande, même contournée (affichage).
    pub fn band_curve(&self, band: usize, rate: u32) -> impl Fn(f32) -> f32 {
        let filter = Biquad::new(Shape::of(band), self.bands[band], rate);
        move |f| filter.map_or(0., |b| b.response_db(f, rate))
    }

    /// Réponse d'une seule bande (dB), même contournée (affichage).
    pub fn band_response_db(&self, band: usize, freq: f32, rate: u32) -> f32 {
        Biquad::new(Shape::of(band), self.bands[band], rate).map_or(0., |f| f.response_db(freq, rate))
    }

    /// Filtre des canaux séparés (-1..1), en place.
    pub fn process(&self, planes: &mut [Vec<f32>], rate: u32) {
        let filters = self.filters(rate);
        if filters.is_empty() || self.is_flat() {
            return;
        }
        for plane in planes.iter_mut() {
            for f in &filters {
                f.run_looped(plane);
            }
        }
    }
}

/// Égaliseur en flux, pour la pré-écoute : ses réglages changent pendant la lecture sans
/// coupure (l'état de chaque filtre est conservé).
pub struct LiveEq {
    rate: u32,
    channels: usize,
    filters: [Option<Biquad>; BANDS],
    /// État `(z1, z2)` par bande et par canal.
    state: Vec<[f64; 2]>,
}

impl LiveEq {
    pub fn new(eq: &Equalizer, rate: u32, channels: u16) -> Self {
        let channels = usize::from(channels.max(1));
        let mut live = Self { rate, channels, filters: [None; BANDS], state: vec![[0.; 2]; BANDS * channels] };
        live.set(eq);
        live
    }

    pub fn set(&mut self, eq: &Equalizer) {
        for (i, f) in self.filters.iter_mut().enumerate() {
            *f = if eq.bypass { None } else { Biquad::new(Shape::of(i), eq.bands[i], self.rate) };
            if f.is_none() {
                for c in 0..self.channels {
                    self.state[i * self.channels + c] = [0.; 2];
                }
            }
        }
    }

    /// Filtre une trame entrelacée (un échantillon par canal), en place.
    pub fn process_frame(&mut self, frame: &mut [f32]) {
        for (i, f) in self.filters.iter().enumerate() {
            let Some(f) = f else { continue };
            for (c, x) in frame.iter_mut().enumerate().take(self.channels) {
                let z = &mut self.state[i * self.channels + c];
                let v = f64::from(*x);
                let y = f.b[0] * v + z[0];
                z[0] = f.b[1] * v - f.a[0] * y + z[1];
                z[1] = f.b[2] * v - f.a[1] * y;
                *x = y as f32;
            }
        }
    }
}

/// Filtre biquadratique (forme directe II transposée), coefficients normalisés.
#[derive(Debug, Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
}

impl Biquad {
    fn new(shape: Shape, band: Band, rate: u32) -> Option<Self> {
        let nyquist = rate as f32 / 2.;
        // Gain nul ou fréquence inaudible à ce taux : bande sans effet.
        if band.gain_db.abs() < 0.05 || band.freq >= nyquist * 0.98 || rate == 0 {
            return None;
        }
        let a = 10f64.powf(f64::from(band.gain_db) / 40.);
        let w0 = 2. * std::f64::consts::PI * f64::from(band.freq.max(1.)) / f64::from(rate);
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2. * f64::from(band.q.clamp(Q_RANGE.0, Q_RANGE.1)));
        let (b, a0, a1, a2) = match shape {
            Shape::Peak => ([1. + alpha * a, -2. * cos, 1. - alpha * a], 1. + alpha / a, -2. * cos, 1. - alpha / a),
            Shape::LowShelf => {
                let k = 2. * a.sqrt() * alpha;
                (
                    [a * ((a + 1.) - (a - 1.) * cos + k), 2. * a * ((a - 1.) - (a + 1.) * cos), a * ((a + 1.) - (a - 1.) * cos - k)],
                    (a + 1.) + (a - 1.) * cos + k,
                    -2. * ((a - 1.) + (a + 1.) * cos),
                    (a + 1.) + (a - 1.) * cos - k,
                )
            }
            Shape::HighShelf => {
                let k = 2. * a.sqrt() * alpha;
                (
                    [a * ((a + 1.) + (a - 1.) * cos + k), -2. * a * ((a - 1.) + (a + 1.) * cos), a * ((a + 1.) + (a - 1.) * cos - k)],
                    (a + 1.) - (a - 1.) * cos + k,
                    2. * ((a - 1.) - (a + 1.) * cos),
                    (a + 1.) - (a - 1.) * cos - k,
                )
            }
        };
        Some(Self { b: [b[0] / a0, b[1] / a0, b[2] / a0], a: [a1 / a0, a2 / a0] })
    }

    fn response_db(&self, freq: f32, rate: u32) -> f32 {
        let w = 2. * std::f64::consts::PI * f64::from(freq) / f64::from(rate);
        // |H(e^jw)|² = |b0 + b1 z⁻¹ + b2 z⁻²|² / |1 + a1 z⁻¹ + a2 z⁻²|²
        let mag2 = |c0: f64, c1: f64, c2: f64| {
            let re = c0 + c1 * w.cos() + c2 * (2. * w).cos();
            let im = -(c1 * w.sin() + c2 * (2. * w).sin());
            re * re + im * im
        };
        let num = mag2(self.b[0], self.b[1], self.b[2]);
        let den = mag2(1., self.a[0], self.a[1]).max(1e-30);
        (10. * (num / den).log10()) as f32
    }

    /// Filtre `x` comme une boucle : un premier passage (jusqu'à 2 s de la fin du son)
    /// amorce l'état, le second écrit le résultat.
    fn run_looped(&self, x: &mut [f32]) {
        let (mut z1, mut z2) = (0f64, 0f64);
        let mut step = |v: f64| {
            let y = self.b[0] * v + z1;
            z1 = self.b[1] * v - self.a[0] * y + z2;
            z2 = self.b[2] * v - self.a[1] * y;
            y
        };
        let warm = x.len().min(96_000);
        for &v in &x[x.len() - warm..] {
            step(f64::from(v));
        }
        for v in x.iter_mut() {
            *v = step(f64::from(*v)) as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eq_with(band: usize, gain: f32) -> Equalizer {
        let mut eq = Equalizer::default();
        eq.bands[band].gain_db = gain;
        eq
    }

    #[test]
    fn flat_by_default_and_when_bypassed() {
        assert!(Equalizer::default().is_flat());
        let mut eq = eq_with(2, 6.);
        assert!(!eq.is_flat());
        eq.bypass = true;
        assert!(eq.is_flat());
        assert_eq!(eq.response_db(1_000., 48_000), 0.);
    }

    #[test]
    fn response_matches_the_band_settings() {
        let eq = eq_with(2, 9.);
        assert!((eq.response_db(1_000., 48_000) - 9.).abs() < 0.05, "cloche au centre");
        assert!(eq.response_db(50., 48_000).abs() < 0.3, "loin de la cloche");
        let low = eq_with(0, -12.);
        assert!((low.response_db(20., 48_000) + 12.).abs() < 0.5, "plateau grave");
        assert!(low.response_db(5_000., 48_000).abs() < 0.1);
        let high = eq_with(4, 6.);
        assert!((high.response_db(20_000., 48_000) - 6.).abs() < 0.5, "plateau aigu");
    }

    #[test]
    fn filtering_a_tone_applies_the_gain() {
        let rate = 48_000;
        let tone: Vec<f32> = (0..rate).map(|i| (2. * std::f32::consts::PI * 1_000. * i as f32 / rate as f32).sin() * 0.25).collect();
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        let mut planes = vec![tone.clone()];
        eq_with(2, 6.).process(&mut planes, rate as u32);
        let db = 20. * (rms(&planes[0]) / rms(&tone)).log10();
        assert!((db - 6.).abs() < 0.1, "{db} dB");
    }

    #[test]
    fn live_eq_matches_offline_filtering() {
        let rate = 48_000u32;
        let x: Vec<f32> = (0..4_800).map(|i| ((i * 7919) % 200) as f32 / 200. - 0.5).collect();
        let eq = eq_with(1, 7.);
        // Hors ligne sans amorçage = flux depuis un état nul.
        let mut offline = x.clone();
        for f in eq.filters(rate) {
            let (mut z1, mut z2) = (0f64, 0f64);
            for v in offline.iter_mut() {
                let i = f64::from(*v);
                let y = f.b[0] * i + z1;
                z1 = f.b[1] * i - f.a[0] * y + z2;
                z2 = f.b[2] * i - f.a[1] * y;
                *v = y as f32;
            }
        }
        let mut live = LiveEq::new(&eq, rate, 1);
        let streamed: Vec<f32> = x.iter().map(|&v| { let mut fr = [v]; live.process_frame(&mut fr); fr[0] }).collect();
        assert!(offline.iter().zip(&streamed).all(|(a, b)| (a - b).abs() < 1e-5));
    }

    #[test]
    fn looped_filtering_keeps_the_seam_clean() {
        // Boucle d'un nombre entier de périodes : la fin rejoint le début sans saut.
        let rate = 48_000u32;
        let n = 4_800;
        let tone: Vec<f32> = (0..n).map(|i| (2. * std::f32::consts::PI * 100. * i as f32 / rate as f32).sin() * 0.5).collect();
        let mut planes = vec![tone];
        eq_with(0, 12.).process(&mut planes, rate);
        let p = &planes[0];
        let seam = (p[0] - p[n - 1]).abs();
        let typical = (p[1] - p[0]).abs().max((p[n - 1] - p[n - 2]).abs());
        assert!(seam < typical * 1.5 + 1e-3, "saut {seam} > pas {typical}");
    }
}
