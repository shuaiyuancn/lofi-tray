use std::f32::consts::TAU;

use crate::composer::{DrumKitParams, EventKind, MelodyTimbre, NoteEvent, TuneConfig};
use crate::rng::Rng;
use crate::theory::midi_to_hz;

const TABLE_SIZE: usize = 2048;
const NUM_VOICES: usize = 20;

#[inline]
fn flush_denormal(x: f32) -> f32 {
    if x.abs() < 1e-15 { 0.0 } else { x }
}

/// 2048-sample sine wavetable with guard sample for branchless linear interpolation.
pub struct SineTable {
    data: Box<[f32; TABLE_SIZE + 1]>,
}

impl SineTable {
    pub fn new() -> Self {
        let mut data = Box::new([0.0f32; TABLE_SIZE + 1]);
        for (i, slot) in data.iter_mut().enumerate().take(TABLE_SIZE) {
            let phase = (i as f32) / (TABLE_SIZE as f32);
            *slot = (phase * TAU).sin();
        }
        data[TABLE_SIZE] = data[0];
        Self { data }
    }

    /// Looks up `sin(2 * pi * phase)` for any finite `phase`.
    #[inline]
    pub fn lookup(&self, phase: f32) -> f32 {
        let p = phase - phase.floor();
        let scaled = p * (TABLE_SIZE as f32);
        let idx = (scaled as usize).min(TABLE_SIZE - 1);
        let frac = scaled - (idx as f32);
        let a = self.data[idx];
        let b = self.data[idx + 1];
        a + (b - a) * frac
    }
}

impl Default for SineTable {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum VoiceKind {
    EPiano,
    Vibes,
    Flute,
    Pad,
    Bass,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum EnvStage {
    Attack,
    Decay,
    Sustain,
    Release,
}

#[derive(Copy, Clone)]
struct Voice {
    active: bool,
    is_melody: bool,
    kind: VoiceKind,
    phase: f32,
    phase_inc: f32,
    mod_phase: f32,
    mod_inc: f32,
    tine_phase: f32,
    tine_inc: f32,
    lfo_phase: f32,
    lfo_inc: f32,
    env: f32,
    stage: EnvStage,
    attack_inc: f32,
    decay_mul: f32,
    sustain_level: f32,
    release_mul: f32,
    mod_index: f32,
    mod_env: f32,
    mod_decay_mul: f32,
    tine_env: f32,
    tine_decay_mul: f32,
    tremolo_depth: f32,
    remaining_samples: u32,
    velocity: f32,
    pan_l: f32,
    pan_r: f32,
    lp_state: f32,
    age: u32,
}

impl Voice {
    const INACTIVE: Self = Self {
        active: false,
        is_melody: false,
        kind: VoiceKind::EPiano,
        phase: 0.0,
        phase_inc: 0.0,
        mod_phase: 0.0,
        mod_inc: 0.0,
        tine_phase: 0.0,
        tine_inc: 0.0,
        lfo_phase: 0.0,
        lfo_inc: 0.0,
        env: 0.0,
        stage: EnvStage::Release,
        attack_inc: 0.0,
        decay_mul: 0.999,
        sustain_level: 0.0,
        release_mul: 0.999,
        mod_index: 0.0,
        mod_env: 0.0,
        mod_decay_mul: 0.999,
        tine_env: 0.0,
        tine_decay_mul: 0.999,
        tremolo_depth: 0.0,
        remaining_samples: 0,
        velocity: 0.0,
        pan_l: 0.707,
        pan_r: 0.707,
        lp_state: 0.0,
        age: 0,
    };
}

struct KickVoice {
    active: bool,
    phase: f32,
    base_hz: f32,
    pitch_env: f32,
    pitch_decay: f32,
    amp_env: f32,
    amp_decay: f32,
    click_env: f32,
    velocity: f32,
}

struct SnareVoice {
    active: bool,
    phase: f32,
    tone_hz: f32,
    body_env: f32,
    body_decay: f32,
    noise_env: f32,
    noise_decay: f32,
    /// Short linear attack (0..1) so the noise burst never starts with a hard edge.
    noise_attack: f32,
    rim_blend: f32,
    velocity: f32,
    bp_lp: f32,
    bp_hp: f32,
}

struct HatVoice {
    active: bool,
    amp_env: f32,
    amp_decay: f32,
    velocity: f32,
    phase1: f32,
    phase2: f32,
    hp_prev_in: f32,
    hp_prev_out: f32,
    lp_state: f32,
    brightness: f32,
}

#[derive(Copy, Clone, Default)]
pub struct SynthOutput {
    pub music_l: f32,
    pub music_r: f32,
    pub melody_l: f32,
    pub melody_r: f32,
    pub drums_l: f32,
    pub drums_r: f32,
    pub kick_trigger: f32,
}

pub struct Synth {
    sample_rate: f32,
    inv_sr: f32,
    sine: SineTable,
    voices: [Voice; NUM_VOICES],
    kick: KickVoice,
    snare: SnareVoice,
    hat: HatVoice,
    rng: Rng,
    melody_timbre: MelodyTimbre,
    keys_brightness: f32,
    keys_tremolo_rate: f32,
    keys_tremolo_depth: f32,
    drum_kit: DrumKitParams,
}

impl Synth {
    pub fn new(sample_rate: u32, seed: u64) -> Self {
        let sr = sample_rate.max(8000) as f32;
        Self {
            sample_rate: sr,
            inv_sr: 1.0 / sr,
            sine: SineTable::new(),
            voices: [Voice::INACTIVE; NUM_VOICES],
            kick: KickVoice {
                active: false,
                phase: 0.0,
                base_hz: 50.0,
                pitch_env: 0.0,
                pitch_decay: 0.995,
                amp_env: 0.0,
                amp_decay: 0.999,
                click_env: 0.0,
                velocity: 0.0,
            },
            snare: SnareVoice {
                active: false,
                phase: 0.0,
                tone_hz: 185.0,
                body_env: 0.0,
                body_decay: 0.998,
                noise_env: 0.0,
                noise_decay: 0.998,
                noise_attack: 0.0,
                rim_blend: 0.4,
                velocity: 0.0,
                bp_lp: 0.0,
                bp_hp: 0.0,
            },
            hat: HatVoice {
                active: false,
                amp_env: 0.0,
                amp_decay: 0.995,
                velocity: 0.0,
                phase1: 0.0,
                phase2: 0.0,
                hp_prev_in: 0.0,
                hp_prev_out: 0.0,
                lp_state: 0.0,
                brightness: 0.7,
            },
            rng: Rng::new(seed ^ 0x51A7_9C2E_1103_44F1),
            melody_timbre: MelodyTimbre::EPiano,
            keys_brightness: 0.65,
            keys_tremolo_rate: 4.0,
            keys_tremolo_depth: 0.16,
            drum_kit: DrumKitParams {
                kick_base_hz: 50.0,
                kick_decay: 0.22,
                snare_rim_blend: 0.4,
                snare_tone_hz: 185.0,
                hat_brightness: 0.7,
                drum_level: 0.9,
                enabled: true,
            },
        }
    }

    pub fn apply_tune(&mut self, cfg: &TuneConfig) {
        self.melody_timbre = cfg.melody_timbre;
        self.keys_brightness = cfg.keys_brightness;
        self.keys_tremolo_rate = cfg.keys_tremolo_rate;
        self.keys_tremolo_depth = cfg.keys_tremolo_depth;
        self.drum_kit = cfg.drum_kit;
    }

    /// Silences all active voices immediately (used at the zero-gain boundary of a tune fade).
    pub fn reset_voices(&mut self) {
        for v in &mut self.voices {
            v.active = false;
            v.env = 0.0;
        }
        self.kick.active = false;
        self.snare.active = false;
        self.hat.active = false;
    }

    pub fn trigger(&mut self, ev: &NoteEvent) -> f32 {
        match ev.kind {
            EventKind::KeysNote => {
                self.trigger_epiano(ev.midi_note, ev.velocity, ev.duration_samples, false);
                0.0
            }
            EventKind::MelodyNote => {
                match self.melody_timbre {
                    MelodyTimbre::EPiano => {
                        self.trigger_epiano(ev.midi_note, ev.velocity, ev.duration_samples, true);
                    }
                    MelodyTimbre::VibesPluck => {
                        self.trigger_vibes(ev.midi_note, ev.velocity, ev.duration_samples);
                    }
                    MelodyTimbre::FluteLead => {
                        self.trigger_flute(ev.midi_note, ev.velocity, ev.duration_samples);
                    }
                }
                0.0
            }
            EventKind::PadNote => {
                self.trigger_pad(ev.midi_note, ev.velocity, ev.duration_samples);
                0.0
            }
            EventKind::BassNote => {
                self.trigger_bass(ev.midi_note, ev.velocity, ev.duration_samples);
                0.0
            }
            EventKind::Kick => {
                self.trigger_kick(ev.velocity);
                ev.velocity
            }
            EventKind::Snare => {
                self.trigger_snare(ev.velocity);
                0.0
            }
            EventKind::ClosedHat => {
                self.trigger_hat(ev.velocity, false);
                0.0
            }
            EventKind::OpenHat => {
                self.trigger_hat(ev.velocity, true);
                0.0
            }
        }
    }

    fn alloc_voice(&mut self) -> usize {
        for (i, v) in self.voices.iter().enumerate() {
            if !v.active {
                return i;
            }
        }
        // Steal the quietest releasing voice, or otherwise the oldest voice.
        let mut best_idx = 0;
        let mut best_score = f32::MAX;
        for (i, v) in self.voices.iter().enumerate() {
            let release_bonus = if v.stage == EnvStage::Release {
                0.0
            } else {
                10.0
            };
            let score = release_bonus + v.env - (v.age as f32) * 1e-6;
            if score < best_score {
                best_score = score;
                best_idx = i;
            }
        }
        best_idx
    }

    fn trigger_epiano(&mut self, midi: u8, vel: f32, dur: u32, is_melody: bool) {
        let idx = self.alloc_voice();
        let detune_cents = self.rng.f32_signed() * 4.5;
        let hz = midi_to_hz(midi as f32 + detune_cents * 0.01);
        let pan = if is_melody {
            self.rng.range_f32(-0.18, 0.18)
        } else {
            ((midi as f32 - 64.0) / 28.0).clamp(-0.45, 0.45)
        };
        let (pan_l, pan_r) = pan_gains(pan);

        let sr = self.sample_rate;
        let v = &mut self.voices[idx];
        *v = Voice::INACTIVE;
        v.active = true;
        v.is_melody = is_melody;
        v.kind = VoiceKind::EPiano;
        v.phase_inc = hz * self.inv_sr;
        v.mod_inc = (hz * 2.0) * self.inv_sr;
        v.tine_inc = (hz * if is_melody { 5.0 } else { 7.0 }) * self.inv_sr;
        v.lfo_phase = self.rng.f32();
        v.lfo_inc = self.keys_tremolo_rate * self.inv_sr;
        v.stage = EnvStage::Attack;
        v.attack_inc = 1.0 / (0.004 * sr).max(1.0);
        v.decay_mul = decay_coeff(if is_melody { 1.15 } else { 1.85 }, sr);
        v.sustain_level = 0.16;
        v.release_mul = decay_coeff(0.28, sr);
        // Richer Rhodes FM bark and warm tine overtone for mid/upper presence.
        v.mod_index = (0.75 + vel * 1.40) * self.keys_brightness;
        v.mod_env = 1.0;
        v.mod_decay_mul = decay_coeff(0.42, sr);
        v.tine_env = 0.28 * vel * self.keys_brightness;
        v.tine_decay_mul = decay_coeff(0.055, sr);
        v.tremolo_depth = if is_melody {
            self.keys_tremolo_depth * 0.5
        } else {
            self.keys_tremolo_depth
        };
        v.remaining_samples = dur;
        v.velocity = vel;
        v.pan_l = pan_l;
        v.pan_r = pan_r;
    }

    fn trigger_vibes(&mut self, midi: u8, vel: f32, dur: u32) {
        let idx = self.alloc_voice();
        let hz = midi_to_hz(midi as f32 + self.rng.f32_signed() * 0.02);
        let (pan_l, pan_r) = pan_gains(self.rng.range_f32(-0.22, 0.22));
        let sr = self.sample_rate;

        let v = &mut self.voices[idx];
        *v = Voice::INACTIVE;
        v.active = true;
        v.is_melody = true;
        v.kind = VoiceKind::Vibes;
        v.phase_inc = hz * self.inv_sr;
        v.mod_inc = (hz * 4.0) * self.inv_sr; // Vibes 4th harmonic bar overtone
        v.lfo_phase = self.rng.f32();
        v.lfo_inc = 5.2 * self.inv_sr;
        v.stage = EnvStage::Attack;
        v.attack_inc = 1.0 / (0.003 * sr).max(1.0);
        v.decay_mul = decay_coeff(0.85, sr);
        v.sustain_level = 0.05;
        v.release_mul = decay_coeff(0.32, sr);
        v.mod_env = 0.42 * vel;
        v.mod_decay_mul = decay_coeff(0.085, sr);
        v.tine_env = 0.20 * vel; // Soft mallet click
        v.tine_decay_mul = decay_coeff(0.010, sr);
        v.tremolo_depth = 0.18;
        v.remaining_samples = dur;
        v.velocity = vel;
        v.pan_l = pan_l;
        v.pan_r = pan_r;
    }

    fn trigger_flute(&mut self, midi: u8, vel: f32, dur: u32) {
        let idx = self.alloc_voice();
        let hz = midi_to_hz(midi as f32 + self.rng.f32_signed() * 0.03);
        let (pan_l, pan_r) = pan_gains(self.rng.range_f32(-0.15, 0.15));
        let sr = self.sample_rate;

        let v = &mut self.voices[idx];
        *v = Voice::INACTIVE;
        v.active = true;
        v.is_melody = true;
        v.kind = VoiceKind::Flute;
        v.phase_inc = hz * self.inv_sr;
        v.mod_inc = (hz * 2.0) * self.inv_sr;
        v.lfo_phase = 0.0;
        v.lfo_inc = 4.6 * self.inv_sr;
        v.stage = EnvStage::Attack;
        v.attack_inc = 1.0 / (0.045 * sr).max(1.0);
        v.decay_mul = decay_coeff(0.40, sr);
        v.sustain_level = 0.74;
        v.release_mul = decay_coeff(0.18, sr);
        v.mod_env = 1.0; // Breath noise transient
        v.mod_decay_mul = decay_coeff(0.09, sr);
        v.tremolo_depth = 0.004; // Gentle pitch vibrato depth
        v.remaining_samples = dur;
        v.velocity = vel * 0.90;
        v.pan_l = pan_l;
        v.pan_r = pan_r;
    }

    fn trigger_pad(&mut self, midi: u8, vel: f32, dur: u32) {
        let idx = self.alloc_voice();
        let hz = midi_to_hz(midi as f32);
        let pan = ((midi as f32 - 64.0) / 24.0).clamp(-0.5, 0.5);
        let (pan_l, pan_r) = pan_gains(pan);
        let sr = self.sample_rate;

        let v = &mut self.voices[idx];
        *v = Voice::INACTIVE;
        v.active = true;
        v.is_melody = false;
        v.kind = VoiceKind::Pad;
        v.phase = self.rng.f32();
        v.phase_inc = hz * self.inv_sr;
        v.mod_phase = self.rng.f32();
        v.mod_inc = (hz * 1.0035) * self.inv_sr; // Warm chorus detune
        v.tine_phase = self.rng.f32();
        v.tine_inc = (hz * 0.9965) * self.inv_sr;
        v.stage = EnvStage::Attack;
        v.attack_inc = 1.0 / (0.55 * sr).max(1.0);
        v.decay_mul = decay_coeff(1.2, sr);
        v.sustain_level = 0.78;
        v.release_mul = decay_coeff(0.90, sr);
        v.remaining_samples = dur;
        v.velocity = vel;
        v.pan_l = pan_l;
        v.pan_r = pan_r;
    }

    fn trigger_bass(&mut self, midi: u8, vel: f32, dur: u32) {
        // Release any active bass voice quickly to keep low end clean and monophonic.
        let sr = self.sample_rate;
        let fast_rel = decay_coeff(0.018, sr);
        for v in &mut self.voices {
            if v.active && v.kind == VoiceKind::Bass {
                v.stage = EnvStage::Release;
                v.release_mul = fast_rel;
            }
        }

        let idx = self.alloc_voice();
        let hz = midi_to_hz(midi as f32);
        let v = &mut self.voices[idx];
        *v = Voice::INACTIVE;
        v.active = true;
        v.is_melody = false;
        v.kind = VoiceKind::Bass;
        v.phase_inc = hz * self.inv_sr;
        v.mod_inc = (hz * 2.0) * self.inv_sr;
        v.tine_inc = (hz * 3.0) * self.inv_sr;
        v.stage = EnvStage::Attack;
        v.attack_inc = 1.0 / (0.006 * sr).max(1.0);
        v.decay_mul = decay_coeff(0.28, sr);
        v.sustain_level = 0.62;
        v.release_mul = decay_coeff(0.11, sr);
        v.mod_env = 1.0;
        v.mod_decay_mul = decay_coeff(0.22, sr);
        v.remaining_samples = dur;
        v.velocity = vel;
        v.pan_l = 0.707;
        v.pan_r = 0.707;
    }

    fn trigger_kick(&mut self, vel: f32) {
        let sr = self.sample_rate;
        self.kick.active = true;
        self.kick.phase = 0.0;
        self.kick.base_hz = self.drum_kit.kick_base_hz;
        self.kick.pitch_env = 1.0;
        self.kick.pitch_decay = decay_coeff(0.028, sr);
        self.kick.amp_env = 1.0;
        self.kick.amp_decay = decay_coeff(self.drum_kit.kick_decay * 0.85, sr);
        self.kick.click_env = 0.35;
        self.kick.velocity = vel;
    }

    fn trigger_snare(&mut self, vel: f32) {
        let sr = self.sample_rate;
        self.snare.active = true;
        self.snare.phase = 0.0;
        self.snare.tone_hz = self.drum_kit.snare_tone_hz;
        self.snare.rim_blend = self.drum_kit.snare_rim_blend;
        self.snare.body_env = 1.0;
        self.snare.body_decay = decay_coeff(0.055, sr);
        self.snare.noise_env = 1.0;
        self.snare.noise_attack = 0.0;
        self.snare.noise_decay = decay_coeff(0.115 - 0.04 * self.snare.rim_blend, sr);
        self.snare.velocity = vel;
    }

    fn trigger_hat(&mut self, vel: f32, open: bool) {
        let sr = self.sample_rate;
        self.hat.active = true;
        self.hat.amp_env = 1.0;
        self.hat.amp_decay = decay_coeff(if open { 0.17 } else { 0.036 }, sr);
        self.hat.velocity = vel;
        self.hat.brightness = self.drum_kit.hat_brightness;
    }

    pub fn render_sample(&mut self) -> SynthOutput {
        let mut out = SynthOutput::default();

        // 1. Polyphonic pitched voices
        for v in &mut self.voices {
            if !v.active {
                continue;
            }
            v.age = v.age.saturating_add(1);

            // Envelope state machine
            match v.stage {
                EnvStage::Attack => {
                    v.env += v.attack_inc;
                    if v.env >= 1.0 {
                        v.env = 1.0;
                        v.stage = EnvStage::Decay;
                    }
                }
                EnvStage::Decay => {
                    v.env = v.sustain_level + (v.env - v.sustain_level) * v.decay_mul;
                    if v.env <= v.sustain_level + 0.002 {
                        v.stage = EnvStage::Sustain;
                    }
                }
                EnvStage::Sustain => {}
                EnvStage::Release => {
                    v.env *= v.release_mul;
                    if v.env < 0.0004 {
                        v.active = false;
                        v.env = 0.0;
                        continue;
                    }
                }
            }

            if v.stage != EnvStage::Release {
                if v.remaining_samples == 0 {
                    v.stage = EnvStage::Release;
                } else {
                    v.remaining_samples -= 1;
                }
            }

            let sample = match v.kind {
                VoiceKind::EPiano => {
                    let m = self.sine.lookup(v.mod_phase) * v.mod_index * v.mod_env;
                    let carrier = self.sine.lookup(v.phase + m * 0.159_154_94);
                    // Warm 3rd harmonic reed body + Rhodes tine bell transient
                    let reed3 = self.sine.lookup(v.phase * 3.0) * (0.14 + 0.14 * v.mod_env);
                    let tine = self.sine.lookup(v.tine_phase) * v.tine_env;
                    v.mod_env = flush_denormal(v.mod_env * v.mod_decay_mul);
                    v.tine_env = flush_denormal(v.tine_env * v.tine_decay_mul);

                    let trem = 1.0 - v.tremolo_depth * (0.5 + 0.5 * self.sine.lookup(v.lfo_phase));
                    v.phase = wrap_phase(v.phase + v.phase_inc);
                    v.mod_phase = wrap_phase(v.mod_phase + v.mod_inc);
                    v.tine_phase = wrap_phase(v.tine_phase + v.tine_inc);
                    v.lfo_phase = wrap_phase(v.lfo_phase + v.lfo_inc);

                    (carrier + reed3 + tine) * v.env * v.velocity * trem * 0.28
                }
                VoiceKind::Vibes => {
                    let fund = self.sine.lookup(v.phase);
                    let harm2 = self.sine.lookup(v.phase * 2.0) * 0.14;
                    let over = self.sine.lookup(v.mod_phase) * v.mod_env;
                    let mallet = self.rng.f32_signed() * v.tine_env;
                    v.lp_state = flush_denormal(v.lp_state + 0.30 * (mallet - v.lp_state));
                    v.mod_env = flush_denormal(v.mod_env * v.mod_decay_mul);
                    v.tine_env = flush_denormal(v.tine_env * v.tine_decay_mul);

                    let trem = 1.0 - v.tremolo_depth * (0.5 + 0.5 * self.sine.lookup(v.lfo_phase));
                    v.phase = wrap_phase(v.phase + v.phase_inc);
                    v.mod_phase = wrap_phase(v.mod_phase + v.mod_inc);
                    v.lfo_phase = wrap_phase(v.lfo_phase + v.lfo_inc);

                    (fund + harm2 + over + v.lp_state) * v.env * v.velocity * trem * 0.34
                }
                VoiceKind::Flute => {
                    // Delayed gentle vibrato
                    let vib_onset = (v.age as f32 * self.inv_sr * 2.5).min(1.0);
                    let vib = self.sine.lookup(v.lfo_phase) * v.tremolo_depth * vib_onset;
                    let body = self.sine.lookup(v.phase) * 0.76
                        + self.sine.lookup(v.mod_phase) * 0.22
                        + self.sine.lookup(v.phase * 3.0) * 0.08;
                    let breath = self.rng.f32_signed() * (0.04 + 0.15 * v.mod_env);
                    v.lp_state = flush_denormal(v.lp_state + 0.22 * (breath - v.lp_state));
                    v.mod_env = flush_denormal(v.mod_env * v.mod_decay_mul);

                    v.phase = wrap_phase(v.phase + v.phase_inc * (1.0 + vib));
                    v.mod_phase = wrap_phase(v.mod_phase + v.mod_inc * (1.0 + vib));
                    v.lfo_phase = wrap_phase(v.lfo_phase + v.lfo_inc);

                    (body + v.lp_state) * v.env * v.velocity * 0.32
                }
                VoiceKind::Pad => {
                    // Warm harmonic ensemble (1st + 2nd + 3rd + 4th partials) with gentle LP
                    let s1 = self.sine.lookup(v.phase)
                        + 0.34 * self.sine.lookup(v.phase * 2.0)
                        + 0.16 * self.sine.lookup(v.phase * 3.0)
                        + 0.06 * self.sine.lookup(v.phase * 4.0);
                    let s2 = self.sine.lookup(v.mod_phase)
                        + 0.30 * self.sine.lookup(v.mod_phase * 2.0)
                        + 0.12 * self.sine.lookup(v.mod_phase * 3.0);
                    let s3 = self.sine.lookup(v.tine_phase)
                        + 0.30 * self.sine.lookup(v.tine_phase * 2.0)
                        + 0.12 * self.sine.lookup(v.tine_phase * 3.0);
                    v.phase = wrap_phase(v.phase + v.phase_inc);
                    v.mod_phase = wrap_phase(v.mod_phase + v.mod_inc);
                    v.tine_phase = wrap_phase(v.tine_phase + v.tine_inc);

                    let raw = (s1 + s2 * 0.65 + s3 * 0.65) * 0.34;
                    v.lp_state = flush_denormal(v.lp_state + 0.28 * (raw - v.lp_state));
                    v.lp_state * v.env * v.velocity * 0.26
                }
                VoiceKind::Bass => {
                    // Reduced sub-fundamental with warm 2nd, 3rd, and 4th harmonics
                    // so small/laptop speakers clearly reproduce the bass line.
                    let sub = self.sine.lookup(v.phase) * 0.62;
                    let harm2 = self.sine.lookup(v.mod_phase) * (0.42 + 0.20 * v.mod_env);
                    let harm3 = self.sine.lookup(v.tine_phase) * (0.20 + 0.14 * v.mod_env);
                    let harm4 = self.sine.lookup(v.phase * 4.0) * (0.07 + 0.08 * v.mod_env);
                    v.mod_env = flush_denormal(v.mod_env * v.mod_decay_mul);
                    v.phase = wrap_phase(v.phase + v.phase_inc);
                    v.mod_phase = wrap_phase(v.mod_phase + v.mod_inc);
                    v.tine_phase = wrap_phase(v.tine_phase + v.tine_inc);

                    let raw = sub + harm2 + harm3 + harm4;
                    let sat = raw / (1.0 + 0.28 * raw.abs());
                    sat * v.env * v.velocity * 0.25
                }
            };

            if v.is_melody {
                out.melody_l += sample * v.pan_l;
                out.melody_r += sample * v.pan_r;
            } else {
                out.music_l += sample * v.pan_l;
                out.music_r += sample * v.pan_r;
            }
        }

        // 2. Kick drum (tighter low end, gentle mid beater punch)
        if self.kick.active {
            let hz = self.kick.base_hz + 95.0 * self.kick.pitch_env;
            let s = self.sine.lookup(self.kick.phase);
            let punch2 = self.sine.lookup(self.kick.phase * 2.0) * 0.22 * self.kick.pitch_env;
            let click = self.kick.click_env * self.sine.lookup(self.kick.phase * 3.0);
            let k = (s + punch2 + click) * self.kick.amp_env * self.kick.velocity * 0.28;
            out.drums_l += k;
            out.drums_r += k;

            self.kick.phase = wrap_phase(self.kick.phase + hz * self.inv_sr);
            self.kick.pitch_env = flush_denormal(self.kick.pitch_env * self.kick.pitch_decay);
            self.kick.amp_env *= self.kick.amp_decay;
            self.kick.click_env = flush_denormal(self.kick.click_env * 0.84);
            if self.kick.amp_env < 0.0005 {
                self.kick.active = false;
                self.kick.amp_env = 0.0;
            }
        }

        // 3. Dusty snare / woody rimshot (soft but clearly audible in 1-4 kHz)
        if self.snare.active {
            let body_hz = self.snare.tone_hz * (1.0 + 0.35 * self.snare.body_env);
            let body = (self.sine.lookup(self.snare.phase)
                + 0.25 * self.sine.lookup(self.snare.phase * 2.0))
                * self.snare.body_env;
            self.snare.phase = wrap_phase(self.snare.phase + body_hz * self.inv_sr);

            let white = self.rng.f32_signed();
            // Band-pass white noise (~1.1 kHz .. ~5.5 kHz) for crisp dusty snap
            self.snare.bp_lp = flush_denormal(self.snare.bp_lp + 0.56 * (white - self.snare.bp_lp));
            self.snare.bp_hp =
                flush_denormal(self.snare.bp_hp + 0.16 * (self.snare.bp_lp - self.snare.bp_hp));
            self.snare.noise_attack = (self.snare.noise_attack + self.inv_sr / 0.002).min(1.0);
            let noise = (self.snare.bp_lp - self.snare.bp_hp)
                * self.snare.noise_env
                * self.snare.noise_attack;

            let rim = self.snare.rim_blend;
            let snare_mix = body * (0.42 + 0.34 * rim) + noise * (0.95 - 0.30 * rim);
            let s = snare_mix * self.snare.velocity * 0.34;
            out.drums_l += s * 0.96;
            out.drums_r += s * 1.04;

            self.snare.body_env = flush_denormal(self.snare.body_env * self.snare.body_decay);
            self.snare.noise_env = flush_denormal(self.snare.noise_env * self.snare.noise_decay);
            if self.snare.noise_env < 0.0005 && self.snare.body_env < 0.0005 {
                self.snare.active = false;
                self.snare.body_env = 0.0;
                self.snare.noise_env = 0.0;
            }
        }

        // 4. Closed / open hi-hat (silky presence in 2-7 kHz, tamed above 8 kHz)
        if self.hat.active {
            let white = self.rng.f32_signed();
            let m1 = self.sine.lookup(self.hat.phase1);
            let m2 = self.sine.lookup(self.hat.phase2);
            self.hat.phase1 = wrap_phase(self.hat.phase1 + 3173.0 * self.inv_sr);
            self.hat.phase2 = wrap_phase(self.hat.phase2 + 4519.0 * self.inv_sr);
            let src = white * 0.74 + (m1 * m2) * 0.26;

            // High-pass filter (~2.5 kHz)
            let hp = flush_denormal(0.76 * (self.hat.hp_prev_out + src - self.hat.hp_prev_in));
            self.hat.hp_prev_in = src;
            self.hat.hp_prev_out = hp;

            // Smooth low-pass controlled by brightness so hat sits in 2-7 kHz
            let lp_alpha = 0.28 + 0.30 * self.hat.brightness;
            self.hat.lp_state =
                flush_denormal(self.hat.lp_state + lp_alpha * (hp - self.hat.lp_state));

            let h = self.hat.lp_state * self.hat.amp_env * self.hat.velocity * 0.30;
            out.drums_l += h * 1.08;
            out.drums_r += h * 0.92;

            self.hat.amp_env *= self.hat.amp_decay;
            if self.hat.amp_env < 0.0005 {
                self.hat.active = false;
                self.hat.amp_env = 0.0;
            }
        }

        out
    }
}

#[inline]
fn wrap_phase(p: f32) -> f32 {
    if p >= 1.0 {
        p - 1.0
    } else if p < 0.0 {
        p + 1.0
    } else {
        p
    }
}

/// Exponential per-sample multiplier for a decay time `tau_secs` (~ -40 dB in `tau_secs`).
#[inline]
fn decay_coeff(tau_secs: f32, sample_rate: f32) -> f32 {
    let samples = (tau_secs * sample_rate).max(1.0);
    (-4.605_17 / samples).exp()
}

/// Constant-power-ish stereo pan (`pan` in `[-1.0, 1.0]`).
#[inline]
fn pan_gains(pan: f32) -> (f32, f32) {
    let p = (pan.clamp(-1.0, 1.0) + 1.0) * 0.5;
    ((1.0 - p).sqrt(), p.sqrt())
}
