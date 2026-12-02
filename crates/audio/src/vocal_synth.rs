use lyrics_core::pipeline::SingingNoteMetadata;

pub fn synthesize_vocal(metadata: &[SingingNoteMetadata], sample_rate: u32) -> Vec<f32> {
    let duration = metadata
        .iter()
        .map(|note| note.start_seconds + note.duration_seconds + 0.2)
        .fold(0.0f64, f64::max);
    let frame_count = (duration * sample_rate as f64).ceil().max(0.0) as usize;
    let mut output = vec![0.0f32; frame_count];
    for note in metadata {
        render_note(note, sample_rate, &mut output);
    }
    let peak = output.iter().map(|sample| sample.abs()).fold(0.0f32, f32::max);
    if peak > 0.0 {
        let scale = 0.72 / peak;
        for sample in &mut output {
            *sample *= scale;
        }
    }
    output
}

fn render_note(note: &SingingNoteMetadata, sample_rate: u32, output: &mut [f32]) {
    let start_frame = (note.start_seconds * sample_rate as f64).round() as usize;
    let frame_count = (note.duration_seconds * sample_rate as f64).round().max(1.0) as usize;
    let base_frequency = 440.0 * 2f32.powf((note.midi_pitch as i32 - 69) as f32 / 12.0);
    let vowel_center = vowel_center_frequency(&note.phoneme);
    let attack = (sample_rate as f32 * 0.025).max(1.0);
    let release = (sample_rate as f32 * 0.055).max(1.0);
    let mut phase = 0.0f32;
    for local_frame in 0..frame_count {
        let output_index = start_frame + local_frame;
        if output_index >= output.len() {
            break;
        }
        let time = local_frame as f32 / sample_rate as f32;
        let vibrato = (2.0 * std::f32::consts::PI * 5.2 * time).sin()
            * 0.006
            * (time / 0.18).min(1.0);
        let frequency = base_frequency * (1.0 + vibrato);
        phase += frequency / sample_rate as f32;
        let mut sample = 0.0;
        for harmonic in 1..=8 {
            let harmonic_frequency = frequency * harmonic as f32;
            if harmonic_frequency > sample_rate as f32 * 0.45 {
                break;
            }
            let harmonic_weight = 1.0 / harmonic as f32;
            let formant_weight = 1.0
                + 2.2 * (-0.5 * ((harmonic_frequency - vowel_center) / 520.0).powi(2)).exp()
                + 0.8 * (-0.5 * ((harmonic_frequency - vowel_center * 2.2) / 900.0).powi(2)).exp();
            sample += (2.0 * std::f32::consts::PI * phase * harmonic as f32).sin()
                * harmonic_weight
                * formant_weight;
        }
        let envelope = attack_release_envelope(local_frame as f32, attack, release, frame_count as f32);
        let breath = pseudo_noise(output_index) * 0.025 * attack_release_envelope(local_frame as f32, attack * 0.4, release, frame_count as f32);
        output[output_index] += sample * 0.14 * envelope + breath;
    }
}

fn attack_release_envelope(frame: f32, attack: f32, release: f32, total: f32) -> f32 {
    let attack_gain = (frame / attack).min(1.0);
    let release_gain = ((total - frame) / release).min(1.0);
    attack_gain * release_gain.max(0.0)
}

fn vowel_center_frequency(phoneme: &str) -> f32 {
    let lower = phoneme.to_lowercase();
    if lower.contains('a') {
        850.0
    } else if lower.contains('e') {
        620.0
    } else if lower.contains('i') {
        420.0
    } else if lower.contains('o') {
        560.0
    } else if lower.contains('u') {
        360.0
    } else {
        650.0
    }
}

fn pseudo_noise(index: usize) -> f32 {
    let value = (index as u32).wrapping_mul(1664525).wrapping_add(1013904223);
    ((value >> 8) as f32 / 8_388_608.0) - 1.0
}
