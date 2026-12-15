//! Everything that is not GPU work, ported from the music-studio skill v3.7:
//! layered config and the knob catalog, style / mood / workflow / lexicon libraries,
//! planning and captions, the job queue and the take library, post-processing and QC.

pub mod addon;
pub mod addtrack;
pub mod accomp;
pub mod aiedit;
pub mod basemodel;
pub mod api;
pub mod catalog;
pub mod chords;
pub mod config;
pub mod edit;
pub mod finesep;
pub mod json;
pub mod master;
pub mod midi;
pub mod mix;
pub mod mixhints;
pub mod musicxml;
pub mod perform;
pub mod pipeline;
pub mod plugins;
pub mod plan;
pub mod post;
pub mod pyrandom;
pub mod queue;
pub mod record;
pub mod score;
pub mod soundfont;
pub mod stemkind;
pub mod stems;
pub mod takes;
pub mod transcribe;
pub mod versions;
