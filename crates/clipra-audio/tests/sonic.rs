//! Tests of the Sonic port: Media3's own `SonicTest` cases for float samples, goldens produced
//! by Media3 1.11.0's `Sonic.java` (float path), and the behaviour the engine relies on: speed
//! changes keep the pitch, and the channels stay in step.

use clipra_audio::Sonic;

/// Queues `input` in one call, ends the stream and returns everything Sonic produced.
fn process_all(sonic: &mut Sonic, input: &[f32]) -> Vec<f32> {
    let mut out = Vec::new();
    sonic.queue_input(input);
    sonic.read_output(&mut out);
    sonic.flush();
    sonic.read_output(&mut out);
    out
}

fn sonic(sample_rate: u32, channels: usize, speed: f32) -> Sonic {
    let mut sonic = Sonic::new(sample_rate, channels);
    sonic.set_speed(speed);
    sonic
}

/// A sine tone, the same in every channel.
fn tone(frequency: f64, sample_rate: u32, frames: usize, channels: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(frames * channels);
    for n in 0..frames {
        let t = n as f64 / f64::from(sample_rate);
        let value = (0.5 * (2.0 * std::f64::consts::PI * frequency * t).sin()) as f32;
        out.extend(std::iter::repeat_n(value, channels));
    }
    out
}

fn channel(interleaved: &[f32], channels: usize, index: usize) -> Vec<f32> {
    interleaved
        .iter()
        .skip(index)
        .step_by(channels)
        .copied()
        .collect()
}

/// The frequency of a mono signal from its rising zero crossings, ignoring the first and last
/// tenth (where the stream starts and ends).
fn zero_crossing_frequency(samples: &[f32], sample_rate: u32) -> f64 {
    let margin = samples.len() / 10;
    let middle = &samples[margin..samples.len() - margin];
    let crossings = middle
        .windows(2)
        .filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0)
        .count();
    crossings as f64 * f64::from(sample_rate) / middle.len() as f64
}

fn assert_close(actual: f64, expected: f64, tolerance: f64, what: &str) {
    assert!(
        (actual - expected).abs() <= expected * tolerance,
        "{what}: {actual} is not within {}% of {expected}",
        tolerance * 100.0
    );
}

// Media3's SonicTest, float cases.

#[test]
fn resample_to_double_rate_linearly_interpolates_float_samples() {
    let mut sonic = Sonic::new(44100, 1);
    sonic.set_output_sample_rate(88200);

    let out = process_all(&mut sonic, &[0.0, 0.1, 0.2, 0.3, 0.4, 0.5]);

    // The end of the stream is padded with silence, so the last sample is interpolated between
    // 0.5 and 0.
    assert_eq!(
        out,
        [
            0.0, 0.05, 0.1, 0.15, 0.2, 0.25, 0.30, 0.35, 0.40, 0.45, 0.50, 0.25
        ]
    );
}

#[test]
fn resample_to_half_rate_linearly_interpolates_float_samples() {
    let mut sonic = Sonic::new(44100, 1);
    sonic.set_output_sample_rate(22050);

    let out = process_all(
        &mut sonic,
        &[-0.4, -0.3, -0.2, -0.1, 0.0, 0.1, 0.2, 0.3, 0.4, 0.5],
    );

    // Media3 (b/361768785): the last sample is unexpected; it goes away when Sonic's resampler
    // returns the right number of samples.
    assert_eq!(out, [-0.4, -0.2, 0.0, 0.2, 0.4, 0.0]);
}

#[test]
fn resample_with_one_float_sample_does_not_hang() {
    let mut sonic = Sonic::new(44100, 1);
    sonic.set_output_sample_rate(88200);

    let out = process_all(&mut sonic, &[1.0]);

    // Padded with silence, so the last sample is interpolated between 1 and 0.
    assert_eq!(out, [1.0, 0.5]);
}

#[test]
fn resample_float_samples_with_fractional_output_sample_count_rounds_number_of_output_samples() {
    let mut sonic = Sonic::new(44100, 1);
    sonic.set_output_sample_rate(22050);

    let out = process_all(&mut sonic, &[0.0, 0.2, 0.4, 0.6, 0.8]);

    assert_eq!(out, [0.0, 0.4, 0.8]);
}

#[test]
fn flush_with_output_count_underflow_sets_non_negative_output_size() {
    // For speeds in [0.5, 1) and (1, 1.5], Sonic might need to copy more input frames to the
    // output than the input holds; it remembers them as "frames to copy". Ending the stream then
    // computes the final count from (input - frames to copy) / speed + frames to copy, which
    // could be negative; no output must come out of it. The input is Media3's
    // `getPeriodicSamplesBuffer(1700, 192)`, a square wave, as floats.
    let square: Vec<f32> = (0..1700)
        .map(|i| {
            if (i / 96) % 2 == 1 {
                32767.0 / 32768.0
            } else {
                -1.0
            }
        })
        .collect();
    let mut sonic = sonic(48000, 1, 0.95);

    sonic.queue_input(&square);
    // Media3's float path has 1860 frames ready here.
    assert_eq!(sonic.samples_available(), 1860);
    let mut out = Vec::new();
    sonic.read_output(&mut out);
    assert_eq!(sonic.samples_available(), 0);
    sonic.flush();

    assert_eq!(sonic.samples_available(), 0);
}

#[test]
fn flush_with_no_input_outputs_nothing() {
    let mut sonic = sonic(48000, 1, 0.95);

    sonic.flush();

    assert_eq!(sonic.samples_available(), 0);
}

// Goldens: Media3 1.11.0's Sonic.java, float samples, run on the same input with the same
// chunks, produced exactly this many samples with exactly these bits (FNV-1a 64 of the
// little-endian f32 bits). The signal is built from integers so Java and Rust make the same one.

fn lcg_next(state: u64) -> u64 {
    state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407)
}

/// A voice-like test signal: a triangle wave whose period steps between 5 ms and 8 ms, a
/// harmonic, hiss, and a silent quarter second every 1.25 s. Dividing by 23170.5 gives the
/// samples full 24-bit mantissas, so that every rounding of Sonic's float arithmetic shows.
fn golden_signal(frames: usize, channels: usize, rate: i32) -> Vec<f32> {
    let mut out = vec![0.0; frames * channels];
    let mut noise: u64 = 0x1234_5678;
    for n in 0..frames as i32 {
        let silent = (n / (rate / 4)) % 5 == 4;
        for c in 0..channels as i32 {
            noise = lcg_next(noise);
            let m = n + 37 * c;
            let period = rate / 200 + ((m / (rate / 10)) % 7) * (rate / 2000);
            let phase = m % period;
            let tri = if phase < period / 2 {
                4 * phase - period
            } else {
                3 * period - 4 * phase
            };
            let value = tri * 12000 / period;
            let harmonic = ((m * 3) % period) * 4000 / period - 2000;
            let hiss = ((noise >> 40) % 2001) as i32 - 1000;
            let v = if silent { 0 } else { value + harmonic + hiss };
            out[n as usize * channels + c as usize] = v as f32 / 23170.5;
        }
    }
    out
}

fn fnv1a(samples: &[f32]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for sample in samples {
        for byte in sample.to_bits().to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

struct Golden {
    name: &'static str,
    sample_rate: u32,
    channels: usize,
    speed: f32,
    pitch: f32,
    output_sample_rate: u32,
    frames: usize,
    samples: usize,
    hash: u64,
}

const GOLDENS: &[Golden] = &[
    Golden {
        name: "stereo_2x",
        sample_rate: 48000,
        channels: 2,
        speed: 2.0,
        pitch: 1.0,
        output_sample_rate: 48000,
        frames: 96000,
        samples: 96000,
        hash: 0xfcec_ecb2_000e_df69,
    },
    Golden {
        name: "stereo_half",
        sample_rate: 48000,
        channels: 2,
        speed: 0.5,
        pitch: 1.0,
        output_sample_rate: 48000,
        frames: 96000,
        samples: 384_000,
        hash: 0x9352_9624_f633_a2fe,
    },
    Golden {
        name: "stereo_1_5x",
        sample_rate: 48000,
        channels: 2,
        speed: 1.5,
        pitch: 1.0,
        output_sample_rate: 48000,
        frames: 96000,
        samples: 128_000,
        hash: 0x41d2_5433_77db_c2b5,
    },
    Golden {
        name: "stereo_0_75x",
        sample_rate: 48000,
        channels: 2,
        speed: 0.75,
        pitch: 1.0,
        output_sample_rate: 48000,
        frames: 96000,
        samples: 256_000,
        hash: 0xfdd3_b577_da4c_17e8,
    },
    Golden {
        name: "stereo_3x",
        sample_rate: 48000,
        channels: 2,
        speed: 3.0,
        pitch: 1.0,
        output_sample_rate: 48000,
        frames: 96000,
        samples: 64000,
        hash: 0xad23_f3a8_d172_1a1f,
    },
    Golden {
        name: "stereo_0_3x",
        sample_rate: 48000,
        channels: 2,
        speed: 0.3,
        pitch: 1.0,
        output_sample_rate: 48000,
        frames: 96000,
        samples: 640_002,
        hash: 0xb80f_82a0_cea7_b313,
    },
    Golden {
        name: "mono_1_25x",
        sample_rate: 48000,
        channels: 1,
        speed: 1.25,
        pitch: 1.0,
        output_sample_rate: 48000,
        frames: 96000,
        samples: 76800,
        hash: 0xc915_9af0_263b_3634,
    },
    Golden {
        name: "mono_8k_1_3x",
        sample_rate: 8000,
        channels: 1,
        speed: 1.3,
        pitch: 1.0,
        output_sample_rate: 8000,
        frames: 32000,
        samples: 24615,
        hash: 0x273b_aac1_4f75_a319,
    },
    Golden {
        name: "mono_4k_1_7x",
        sample_rate: 4000,
        channels: 1,
        speed: 1.7,
        pitch: 1.0,
        output_sample_rate: 4000,
        frames: 16000,
        samples: 9412,
        hash: 0x922a_8c47_2aca_c210,
    },
    Golden {
        name: "stereo_4k_0_6x",
        sample_rate: 4000,
        channels: 2,
        speed: 0.6,
        pitch: 1.0,
        output_sample_rate: 4000,
        frames: 16000,
        samples: 53334,
        hash: 0x495e_a628_3299_9507,
    },
    Golden {
        name: "resample_44k_to_48k",
        sample_rate: 44100,
        channels: 2,
        speed: 1.0,
        pitch: 1.0,
        output_sample_rate: 48000,
        frames: 88200,
        samples: 192_000,
        hash: 0x98e1_a433_8e59_5601,
    },
    Golden {
        name: "pitch_1_2_speed_1_25",
        sample_rate: 48000,
        channels: 2,
        speed: 1.25,
        pitch: 1.2,
        output_sample_rate: 48000,
        frames: 96000,
        samples: 153_602,
        hash: 0x58da_27d4_e6ba_8f2e,
    },
    Golden {
        name: "passthrough",
        sample_rate: 48000,
        channels: 2,
        speed: 1.0,
        pitch: 1.0,
        output_sample_rate: 48000,
        frames: 96000,
        samples: 192_000,
        hash: 0xb6ac_317b_38e8_6c7a,
    },
    Golden {
        name: "speed_0_8_resample_44k_to_48k",
        sample_rate: 44100,
        channels: 2,
        speed: 0.8,
        pitch: 1.0,
        output_sample_rate: 48000,
        frames: 88200,
        samples: 240_002,
        hash: 0xc7ce_c1a0_37fa_3697,
    },
];

#[test]
fn output_matches_media3_bit_for_bit() {
    for golden in GOLDENS {
        let input = golden_signal(golden.frames, golden.channels, golden.sample_rate as i32);
        let mut sonic = Sonic::new(golden.sample_rate, golden.channels);
        sonic.set_speed(golden.speed);
        sonic.set_pitch(golden.pitch);
        sonic.set_output_sample_rate(golden.output_sample_rate);

        // Chunks of 1 to 2500 frames, from the same generator as the Java run.
        let mut out = Vec::new();
        let mut chunk_state: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut position = 0;
        while position < golden.frames {
            chunk_state = lcg_next(chunk_state);
            let chunk = (((chunk_state >> 33) % 2500) as usize + 1).min(golden.frames - position);
            let samples = &input[position * golden.channels..(position + chunk) * golden.channels];
            sonic.queue_input(samples);
            sonic.read_output(&mut out);
            position += chunk;
        }
        sonic.flush();
        sonic.read_output(&mut out);

        assert_eq!(out.len(), golden.samples, "{}: sample count", golden.name);
        assert_eq!(fnv1a(&out), golden.hash, "{}: output bits", golden.name);
    }
}

// The behaviour the engine relies on.

#[test]
fn double_speed_halves_the_length_and_keeps_the_pitch() {
    let input = tone(440.0, 48000, 96000, 1);

    let out = process_all(&mut sonic(48000, 1, 2.0), &input);

    assert_close(out.len() as f64, 48000.0, 0.005, "length");
    assert_close(
        zero_crossing_frequency(&out, 48000),
        440.0,
        0.02,
        "frequency",
    );
}

#[test]
fn half_speed_doubles_the_length_and_keeps_the_pitch() {
    let input = tone(440.0, 48000, 96000, 1);

    let out = process_all(&mut sonic(48000, 1, 0.5), &input);

    assert_close(out.len() as f64, 192_000.0, 0.005, "length");
    assert_close(
        zero_crossing_frequency(&out, 48000),
        440.0,
        0.02,
        "frequency",
    );
}

#[test]
fn speeds_between_one_and_two_keep_the_pitch_in_stereo() {
    for speed in [0.75_f32, 1.5] {
        let input = tone(440.0, 48000, 96000, 2);

        let out = process_all(&mut sonic(48000, 2, speed), &input);

        let left = channel(&out, 2, 0);
        assert_close(
            left.len() as f64,
            96000.0 / f64::from(speed),
            0.005,
            "length",
        );
        assert_close(
            zero_crossing_frequency(&left, 48000),
            440.0,
            0.02,
            "frequency",
        );
    }
}

#[test]
fn normal_speed_passes_the_audio_through() {
    let input = tone(440.0, 48000, 48000, 2);
    let mut sonic = sonic(48000, 2, 1.0);

    sonic.queue_input(&input);
    // Nothing is held back at speed 1.
    assert_eq!(sonic.samples_available(), input.len());
    let mut out = Vec::new();
    sonic.read_output(&mut out);
    sonic.flush();
    sonic.read_output(&mut out);

    assert_eq!(out, input);
}

#[test]
fn channels_stay_in_step() {
    // The right channel is the left one inverted; every output frame must keep that.
    let left = tone(440.0, 48000, 96000, 1);
    let mut input = Vec::with_capacity(left.len() * 2);
    for &value in &left {
        input.extend([value, -value]);
    }

    for speed in [0.3_f32, 0.75, 1.5, 2.0, 3.0] {
        let out = process_all(&mut sonic(48000, 2, speed), &input);

        assert!(out.len() > 2, "speed {speed}: no output");
        for (frame, [left, right]) in out.as_chunks::<2>().0.iter().enumerate() {
            assert_eq!(
                *right, -*left,
                "speed {speed}: frame {frame} is out of step"
            );
        }
    }
}

#[test]
fn each_channel_keeps_its_own_pitch() {
    let left = tone(440.0, 48000, 96000, 1);
    let right = tone(660.0, 48000, 96000, 1);
    let input: Vec<f32> = left
        .iter()
        .zip(&right)
        .flat_map(|(&l, &r)| [l, r])
        .collect();

    let out = process_all(&mut sonic(48000, 2, 2.0), &input);

    let (out_left, out_right) = (channel(&out, 2, 0), channel(&out, 2, 1));
    assert_eq!(out_left.len(), out_right.len());
    assert_close(out_left.len() as f64, 48000.0, 0.005, "length");
    assert_close(
        zero_crossing_frequency(&out_left, 48000),
        440.0,
        0.02,
        "left",
    );
    assert_close(
        zero_crossing_frequency(&out_right, 48000),
        660.0,
        0.03,
        "right",
    );
}

#[test]
fn flush_emits_the_tail() {
    // Less input than one analysis window (two of the longest pitch periods) is held back.
    let input = tone(440.0, 48000, 1000, 2);
    let mut sonic = sonic(48000, 2, 2.0);

    sonic.queue_input(&input);
    assert_eq!(sonic.samples_available(), 0);
    assert_eq!(sonic.pending_input_frames(), 1000);

    sonic.flush();

    assert_eq!(sonic.pending_input_frames(), 0);
    assert_eq!(sonic.frames_available(), 500);
    let mut out = Vec::new();
    assert_eq!(sonic.read_output(&mut out), 1000);
    assert_eq!(sonic.samples_available(), 0);
}

#[test]
fn flush_completes_a_slowed_down_stream() {
    let input = tone(440.0, 48000, 48000, 2);
    let mut sonic = sonic(48000, 2, 0.5);
    let mut out = Vec::new();

    sonic.queue_input(&input);
    sonic.read_output(&mut out);
    let before_flush = out.len() / 2;
    sonic.flush();
    sonic.read_output(&mut out);

    assert!(
        before_flush < 96000,
        "{before_flush} frames before the flush"
    );
    assert_eq!(out.len() / 2, 96000);
}

#[test]
fn read_output_into_writes_whole_frames_and_keeps_the_rest() {
    let input = tone(440.0, 48000, 100, 2);
    let mut sonic = sonic(48000, 2, 1.0);
    sonic.queue_input(&input);

    let mut small = [0.0_f32; 7];
    assert_eq!(sonic.read_output_into(&mut small), 6);
    assert_eq!(small[..6], input[..6]);
    assert_eq!(sonic.frames_available(), 97);

    let mut rest = Vec::new();
    assert_eq!(sonic.read_output(&mut rest), 194);
    assert_eq!(rest, input[6..]);
}

#[test]
fn reset_starts_a_new_stream() {
    let input = tone(440.0, 48000, 10000, 2);
    let mut fresh = sonic(48000, 2, 1.5);
    let expected = process_all(&mut fresh, &input);

    let mut reused = sonic(48000, 2, 1.5);
    reused.queue_input(&tone(300.0, 48000, 5000, 2));
    reused.reset();
    assert_eq!(reused.samples_available(), 0);
    assert_eq!(reused.pending_input_frames(), 0);

    assert_eq!(process_all(&mut reused, &input), expected);
}

#[test]
fn speed_can_change_between_segments_like_media3() {
    // Media3's SpeedChangingAudioProcessor ends the stream at a speed change and starts a new
    // one; each segment then matches a fresh Sonic.
    let first = tone(440.0, 48000, 24000, 2);
    let second = tone(440.0, 48000, 24000, 2);
    let mut sonic = sonic(48000, 2, 2.0);

    let mut out = process_all(&mut sonic, &first);
    sonic.set_speed(0.5);
    sonic.reset();
    out.extend(process_all(&mut sonic, &second));

    let mut expected = process_all(&mut self::sonic(48000, 2, 2.0), &first);
    expected.extend(process_all(&mut self::sonic(48000, 2, 0.5), &second));
    assert_eq!(out, expected);
}

#[test]
fn a_speed_change_takes_hold_at_once() {
    // Near 1x Sonic turns one period of the hum and then copies its next 49 periods, 0.6 s, as
    // they are. The new speed must not wait for the rest of that copy (#290).
    let hum = tone(80.0, 48000, 28_800, 2);
    let (before, after) = hum.split_at(2 * 4_800);
    let mut sonic = sonic(48000, 2, 0.98);
    let mut out = Vec::new();
    sonic.queue_input(before);
    sonic.read_output(&mut out);
    let kept = sonic.pending_input_frames();
    out.clear();

    sonic.set_speed(0.25);
    sonic.queue_input(after);
    sonic.read_output(&mut out);

    let played = kept + after.len() / 2 - sonic.pending_input_frames();
    assert_close(
        (out.len() / 2) as f64,
        played as f64 / 0.25,
        0.01,
        "frames of sound after the change",
    );
}

#[test]
fn pending_input_stays_below_two_longest_periods() {
    for speed in [0.1, 0.98, 1.0, 1.02, 4.0] {
        let mut sonic = sonic(48000, 2, speed);
        let mut most = 0;
        for chunk in tone(80.0, 48000, 48000, 2).chunks(2 * 7) {
            sonic.queue_input(chunk);
            most = most.max(sonic.pending_input_frames());
        }
        let limit = sonic.max_pending_input_frames();
        assert!(most <= limit, "{speed}x: {most} pending, at most {limit}");
    }
}

#[test]
fn pitch_and_rate_can_change_mid_stream() {
    let input = tone(440.0, 48000, 48000, 2);
    let mut sonic = Sonic::new(48000, 2);
    let mut out = Vec::new();
    for (index, chunk) in input.chunks(2 * 4800).enumerate() {
        sonic.set_pitch(if index % 2 == 0 { 1.0 } else { 1.5 });
        sonic.set_output_sample_rate(if index % 3 == 0 { 48000 } else { 44100 });
        sonic.queue_input(chunk);
        sonic.read_output(&mut out);
    }
    sonic.flush();
    sonic.read_output(&mut out);

    let frames = out.len() / 2;
    assert!((20000..=60000).contains(&frames), "{frames} frames");
}

#[test]
fn a_rate_change_mid_stream_does_not_stall_the_output() {
    // The resampler restarts its rate cycle on a change. Without that, its position from the
    // long 48000:44100 cycle would hold back the output of the short 2:1 cycle for thousands
    // of frames.
    let mut sonic = Sonic::new(48000, 2);
    sonic.set_output_sample_rate(44100);
    let mut out = Vec::new();
    sonic.queue_input(&tone(440.0, 48000, 11000, 2));
    sonic.read_output(&mut out);

    sonic.set_output_sample_rate(24000);
    out.clear();
    sonic.queue_input(&tone(440.0, 48000, 9600, 2));
    sonic.read_output(&mut out);

    assert_close(
        out.len() as f64 / 2.0,
        4800.0,
        0.01,
        "frames after the change",
    );
}

#[test]
fn non_finite_input_does_not_stall_the_stream() {
    let mut input = tone(440.0, 48000, 9600, 2);
    for sample in input.iter_mut().skip(1000).take(3000) {
        *sample = f32::NAN;
    }
    input[5000] = f32::INFINITY;

    let out = process_all(&mut sonic(48000, 2, 1.5), &input);

    assert_close(out.len() as f64 / 2.0, 6400.0, 0.01, "length");
    assert!(out.iter().all(|sample| sample.is_finite()));
}
