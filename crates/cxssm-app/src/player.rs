//! Lecture audio (pré-écoute) via rodio.

use std::io::Cursor;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cxssm_core::eq::{Equalizer, LiveEq};

use rodio::{Decoder, OutputStream, OutputStreamHandle, Sink};

pub struct Player {
    // Le flux doit rester vivant tant qu'on joue du son.
    _stream: OutputStream,
    handle: OutputStreamHandle,
    sink: Option<Sink>,
}

impl Player {
    pub fn new() -> Result<Self, String> {
        let (stream, handle) = OutputStream::try_default().map_err(|e| e.to_string())?;
        Ok(Self { _stream: stream, handle, sink: None })
    }

    /// Joue un son en mémoire (Ogg Vorbis ou WAV), en coupant le précédent.
    pub fn play_bytes(&mut self, bytes: Vec<u8>) -> Result<(), String> {
        let source = Decoder::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
        self.play(source)
    }

    /// Joue un fichier du disque (WAV / OGG / FLAC).
    pub fn play_file(&mut self, path: &Path) -> Result<(), String> {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let source = Decoder::new(std::io::BufReader::new(file)).map_err(|e| e.to_string())?;
        self.play(source)
    }

    /// Joue un fichier en boucle jusqu'à l'arrêt (boucles moteur générées).
    pub fn play_file_looped(&mut self, path: &Path) -> Result<(), String> {
        use rodio::Source as _;
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let source = Decoder::new(std::io::BufReader::new(file)).map_err(|e| e.to_string())?;
        self.play(source.buffered().repeat_infinite())
    }

    /// Joue en boucle un son rendu **avant** égaliseur, filtré pendant la lecture par les
    /// réglages de `eq` (pré-écoute en temps réel).
    pub fn play_live(&mut self, pcm: Arc<Vec<i16>>, rate: u32, channels: u16, eq: SharedEq) -> Result<(), String> {
        if pcm.is_empty() {
            return Err("son vide".into());
        }
        let (version, settings) = eq.lock().map(|g| (g.0, g.1.clone())).unwrap_or_default();
        let ch = usize::from(channels.max(1));
        let source = LiveSource { pcm, rate, channels: channels.max(1), pos: 0, frame: vec![0.; ch], index: ch, live: LiveEq::new(&settings, rate, channels), eq, version, until_check: 0 };
        self.play(source)
    }

    fn play<S>(&mut self, source: S) -> Result<(), String>
    where
        S: rodio::Source + Send + 'static,
        S::Item: rodio::Sample + Send,
        f32: rodio::cpal::FromSample<S::Item>,
    {
        self.stop();
        let sink = Sink::try_new(&self.handle).map_err(|e| e.to_string())?;
        sink.append(source);
        self.sink = Some(sink);
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(s) = self.sink.take() {
            s.stop();
        }
    }

    pub fn is_playing(&self) -> bool {
        self.sink.as_ref().is_some_and(|s| !s.empty())
    }
}

/// Réglages d'égaliseur partagés avec la lecture : (numéro de version, réglages).
pub type SharedEq = Arc<Mutex<(u64, Equalizer)>>;

/// Source rodio : PCM 16 bits en boucle, filtré par un égaliseur modifiable en direct.
struct LiveSource {
    pcm: Arc<Vec<i16>>,
    rate: u32,
    channels: u16,
    /// Position (échantillon entrelacé) de la prochaine trame.
    pos: usize,
    frame: Vec<f32>,
    /// Canal suivant à rendre dans `frame` (`== channels` : trame à calculer).
    index: usize,
    live: LiveEq,
    eq: SharedEq,
    version: u64,
    /// Trames restantes avant de regarder si les réglages ont changé.
    until_check: u32,
}

impl Iterator for LiveSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let ch = self.frame.len();
        if self.index >= ch {
            if self.until_check == 0 {
                self.until_check = 256;
                if let Ok(g) = self.eq.try_lock() {
                    if g.0 != self.version {
                        self.version = g.0;
                        self.live.set(&g.1);
                    }
                }
            }
            self.until_check -= 1;
            if self.pos + ch > self.pcm.len() {
                self.pos = 0;
            }
            for (c, x) in self.frame.iter_mut().enumerate() {
                *x = f32::from(self.pcm[self.pos + c]) / 32768.;
            }
            self.pos += ch;
            self.live.process_frame(&mut self.frame);
            self.index = 0;
        }
        let v = self.frame[self.index].clamp(-1., 1.);
        self.index += 1;
        Some(v)
    }
}

impl rodio::Source for LiveSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}
