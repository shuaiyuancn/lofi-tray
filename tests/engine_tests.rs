use lofi_tray::composer::{
    BarEvents, Composer, EventKind, MELODY_MAX_MIDI, MELODY_MIN_MIDI, SectionKind,
};
use lofi_tray::engine::Engine;
use lofi_tray::theory::{
    ALL_QUALITIES, ChordQuality, Mood, PROGRESSIONS, VOICING_MAX_MIDI, VOICING_MIN_MIDI,
    is_chord_tone, is_consonant_over_chord, is_valid_voicing, voice_chord,
};

const SR: u32 = 32_000;

#[test]
fn determinism_same_seed_identical_different_seeds_differ() {
    let frames = (SR as usize) * 8; // 8 seconds
    let mut a = vec![0.0f32; frames * 2];
    let mut b = vec![0.0f32; frames * 2];
    let mut c = vec![0.0f32; frames * 2];

    Engine::new(42, SR).render(&mut a);
    Engine::new(42, SR).render(&mut b);
    Engine::new(43, SR).render(&mut c);

    assert_eq!(a, b, "same seed must produce identical output");

    let diff_energy: f64 = a
        .iter()
        .zip(c.iter())
        .map(|(&x, &y)| {
            let d = (x - y) as f64;
            d * d
        })
        .sum();
    assert!(
        diff_energy > 10.0,
        "different seeds should produce substantially different audio (diff_energy={diff_energy})"
    );
}

#[test]
fn odd_block_sizes_equal_single_block() {
    let total_frames = (SR as usize) * 6; // 6 seconds
    let mut one_shot = vec![0.0f32; total_frames * 2];
    Engine::new(1337, SR).render(&mut one_shot);

    let mut chunked = vec![0.0f32; total_frames * 2];
    let mut eng = Engine::new(1337, SR);
    let block_sizes = [1usize, 7, 13, 37, 128, 257, 511, 1023, 2048, 333];
    let mut pos_frames = 0usize;
    let mut bi = 0usize;
    while pos_frames < total_frames {
        let n = block_sizes[bi % block_sizes.len()].min(total_frames - pos_frames);
        eng.render(&mut chunked[pos_frames * 2..(pos_frames + n) * 2]);
        pos_frames += n;
        bi += 1;
    }

    assert_eq!(
        one_shot, chunked,
        "rendering in odd block sizes must equal rendering in one block"
    );
}

#[test]
fn ten_minutes_each_mood_finite_bounded_not_silent() {
    let chunk_frames = 4096usize;
    let total_seconds = 600usize; // 10 minutes
    let total_frames = (SR as usize) * total_seconds;
    let max_silent_frames = (SR as usize) * 6; // 6 seconds

    for mood in [Mood::Focus, Mood::Chill, Mood::Sleepy] {
        let mut eng = Engine::with_mood(9001 + mood.to_u32() as u64, SR, mood);
        // Disable crackle/rain so we verify the music itself never goes silent for >6s.
        eng.set_crackle(false);
        eng.set_rain(false);

        let mut buf = vec![0.0f32; chunk_frames * 2];
        let mut rendered = 0usize;
        let mut max_abs = 0.0f32;
        let mut silent_run = 0usize;
        let mut max_silent_run = 0usize;

        while rendered < total_frames {
            let n = chunk_frames.min(total_frames - rendered);
            let slice = &mut buf[..n * 2];
            eng.render(slice);

            for f in 0..n {
                let l = slice[f * 2];
                let r = slice[f * 2 + 1];
                assert!(
                    l.is_finite() && r.is_finite(),
                    "non-finite sample in mood {mood:?} at frame {}",
                    rendered + f
                );
                let peak = l.abs().max(r.abs());
                if peak > max_abs {
                    max_abs = peak;
                }
                assert!(
                    peak <= 0.9501,
                    "sample exceeded 0.95 ceiling ({peak}) in mood {mood:?}"
                );
                if peak < 1e-4 {
                    silent_run += 1;
                    if silent_run > max_silent_run {
                        max_silent_run = silent_run;
                    }
                } else {
                    silent_run = 0;
                }
            }
            rendered += n;
        }

        assert!(
            max_abs > 0.10,
            "mood {mood:?} produced unexpectedly quiet output (max_abs={max_abs})"
        );
        assert!(
            max_silent_run <= max_silent_frames,
            "mood {mood:?} was silent for {:.2}s (> 6.0s)",
            max_silent_run as f64 / SR as f64
        );
    }
}

#[test]
fn every_chord_voicing_in_range_and_valid() {
    // Exhaustive check across all 12 roots, all qualities, and transitions.
    for root in 0..12u8 {
        for &q in &ALL_QUALITIES {
            let v = voice_chord(root, q, None);
            assert!(
                is_valid_voicing(&v, q),
                "invalid initial voicing {v:?} for root={root}, quality={q:?}"
            );
            for &note in &v {
                assert!(
                    (VOICING_MIN_MIDI..=VOICING_MAX_MIDI).contains(&note),
                    "note {note} out of voicing range"
                );
            }
            // Voice-lead into every other root & quality.
            for next_root in 0..12u8 {
                for &next_q in &ALL_QUALITIES {
                    let v2 = voice_chord(next_root, next_q, Some(&v));
                    assert!(
                        is_valid_voicing(&v2, next_q),
                        "invalid led voicing {v2:?} for root={next_root}, quality={next_q:?} from {v:?}"
                    );
                }
            }
        }
    }

    // Also verify every progression in every key.
    assert!(PROGRESSIONS.len() >= 12);
    for key in 0..12u8 {
        for prog in PROGRESSIONS {
            let mut prev = None;
            for chord in prog.chords {
                let root = (key + chord.root_offset) % 12;
                let v = voice_chord(root, chord.quality, prev.as_ref());
                assert!(is_valid_voicing(&v, chord.quality));
                prev = Some(v);
            }
        }
    }
}

#[test]
fn melody_strong_beat_notes_are_chord_tones_and_sparse() {
    let mut bar_events = BarEvents::empty();
    let mut total_strong_notes = 0usize;
    let mut total_melody_eligible_bars = 0usize;
    let mut total_resting_bars = 0usize;

    for seed in 1..=20u64 {
        let mood = match seed % 3 {
            0 => Mood::Focus,
            1 => Mood::Chill,
            _ => Mood::Sleepy,
        };
        let mut comp = Composer::new(seed * 7919, mood, None, None);
        while !comp.is_finished() {
            comp.generate_next_bar(SR, &mut bar_events);
            let eligible = matches!(
                bar_events.section,
                SectionKind::A | SectionKind::B | SectionKind::A2
            );
            let mut had_melody = false;
            for i in 0..bar_events.len {
                let ev = bar_events.events[i];
                if ev.kind == EventKind::MelodyNote {
                    had_melody = true;
                    assert!(
                        (MELODY_MIN_MIDI..=MELODY_MAX_MIDI).contains(&ev.midi_note),
                        "melody note {} out of range [{}, {}]",
                        ev.midi_note,
                        MELODY_MIN_MIDI,
                        MELODY_MAX_MIDI
                    );
                    if ev.step.is_multiple_of(4) {
                        total_strong_notes += 1;
                        assert!(
                            is_chord_tone(
                                ev.midi_note,
                                bar_events.chord_root_pc,
                                bar_events.chord_spec.quality
                            ),
                            "strong-beat melody note {} at step {} is not a chord tone of root_pc={} {:?}",
                            ev.midi_note,
                            ev.step,
                            bar_events.chord_root_pc,
                            bar_events.chord_spec.quality
                        );
                    }
                }
            }
            if eligible {
                total_melody_eligible_bars += 1;
                if !had_melody {
                    total_resting_bars += 1;
                }
            }
        }
    }

    assert!(
        total_strong_notes > 50,
        "expected substantial strong-beat melody notes, got {total_strong_notes}"
    );
    let rest_ratio = total_resting_bars as f64 / total_melody_eligible_bars as f64;
    assert!(
        rest_ratio >= 0.33,
        "melody must rest in at least 1/3 of bars (got {:.1}%)",
        rest_ratio * 100.0
    );
}

#[test]
fn tunes_keep_changing_without_repeating_key_or_progression() {
    let mut eng = Engine::new(777, SR);
    let mut seen_tunes = vec![(
        eng.tune_index(),
        eng.current_tune().key_pc,
        eng.current_tune().progression_idx,
    )];

    let chunk_frames = 4096usize;
    let mut buf = vec![0.0f32; chunk_frames * 2];
    // Render ~12 minutes: should cross at least 3 tune boundaries.
    let total_frames = (SR as usize) * 720;
    let mut rendered = 0usize;
    while rendered < total_frames {
        eng.render(&mut buf);
        rendered += chunk_frames;
        let idx = eng.tune_index();
        if idx != seen_tunes.last().unwrap().0 {
            let cur = (
                idx,
                eng.current_tune().key_pc,
                eng.current_tune().progression_idx,
            );
            let prev = *seen_tunes.last().unwrap();
            assert_ne!(cur.1, prev.1, "consecutive tune repeated key_pc={}", cur.1);
            assert_ne!(
                cur.2, prev.2,
                "consecutive tune repeated progression_idx={}",
                cur.2
            );
            seen_tunes.push(cur);
        }
    }

    assert!(
        seen_tunes.len() >= 4,
        "expected at least 4 distinct tunes over 12 minutes, got {}",
        seen_tunes.len()
    );
}

#[test]
fn next_tune_has_no_click_or_large_jump() {
    let mut eng = Engine::new(2025, SR);
    // Warm up into main section (25 seconds).
    let mut warm = vec![0.0f32; (SR as usize) * 25 * 2];
    eng.render(&mut warm);

    // Trigger next_tune and capture 2.5 seconds across the 1s fade-out + new tune start.
    eng.next_tune();
    let cap_frames = (SR as usize) * 5 / 2;
    let mut cap = vec![0.0f32; cap_frames * 2];
    eng.render(&mut cap);

    assert!(
        eng.tune_index() >= 1,
        "next_tune should have transitioned to tune_index >= 1"
    );

    let mut prev_l = warm[warm.len() - 2];
    let mut prev_r = warm[warm.len() - 1];
    let mut max_jump = 0.0f32;

    for f in 0..cap_frames {
        let l = cap[f * 2];
        let r = cap[f * 2 + 1];
        let jump = (l - prev_l).abs().max((r - prev_r).abs());
        if jump > max_jump {
            max_jump = jump;
        }
        prev_l = l;
        prev_r = r;
    }

    assert!(
        max_jump < 0.18,
        "next_tune() produced a large sample-to-sample jump: {max_jump}"
    );
}

#[test]
fn loudness_consistent_across_seeds() {
    // Measure RMS over 30 seconds of the main section (starting at 30s in) across 10 seeds.
    let skip_frames = (SR as usize) * 30;
    let measure_frames = (SR as usize) * 30;
    let chunk_frames = 4096usize;
    let mut buf = vec![0.0f32; chunk_frames * 2];

    let mut rms_db_values = Vec::new();
    for seed in 1..=10u64 {
        let mut eng = Engine::with_mood(seed * 101 + 7, SR, Mood::Focus);
        // Skip intro into main section.
        let mut skipped = 0usize;
        while skipped < skip_frames {
            let n = chunk_frames.min(skip_frames - skipped);
            eng.render(&mut buf[..n * 2]);
            skipped += n;
        }
        // Measure RMS over 30s of main section.
        let mut sum_sq = 0.0f64;
        let mut measured = 0usize;
        while measured < measure_frames {
            let n = chunk_frames.min(measure_frames - measured);
            let slice = &mut buf[..n * 2];
            eng.render(slice);
            for &s in slice.iter() {
                sum_sq += (s as f64) * (s as f64);
            }
            measured += n;
        }
        let rms = (sum_sq / (measure_frames * 2) as f64).sqrt();
        let db = 20.0 * rms.max(1e-9).log10();
        rms_db_values.push(db);
    }

    let min_db = rms_db_values.iter().copied().fold(f64::INFINITY, f64::min);
    let max_db = rms_db_values
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let spread = max_db - min_db;

    assert!(
        spread <= 3.0,
        "RMS spread across 10 seeds is {spread:.2} dB (> 3.0 dB): {rms_db_values:?}"
    );
}

#[test]
fn weak_beat_melody_notes_do_not_clash_by_semitone_with_chord() {
    // Explicit check: A natural (MIDI 69, pc 9) clashes by 1 semitone with Ab (pc 8, b3 of Fm9).
    assert!(!is_consonant_over_chord(69, 5, ChordQuality::Min9));
    // G (MIDI 67, pc 7) is the 9th of Fm9 (chord tone) -> consonant.
    assert!(is_consonant_over_chord(67, 5, ChordQuality::Min9));

    let mut bar_events = BarEvents::empty();
    let mut weak_notes_checked = 0usize;

    for seed in 1..=30u64 {
        let mood = match seed % 3 {
            0 => Mood::Focus,
            1 => Mood::Chill,
            _ => Mood::Sleepy,
        };
        let mut comp = Composer::new(seed * 10_007, mood, None, None);
        while !comp.is_finished() {
            comp.generate_next_bar(SR, &mut bar_events);
            for i in 0..bar_events.len {
                let ev = bar_events.events[i];
                if ev.kind == EventKind::MelodyNote && !ev.step.is_multiple_of(4) {
                    weak_notes_checked += 1;
                    assert!(
                        is_consonant_over_chord(
                            ev.midi_note,
                            bar_events.chord_root_pc,
                            bar_events.chord_spec.quality
                        ),
                        "weak-beat melody note {} clashes by semitone with chord root_pc={} {:?}",
                        ev.midi_note,
                        bar_events.chord_root_pc,
                        bar_events.chord_spec.quality
                    );
                }
            }
        }
    }

    assert!(
        weak_notes_checked > 50,
        "expected substantial weak-beat melody notes, got {weak_notes_checked}"
    );
}

#[test]
fn final_bar_resolves_to_held_tonic_with_soft_bass_root() {
    let mut bar_events = BarEvents::empty();

    for seed in 1..=20u64 {
        let mood = match seed % 3 {
            0 => Mood::Focus,
            1 => Mood::Chill,
            _ => Mood::Sleepy,
        };
        let mut comp = Composer::new(seed * 3571, mood, None, None);
        let key_pc = comp.config.key_pc;
        let expected_quality = if comp.config.is_minor {
            ChordQuality::Min9
        } else {
            ChordQuality::Maj9
        };

        while !comp.is_finished() {
            comp.generate_next_bar(SR, &mut bar_events);
        }

        // `bar_events` now holds the final bar of the tune.
        assert_eq!(
            bar_events.chord_root_pc, key_pc,
            "final bar must resolve to tonic key_pc={key_pc}"
        );
        assert_eq!(
            bar_events.chord_spec.quality, expected_quality,
            "final bar must use tonic quality {expected_quality:?}"
        );
        assert!(is_valid_voicing(&bar_events.voicing, expected_quality));

        let mut keys_count = 0usize;
        let mut bass_count = 0usize;
        for ev in bar_events.events.iter().take(bar_events.len) {
            match ev.kind {
                EventKind::KeysNote => keys_count += 1,
                EventKind::BassNote => {
                    bass_count += 1;
                    assert_eq!(
                        ev.midi_note % 12,
                        key_pc,
                        "final bar bass note must be tonic root"
                    );
                }
                EventKind::PadNote => {}
                other => panic!("unexpected event {other:?} in final bar"),
            }
        }
        assert_eq!(
            keys_count, 4,
            "final bar must have one held 4-note strummed chord"
        );
        assert_eq!(bass_count, 1, "final bar must have one soft bass root");
    }
}

#[test]
fn ambience_continues_through_next_tune_fade() {
    let mut eng = Engine::new(303, SR);
    eng.set_rain(true);
    eng.set_crackle(true);

    // Warm up 5 seconds so rain ramp is at 1.0.
    let mut warm = vec![0.0f32; (SR as usize) * 5 * 2];
    eng.render(&mut warm);

    // Trigger next_tune and capture 1.5 seconds across the music zero-point at ~1.0s.
    eng.next_tune();
    let cap_frames = (SR as usize) * 3 / 2;
    let mut cap = vec![0.0f32; cap_frames * 2];
    eng.render(&mut cap);

    // Measure RMS in the 50ms window right around the 1.0s music zero-point (0.975s .. 1.025s).
    let start = ((SR as f32 * 0.975) as usize) * 2;
    let end = ((SR as f32 * 1.025) as usize) * 2;
    let slice = &cap[start..end];
    let rms =
        (slice.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / slice.len() as f64).sqrt();
    assert!(
        rms > 0.002,
        "rain/crackle ambience should remain audible through tune fade (rms={rms})"
    );
}
