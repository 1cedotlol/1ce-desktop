//! Is this WAV the beat that is on 1CE? Compares how loud four parts of the sound are over time.
//! Another volume, the MP3 encoder or a small shift do not matter; another beat does, also with
//! the same BPM and key.
use crate::render::wave;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

/// Loudness values per second.
const RATE: usize = 100;
const BANDS: usize = 4;
/// Where the four parts of the sound meet, in Hz.
const SPLITS: [f32; BANDS - 1] = [150., 800., 3500.];
/// An MP3 starts some milliseconds later than its WAV.
const SHIFT: usize = RATE / 2;
/// Sounds this much below the loudest moment of the band count as silence.
const FLOOR: f32 = 1e-5;
const SAME: f64 = 0.9;
/// Seconds that the end of the music may differ.
const LENGTH: f64 = 3.;
/// Decibels below the loudest moment where only the echo of the last sound is left. FL Studio
/// writes all of it, and the file on 1CE can be cut before.
const ECHO: f32 = -30.;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Check {
    pub(super) same: bool,
    /// From 0 (nothing in common) to 1.
    pub(super) similarity: f64,
    pub(super) seconds: f64,
    pub(super) online_seconds: f64,
}

#[derive(Debug, PartialEq)]
pub(super) enum Failed {
    Cancelled,
    /// Which file could not be read.
    Made,
    Online,
}

pub(super) fn check(made: &Path, online: &Path, stop: &AtomicBool) -> Result<Check, Failed> {
    let read = |path: &Path, failed: Failed| match loudness(path, stop) {
        _ if stop.load(Ordering::Acquire) => Err(Failed::Cancelled),
        Ok(loudness) => Ok(loudness),
        Err(_) => Err(failed),
    };
    let made = read(made, Failed::Made)?;
    let online = read(online, Failed::Online)?;
    let seconds = |loudness: &Loudness| loudness[0].len() as f64 / RATE as f64;
    let similarity = similarity(&made, &online);
    let (seconds, online_seconds) = (seconds(&made), seconds(&online));
    Ok(Check {
        same: similarity >= SAME && (end(&made) - end(&online)).abs() <= LENGTH,
        similarity: (similarity * 1000.).round() / 1000.,
        seconds,
        online_seconds,
    })
}

type Loudness = [Vec<f32>; BANDS];

/// Splits the sound in parts and measures each one 100 times per second.
struct Meter {
    rate: usize,
    smooth: [f32; BANDS - 1],
    held: [f32; BANDS - 1],
    energy: [f32; BANDS],
    count: usize,
    seen: usize,
    out: Loudness,
}
impl Meter {
    fn new(rate: usize) -> Self {
        let turn = std::f32::consts::TAU / rate as f32;
        Meter {
            rate,
            smooth: SPLITS.map(|hz| 1. - (-turn * hz).exp()),
            held: [0.; BANDS - 1],
            energy: [0.; BANDS],
            count: 0,
            seen: 0,
            out: Default::default(),
        }
    }
    fn push(&mut self, sample: f32) {
        let mut below = 0.;
        for band in 0..BANDS {
            let upto = match self.held.get_mut(band) {
                Some(held) => {
                    *held += self.smooth[band] * (sample - *held);
                    *held
                }
                None => sample,
            };
            let part = upto - below;
            self.energy[band] += part * part;
            below = upto;
        }
        self.count += 1;
        self.seen += 1;
        if self.seen * RATE / self.rate > self.out[0].len() {
            for (out, energy) in self.out.iter_mut().zip(&mut self.energy) {
                out.push(std::mem::take(energy) / self.count as f32);
            }
            self.count = 0;
        }
    }
    /// In decibels, from the loudest moment down to the floor.
    fn finish(mut self) -> Loudness {
        for band in &mut self.out {
            let peak = band.iter().copied().fold(0f32, f32::max);
            for value in band {
                *value = if peak > 0. {
                    10. * (*value / peak + FLOOR).log10()
                } else {
                    0.
                };
            }
        }
        self.out
    }
}

fn loudness(path: &Path, stop: &AtomicBool) -> Result<Loudness, String> {
    let mut start = [0u8; 4];
    let mut file = File::open(path).map_err(|error| error.to_string())?;
    file.read_exact(&mut start)
        .map_err(|error| error.to_string())?;
    let out = if &start == b"RIFF" {
        wav(file, stop)?
    } else {
        mp3(file, stop)?
    };
    if out[0].len() < 3 * RATE {
        return Err("Too short".into());
    }
    Ok(out)
}

fn wav(mut file: File, stop: &AtomicBool) -> Result<Loudness, String> {
    let info = wave::inspect(&mut file)?;
    file.seek(SeekFrom::Start(info.data_offset))
        .map_err(|error| error.to_string())?;
    let mut meter = Meter::new(info.rate as usize);
    let bytes = info.bits as usize / 8;
    let align = info.align as usize;
    let sample = |raw: &[u8]| match (info.code, bytes) {
        (3, _) => f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
        (_, 2) => i16::from_le_bytes([raw[0], raw[1]]) as f32 / 32768.,
        (_, 3) => (i32::from_le_bytes([0, raw[0], raw[1], raw[2]]) >> 8) as f32 / 8388608.,
        _ => i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as f32 / 2147483648.,
    };
    let mut left = info.data_size as usize;
    let mut block = vec![0u8; align * 8192];
    while left > 0 && !stop.load(Ordering::Acquire) {
        let size = left.min(block.len());
        file.read_exact(&mut block[..size])
            .map_err(|error| error.to_string())?;
        for frame in block[..size].chunks_exact(align) {
            let sum: f32 = frame.chunks_exact(bytes).map(sample).sum();
            let mono = sum / info.channels as f32;
            meter.push(if mono.is_finite() { mono } else { 0. });
        }
        left -= size;
    }
    Ok(meter.finish())
}

fn mp3(file: File, stop: &AtomicBool) -> Result<Loudness, String> {
    use symphonia::core::{
        audio::SampleBuffer, codecs::DecoderOptions, errors::Error, formats::FormatOptions,
        io::MediaSourceStream, meta::MetadataOptions, probe::Hint,
    };
    let mut file = file;
    file.seek(SeekFrom::Start(0))
        .map_err(|error| error.to_string())?;
    let source = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp3");
    let mut format = symphonia::default::get_probe()
        .format(
            &hint,
            source,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|error| error.to_string())?
        .format;
    let track = format.default_track().ok_or("No audio")?;
    let id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|error| error.to_string())?;
    let mut meter: Option<Meter> = None;
    while !stop.load(Ordering::Acquire) {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(Error::IoError(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                break
            }
            Err(error) => return Err(error.to_string()),
        };
        if packet.track_id() != id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            // one damaged piece does not make it another beat
            Err(Error::DecodeError(_)) => continue,
            Err(error) => return Err(error.to_string()),
        };
        let spec = *decoded.spec();
        let channels = spec.channels.count().max(1);
        let meter = meter.get_or_insert_with(|| Meter::new(spec.rate as usize));
        if meter.rate != spec.rate as usize {
            return Err("Changing format".into());
        }
        let mut samples = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        samples.copy_interleaved_ref(decoded);
        for frame in samples.samples().chunks_exact(channels) {
            meter.push(frame.iter().sum::<f32>() / channels as f32);
        }
    }
    meter.map(Meter::finish).ok_or_else(|| "No audio".into())
}

/// The best match over all small shifts, as the mean of the parts that have sound.
fn similarity(a: &Loudness, b: &Loudness) -> f64 {
    let shifted = |shift: usize, a: &Loudness, b: &Loudness| {
        let mut sum = 0.;
        let mut parts = 0;
        for (a, b) in a.iter().zip(b) {
            let a = &a[shift.min(a.len())..];
            let size = a.len().min(b.len());
            match correlation(&a[..size], &b[..size]) {
                Some(value) => sum += value,
                None if flat(a) && flat(b) => continue,
                None => {}
            }
            parts += 1;
        }
        sum / f64::from(parts.max(1))
    };
    (0..=SHIFT)
        .flat_map(|shift| [shifted(shift, a, b), shifted(shift, b, a)])
        .fold(0., f64::max)
}
/// Where the music ends, in seconds.
fn end(loudness: &Loudness) -> f64 {
    let sounds = loudness.iter().filter(|band| !flat(band));
    let last = sounds.filter_map(|band| band.iter().rposition(|value| *value > ECHO));
    last.max().unwrap_or(0) as f64 / RATE as f64
}
fn flat(values: &[f32]) -> bool {
    values.windows(2).all(|pair| pair[0] == pair[1])
}
/// `None` when one of them never changes.
fn correlation(a: &[f32], b: &[f32]) -> Option<f64> {
    let mean = |values: &[f32]| {
        values.iter().map(|value| f64::from(*value)).sum::<f64>() / values.len().max(1) as f64
    };
    let (mean_a, mean_b) = (mean(a), mean(b));
    let (mut ab, mut aa, mut bb) = (0., 0., 0.);
    for (a, b) in a.iter().zip(b) {
        let (a, b) = (f64::from(*a) - mean_a, f64::from(*b) - mean_b);
        ab += a * b;
        aa += a * a;
        bb += b * b;
    }
    (aa > 0. && bb > 0.).then(|| ab / (aa * bb).sqrt())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    const HZ: usize = 22050;

    fn wave(samples: &[f32]) -> Vec<u8> {
        let size = samples.len() as u32 * 2;
        let hz = HZ as u32;
        let mut out = Vec::new();
        out.extend(b"RIFF");
        out.extend((36 + size).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend([1u16.to_le_bytes(), 1u16.to_le_bytes()].concat());
        out.extend([hz.to_le_bytes(), (hz * 2).to_le_bytes()].concat());
        out.extend([2u16.to_le_bytes(), 16u16.to_le_bytes()].concat());
        out.extend(b"data");
        out.extend(size.to_le_bytes());
        for sample in samples {
            out.extend(((sample.clamp(-1., 1.) * 32000.) as i16).to_le_bytes());
        }
        out
    }
    /// Six seconds of kick, snare and hat with a rhythm that depends on `seed`. The tempo and the
    /// sounds are always the same.
    fn drums(mut seed: u32) -> Vec<f32> {
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as f32 / 65536.
        };
        random();
        let step = HZ / 8;
        let mut out = vec![0f32; HZ * 6];
        for start in (0..out.len()).step_by(step) {
            let (kick, snare, hat) = (random() < 0.4, random() < 0.25, random() < 0.6);
            for at in 0..step.min(out.len() - start) {
                let time = at as f32 / HZ as f32;
                let noise = random() * 2. - 1.;
                let mut sound = 0.;
                if kick {
                    sound += 0.6 * (time * 60. * std::f32::consts::TAU).sin() * (-time * 20.).exp();
                }
                if snare {
                    let tone = (time * 400. * std::f32::consts::TAU).sin();
                    sound += 0.3 * (tone + noise) * (-time * 30.).exp();
                }
                if hat {
                    let tone = (time * 7000. * std::f32::consts::TAU).sin();
                    sound += 0.15 * tone * (-time * 60.).exp();
                }
                out[start + at] = sound;
            }
        }
        out
    }
    pub(in crate::beat_wav) fn song(seed: u32) -> Vec<u8> {
        wave(&drums(seed))
    }
    /// The same beat, as FL Studio gives it: not the same bytes.
    pub(in crate::beat_wav) fn mix(seed: u32) -> Vec<u8> {
        let drums = drums(seed);
        wave(&drums.iter().map(|sample| sample * 0.7).collect::<Vec<_>>())
    }

    fn compare(made: &[u8], online: &[u8]) -> Result<Check, Failed> {
        let folder = tempfile::tempdir().unwrap();
        let (one, other) = (folder.path().join("made"), folder.path().join("online"));
        std::fs::write(&one, made).unwrap();
        std::fs::write(&other, online).unwrap();
        check(&one, &other, &AtomicBool::new(false))
    }

    #[test]
    fn the_same_beat_passes_with_another_volume_a_shift_or_as_mp3() {
        let made = song(1);
        let same = compare(&made, &made).unwrap();
        assert!(same.same && same.similarity > 0.99, "{same:?}");
        assert_eq!((same.seconds, same.online_seconds), (6., 6.));

        let quiet: Vec<_> = drums(1).iter().map(|sample| sample * 0.3).collect();
        let late = [vec![0.; HZ / 20], quiet].concat();
        let check = compare(&made, &wave(&late)).unwrap();
        assert!(check.same, "{check:?}");

        // `song(1)`, encoded as an MP3 of 64 kbps
        let mp3 = include_bytes!("../../tests/fixtures/synthetic-beat.mp3");
        let check = compare(&made, mp3).unwrap();
        assert!(check.same, "{check:?}");
        let check = compare(&song(2), mp3).unwrap();
        assert!(!check.same, "{check:?}");
    }

    #[test]
    fn another_rhythm_or_another_length_is_another_beat() {
        for seed in 2..12 {
            let check = compare(&song(1), &song(seed)).unwrap();
            assert!(!check.same && check.similarity < 0.8, "{seed}: {check:?}");
        }
        let long = [drums(1), drums(1)].concat();
        let check = compare(&song(1), &wave(&long)).unwrap();
        assert!(!check.same && check.online_seconds == 12., "{check:?}");
        // the echo of the last sound is not a part of the music
        let echo = drums(1).into_iter().map(|sample| sample * 0.01);
        let echo: Vec<_> = drums(1).into_iter().chain(echo).collect();
        let check = compare(&wave(&echo), &song(1)).unwrap();
        assert!(check.same && check.seconds == 12., "{check:?}");
        let silence = wave(&vec![0.; HZ * 6]);
        assert!(!compare(&song(1), &silence).unwrap().same);
    }

    #[test]
    fn says_which_file_it_could_not_read() {
        let good = song(1);
        assert_eq!(compare(b"RIFF broken", &good), Err(Failed::Made));
        assert_eq!(compare(&good, b"no audio at all"), Err(Failed::Online));
        let short = wave(&drums(1)[..HZ]);
        assert_eq!(compare(&good, &short), Err(Failed::Online));
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("wav");
        std::fs::write(&file, good).unwrap();
        let stopped = check(&file, &file, &AtomicBool::new(true));
        assert_eq!(stopped, Err(Failed::Cancelled));
    }

    #[test]
    #[ignore = "writes the WAV that the MP3 fixture is made from"]
    fn dump_song() {
        std::fs::write(std::env::var_os("DUMP_SONG").unwrap(), song(1)).unwrap();
    }
}
