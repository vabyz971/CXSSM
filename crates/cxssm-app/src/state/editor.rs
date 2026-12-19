//! **Éditeur de pistes (expérimental)** : réglages d'un son remplacé (volume, hauteur)
//! et génération des boucles moteur depuis des enregistrements continus de la voiture
//! (voir [`cxssm_core::generator`]).
//!
//! Chaque modification est rendue en WAV dans un dossier temporaire, puis devient le
//! remplacement du son dans le projet : l'export, la pré-écoute et le simulateur
//! (« Sons remplacés ») l'utilisent comme n'importe quel fichier choisi à la main.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use cxssm_core::engine::MapEntry;
use cxssm_core::eq::{self, Equalizer};
use cxssm_core::generator::{self as gen, LoopSpec, Recording, RpmTrack};
use cxssm_core::{Language, SoundRef};
use gpui::{AppContext as _, Bounds, Context, Pixels, Point};

use super::{AppState, Leaf};

/// Plages des curseurs (et des valeurs saisies au clavier).
pub const GAIN_RANGE: (f32, f32) = (-100., 100.);
pub const PITCH_RANGE: (f32, f32) = (-100., 100.);
/// Plage verticale affichée par le graphique de l'égaliseur (± dB).
pub const EQ_VIEW_DB: f32 = 20.;

/// Saisie au clavier de la valeur d'un curseur.
#[derive(Debug, Clone, PartialEq)]
pub struct ValueEdit {
    pub slider: Slider,
    pub text: String,
    /// Texte de départ encore sélectionné : la première touche le remplace.
    pub fresh: bool,
}

/// Phase moteur d'un enregistrement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    /// Accélération (pied sur l'accélérateur).
    Acc = 0,
    /// Pied levé (décélération).
    Dec = 1,
}

impl Phase {
    pub fn of(on_load: bool) -> Self {
        if on_load { Phase::Acc } else { Phase::Dec }
    }
}

impl From<Phase> for cxssm_core::workspace::Phase {
    fn from(p: Phase) -> Self {
        match p {
            Phase::Acc => Self::Acc,
            Phase::Dec => Self::Dec,
        }
    }
}

impl From<cxssm_core::workspace::Phase> for Phase {
    fn from(p: cxssm_core::workspace::Phase) -> Self {
        match p {
            cxssm_core::workspace::Phase::Acc => Self::Acc,
            cxssm_core::workspace::Phase::Dec => Self::Dec,
        }
    }
}

/// Enregistrement chargé et son suivi du régime.
pub struct Take {
    pub path: PathBuf,
    pub rec: Arc<Recording>,
    pub track: Arc<RpmTrack>,
    /// Régimes couverts (min, max).
    pub range: (f32, f32),
}

/// Origine du son de remplacement.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    /// Son d'origine du jeu, seulement réglé (volume, hauteur).
    Original,
    /// Fichier choisi par l'utilisateur.
    File(PathBuf),
    /// Passage d'un enregistrement : phase et régime du passage utilisé.
    Recording { phase: Phase, rpm: f32 },
}

/// Réglages d'un son.
#[derive(Debug, Clone, PartialEq)]
pub struct SoundEdit {
    pub source: Source,
    pub gain_db: f32,
    /// Hauteur en demi-tons.
    pub semitones: f32,
    pub eq: Equalizer,
    /// Incrémenté à chaque changement : un rendu périmé est ignoré.
    pub version: u64,
    /// Version actuellement rendue (et utilisée comme remplacement).
    pub rendered: Option<u64>,
    /// Résumé du dernier rendu, ou erreur.
    pub note: Option<Result<String, String>>,
}

impl SoundEdit {
    fn new(source: Source) -> Self {
        Self { source, gain_db: 0., semitones: 0., eq: Equalizer::default(), version: 0, rendered: None, note: None }
    }

    /// Réglages relus d'un projet : la piste rendue existe déjà.
    pub(super) fn restored(source: Source, gain_db: f32, semitones: f32, eq: Equalizer) -> Self {
        Self { gain_db, semitones, eq, rendered: Some(0), ..Self::new(source) }
    }

    pub fn pitch_ratio(&self) -> f32 {
        (self.semitones / 12.).exp2()
    }

    pub fn rendering(&self) -> bool {
        self.rendered != Some(self.version) && !matches!(self.note, Some(Err(_)))
    }
}

/// Réglages dont dépend un son rendu avant égaliseur (voir [`Dry`]).
#[derive(Debug, Clone, PartialEq)]
pub struct DryKey {
    pub source: Source,
    pub gain_db: f32,
    pub semitones: f32,
}

/// Dernier rendu d'un son **avant** égaliseur : la pré-écoute le filtre en direct, si
/// bien que les réglages de l'égaliseur s'entendent pendant qu'on les change.
#[derive(Clone)]
pub struct Dry {
    pub key: DryKey,
    pub pcm: Arc<Vec<i16>>,
    pub rate: u32,
    pub channels: u16,
}

/// Choix de la source dans l'onglet Édition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Original,
    File,
    Recording,
}

impl Source {
    pub fn kind(&self) -> SourceKind {
        match self {
            Source::Original => SourceKind::Original,
            Source::File(_) => SourceKind::File,
            Source::Recording { .. } => SourceKind::Recording,
        }
    }
}

/// Curseur en cours de glisser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slider {
    Gain,
    Pitch,
    /// Régime du passage de l'enregistrement.
    Passage,
    /// Égaliseur : fréquence, gain et largeur d'une bande.
    EqFreq(usize),
    EqGain(usize),
    EqQ(usize),
}

impl Slider {
    pub fn is_eq(self) -> bool {
        matches!(self, Slider::EqFreq(_) | Slider::EqGain(_) | Slider::EqQ(_))
    }
}

#[derive(Default)]
pub struct Editor {
    /// Enregistrements de la voiture : `[accélération, pied levé]`.
    pub takes: [Option<Take>; 2],
    pub loading: [bool; 2],
    pub edits: HashMap<SoundRef, SoundEdit>,
    /// Rendus avant égaliseur, pour la pré-écoute en direct.
    pub dry: HashMap<SoundRef, Dry>,
    /// Pistes des curseurs (mémorisées au rendu pour le glisser) : gain, hauteur, passage.
    pub tracks: [Rc<Cell<Bounds<Pixels>>>; 3],
    /// Zone du graphique de l'égaliseur (mémorisée au rendu pour le glisser des bandes).
    pub eq_graph: Rc<Cell<Bounds<Pixels>>>,
    /// Bande de l'égaliseur sélectionnée.
    pub eq_band: usize,
    /// Dernier réglage de largeur à la molette : les crans rapprochés forment une seule action.
    eq_wheel: Option<std::time::Instant>,
    counter: u64,
}

impl Editor {
    pub fn take(&self, phase: Phase) -> Option<&Take> {
        self.takes[phase as usize].as_ref()
    }

    pub fn track(&self, slider: Slider) -> &Rc<Cell<Bounds<Pixels>>> {
        match slider {
            Slider::Gain => &self.tracks[0],
            Slider::Pitch => &self.tracks[1],
            Slider::Passage => &self.tracks[2],
            Slider::EqFreq(_) | Slider::EqGain(_) | Slider::EqQ(_) => &self.eq_graph,
        }
    }
}

/// Nom d'un curseur (français, anglais), pour l'historique.
fn slider_name(slider: Slider) -> (&'static str, &'static str) {
    match slider {
        Slider::Gain => ("Volume", "Volume"),
        Slider::Pitch => ("Hauteur", "Pitch"),
        Slider::Passage => ("Passage", "Passage"),
        Slider::EqFreq(_) | Slider::EqGain(_) | Slider::EqQ(_) => ("Égaliseur", "Equalizer"),
    }
}

/// Entrée de carte à suivre pour un son : celle où il est le plus fort (l'accélération
/// à égalité).
pub fn main_entry<'a>(entries: impl IntoIterator<Item = &'a MapEntry>, r: SoundRef) -> Option<&'a MapEntry> {
    entries
        .into_iter()
        .filter(|m| m.sound == r)
        .max_by(|a, b| a.peak_volume.total_cmp(&b.peak_volume).then(a.on_load.cmp(&b.on_load)))
}

impl AppState {
    /// Carte de la voiture affichée (si elle est calculée).
    pub fn car_map(&self) -> Option<&Vec<MapEntry>> {
        let Some(Leaf::Car(i)) = self.leaf else { return None };
        self.engine.maps.get(&i).and_then(|m| m.as_ref().ok())
    }

    /// Régime naturel du son dans la voiture affichée.
    pub fn native_rpm(&self, r: SoundRef) -> Option<f32> {
        main_entry(self.car_map()?, r)?.native_rpm()
    }

    /// Régimes de l'enregistrement `phase` utilisables pour ce son : ceux dont la hauteur
    /// peut être ramenée au régime visé (naturel × hauteur réglée) à ±35 % près.
    pub fn passage_range(&self, r: SoundRef, phase: Phase, semitones: f32) -> Option<(f32, f32)> {
        let (lo, hi) = self.editor.take(phase)?.range;
        let Some(target) = self.native_rpm(r).map(|n| n * (semitones / 12.).exp2()) else { return Some((lo, hi)) };
        let (a, b) = ((target / gen::MAX_SHIFT).max(lo), (target * gen::MAX_SHIFT).min(hi));
        Some(if a < b { (a, b) } else { (lo, hi) })
    }

    /// Choisit l'enregistrement d'une phase et en suit le régime en arrière-plan.
    pub fn pick_take(&mut self, phase: Phase, cx: &mut Context<Self>) {
        let title = match phase {
            Phase::Acc => self.t("Enregistrement en accélération (WAV)", "Acceleration recording (WAV)"),
            Phase::Dec => self.t("Enregistrement pied levé (WAV)", "Deceleration recording (WAV)"),
        };
        cx.spawn(async move |this, cx| {
            let Some(file) = rfd::AsyncFileDialog::new().set_title(title).add_filter("WAV", &["wav"]).pick_file().await else {
                return;
            };
            let path = file.path().to_path_buf();
            let _ = this.update(cx, |s, cx| s.load_take(phase, path, cx));
        })
        .detach();
    }

    /// Charge l'enregistrement `path` d'une phase et en suit le régime en arrière-plan.
    pub fn load_take(&mut self, phase: Phase, path: PathBuf, cx: &mut Context<Self>) {
        self.editor.loading[phase as usize] = true;
        cx.notify();
        let ws = self.workspace.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn(async move {
                    // Projet : l'enregistrement est copié dans `audio/recordings/`.
                    let p = match &ws {
                        Some(ws) => ws.import_recording(&path).map_err(|e| e.to_string())?,
                        None => path,
                    };
                    let rec = Recording::load(&p).map_err(|e| e.to_string())?;
                    let track = gen::track_rpm(&rec, gen::DEFAULT_ORDER).map_err(|e| e.to_string())?;
                    let range = track.range().ok_or("régime introuvable dans l'enregistrement")?;
                    Ok::<_, String>(Take { path: p, rec: Arc::new(rec), track: Arc::new(track), range })
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                s.editor.loading[phase as usize] = false;
                match res {
                    Ok(take) => {
                        let (lo, hi) = take.range;
                        s.set_status(
                            format!("Enregistrement chargé : {lo:.0} → {hi:.0} tr/min"),
                            format!("Recording loaded: {lo:.0} → {hi:.0} rpm"),
                            cx,
                        );
                        s.editor.takes[phase as usize] = Some(take);
                        s.project_changed(false);
                    }
                    Err(e) => s.set_status(format!("Enregistrement illisible : {e}"), format!("Unreadable recording: {e}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Source par défaut d'un son tiré d'un enregistrement : sa phase (ou l'autre si
    /// elle manque) et son régime naturel, ramené dans la plage enregistrée.
    fn default_recording_source(&self, r: SoundRef) -> Option<Source> {
        let entry = main_entry(self.car_map()?, r)?;
        let native = entry.native_rpm()?;
        let preferred = Phase::of(entry.on_load);
        let other = if preferred == Phase::Acc { Phase::Dec } else { Phase::Acc };
        let covers = |p: Phase| self.editor.take(p).map(|t| native / native.clamp(t.range.0, t.range.1));
        // Phase de même nature si elle couvre ce régime à ±35 % près, sinon l'autre.
        let phase = match (covers(preferred), covers(other)) {
            (Some(k), _) if k <= gen::MAX_SHIFT => preferred,
            (_, Some(k)) if k <= gen::MAX_SHIFT => other,
            (Some(_), _) => preferred,
            (None, Some(_)) => other,
            (None, None) => return None,
        };
        let (lo, hi) = self.passage_range(r, phase, 0.)?;
        Some(Source::Recording { phase, rpm: native.clamp(lo, hi) })
    }

    /// Le son peut être tiré d'un enregistrement (voiture cartographiée, enregistrement chargé).
    pub fn can_use_recording(&self, r: SoundRef) -> bool {
        self.default_recording_source(r).is_some()
    }

    /// Source affichée pour un son : celle de son édition, sinon le fichier qui le
    /// remplace, sinon le son d'origine.
    pub fn source_kind(&self, r: SoundRef) -> SourceKind {
        match self.editor.edits.get(&r) {
            Some(e) => e.source.kind(),
            None if self.project.as_ref().is_some_and(|p| p.replacements.contains_key(&r)) => SourceKind::File,
            None => SourceKind::Original,
        }
    }

    /// Change la source du son et le rend (volume et hauteur conservés).
    pub fn set_edit_source(&mut self, r: SoundRef, kind: SourceKind, cx: &mut Context<Self>) {
        if self.source_kind(r) == kind {
            return;
        }
        if kind != SourceKind::File {
            self.checkpoint("Source du son", "Sound source");
        }
        let source = match kind {
            SourceKind::Original => Source::Original,
            SourceKind::Recording => match self.default_recording_source(r) {
                Some(s) => s,
                None => return,
            },
            // Fichier : il faut en choisir un ; rien ne change si le choix est annulé.
            SourceKind::File => return self.pick_replacement(r, cx),
        };
        let edit = self.editor.edits.entry(r).or_insert_with(|| SoundEdit::new(source.clone()));
        edit.source = source;
        self.render_edit(r, cx);
    }

    /// Choisit la phase de l'enregistrement utilisé pour ce son.
    pub fn set_edit_phase(&mut self, r: SoundRef, phase: Phase, cx: &mut Context<Self>) {
        let semis = self.editor.edits.get(&r).map_or(0., |e| e.semitones);
        let Some((lo, hi)) = self.passage_range(r, phase, semis) else { return };
        let native = self.native_rpm(r);
        match self.editor.edits.get(&r).map(|e| &e.source) {
            Some(Source::Recording { phase: p, .. }) if *p != phase => {}
            _ => return,
        }
        self.checkpoint("Phase de l'enregistrement", "Recording phase");
        let Some(edit) = self.editor.edits.get_mut(&r) else { return };
        let Source::Recording { phase: p, rpm } = &mut edit.source else { return };
        *p = phase;
        *rpm = native.unwrap_or(*rpm).clamp(lo, hi);
        self.render_edit(r, cx);
    }

    /// Le fichier choisi à la main devient la source de l'édition (réglages conservés).
    pub(super) fn on_file_replacement(&mut self, r: SoundRef, path: PathBuf, cx: &mut Context<Self>) {
        // Projet : le fichier est copié dans `audio/imported/`.
        self.checkpoint("Importer un fichier", "Import a file");
        let path = match (&self.workspace, self.project.as_ref().and_then(|p| p.sample(r))) {
            (Some(ws), Some((bank, smp))) => match ws.import(&path, &bank.name, &smp.name) {
                Ok(p) => p,
                Err(e) => {
                    self.set_status(format!("Copie dans le projet impossible : {e}"), format!("Cannot copy into the project: {e}"), cx);
                    return;
                }
            },
            _ => path,
        };
        match self.editor.edits.get_mut(&r) {
            Some(edit) => {
                edit.source = Source::File(path);
                self.render_edit(r, cx);
            }
            None => {
                if let Some(p) = self.project.as_mut() {
                    p.set_replacement(r, path);
                }
                self.refresh_modded_engine(cx);
                self.project_changed(true);
            }
        }
    }

    pub(super) fn forget_edit(&mut self, r: SoundRef) {
        self.editor.edits.remove(&r);
        self.editor.dry.remove(&r);
    }

    /// Curseur sous la souris : met à jour la valeur (le rendu se fait au relâchement).
    pub fn slide(&mut self, slider: Slider, x: Pixels) {
        let Some(r) = self.sound else { return };
        let b = self.editor.track(slider).get();
        if b.size.width <= gpui::px(0.) {
            return;
        }
        let t = ((x - b.origin.x) / b.size.width).clamp(0., 1.);
        let passage = match self.editor.edits.get(&r) {
            Some(e @ SoundEdit { source: Source::Recording { phase, .. }, .. }) => self.passage_range(r, *phase, e.semitones),
            _ => None,
        };
        let Some(edit) = self.editor.edits.get_mut(&r) else { return };
        let lerp = |(lo, hi): (f32, f32)| lo + (hi - lo) * t;
        match slider {
            Slider::Gain => edit.gain_db = (lerp(GAIN_RANGE) * 2.).round() / 2.,
            Slider::Pitch => edit.semitones = (lerp(PITCH_RANGE) * 10.).round() / 10.,
            Slider::Passage => {
                if let (Some(range), Source::Recording { rpm, .. }) = (passage, &mut edit.source) {
                    *rpm = (lerp(range) / 10.).round() * 10.;
                }
            }
            // Égaliseur : réglé dans son graphique (voir `eq_drag`).
            Slider::EqFreq(_) | Slider::EqGain(_) | Slider::EqQ(_) => {}
        }
    }

    /// Crée l'édition d'un son pour régler son volume et sa hauteur : celle du fichier
    /// qui le remplace, sinon celle du son d'origine du jeu.
    pub fn ensure_edit(&mut self, r: SoundRef) {
        if self.editor.edits.contains_key(&r) {
            return;
        }
        let source = match self.project.as_ref().and_then(|p| p.replacements.get(&r).cloned()) {
            Some(path) => Source::File(path),
            None => Source::Original,
        };
        let mut e = SoundEdit::new(source);
        e.rendered = Some(0);
        self.editor.edits.insert(r, e);
    }

    /// Remet un réglage à zéro : volume et hauteur pour tous les sons sélectionnés.
    pub fn reset_slider(&mut self, r: SoundRef, slider: Slider, cx: &mut Context<Self>) {
        let targets = self.slider_targets(r, slider);
        let (fr, en) = self.action_label(slider_name(slider).0, slider_name(slider).1, targets.len());
        self.checkpoint(format!("{fr} à zéro"), format!("Reset {en}"));
        for t in targets.into_iter().filter(|&t| t != r) {
            self.ensure_edit(t);
            if let Some(e) = self.editor.edits.get_mut(&t) {
                match slider {
                    Slider::Gain => e.gain_db = 0.,
                    Slider::Pitch => e.semitones = 0.,
                    Slider::Passage => continue,
                    Slider::EqFreq(_) | Slider::EqGain(_) | Slider::EqQ(_) => e.eq = Equalizer::default(),
                }
                self.render_edit(t, cx);
            }
        }
        self.reset_one(r, slider, cx);
    }

    fn reset_one(&mut self, r: SoundRef, slider: Slider, cx: &mut Context<Self>) {
        self.ensure_edit(r);
        let passage = match self.editor.edits.get(&r) {
            Some(e @ SoundEdit { source: Source::Recording { phase, .. }, .. }) => {
                self.passage_range(r, *phase, e.semitones).zip(self.native_rpm(r)).map(|((lo, hi), n)| n.clamp(lo, hi))
            }
            _ => None,
        };
        let Some(edit) = self.editor.edits.get_mut(&r) else { return };
        match slider {
            Slider::Gain => edit.gain_db = 0.,
            Slider::Pitch => edit.semitones = 0.,
            Slider::Passage => {
                if let (Some(v), Source::Recording { rpm, .. }) = (passage, &mut edit.source) {
                    *rpm = v;
                }
            }
            Slider::EqFreq(_) | Slider::EqGain(_) | Slider::EqQ(_) => edit.eq = Equalizer::default(),
        }
        self.render_edit(r, cx);
    }

    /// Rend l'édition du son en WAV (en arrière-plan) et en fait son remplacement.
    pub fn render_edit(&mut self, r: SoundRef, cx: &mut Context<Self>) {
        // La pré-écoute en direct prend tout de suite les nouveaux réglages d'égaliseur.
        self.push_live_eq(cx);
        let native = self.native_rpm(r);
        // Le passage reste dans la plage utilisable (elle dépend de la hauteur réglée).
        let clamp = match self.editor.edits.get(&r) {
            Some(e @ SoundEdit { source: Source::Recording { phase, .. }, .. }) => self.passage_range(r, *phase, e.semitones),
            _ => None,
        };
        if let (Some((lo, hi)), Some(SoundEdit { source: Source::Recording { rpm, .. }, .. })) = (clamp, self.editor.edits.get_mut(&r)) {
            *rpm = rpm.clamp(lo, hi);
        }
        let Some(p) = self.project.as_ref() else { return };
        let Some((bank, sample)) = p.sample(r) else { return };
        let (codec, sample, bank_name) = (bank.fsb.codec, sample.clone(), bank.name.clone());
        // Numéro de rendu unique (même après annuler / rétablir, qui recrée les éditions).
        self.editor.counter += 1;
        let stamp = self.editor.counter;
        let Some(edit) = self.editor.edits.get_mut(&r) else { return };
        edit.version = stamp;
        edit.note = None;
        let (version, source, gain_db, pitch) = (edit.version, edit.source.clone(), edit.gain_db, edit.pitch_ratio());
        let eq = edit.eq.clone();
        let flat = eq.is_flat();
        let key = DryKey { source: source.clone(), gain_db, semitones: edit.semitones };

        // Son d'origine sans réglage : plus de remplacement.
        if source == Source::Original && gain_db == 0. && pitch == 1. && flat {
            edit.rendered = Some(version);
            self.editor.dry.remove(&r);
            self.stop_replacement(&[r], cx);
            let had = self.project.as_mut().is_some_and(|p| p.replacements.contains_key(&r));
            if let Some(p) = self.project.as_mut() {
                p.clear_replacement(r);
            }
            if had {
                self.refresh_modded_engine(cx);
                self.project_changed(true);
            }
            cx.notify();
            return;
        }
        // Fichier sans réglage : utilisé tel quel.
        if let Source::File(path) = &source {
            if gain_db == 0. && pitch == 1. && flat {
                edit.rendered = Some(version);
                let path = path.clone();
                if let Some(p) = self.project.as_mut() {
                    p.set_replacement(r, path);
                }
                self.refresh_modded_engine(cx);
                self.project_changed(true);
                cx.notify();
                return;
            }
        }
        let take = match &source {
            Source::Recording { phase, .. } => match self.editor.take(*phase) {
                Some(t) => Some((t.rec.clone(), t.track.clone())),
                None => return,
            },
            Source::File(_) | Source::Original => None,
        };
        // Rendu dans un fichier à part, puis renommé en piste du son s'il est toujours à jour.
        // Projet : `audio/edited/<banque>_<son>.wav` ; sinon un dossier temporaire.
        let final_path = match &self.workspace {
            Some(ws) => Some(ws.edited_path(&bank_name, &sample.name)),
            None => None,
        };
        let out = match &final_path {
            Some(f) => f.with_extension(format!("part{stamp}.wav")),
            None => std::env::temp_dir()
                .join(format!("cxssm-edits-{}", std::process::id()))
                .join(format!("{bank_name}_{}_{stamp}.wav", sample.name)),
        };
        let dir = out.parent().map(PathBuf::from).unwrap_or_default();
        let lang = self.lang();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn(async move {
                    let (mut g, mut note) = match (&source, take) {
                        (Source::Recording { rpm, .. }, Some((rec, track))) => {
                            let native = native.ok_or("régime naturel inconnu (carte de la voiture absente)")?;
                            let rms = gen::sample_rms(codec, &sample).map_err(|e| e.to_string())?;
                            let spec = LoopSpec {
                                rpm: native * pitch,
                                rate: sample.frequency,
                                channels: sample.channels,
                                seconds: (sample.duration_secs() as f32).clamp(1., 2.5),
                                rms: rms * 10f32.powf(gain_db / 20.),
                                source_rpm: Some(*rpm),
                            };
                            let g = gen::make_loop(&rec, &track, spec).map_err(|e| e.to_string())?;
                            let secs = g.pcm.len() as f32 / f32::from(g.channels.max(1)) / g.rate as f32;
                            let note = match lang {
                                Language::Fr => format!(
                                    "Passage à {:.0} tr/min ({:.1} s) · hauteur ×{:.2} · boucle de {secs:.2} s",
                                    g.source_rpm, g.source_time, g.shift
                                ),
                                Language::En => format!(
                                    "Passage at {:.0} rpm ({:.1} s) · pitch ×{:.2} · {secs:.2} s loop",
                                    g.source_rpm, g.source_time, g.shift
                                ),
                            };
                            (g, note)
                        }
                        (Source::File(path), _) => {
                            let g = gen::process_file(path, &sample, gain_db, pitch).map_err(|e| e.to_string())?;
                            (g, String::new())
                        }
                        (Source::Original, _) => {
                            let g = gen::process_original(codec, &sample, gain_db, pitch).map_err(|e| e.to_string())?;
                            (g, String::new())
                        }
                        _ => return Err("enregistrement absent".to_string()),
                    };
                    // Égaliseur (le son d'avant est gardé pour la pré-écoute en direct),
                    // puis avertissement si le son sature.
                    let dry = (Arc::new(g.pcm.clone()), g.rate, g.channels);
                    let clipped = gen::apply_eq(&mut g, &eq);
                    if clipped > 0.0005 {
                        let warn = match lang {
                            Language::Fr => format!("Égaliseur : {:.1} % du son sature, baissez le volume ou les bandes", clipped * 100.),
                            Language::En => format!("Equalizer: {:.1} % of the sound clips, lower the volume or the bands", clipped * 100.),
                        };
                        note = if note.is_empty() { warn } else { format!("{note}\n{warn}") };
                    }
                    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                    gen::write_wav(&out, &g).map_err(|e| e.to_string())?;
                    Ok::<_, String>((out, note, dry))
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                let current = s.editor.edits.get(&r).is_some_and(|e| e.version == version);
                if !current {
                    // Rendu périmé : un plus récent est en cours.
                    if let (Ok((path, _, _)), Some(_)) = (&res, &final_path) {
                        let _ = std::fs::remove_file(path);
                    }
                    return;
                }
                // Piste définitive du son (projet).
                let res = res.and_then(|(path, note, dry)| match &final_path {
                    Some(f) => std::fs::rename(&path, f).map(|_| (f.clone(), note, dry)).map_err(|e| e.to_string()),
                    None => Ok((path, note, dry)),
                });
                let Some(edit) = s.editor.edits.get_mut(&r) else { return };
                match res {
                    Ok((path, note, (pcm, rate, channels))) => {
                        edit.rendered = Some(version);
                        edit.note = (!note.is_empty()).then_some(Ok(note));
                        if let Some(p) = s.project.as_mut() {
                            p.set_replacement(r, path);
                        }
                        s.editor.dry.insert(r, Dry { key, pcm, rate, channels });
                        s.on_rendered(r, cx);
                        s.refresh_modded_engine(cx);
                        s.project_changed(true);
                    }
                    Err(e) => edit.note = Some(Err(e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Sons touchés par un curseur : toute la sélection pour le volume et la hauteur,
    /// seulement le son affiché pour le passage (propre à chaque son).
    fn slider_targets(&self, r: SoundRef, slider: Slider) -> Vec<SoundRef> {
        let sel = self.selected();
        if slider == Slider::Passage || !sel.contains(&r) {
            vec![r]
        } else {
            sel
        }
    }

    /// Clic sur la valeur d'un curseur : ouvre sa saisie au clavier.
    pub fn begin_value_edit(&mut self, r: SoundRef, slider: Slider, cx: &mut Context<Self>) {
        let eq0 = Equalizer::default();
        let v = self.editor.edits.get(&r).map_or_else(
            || match slider {
                Slider::EqFreq(b) => eq0.bands[b].freq,
                Slider::EqQ(b) => eq0.bands[b].q,
                _ => 0.,
            },
            |e| match slider {
                Slider::Gain => e.gain_db,
                Slider::Pitch => e.semitones,
                Slider::Passage => 0.,
                Slider::EqFreq(b) => e.eq.bands[b].freq,
                Slider::EqGain(b) => e.eq.bands[b].gain_db,
                Slider::EqQ(b) => e.eq.bands[b].q,
            },
        );
        if let Slider::EqFreq(b) | Slider::EqGain(b) | Slider::EqQ(b) = slider {
            self.editor.eq_band = b;
        }
        let text = format!("{v:.2}").trim_end_matches('0').trim_end_matches('.').to_string();
        let text = if text == "-0" { "0".into() } else { text };
        self.value_edit = Some(ValueEdit { slider, text, fresh: true });
        cx.notify();
    }

    /// Touche dans le champ de saisie d'une valeur. Renvoie `false` si elle ne le concerne pas.
    pub fn value_key(&mut self, k: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(edit) = self.value_edit.as_mut() else { return false };
        let m = &k.modifiers;
        match k.key.as_str() {
            "enter" => {
                self.commit_value_edit(cx);
                return true;
            }
            "escape" => self.value_edit = None,
            "backspace" if edit.fresh => edit.text.clear(),
            "backspace" => {
                edit.text.pop();
            }
            _ if m.control || m.platform || m.alt => return false,
            _ => match k.key_char.as_deref() {
                Some(c) if c.len() == 1 && "0123456789.,-+kK".contains(c) => {
                    if edit.fresh {
                        edit.text.clear();
                    }
                    if edit.text.len() < 8 {
                        edit.text.push_str(c);
                    }
                }
                _ => return false,
            },
        }
        if let Some(e) = self.value_edit.as_mut() {
            e.fresh = false;
        }
        cx.notify();
        true
    }

    /// Fin de la saisie (Entrée ou clic ailleurs) : la valeur, bornée à la plage du curseur,
    /// est appliquée au son affiché et à la sélection, comme au relâchement d'un curseur.
    pub fn commit_value_edit(&mut self, cx: &mut Context<Self>) {
        let Some(ValueEdit { slider, text, .. }) = self.value_edit.take() else { return };
        cx.notify();
        let Some(r) = self.sound else { return };
        // « 2k » ou « 2,5 k » : kilohertz.
        let t = text.trim().replace(',', ".").to_lowercase();
        let (t, mul) = match t.strip_suffix('k') {
            Some(t) => (t.trim().to_string(), 1000.),
            None => (t, 1.),
        };
        let Ok(v) = t.parse::<f32>().map(|v| v * mul) else { return };
        let (range, step) = match slider {
            Slider::Gain => (GAIN_RANGE, 10.),
            Slider::Pitch => (PITCH_RANGE, 100.),
            Slider::Passage => return,
            Slider::EqFreq(_) => (eq::FREQ_RANGE, 1.),
            Slider::EqGain(_) => (eq::GAIN_RANGE, 10.),
            Slider::EqQ(_) => (eq::Q_RANGE, 100.),
        };
        let v = (v.clamp(range.0, range.1) * step).round() / step;
        self.begin_slide(r, slider);
        let Some(edit) = self.editor.edits.get_mut(&r) else { return };
        match slider {
            Slider::Gain => edit.gain_db = v,
            Slider::Pitch => edit.semitones = v,
            Slider::Passage => {}
            Slider::EqFreq(b) => edit.eq.bands[b].freq = v,
            Slider::EqGain(b) => edit.eq.bands[b].gain_db = v,
            Slider::EqQ(b) => edit.eq.bands[b].q = v,
        }
        self.finish_slide(slider, cx);
    }

    /// Début du glisser d'un curseur.
    pub fn begin_slide(&mut self, r: SoundRef, slider: Slider) {
        let targets = self.slider_targets(r, slider);
        let (fr, en) = slider_name(slider);
        let (fr, en) = self.action_label(fr, en, targets.len());
        self.checkpoint(fr, en);
        self.ensure_edit(r);
    }

    /// Fin du glisser : la valeur du son affiché est appliquée à toute la sélection,
    /// puis chaque son est rendu.
    pub fn finish_slide(&mut self, slider: Slider, cx: &mut Context<Self>) {
        let Some(r) = self.sound else { return };
        let Some(e) = self.editor.edits.get(&r) else { return };
        let (gain, semis, eq) = (e.gain_db, e.semitones, e.eq.clone());
        for t in self.slider_targets(r, slider) {
            if t != r {
                self.ensure_edit(t);
                let Some(e) = self.editor.edits.get_mut(&t) else { continue };
                match slider {
                    Slider::Gain if e.gain_db != gain => e.gain_db = gain,
                    Slider::Pitch if e.semitones != semis => e.semitones = semis,
                    // Égaliseur : toutes ses bandes sont recopiées.
                    Slider::EqFreq(_) | Slider::EqGain(_) | Slider::EqQ(_) if e.eq != eq => e.eq = eq.clone(),
                    _ => continue,
                }
            }
            self.render_edit(t, cx);
        }
    }

    /// « Restaurer les originaux » : tous les sons sélectionnés.
    pub fn restore_selected(&mut self, cx: &mut Context<Self>) {
        let sel = self.selected();
        let (fr, en) = self.action_label("Restaurer l'original", "Restore original", sel.len());
        self.checkpoint(fr, en);
        self.stop_replacement(&sel, cx);
        for r in sel {
            self.forget_edit(r);
            if let Some(p) = self.project.as_mut() {
                p.clear_replacement(r);
            }
        }
        self.refresh_modded_engine(cx);
        self.project_changed(true);
        cx.notify();
    }

    /// Génère toutes les pistes de la voiture affichée depuis ses enregistrements.
    pub fn generate_car(&mut self, cx: &mut Context<Self>) {
        self.checkpoint("Générer les pistes de la voiture", "Generate the car's tracks");
        let Some(map) = self.car_map() else { return };
        let mut sounds: Vec<SoundRef> = map.iter().map(|m| m.sound).collect();
        sounds.dedup();
        let mut done = 0;
        for r in sounds {
            if self.editor.edits.get(&r).is_some_and(|e| matches!(e.source, Source::Recording { .. })) {
                continue;
            }
            if let Some(source) = self.default_recording_source(r) {
                self.editor.edits.insert(r, SoundEdit::new(source));
                self.render_edit(r, cx);
                done += 1;
            }
        }
        self.set_status(
            format!("Génération de {done} piste(s) depuis les enregistrements (détail dans l'onglet Édition de chaque son)"),
            format!("Generating {done} track(s) from the recordings (details in each sound's Edit tab)"),
            cx,
        );
    }

    /// Clic dans le graphique de l'égaliseur : sélectionne la bande la plus proche, et la
    /// renvoie si le clic tombe sur sa poignée (à 24 px près).
    pub fn eq_hit(&mut self, r: SoundRef, pos: Point<Pixels>) -> Option<usize> {
        let (i, d) = self.eq_nearest(r, pos)?;
        self.editor.eq_band = i;
        (d <= 24.).then_some(i)
    }

    /// Poignée de bande la plus proche de `pos`, et sa distance (px).
    pub fn eq_nearest(&self, r: SoundRef, pos: Point<Pixels>) -> Option<(usize, f32)> {
        let b = self.editor.eq_graph.get();
        if b.size.width <= gpui::px(0.) || b.size.height <= gpui::px(0.) {
            return None;
        }
        let eq = self.editor.edits.get(&r).map(|e| e.eq.clone()).unwrap_or_default();
        let node = |i: usize| {
            let band = eq.bands[i];
            let x = b.origin.x + b.size.width * eq::x_of(band.freq);
            let y = b.origin.y + b.size.height * (0.5 - band.gain_db / (2. * EQ_VIEW_DB));
            ((x - pos.x) / gpui::px(1.)).hypot((y - pos.y) / gpui::px(1.))
        };
        (0..eq::BANDS).map(|i| (i, node(i))).min_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// Début du glisser d'une bande.
    pub fn eq_grab(&mut self, r: SoundRef, band: usize) {
        self.begin_slide(r, Slider::EqGain(band));
        self.drag = Some(super::Drag::Eq(band));
    }

    /// Glisser d'une bande : horizontal pour la fréquence, vertical pour le gain.
    pub fn eq_drag(&mut self, band: usize, pos: Point<Pixels>) {
        let Some(r) = self.sound else { return };
        let b = self.editor.eq_graph.get();
        if b.size.width <= gpui::px(0.) || b.size.height <= gpui::px(0.) {
            return;
        }
        let tx = ((pos.x - b.origin.x) / b.size.width).clamp(0., 1.);
        let ty = ((pos.y - b.origin.y) / b.size.height).clamp(0., 1.);
        let Some(edit) = self.editor.edits.get_mut(&r) else { return };
        let band = &mut edit.eq.bands[band];
        band.freq = eq::round_freq(eq::freq_at(tx));
        let g = ((0.5 - ty) * 2. * EQ_VIEW_DB).clamp(eq::GAIN_RANGE.0, eq::GAIN_RANGE.1);
        // Aimanté à 0 dB.
        band.gain_db = if g.abs() < 0.4 { 0. } else { (g * 10.).round() / 10. };
    }


    /// Molette sur la poignée d'une bande : sa largeur (Q). Le son n'est rendu qu'à la fin
    /// du geste (400 ms sans cran).
    pub fn eq_wheel(&mut self, r: SoundRef, band: usize, dy: f32, cx: &mut Context<Self>) {
        if dy == 0. {
            return;
        }
        self.editor.eq_band = band;
        let now = std::time::Instant::now();
        // Une action d'annulation par geste de molette (crans à moins de 0,8 s).
        if self.editor.eq_wheel.is_none_or(|t| now.duration_since(t).as_secs_f32() > 0.8) {
            self.begin_slide(r, Slider::EqQ(band));
        } else {
            self.ensure_edit(r);
        }
        self.editor.eq_wheel = Some(now);
        let Some(edit) = self.editor.edits.get_mut(&r) else { return };
        let q = &mut edit.eq.bands[band].q;
        *q = ((*q * (1.0f32 + 0.004 * dy.abs()).powf(-dy.signum())).clamp(eq::Q_RANGE.0, eq::Q_RANGE.1) * 100.).round() / 100.;
        self.push_live_eq(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
            let _ = this.update(cx, |s, cx| {
                let idle = s.editor.eq_wheel.is_some_and(|t| t.elapsed().as_millis() >= 380);
                if idle && s.sound == Some(r) {
                    s.editor.eq_wheel = None;
                    s.finish_slide(Slider::EqQ(band), cx);
                }
            });
        })
        .detach();
    }

    /// Double-clic sur une bande : son gain revient à 0 dB.
    pub fn eq_reset_band(&mut self, r: SoundRef, band: usize, cx: &mut Context<Self>) {
        self.begin_slide(r, Slider::EqGain(band));
        if let Some(e) = self.editor.edits.get_mut(&r) {
            e.eq.bands[band] = Equalizer::default().bands[band];
        }
        self.finish_slide(Slider::EqGain(band), cx);
    }

    /// Contourne l'égaliseur (ou le rétablit) pour le son et la sélection.
    pub fn toggle_eq_bypass(&mut self, r: SoundRef, cx: &mut Context<Self>) {
        let band = self.editor.eq_band;
        self.begin_slide(r, Slider::EqGain(band));
        if let Some(e) = self.editor.edits.get_mut(&r) {
            e.eq.bypass = !e.eq.bypass;
        }
        self.finish_slide(Slider::EqGain(band), cx);
    }

    pub fn select_eq_band(&mut self, band: usize, cx: &mut Context<Self>) {
        self.editor.eq_band = band.min(eq::BANDS - 1);
        cx.notify();
    }

    /// Un rendu est en cours.
    pub fn editor_busy(&self) -> bool {
        self.editor.loading.iter().any(|&l| l) || self.editor.edits.values().any(SoundEdit::rendering)
    }
}
