//! # cxssm-core
//!
//! Couche métier indépendante de l'interface : l'application GPUI et la CLI
//! l'utilisent toutes les deux.
//!
//! - [`project::ModProject`] : bundle ouvert + liste des sons + remplacements en attente
//! - [`audio`] : analyse des fichiers audio fournis par l'utilisateur
//! - [`encoder`] : encodage FSB5 (PCM natif, ou `fsbankcl` de FMOD pour Vorbis/FADPCM)
//! - [`preview`] : décodage d'un son du jeu pour l'écouter ou l'exporter
//! - [`eq`] : égaliseur 5 bandes appliqué aux sons remplacés
//! - [`engine`] : simulateur moteur (API FMOD Studio) et carte des sons par régime
//! - [`export`] : écriture du bundle modifié dans un dossier de sortie
//! - [`workspace`] : projet `.cxssm` (dossier : original, mod, pistes importées et éditées)

pub mod audio;
pub mod encoder;
pub mod engine;
pub mod eq;
pub mod error;
pub mod export;
pub mod fmod_install;
pub mod game;
pub mod generator;
pub mod preview;
pub mod project;
pub mod settings;
pub mod update;
pub mod workspace;

pub use error::{Error, Result};
pub use fmod_install::FmodInstall;
pub use settings::{Language, Settings, Shortcuts, ThemeMode};
pub use project::{ModProject, SoundCategory, SoundRef, SoundStatus};
