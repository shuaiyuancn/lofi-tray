use crate::rng::Rng;
use crate::theory::{
    self, ChordQuality, ChordSpec, Mood, PROGRESSIONS, bass_root_midi, is_consonant_over_chord,
    nearest_chord_tone, nearest_scale_tone, voice_chord,
};

pub const MELODY_MIN_MIDI: u8 = 67;
pub const MELODY_MAX_MIDI: u8 = 86;
pub const BASS_MIN_MIDI: u8 = 31;
pub const BASS_MAX_MIDI: u8 = 50;

pub const MAX_BAR_EVENTS: usize = 96;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MelodyTimbre {
    EPiano,
    VibesPluck,
    FluteLead,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SectionKind {
    Intro,
    A,
    B,
    Breakdown,
    A2,
    Outro,
}

#[derive(Copy, Clone, Debug)]
pub struct SectionSpec {
    pub kind: SectionKind,
    pub bars: u16,
}

#[derive(Copy, Clone, Debug)]
pub struct DrumKitParams {
    pub kick_base_hz: f32,
    pub kick_decay: f32,
    pub snare_rim_blend: f32, // 0.0 = dusty snare, 1.0 = woody rimshot
    pub snare_tone_hz: f32,
    pub hat_brightness: f32,
    pub drum_level: f32,
    pub enabled: bool,
}

#[derive(Copy, Clone, Debug)]
pub struct DrumPattern {
    /// Probability / base velocity (0.0 = off) for each of the 16 sixteenth-note steps.
    pub kick: [f32; 16],
    pub snare: [f32; 16],
    pub closed_hat: [f32; 16],
    pub open_hat: [f32; 16],
}

#[derive(Copy, Clone, Debug)]
pub struct MotifNote {
    /// Step in a 2-bar (32-sixteenth) phrase.
    pub step: u8,
    /// Relative semitone offset from motif anchor (used for contour).
    pub contour: i8,
    /// Duration in 16th-note steps (1..=8).
    pub dur_steps: u8,
    pub velocity: f32,
}

#[derive(Copy, Clone, Debug)]
pub struct TuneConfig {
    pub seed: u64,
    pub mood: Mood,
    pub key_pc: u8,
    pub is_minor: bool,
    pub progression_idx: usize,
    pub bpm: f32,
    pub swing: f32,
    pub melody_timbre: MelodyTimbre,
    pub keys_brightness: f32,
    pub keys_tremolo_rate: f32,
    pub keys_tremolo_depth: f32,
    pub filter_cutoff_hz: f32,
    pub wow_depth_ms: f32,
    pub reverb_wet: f32,
    pub delay_wet: f32,
    pub delay_dotted_eighth: bool,
    pub drum_kit: DrumKitParams,
    pub drum_pattern: DrumPattern,
    pub sections: [SectionSpec; 6],
    pub total_bars: u16,
    pub motif: [MotifNote; 8],
    pub motif_len: usize,
    pub motif_anchor_midi: u8,
    pub melody_density: f32,
    /// Chord rhythm style: 0 = whole bar, 1 = bar + soft push on beat 3.5, 2 = two half-bar hits
    pub keys_rhythm: u8,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EventKind {
    KeysNote,
    MelodyNote,
    BassNote,
    PadNote,
    Kick,
    Snare,
    ClosedHat,
    OpenHat,
}

#[derive(Copy, Clone, Debug)]
pub struct NoteEvent {
    pub sample_offset: u32,
    pub kind: EventKind,
    pub midi_note: u8,
    pub velocity: f32,
    pub duration_samples: u32,
    /// 16th-note step index (0..16) for rhythmic/test inspection.
    pub step: u8,
}

impl NoteEvent {
    const EMPTY: Self = Self {
        sample_offset: 0,
        kind: EventKind::Kick,
        midi_note: 0,
        velocity: 0.0,
        duration_samples: 0,
        step: 0,
    };
}

pub struct BarEvents {
    pub events: [NoteEvent; MAX_BAR_EVENTS],
    pub len: usize,
    pub bar_samples: u32,
    pub chord_root_pc: u8,
    pub chord_spec: ChordSpec,
    pub voicing: [u8; 4],
    pub section: SectionKind,
}

impl BarEvents {
    pub fn empty() -> Self {
        Self {
            events: [NoteEvent::EMPTY; MAX_BAR_EVENTS],
            len: 0,
            bar_samples: 0,
            chord_root_pc: 0,
            chord_spec: PROGRESSIONS[0].chords[0],
            voicing: [55, 60, 64, 67],
            section: SectionKind::Intro,
        }
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    #[inline]
    pub fn push(&mut self, ev: NoteEvent) {
        if self.len < MAX_BAR_EVENTS {
            self.events[self.len] = ev;
            self.len += 1;
        }
    }

    pub fn sort_by_offset(&mut self) {
        // Insertion sort (tiny N <= 96, zero allocations).
        for i in 1..self.len {
            let key = self.events[i];
            let mut j = i;
            while j > 0 && self.events[j - 1].sample_offset > key.sample_offset {
                self.events[j] = self.events[j - 1];
                j -= 1;
            }
            self.events[j] = key;
        }
    }
}

pub struct Composer {
    pub config: TuneConfig,
    rng: Rng,
    prev_voicing: Option<[u8; 4]>,
    prev_melody_midi: i32,
    prev_melody_leap: i32,
    current_bar: u16,
    bars_since_melody_rest: u8,
}

impl Composer {
    pub fn new(
        tune_seed: u64,
        mood: Mood,
        prev_key_pc: Option<u8>,
        prev_prog_idx: Option<usize>,
    ) -> Self {
        let mut rng = Rng::new(tune_seed);
        let config = generate_tune_config(tune_seed, mood, prev_key_pc, prev_prog_idx, &mut rng);
        let anchor = config.motif_anchor_midi as i32;
        Self {
            config,
            rng,
            prev_voicing: None,
            prev_melody_midi: anchor,
            prev_melody_leap: 0,
            current_bar: 0,
            bars_since_melody_rest: 0,
        }
    }

    pub fn current_bar(&self) -> u16 {
        self.current_bar
    }

    pub fn is_finished(&self) -> bool {
        self.current_bar >= self.config.total_bars
    }

    pub fn bar_samples(&self, sample_rate: u32) -> u32 {
        let beats_per_bar = 4.0_f64;
        let secs = beats_per_bar * 60.0 / (self.config.bpm as f64);
        (secs * sample_rate as f64).round() as u32
    }

    /// Generates the next bar's events into `out` and advances `current_bar`.
    pub fn generate_next_bar(&mut self, sample_rate: u32, out: &mut BarEvents) {
        out.clear();
        let bar_idx = self.current_bar;
        self.current_bar = self.current_bar.saturating_add(1);

        let bar_samples = self.bar_samples(sample_rate);
        out.bar_samples = bar_samples;

        let (section, bar_in_section, section_bars) = self.section_at(bar_idx);
        out.section = section;

        let is_final_bar = bar_idx + 1 == self.config.total_bars;

        if is_final_bar {
            // Final bar resolves to the tonic (Maj9 or Min9), voice-led, one held strummed
            // chord with a soft root in the bass.
            let tonic_quality = if self.config.is_minor {
                ChordQuality::Min9
            } else {
                ChordQuality::Maj9
            };
            let chord_spec = ChordSpec {
                root_offset: 0,
                quality: tonic_quality,
            };
            let chord_root_pc = self.config.key_pc;
            let voicing = voice_chord(
                chord_root_pc,
                chord_spec.quality,
                self.prev_voicing.as_ref(),
            );
            self.prev_voicing = Some(voicing);

            out.chord_root_pc = chord_root_pc;
            out.chord_spec = chord_spec;
            out.voicing = voicing;

            let strum_step = (self.rng.range_f32(0.012, 0.022) * sample_rate as f32) as u32;
            let dur_held = (bar_samples as f32 * 0.96) as u32;
            for (i, &midi) in voicing.iter().enumerate() {
                let offset = (i as u32 * strum_step).min(bar_samples.saturating_sub(1));
                let vel = (0.42 * self.rng.range_f32(0.90, 1.06)).clamp(0.20, 0.55);
                out.push(NoteEvent {
                    sample_offset: offset,
                    kind: EventKind::KeysNote,
                    midi_note: midi,
                    velocity: vel,
                    duration_samples: dur_held,
                    step: 0,
                });
            }

            let root_bass = bass_root_midi(chord_root_pc);
            out.push(NoteEvent {
                sample_offset: 0,
                kind: EventKind::BassNote,
                midi_note: root_bass,
                velocity: 0.36,
                duration_samples: (bar_samples as f32 * 0.90) as u32,
                step: 0,
            });

            out.sort_by_offset();
            return;
        }

        let prog = &PROGRESSIONS[self.config.progression_idx];
        let chord_idx = (bar_idx as usize) % prog.chords.len();
        let next_chord_idx = (bar_idx as usize + 1) % prog.chords.len();
        let chord_spec = prog.chords[chord_idx];
        let next_chord_spec = prog.chords[next_chord_idx];

        let chord_root_pc = (self.config.key_pc + chord_spec.root_offset) % 12;
        let next_root_pc = (self.config.key_pc + next_chord_spec.root_offset) % 12;
        out.chord_root_pc = chord_root_pc;
        out.chord_spec = chord_spec;

        let voicing = voice_chord(
            chord_root_pc,
            chord_spec.quality,
            self.prev_voicing.as_ref(),
        );
        self.prev_voicing = Some(voicing);
        out.voicing = voicing;

        let is_phrase_end = (bar_in_section + 1).is_multiple_of(4);
        let is_section_end = bar_in_section + 1 == section_bars;

        // Layer enablement per section.
        let play_keys = true;
        let play_pad = matches!(
            section,
            SectionKind::B | SectionKind::Breakdown | SectionKind::A2 | SectionKind::Outro
        ) || (section == SectionKind::Intro && bar_in_section >= section_bars / 2);
        let play_bass = matches!(section, SectionKind::A | SectionKind::B | SectionKind::A2)
            || (section == SectionKind::Breakdown && self.config.mood != Mood::Sleepy);
        let play_drums = self.config.drum_kit.enabled
            && matches!(section, SectionKind::A | SectionKind::B | SectionKind::A2);
        let play_intro_hat = self.config.drum_kit.enabled
            && section == SectionKind::Intro
            && bar_in_section + 2 >= section_bars;
        let play_melody = match section {
            SectionKind::Intro | SectionKind::Outro => false,
            SectionKind::A | SectionKind::B | SectionKind::A2 => true,
            SectionKind::Breakdown => bar_in_section >= 2,
        };

        let section_energy = match section {
            SectionKind::Intro => 0.78,
            SectionKind::A => 0.94,
            SectionKind::B => 1.0,
            SectionKind::Breakdown => 0.82,
            SectionKind::A2 => 0.98,
            SectionKind::Outro => {
                // Gently taper energy on outro bars.
                let progress = (bar_in_section as f32) / (section_bars.max(1) as f32);
                0.76 * (1.0 - 0.45 * progress)
            }
        };

        // 1. Keys (strummed rootless chords)
        if play_keys {
            self.schedule_keys(
                out,
                &voicing,
                bar_samples,
                sample_rate,
                section,
                section_energy,
            );
        }

        // 2. Warm pad (sustained top/middle chord voices, quiet)
        if play_pad {
            let pad_vel = 0.24 * section_energy;
            let pad_dur = (bar_samples as f32 * 0.98) as u32;
            // Use 2 inner/outer voicing tones so it stays airy and warm.
            for &note in &[voicing[0], voicing[2]] {
                out.push(NoteEvent {
                    sample_offset: 0,
                    kind: EventKind::PadNote,
                    midi_note: note,
                    velocity: pad_vel,
                    duration_samples: pad_dur,
                    step: 0,
                });
            }
        }

        // 3. Drums
        let mut kick_steps = [false; 16];
        if play_drums {
            self.schedule_drums(
                out,
                bar_samples,
                sample_rate,
                section_energy,
                is_phrase_end,
                is_section_end,
                &mut kick_steps,
            );
        } else if play_intro_hat {
            // Soft hats fade-in at end of intro.
            let hat_scale = 0.45 * self.config.drum_kit.drum_level;
            for step in (0..16).step_by(2) {
                let base = self.config.drum_pattern.closed_hat[step];
                if base > 0.0 {
                    let offset = self.step_to_sample(step, bar_samples, sample_rate, 3.0);
                    out.push(NoteEvent {
                        sample_offset: offset,
                        kind: EventKind::ClosedHat,
                        midi_note: 42,
                        velocity: (base * hat_scale).clamp(0.05, 0.7),
                        duration_samples: (sample_rate / 20),
                        step: step as u8,
                    });
                }
            }
        }

        // 4. Bass (locked to kick, with fifths/octaves and approach notes into next chord)
        if play_bass {
            self.schedule_bass(
                out,
                chord_root_pc,
                next_root_pc,
                bar_samples,
                sample_rate,
                section_energy,
                &kick_steps,
                play_drums,
            );
        }

        // 5. Sparse motif-based melody
        if play_melody {
            self.schedule_melody(
                out,
                bar_in_section,
                chord_root_pc,
                chord_spec,
                bar_samples,
                sample_rate,
                section_energy,
            );
        } else {
            self.bars_since_melody_rest = 0;
        }

        out.sort_by_offset();
    }

    fn section_at(&self, bar_idx: u16) -> (SectionKind, u16, u16) {
        let mut acc = 0u16;
        for sec in &self.config.sections {
            if bar_idx < acc + sec.bars {
                return (sec.kind, bar_idx - acc, sec.bars);
            }
            acc += sec.bars;
        }
        let last = self.config.sections[self.config.sections.len() - 1];
        (last.kind, last.bars.saturating_sub(1), last.bars)
    }

    /// Converts a 16th-note step (0..16) to a sample offset within the bar,
    /// applying 16th-note swing and humanisation jitter.
    fn step_to_sample(
        &mut self,
        step: usize,
        bar_samples: u32,
        sample_rate: u32,
        jitter_ms: f32,
    ) -> u32 {
        let eighth_idx = step / 2;
        let is_odd = (step % 2) == 1;
        let eighth_samples = bar_samples as f32 / 8.0;
        let base = if is_odd {
            (eighth_idx as f32 + self.config.swing) * eighth_samples
        } else {
            (eighth_idx as f32) * eighth_samples
        };
        let jitter = self.rng.f32_signed() * jitter_ms * 0.001 * sample_rate as f32;
        (base + jitter).clamp(0.0, (bar_samples.saturating_sub(1)) as f32) as u32
    }

    fn schedule_keys(
        &mut self,
        out: &mut BarEvents,
        voicing: &[u8; 4],
        bar_samples: u32,
        sample_rate: u32,
        section: SectionKind,
        energy: f32,
    ) {
        let strum_step_samples = (self.rng.range_f32(0.008, 0.016) * sample_rate as f32) as u32;
        let base_vel = 0.52 * energy;

        // Main downbeat chord
        let dur_main = if self.config.keys_rhythm == 2 && section != SectionKind::Outro {
            (bar_samples as f32 * 0.48) as u32
        } else {
            (bar_samples as f32 * 0.92) as u32
        };

        for (i, &midi) in voicing.iter().enumerate() {
            let jitter = (self.rng.f32() * 0.003 * sample_rate as f32) as u32;
            let offset = (i as u32 * strum_step_samples + jitter).min(bar_samples - 1);
            let vel = (base_vel * self.rng.range_f32(0.88, 1.08)).clamp(0.15, 0.85);
            out.push(NoteEvent {
                sample_offset: offset,
                kind: EventKind::KeysNote,
                midi_note: midi,
                velocity: vel,
                duration_samples: dur_main,
                step: 0,
            });
        }

        // Optional gentle re-articulation on beat 3 or syncopated "and" of 3
        if section != SectionKind::Outro && section != SectionKind::Intro {
            if self.config.keys_rhythm == 2 {
                let rehit_step = 8;
                let base_off = self.step_to_sample(rehit_step, bar_samples, sample_rate, 4.0);
                let dur2 = (bar_samples as f32 * 0.44) as u32;
                for (i, &midi) in voicing.iter().enumerate() {
                    let off = (base_off + i as u32 * strum_step_samples).min(bar_samples - 1);
                    let vel = (base_vel * 0.72 * self.rng.range_f32(0.88, 1.06)).clamp(0.12, 0.75);
                    out.push(NoteEvent {
                        sample_offset: off,
                        kind: EventKind::KeysNote,
                        midi_note: midi,
                        velocity: vel,
                        duration_samples: dur2,
                        step: rehit_step as u8,
                    });
                }
            } else if self.config.keys_rhythm == 1 && self.rng.chance(0.55) {
                let rehit_step = 10;
                let base_off = self.step_to_sample(rehit_step, bar_samples, sample_rate, 4.0);
                let dur2 = (bar_samples as f32 * 0.30) as u32;
                // Soft upper-3-note comping hit
                for (i, &midi) in voicing[1..].iter().enumerate() {
                    let off = (base_off + i as u32 * strum_step_samples).min(bar_samples - 1);
                    let vel = (base_vel * 0.58 * self.rng.range_f32(0.85, 1.05)).clamp(0.10, 0.65);
                    out.push(NoteEvent {
                        sample_offset: off,
                        kind: EventKind::KeysNote,
                        midi_note: midi,
                        velocity: vel,
                        duration_samples: dur2,
                        step: rehit_step as u8,
                    });
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn schedule_drums(
        &mut self,
        out: &mut BarEvents,
        bar_samples: u32,
        sample_rate: u32,
        energy: f32,
        is_phrase_end: bool,
        is_section_end: bool,
        kick_steps: &mut [bool; 16],
    ) {
        let level = self.config.drum_kit.drum_level * energy;
        let pat = self.config.drum_pattern;

        for step in 0..16 {
            // Kick
            let k_prob = pat.kick[step];
            let k_hit = if step == 0 || k_prob >= 0.99 {
                true
            } else if k_prob > 0.0 {
                self.rng.chance(k_prob)
            } else {
                false
            };
            if k_hit {
                kick_steps[step] = true;
                let offset = if step == 0 {
                    (self.rng.f32() * 0.002 * sample_rate as f32) as u32
                } else {
                    self.step_to_sample(step, bar_samples, sample_rate, 3.5)
                };
                let accent = if step == 0 { 1.0 } else { 0.82 };
                let vel = (accent * level * self.rng.range_f32(0.90, 1.05)).clamp(0.10, 1.0);
                out.push(NoteEvent {
                    sample_offset: offset,
                    kind: EventKind::Kick,
                    midi_note: 36,
                    velocity: vel,
                    duration_samples: sample_rate / 4,
                    step: step as u8,
                });
            }

            // Snare / rimshot (sits slightly late: +4 to +9 ms!)
            let s_prob = pat.snare[step];
            let s_hit = if s_prob >= 0.99 {
                true
            } else if s_prob > 0.0 {
                self.rng.chance(s_prob)
            } else {
                false
            };
            if s_hit {
                let base_off = self.step_to_sample(step, bar_samples, sample_rate, 2.0);
                let late_samples = (self.rng.range_f32(0.004, 0.009) * sample_rate as f32) as u32;
                let offset = (base_off + late_samples).min(bar_samples - 1);
                let accent = if step == 4 || step == 12 { 0.95 } else { 0.45 };
                let vel = (accent * level * self.rng.range_f32(0.88, 1.06)).clamp(0.08, 0.95);
                out.push(NoteEvent {
                    sample_offset: offset,
                    kind: EventKind::Snare,
                    midi_note: 38,
                    velocity: vel,
                    duration_samples: sample_rate / 5,
                    step: step as u8,
                });
            }

            // Open hat
            let oh_prob = pat.open_hat[step];
            let mut played_open = false;
            if oh_prob > 0.0 && self.rng.chance(oh_prob) {
                played_open = true;
                let offset = self.step_to_sample(step, bar_samples, sample_rate, 4.0);
                let vel = (0.48 * level * self.rng.range_f32(0.85, 1.05)).clamp(0.06, 0.70);
                out.push(NoteEvent {
                    sample_offset: offset,
                    kind: EventKind::OpenHat,
                    midi_note: 46,
                    velocity: vel,
                    duration_samples: sample_rate / 4,
                    step: step as u8,
                });
            }

            // Closed hat
            let ch_prob = pat.closed_hat[step];
            if !played_open && ch_prob > 0.0 && self.rng.chance(ch_prob) {
                let offset = self.step_to_sample(step, bar_samples, sample_rate, 4.5);
                let groove_accent = match step % 4 {
                    0 => 0.72,
                    2 => 0.56,
                    _ => 0.34,
                };
                let vel =
                    (groove_accent * level * self.rng.range_f32(0.82, 1.08)).clamp(0.05, 0.75);
                out.push(NoteEvent {
                    sample_offset: offset,
                    kind: EventKind::ClosedHat,
                    midi_note: 42,
                    velocity: vel,
                    duration_samples: sample_rate / 20,
                    step: step as u8,
                });
            }
        }

        // Subtle phrase-end or section-end drum fill (soft ghost snare + pickup kick).
        if (is_section_end || (is_phrase_end && self.rng.chance(0.55))) && level > 0.35 {
            let fill_step = if self.rng.chance(0.5) { 14 } else { 15 };
            let off = self.step_to_sample(fill_step, bar_samples, sample_rate, 3.0);
            out.push(NoteEvent {
                sample_offset: off,
                kind: EventKind::Snare,
                midi_note: 38,
                velocity: (0.42 * level).clamp(0.08, 0.55),
                duration_samples: sample_rate / 6,
                step: fill_step as u8,
            });
            if is_section_end && !kick_steps[15] && fill_step == 14 {
                let off2 = self.step_to_sample(15, bar_samples, sample_rate, 2.0);
                out.push(NoteEvent {
                    sample_offset: off2,
                    kind: EventKind::Kick,
                    midi_note: 36,
                    velocity: (0.65 * level).clamp(0.10, 0.75),
                    duration_samples: sample_rate / 5,
                    step: 15,
                });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn schedule_bass(
        &mut self,
        out: &mut BarEvents,
        chord_root_pc: u8,
        next_root_pc: u8,
        bar_samples: u32,
        sample_rate: u32,
        energy: f32,
        kick_steps: &[bool; 16],
        has_drums: bool,
    ) {
        let root = bass_root_midi(chord_root_pc);
        let next_root = bass_root_midi(next_root_pc);
        let base_vel = 0.68 * energy;

        // Beat 1: always play root.
        let step1_dur = (bar_samples as f32 * 0.44) as u32;
        out.push(NoteEvent {
            sample_offset: 0,
            kind: EventKind::BassNote,
            midi_note: root,
            velocity: (base_vel * self.rng.range_f32(0.92, 1.04)).clamp(0.2, 0.9),
            duration_samples: step1_dur,
            step: 0,
        });

        // Mid-bar bass note locked to a kick hit (steps 6..=11) or beat 3 if no drums.
        let mut mid_step = None;
        if has_drums {
            for s in [10usize, 8, 7, 9, 6, 11] {
                if kick_steps[s] {
                    mid_step = Some(s);
                    break;
                }
            }
        } else if self.rng.chance(0.6) {
            mid_step = Some(8);
        }

        if let Some(s) = mid_step {
            let mid_note = match self.rng.range_usize(0, 5) {
                0 | 1 => root,
                2 | 3 => {
                    // Fifth above (or fourth below) within [31, 50]
                    if root + 7 <= BASS_MAX_MIDI {
                        root + 7
                    } else {
                        root - 5
                    }
                }
                _ => {
                    // Octave above if in range
                    if root + 12 <= BASS_MAX_MIDI {
                        root + 12
                    } else {
                        root + 7
                    }
                }
            };
            let off = self.step_to_sample(s, bar_samples, sample_rate, 3.0);
            out.push(NoteEvent {
                sample_offset: off,
                kind: EventKind::BassNote,
                midi_note: mid_note.clamp(BASS_MIN_MIDI, BASS_MAX_MIDI),
                velocity: (base_vel * 0.84 * self.rng.range_f32(0.90, 1.05)).clamp(0.18, 0.85),
                duration_samples: (bar_samples as f32 * 0.25) as u32,
                step: s as u8,
            });
        }

        // Approach note on step 14 (or 12) leading into next bar's root.
        if next_root != root && self.rng.chance(0.55) {
            let approach_step = if self.rng.chance(0.7) { 14 } else { 12 };
            let dir: i32 = if next_root > root { -1 } else { 1 };
            let dist = if self.rng.chance(0.6) { 1 } else { 2 };
            let approach = (next_root as i32 + dir * dist)
                .clamp(BASS_MIN_MIDI as i32, BASS_MAX_MIDI as i32) as u8;
            let off = self.step_to_sample(approach_step, bar_samples, sample_rate, 3.0);
            out.push(NoteEvent {
                sample_offset: off,
                kind: EventKind::BassNote,
                midi_note: approach,
                velocity: (base_vel * 0.72).clamp(0.15, 0.78),
                duration_samples: (bar_samples as f32 * 0.14) as u32,
                step: approach_step as u8,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn schedule_melody(
        &mut self,
        out: &mut BarEvents,
        bar_in_section: u16,
        chord_root_pc: u8,
        chord_spec: ChordSpec,
        bar_samples: u32,
        sample_rate: u32,
        energy: f32,
    ) {
        // Enforce sparsity: at least 1/3 of bars rest.
        // In a 4-bar phrase, bar 3 (the 4th bar) rests frequently, and we also enforce a
        // maximum of 2 consecutive active melody bars so at least 1/3 of bars always rest.
        let phrase_bar = (bar_in_section % 4) as usize;
        if self.bars_since_melody_rest >= 2 {
            self.bars_since_melody_rest = 0;
            return;
        }
        let rest_prob = match self.config.mood {
            Mood::Focus => {
                if phrase_bar == 3 {
                    0.75
                } else {
                    0.35
                }
            }
            Mood::Chill => {
                if phrase_bar == 3 {
                    0.55
                } else {
                    0.22
                }
            }
            Mood::Sleepy => {
                if phrase_bar == 3 {
                    0.80
                } else {
                    0.42
                }
            }
        };
        if self.rng.chance(rest_prob) {
            self.bars_since_melody_rest = 0;
            return;
        }
        self.bars_since_melody_rest += 1;

        // Pick which half of the 2-bar motif to play (0 = first bar of motif, 1 = second bar/answer).
        let motif_half = (phrase_bar % 2) as u8;
        let is_variation = phrase_bar >= 2;
        let transpose: i32 = if is_variation {
            *self.rng.choose(&[-2, 0, 0, 2, 3])
        } else {
            0
        };

        let sixteenth_samples = bar_samples as f32 / 16.0;
        let motif_len = self.config.motif_len;
        let anchor = self.config.motif_anchor_midi as i32;

        for idx in 0..motif_len {
            let m = self.config.motif[idx];
            if m.step / 16 != motif_half {
                continue;
            }
            // Occasional light thinning in Focus/Sleepy for breathing room.
            if self.rng.f32() > self.config.melody_density {
                continue;
            }
            let step = (m.step % 16) as usize;
            let is_strong_beat = step.is_multiple_of(4);

            // Compute desired pitch with stepwise motion & leap resolution.
            let mut target = if self.prev_melody_leap.abs() > 4 {
                // Resolve previous leap stepwise in the opposite direction.
                let resolve_dir = -self.prev_melody_leap.signum();
                self.prev_melody_midi + resolve_dir * 2
            } else {
                let raw = anchor + m.contour as i32 + transpose;
                // Keep motion mostly stepwise relative to previous note.
                let diff = raw - self.prev_melody_midi;
                if diff.abs() > 7 {
                    self.prev_melody_midi + diff.signum() * self.rng.range_i32_inclusive(2, 5)
                } else {
                    raw
                }
            };
            target = target.clamp(MELODY_MIN_MIDI as i32, MELODY_MAX_MIDI as i32);

            let midi = if is_strong_beat {
                // Strong beats MUST land on a chord tone of the current chord.
                nearest_chord_tone(
                    target,
                    chord_root_pc,
                    chord_spec.quality,
                    MELODY_MIN_MIDI,
                    MELODY_MAX_MIDI,
                )
            } else {
                // Weak beats use pentatonic (preferred) or scale, but must not clash by
                // 1 semitone (mod 12) with any chord tone of the current chord.
                let use_penta = self.rng.chance(0.75);
                let cand = nearest_scale_tone(
                    target,
                    self.config.key_pc,
                    self.config.is_minor,
                    use_penta,
                    MELODY_MIN_MIDI,
                    MELODY_MAX_MIDI,
                );
                if is_consonant_over_chord(cand, chord_root_pc, chord_spec.quality) {
                    cand
                } else {
                    nearest_chord_tone(
                        target,
                        chord_root_pc,
                        chord_spec.quality,
                        MELODY_MIN_MIDI,
                        MELODY_MAX_MIDI,
                    )
                }
            };

            self.prev_melody_leap = midi as i32 - self.prev_melody_midi;
            self.prev_melody_midi = midi as i32;

            let offset = self.step_to_sample(step, bar_samples, sample_rate, 6.0);
            let dur = (m.dur_steps as f32 * sixteenth_samples * 0.92) as u32;
            let vel = (m.velocity * energy * self.rng.range_f32(0.88, 1.08)).clamp(0.18, 0.78);

            out.push(NoteEvent {
                sample_offset: offset,
                kind: EventKind::MelodyNote,
                midi_note: midi,
                velocity: vel,
                duration_samples: dur.max(sample_rate / 16),
                step: step as u8,
            });
        }
    }
}

fn generate_tune_config(
    seed: u64,
    mood: Mood,
    prev_key_pc: Option<u8>,
    prev_prog_idx: Option<usize>,
    rng: &mut Rng,
) -> TuneConfig {
    // Pick key (0..12), avoiding previous key.
    let mut key_pc = rng.range_usize(0, 12) as u8;
    if let Some(prev) = prev_key_pc
        && key_pc == prev
    {
        key_pc = (key_pc + rng.range_usize(1, 12) as u8) % 12;
    }

    // Pick progression, avoiding previous progression.
    let mut progression_idx = rng.range_usize(0, PROGRESSIONS.len());
    if let Some(prev) = prev_prog_idx
        && progression_idx == prev
    {
        progression_idx =
            (progression_idx + 1 + rng.range_usize(0, PROGRESSIONS.len() - 1)) % PROGRESSIONS.len();
    }
    let is_minor = PROGRESSIONS[progression_idx].is_minor;

    let (bpm, swing, filter_cutoff_hz, melody_density) = match mood {
        Mood::Focus => (
            rng.range_f32(70.0, 82.0),
            rng.range_f32(0.54, 0.59),
            rng.range_f32(5600.0, 7400.0),
            rng.range_f32(0.72, 0.86),
        ),
        Mood::Chill => (
            rng.range_f32(66.0, 84.0),
            rng.range_f32(0.56, 0.62),
            rng.range_f32(5200.0, 7000.0),
            rng.range_f32(0.82, 0.96),
        ),
        Mood::Sleepy => (
            rng.range_f32(60.0, 68.0),
            rng.range_f32(0.54, 0.58),
            rng.range_f32(3600.0, 4700.0),
            rng.range_f32(0.62, 0.78),
        ),
    };

    let melody_timbre = match rng.range_usize(0, 3) {
        0 => MelodyTimbre::EPiano,
        1 => MelodyTimbre::VibesPluck,
        _ => MelodyTimbre::FluteLead,
    };

    let (drum_enabled, drum_level) = match mood {
        Mood::Focus => (true, rng.range_f32(0.82, 0.96)),
        Mood::Chill => (true, rng.range_f32(0.80, 0.95)),
        Mood::Sleepy => {
            if rng.chance(0.50) {
                (false, 0.0)
            } else {
                (true, rng.range_f32(0.32, 0.48))
            }
        }
    };

    let drum_kit = DrumKitParams {
        kick_base_hz: rng.range_f32(46.0, 56.0),
        kick_decay: rng.range_f32(0.18, 0.26),
        snare_rim_blend: rng.range_f32(0.15, 0.85),
        snare_tone_hz: rng.range_f32(165.0, 215.0),
        hat_brightness: rng.range_f32(0.55, 0.90),
        drum_level,
        enabled: drum_enabled,
    };

    let drum_pattern = pick_drum_pattern(mood, rng);

    // Song structure: 40 to 56 bars (~2.1 to 3.7 minutes depending on BPM).
    let intro_bars = if rng.chance(0.6) { 4 } else { 8 };
    let a1_bars = 8;
    let b_bars = if bpm > 76.0 { 12 } else { 8 };
    let breakdown_bars = if rng.chance(0.65) { 4 } else { 8 };
    let a2_bars = if bpm > 74.0 { 12 } else { 8 };
    let outro_bars = 4;
    let sections = [
        SectionSpec {
            kind: SectionKind::Intro,
            bars: intro_bars,
        },
        SectionSpec {
            kind: SectionKind::A,
            bars: a1_bars,
        },
        SectionSpec {
            kind: SectionKind::B,
            bars: b_bars,
        },
        SectionSpec {
            kind: SectionKind::Breakdown,
            bars: breakdown_bars,
        },
        SectionSpec {
            kind: SectionKind::A2,
            bars: a2_bars,
        },
        SectionSpec {
            kind: SectionKind::Outro,
            bars: outro_bars,
        },
    ];
    let total_bars: u16 = sections.iter().map(|s| s.bars).sum();

    let (motif, motif_len) = generate_motif(rng);
    let motif_anchor_midi = rng.range_i32_inclusive(72, 79) as u8;

    TuneConfig {
        seed,
        mood,
        key_pc,
        is_minor,
        progression_idx,
        bpm,
        swing,
        melody_timbre,
        keys_brightness: rng.range_f32(0.45, 0.85),
        keys_tremolo_rate: rng.range_f32(3.2, 5.2),
        keys_tremolo_depth: rng.range_f32(0.10, 0.24),
        filter_cutoff_hz,
        wow_depth_ms: rng.range_f32(0.6, 1.4),
        reverb_wet: rng.range_f32(0.15, 0.24),
        delay_wet: rng.range_f32(0.18, 0.28),
        delay_dotted_eighth: rng.chance(0.75),
        drum_kit,
        drum_pattern,
        sections,
        total_bars,
        motif,
        motif_len,
        motif_anchor_midi,
        melody_density,
        keys_rhythm: rng.range_usize(0, 3) as u8,
    }
}

fn pick_drum_pattern(mood: Mood, rng: &mut Rng) -> DrumPattern {
    let mut kick = [0.0f32; 16];
    let mut snare = [0.0f32; 16];
    let mut closed_hat = [0.0f32; 16];
    let mut open_hat = [0.0f32; 16];

    // Classic lofi boom-bap kick variations
    kick[0] = 1.0;
    match rng.range_usize(0, 4) {
        0 => {
            kick[7] = 0.65;
            kick[10] = 1.0;
        }
        1 => {
            kick[6] = 0.45;
            kick[9] = 0.80;
            kick[10] = 0.70;
        }
        2 => {
            kick[8] = 0.85;
            kick[10] = 0.85;
            kick[15] = 0.30;
        }
        _ => {
            kick[7] = 0.85;
            kick[10] = 0.90;
            kick[14] = 0.35;
        }
    }

    // Backbeat snare on 2 and 4 (steps 4 and 12) + subtle ghost note
    snare[4] = 1.0;
    snare[12] = 1.0;
    if mood != Mood::Sleepy && rng.chance(0.55) {
        snare[15] = 0.22;
    }

    // Eighth-note hats with occasional 16th ghost hat
    for s in (0..16).step_by(2) {
        closed_hat[s] = if mood == Mood::Sleepy { 0.75 } else { 0.96 };
    }
    if mood != Mood::Sleepy {
        if rng.chance(0.5) {
            closed_hat[3] = 0.35;
        }
        if rng.chance(0.5) {
            closed_hat[11] = 0.35;
        }
        // Occasional open hat on step 14 or 6
        if rng.chance(0.65) {
            open_hat[14] = 0.35;
        } else {
            open_hat[6] = 0.25;
        }
    }

    DrumPattern {
        kick,
        snare,
        closed_hat,
        open_hat,
    }
}

/// Generates a 2-bar (32-sixteenth) sparse melodic motif of 4 to 7 notes.
fn generate_motif(rng: &mut Rng) -> ([MotifNote; 8], usize) {
    // Rhythmic templates over 32 sixteenth steps (2 bars), mixing strong beats and syncopations.
    const TEMPLATES: &[&[(u8, u8)]] = &[
        &[(0, 4), (6, 2), (8, 4), (16, 4), (22, 4)],
        &[(0, 6), (8, 4), (12, 4), (20, 4), (24, 6)],
        &[(4, 4), (10, 2), (12, 4), (16, 4), (20, 4), (26, 4)],
        &[(0, 4), (4, 2), (6, 4), (16, 6), (24, 4)],
        &[(2, 2), (4, 4), (12, 4), (18, 2), (20, 4), (28, 4)],
        &[(0, 6), (10, 4), (16, 4), (20, 2), (24, 6)],
    ];
    let tpl = *rng.choose(TEMPLATES);
    let mut notes = [MotifNote {
        step: 0,
        contour: 0,
        dur_steps: 4,
        velocity: 0.55,
    }; 8];

    let mut cur_contour: i8 = rng.range_i32_inclusive(-2, 2) as i8;
    let len = tpl.len().min(8);
    for i in 0..len {
        let (step, dur) = tpl[i];
        if i > 0 {
            // Mostly stepwise motion (-3..=3 semitones) with occasional small leap.
            let delta = *rng.choose(&[-3, -2, -1, 0, 1, 2, 3, -5, 5]);
            cur_contour = (cur_contour + delta).clamp(-7, 7);
        }
        notes[i] = MotifNote {
            step,
            contour: cur_contour,
            dur_steps: dur,
            velocity: rng.range_f32(0.44, 0.64),
        };
    }

    (notes, len)
}

/// Helper used in tests to verify every chord in a progression produces valid voicings.
pub fn progression_len(idx: usize) -> usize {
    PROGRESSIONS[idx % PROGRESSIONS.len()].chords.len()
}

pub fn is_valid_melody_note(midi: u8) -> bool {
    (MELODY_MIN_MIDI..=MELODY_MAX_MIDI).contains(&midi)
}

pub fn is_strong_beat_chord_tone(midi: u8, root_pc: u8, quality: theory::ChordQuality) -> bool {
    theory::is_chord_tone(midi, root_pc, quality)
}
