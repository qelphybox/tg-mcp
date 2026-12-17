//! A message's file to the sound a recogniser hears: mono, 32-bit float,
//! [`SAMPLE_RATE`] Hz, in memory only (`stt` feature, #59).
//!
//! A voice message is Opus in Ogg: demuxed with `ogg`, decoded by libopus
//! straight to 16 kHz mono (Opus decodes to any of its rates, mixing
//! channels down itself). A video message is MP4 with AAC sound: demuxed
//! and decoded by Symphonia (pure Rust, only its `isomp4` and `aac`), then
//! mixed to mono and resampled here. Both stop as soon as the sound is
//! longer than [`MAX_AUDIO_S`] (plus a little slack for a container that
//! rounds), so a lying duration can't make the server decode an hour.

use std::io::Cursor;

use super::{AudioFormat, MAX_AUDIO_S, SAMPLE_RATE, SttError};

/// Samples a file may decode to before it counts as too long: the cap and
/// a second of slack (Telegram rounds durations).
const MAX_SAMPLES: usize = (MAX_AUDIO_S as usize + 1) * SAMPLE_RATE as usize;

/// The longest Opus frame, 120 ms, at [`SAMPLE_RATE`].
const OPUS_MAX_FRAME: usize = SAMPLE_RATE as usize * 120 / 1000;

/// `audio` as mono [`SAMPLE_RATE`] Hz samples in -1..1.
pub fn decode(format: AudioFormat, audio: &[u8]) -> Result<Vec<f32>, SttError> {
    match format {
        AudioFormat::OggOpus => ogg_opus(audio),
        AudioFormat::Mp4 => mp4(audio),
    }
}

fn undecodable(what: impl std::fmt::Display) -> SttError {
    SttError::Undecodable(what.to_string())
}

/// Opus in Ogg (RFC 7845): the `OpusHead` packet, the `OpusTags` packet,
/// then audio packets of the first logical stream.
fn ogg_opus(audio: &[u8]) -> Result<Vec<f32>, SttError> {
    let mut reader = ogg::PacketReader::new(Cursor::new(audio));
    let head = reader
        .read_packet()
        .map_err(|_| undecodable("not Ogg"))?
        .ok_or_else(|| undecodable("an empty Ogg file"))?;
    if head.data.len() < 19 || &head.data[..8] != b"OpusHead" {
        return Err(undecodable("an Ogg file without Opus"));
    }
    let serial = head.stream_serial();
    // Samples at 48 kHz to drop from the start (the encoder's delay).
    let pre_skip = usize::from(u16::from_le_bytes([head.data[10], head.data[11]]));
    let mut skip = pre_skip * SAMPLE_RATE as usize / 48_000;
    let mut decoder = opus::Decoder::new(SAMPLE_RATE, opus::Channels::Mono)
        .map_err(|e| SttError::Failed(format!("opus decoder: {e}")))?;
    let mut samples = Vec::new();
    let mut frame = [0f32; OPUS_MAX_FRAME];
    let mut tags = false;
    loop {
        let packet = match reader.read_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            // A file cut short: what was heard so far is still worth it.
            Err(_) if !samples.is_empty() => break,
            Err(_) => return Err(undecodable("damaged Ogg")),
        };
        if packet.stream_serial() != serial {
            continue;
        }
        if !tags {
            // The second packet is OpusTags: metadata, not sound.
            tags = true;
            continue;
        }
        let n = decoder
            .decode_float(&packet.data, &mut frame, false)
            .map_err(|e| undecodable(format!("opus: {e}")))?;
        let decoded = &frame[..n];
        let start = skip.min(decoded.len());
        skip -= start;
        samples.extend_from_slice(&decoded[start..]);
        if samples.len() > MAX_SAMPLES {
            return Err(SttError::TooLong);
        }
    }
    Ok(samples)
}

/// MP4 with an AAC track, through Symphonia.
fn mp4(audio: &[u8]) -> Result<Vec<f32>, SttError> {
    use symphonia::core::{
        codecs::audio::AudioDecoderOptions,
        errors::Error,
        formats::{FormatOptions, TrackType, probe::Hint},
        io::MediaSourceStream,
        meta::MetadataOptions,
    };

    let source = MediaSourceStream::new(Box::new(Cursor::new(audio.to_vec())), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp4");
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            source,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| undecodable(format!("not MP4: {e}")))?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| undecodable("an MP4 without sound"))?;
    let track_id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or_else(|| undecodable("an MP4 without sound"))?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(|e| undecodable(format!("sound not AAC: {e}")))?;

    let mut mono = Vec::new();
    let mut rate = 0u32;
    let mut interleaved: Vec<f32> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(_) if !mono.is_empty() => break,
            Err(e) => return Err(undecodable(format!("damaged MP4: {e}"))),
        };
        if packet.track_id != track_id {
            continue;
        }
        let buffer = match decoder.decode(&packet) {
            Ok(buffer) => buffer,
            // One bad frame: skip it, as players do.
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return Err(undecodable(format!("aac: {e}"))),
        };
        let spec = buffer.spec();
        rate = spec.rate();
        let channels = spec.channels().count().max(1);
        interleaved.resize(buffer.samples_interleaved(), 0.0);
        buffer.copy_to_slice_interleaved(&mut interleaved);
        mono.extend(
            interleaved
                .chunks_exact(channels)
                .map(|frame| frame.iter().sum::<f32>() / channels as f32),
        );
        // Before resampling: as long in seconds as MAX_SAMPLES at our rate.
        if rate > 0 && mono.len() / rate as usize > MAX_AUDIO_S as usize + 1 {
            return Err(SttError::TooLong);
        }
    }
    if mono.is_empty() || rate == 0 {
        return Err(undecodable("an MP4 without sound"));
    }
    Ok(resample(&mono, rate, SAMPLE_RATE))
}

/// `input` at `from` Hz to `to` Hz: each output sample the mean of the
/// input samples it covers (a box filter, enough against aliasing for
/// speech), interpolated when upsampling.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let ratio = f64::from(from) / f64::from(to);
    let len = (input.len() as f64 / ratio).floor() as usize;
    (0..len)
        .map(|k| {
            let start = k as f64 * ratio;
            if ratio <= 1.0 {
                let i = start.floor() as usize;
                let next = input.get(i + 1).copied().unwrap_or(input[i]);
                let t = (start - i as f64) as f32;
                return input[i] + (next - input[i]) * t;
            }
            let (a, b) = (
                start.floor() as usize,
                ((start + ratio).ceil() as usize).min(input.len()),
            );
            let window = &input[a..b.max(a + 1)];
            window.iter().sum::<f32>() / window.len() as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two seconds of a 440 Hz tone, as Telegram's apps make a voice
    /// message (Opus in Ogg, 48 kHz mono) and a video message (MP4, AAC at
    /// 44.1 kHz, stereo here to check the mix down). Made with ffmpeg.
    const TONE_OGG: &[u8] = include_bytes!("../../tests/fixtures/tone-2s.ogg");
    const TONE_MP4: &[u8] = include_bytes!("../../tests/fixtures/tone-2s.mp4");

    fn seconds(samples: &[f32]) -> f64 {
        samples.len() as f64 / f64::from(SAMPLE_RATE)
    }

    fn loud(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    #[test]
    fn a_voice_message_decodes_to_16_khz_mono() {
        let samples = decode(AudioFormat::OggOpus, TONE_OGG).unwrap();
        assert!(
            (seconds(&samples) - 2.0).abs() < 0.1,
            "{}",
            seconds(&samples)
        );
        assert!(
            loud(&samples) > 0.05,
            "the tone (ffmpeg's, at 1/8) is heard"
        );
    }

    #[test]
    fn a_video_message_decodes_to_16_khz_mono() {
        let samples = decode(AudioFormat::Mp4, TONE_MP4).unwrap();
        assert!(
            (seconds(&samples) - 2.0).abs() < 0.15,
            "{}",
            seconds(&samples)
        );
        assert!(
            loud(&samples) > 0.05,
            "the tone (ffmpeg's, at 1/8) is heard"
        );
    }

    #[test]
    fn the_wrong_or_a_broken_file_is_undecodable() {
        for (format, bytes) in [
            (AudioFormat::OggOpus, TONE_MP4),
            (AudioFormat::Mp4, TONE_OGG),
            (AudioFormat::OggOpus, &b"not audio at all"[..]),
            (AudioFormat::Mp4, &b""[..]),
        ] {
            assert!(
                matches!(decode(format, bytes), Err(SttError::Undecodable(_))),
                "{format:?}"
            );
        }
    }

    #[test]
    fn a_voice_message_over_five_minutes_is_too_long() {
        // 310 s of silence: what its duration says is not what is trusted.
        let long = include_bytes!("../../tests/fixtures/silence-310s.ogg");
        assert_eq!(decode(AudioFormat::OggOpus, long), Err(SttError::TooLong));
    }

    #[test]
    fn a_cut_voice_message_keeps_what_was_heard() {
        let cut = &TONE_OGG[..TONE_OGG.len() * 2 / 3];
        let samples = decode(AudioFormat::OggOpus, cut).unwrap();
        assert!(seconds(&samples) > 0.5 && seconds(&samples) < 2.0);
    }

    #[test]
    fn resampling_keeps_the_length_in_seconds() {
        let second: Vec<f32> = (0..44_100).map(|i| (i as f32 * 0.01).sin()).collect();
        assert_eq!(resample(&second, 44_100, 16_000).len(), 16_000);
        assert_eq!(resample(&second[..8_000], 8_000, 16_000).len(), 16_000);
        assert_eq!(resample(&[0.5; 48], 48_000, 16_000), vec![0.5; 16]);
    }
}
