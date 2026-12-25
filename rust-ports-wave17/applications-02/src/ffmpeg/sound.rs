//! Loudness, peaks and silence of a sound file.
use super::tools::{self, words, Log, Sound, Tools};
use serde_json::Value;
use std::{ffi::OsString, path::{Path, PathBuf}};
use tempfile::TempPath;

/// Differences below this cannot be heard and are not worth a new file.
const NOTHING: f64 = 0.05;

/// A measurement after EBU R128: LUFS, LU, dBFS, dBTP. Silence is minus infinity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Loudness {
    pub integrated: f64,
    pub range: f64,
    pub sample_peak: f64,
    pub true_peak: f64,
}

pub fn db(value: f64, unit: &str) -> String {
    if value == f64::NEG_INFINITY {
        format!("-inf {unit}")
    } else if value.is_finite() {
        format!("{value:.1} {unit}")
    } else {
        "unknown".into()
    }
}

impl Loudness {
    pub fn facts(&self) -> Vec<(String, String)> {
        [("Integrated", self.integrated, "LUFS"), ("Loudness Range", self.range, "LU"), ("True Peak", self.true_peak, "dBTP"), ("Sample Peak", self.sample_peak, "dBFS")]
            .map(|(name, value, unit)| (name.to_owned(), db(value, unit)))
            .to_vec()
    }
}

/// The summary that the `ebur128` filter writes at the end.
fn summary(log: &str) -> Option<Loudness> {
    let (_, text) = log.rsplit_once("Summary:")?;
    let mut found = Loudness { integrated: f64::NAN, range: f64::NAN, sample_peak: f64::NAN, true_peak: f64::NAN };
    let mut truth = false;
    for line in text.lines().map(str::trim) {
        let value = |line: &str| line.split_whitespace().next().and_then(|n| n.parse::<f64>().ok()).unwrap_or(f64::NAN);
        match line.split_once(':') {
            Some(("Sample peak", _)) => truth = false,
            Some(("True peak", _)) => truth = true,
            Some(("I", rest)) => found.integrated = value(rest),
            Some(("LRA", rest)) => found.range = value(rest),
            Some(("Peak", rest)) if truth => found.true_peak = value(rest),
            Some(("Peak", rest)) => found.sample_peak = value(rest),
            _ => {}
        }
    }
    (!found.integrated.is_nan()).then_some(found)
}

fn listen(filter: &str) -> Vec<OsString> {
    words(&["-map", "0:a:0", "-af", filter, "-f", "null", "-"])
}

pub async fn measure(tools: &Tools, file: &Path, sound: &Sound, progress: impl Fn(f64)) -> Result<Loudness, String> {
    let log = tools::run(tools, file, listen("ebur128=peak=sample+true:framelog=verbose"), sound.duration, progress).await?;
    summary(&log.tail).ok_or_else(|| "FFmpeg gave no loudness for this file".into())
}

/// Options that keep codec, bit rate, sample rate and bit depth of the original.
fn encoder(sound: &Sound) -> Vec<String> {
    let mut list = vec![];
    let mut add = |name: &str, value: String| list.extend([name.to_owned(), value]);
    let lossy = match sound.codec.as_str() {
        "mp3" => "libmp3lame",
        "aac" => "aac",
        "vorbis" => "libvorbis",
        "opus" => "libopus",
        _ => "",
    };
    if !lossy.is_empty() {
        add("-c:a", lossy.into());
        if sound.bit_rate > 0 {
            add("-b:a", sound.bit_rate.to_string());
        }
    } else if !sound.codec.is_empty() {
        add("-c:a", sound.codec.clone());
        if !sound.codec.starts_with("pcm_") && !sound.format.is_empty() {
            add("-sample_fmt", sound.format.clone());
            if sound.bits > 0 {
                add("-bits_per_raw_sample", sound.bits.to_string());
            }
        }
    }
    if sound.rate > 0 {
        add("-ar", sound.rate.to_string());
    }
    list
}

/// Whether rounding to few bits needs noise to stay inaudible.
fn coarse(sound: &Sound) -> bool {
    ["pcm_s16", "pcm_u16", "pcm_s8", "pcm_u8"].iter().any(|c| sound.codec.starts_with(c)) || ["s16", "u8"].iter().any(|f| sound.format.starts_with(f))
}

async fn write(tools: &Tools, file: &Path, sound: &Sound, filter: &str, length: f64, progress: impl Fn(f64)) -> Result<TempPath, String> {
    let filter = if coarse(sound) { format!("{filter},aresample=dither_method=triangular_hp") } else { filter.to_owned() };
    let mut options = words(&["-map", "0:a:0"]);
    let extension = file.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    // Ogg files keep their cover as text among the other notes, not as a stream.
    if !matches!(extension.as_str(), "ogg" | "oga" | "opus") {
        options.extend(words(&["-map", "0:v?", "-c:v", "copy"]));
    }
    options.extend(words(&["-map_metadata", "0", "-af", &filter]));
    options.extend(encoder(sound).into_iter().map(OsString::from));
    tools::draft(tools, file, options, None, length, progress).await
}

/// Differences between the wish and the new file above this are worth a word. Formats such as AAC
/// change peaks while encoding, and a limiter cannot reach every target.
const OFF: f64 = 0.3;

fn loudness_result(new: &Loudness, target: f64, ceiling: f64) -> String {
    let mut text = format!("now {}, true peak {}", db(new.integrated, "LUFS"), db(new.true_peak, "dBTP"));
    if (new.integrated - target).abs() > OFF {
        text.push_str(&format!(". The target of {} was not reached", db(target, "LUFS")));
    }
    if new.true_peak > ceiling + OFF {
        text.push_str(&format!(". The peaks are above the ceiling of {}", db(ceiling, "dBTP")));
    }
    text
}

fn peak_result(peak: f64, target: f64, unit: &str) -> String {
    let missed = if (peak - target).abs() > OFF { format!(" instead of {}, because encoding changed it", db(target, unit)) } else { String::new() };
    format!("peak now at {}{missed}", db(peak, unit))
}

/// "-14" or "-14.5", for file names.
fn short(value: f64) -> String {
    let rounded = (value * 10.0).round() / 10.0;
    format!("{}", if rounded == 0.0 { 0.0 } else { rounded })
}

#[derive(Debug, PartialEq)]
enum Plan {
    Gain(f64),
    Limit,
}

/// How to reach `target` with peaks below `ceiling`, or why not.
fn plan(measured: &Loudness, target: f64, ceiling: f64, limiter: bool) -> Result<Plan, String> {
    // The measurement reports -70 LUFS for silence.
    if !measured.integrated.is_finite() || measured.integrated <= -69.9 {
        return Err("The file is silent, so there is no loudness to change.".into());
    }
    if measured.true_peak.is_nan() {
        return Err("The peaks of this file could not be measured.".into());
    }
    let gain = target - measured.integrated;
    let peak = measured.true_peak + gain;
    let (level, same) = (db(measured.integrated, "LUFS"), gain.abs() < NOTHING);
    if peak <= ceiling + NOTHING {
        return if same { Err(format!("The file already has {level} and its peaks fit. No file was written.")) } else { Ok(Plan::Gain(gain)) };
    }
    if !limiter {
        return Err(format!("With {gain:+.1} dB the true peak would be {}, above the ceiling of {}. Lower the target, or choose the limiter.", db(peak, "dBTP"), db(ceiling, "dBTP")));
    }
    if target > -5.0 || ceiling < -9.0 {
        return Err("The limiter works for targets from -70 to -5 LUFS and ceilings from -9 to 0 dBTP.".into());
    }
    Ok(Plan::Limit)
}

/// The settings for the second pass of `loudnorm`, from the JSON its first pass writes.
fn second_pass(log: &str) -> Option<String> {
    let start = log.rfind('{')?;
    let stats: Value = serde_json::from_str(log.get(start..=log.rfind('}')?)?).ok()?;
    let mut out = String::new();
    for (option, name) in [("measured_I", "input_i"), ("measured_TP", "input_tp"), ("measured_LRA", "input_lra"), ("measured_thresh", "input_thresh"), ("offset", "target_offset")] {
        let value = stats[name].as_str()?.trim().parse::<f64>().ok().filter(|n| n.is_finite())?;
        out.push_str(&format!(":{option}={value}"));
    }
    Some(out)
}

pub async fn normalize_loudness(tools: &Tools, file: &Path, sound: &Sound, target: f64, ceiling: f64, limiter: bool, progress: impl Fn(f64)) -> Result<(PathBuf, String), String> {
    let measured = measure(tools, file, sound, |f| progress(f / 4.0)).await?;
    let suffix = format!("{}LUFS", short(target));
    match plan(&measured, target, ceiling, limiter)? {
        Plan::Gain(gain) => {
            let draft = write(tools, file, sound, &format!("volume={gain:.3}dB"), sound.duration, |f| progress((1.0 + f) / 3.0)).await?;
            let new = measure(tools, &draft, sound, |f| progress((2.0 + f) / 3.0)).await?;
            Ok((tools::keep(draft, file, &suffix, None).await?, format!("{gain:+.1} dB, {}", loudness_result(&new, target, ceiling))))
        }
        Plan::Limit => {
            let base = format!("loudnorm=I={target}:TP={ceiling}:LRA=50");
            let first = tools::run(tools, file, listen(&format!("{base}:print_format=json")), sound.duration, |f| progress((1.0 + f) / 4.0)).await?;
            let rest = second_pass(&first.tail).ok_or("FFmpeg could not measure this file for the limiter")?;
            let draft = write(tools, file, sound, &format!("{base}{rest}:linear=true"), sound.duration, |f| progress((2.0 + f) / 4.0)).await?;
            let new = measure(tools, &draft, sound, |f| progress((3.0 + f) / 4.0)).await?;
            Ok((tools::keep(draft, file, &suffix, None).await?, format!("Limited, {}", loudness_result(&new, target, ceiling))))
        }
    }
}

pub async fn normalize_peak(tools: &Tools, file: &Path, sound: &Sound, target: f64, by_true_peak: bool, progress: impl Fn(f64)) -> Result<(PathBuf, String), String> {
    let level = |found: &Loudness| if by_true_peak { found.true_peak } else { found.sample_peak };
    let unit = if by_true_peak { "dBTP" } else { "dBFS" };
    let peak = level(&measure(tools, file, sound, |f| progress(f / 3.0)).await?);
    if !peak.is_finite() {
        return Err("The file is silent, so there is no peak to change.".into());
    }
    let gain = target - peak;
    if gain.abs() < NOTHING {
        return Err(format!("The peak is already at {}. No file was written.", db(peak, unit)));
    }
    let draft = write(tools, file, sound, &format!("volume={gain:.3}dB"), sound.duration, |f| progress((1.0 + f) / 3.0)).await?;
    let new = level(&measure(tools, &draft, sound, |f| progress((2.0 + f) / 3.0)).await?);
    let path = tools::keep(draft, file, &format!("peak{}dB", short(target)), None).await?;
    Ok((path, format!("{gain:+.1} dB, {}", peak_result(new, target, unit))))
}

/// The first and the last silent part: start, and end if it ends before the file does.
fn silences(log: &Log) -> [Option<(f64, Option<f64>)>; 2] {
    let read = |line: &str, name: &str| line.split_once(name)?.1.split_whitespace().next()?.parse::<f64>().ok();
    let parts = |text: &str| {
        let mut list: Vec<(f64, Option<f64>)> = vec![];
        for line in text.lines() {
            if let Some(start) = read(line, "silence_start:") {
                list.push((start.max(0.0), None));
            }
            if let (Some(end), Some(last)) = (read(line, "silence_end:"), list.last_mut()) {
                last.1 = Some(end);
            }
        }
        list
    };
    [parts(&log.head).first().copied(), parts(&log.tail).last().copied()]
}

/// What to keep, in seconds. `sides`: at the start, at the end.
fn cut(first: Option<(f64, Option<f64>)>, last: Option<(f64, Option<f64>)>, length: f64, sides: (bool, bool), keep: f64) -> Result<(f64, f64), String> {
    const CLOSE: f64 = 0.01;
    let ends = |end: Option<f64>| end.is_none_or(|end| end >= length - CLOSE);
    if first.is_some_and(|(start, end)| start <= CLOSE && ends(end)) {
        return Err("The whole file is quieter than this threshold.".into());
    }
    let start = first.filter(|(start, _)| sides.0 && *start <= CLOSE).and_then(|(_, end)| end).map_or(0.0, |end| (end - keep).max(0.0));
    let end = last.filter(|(_, end)| sides.1 && ends(*end)).map_or(length, |(start, _)| (start + keep).min(length));
    if start < 0.001 && length - end < 0.001 {
        return Err("There is no silence to cut there.".into());
    }
    Ok((start, end))
}

pub async fn trim(tools: &Tools, file: &Path, sound: &Sound, threshold: f64, sides: (bool, bool), keep: f64, progress: impl Fn(f64)) -> Result<(PathBuf, String), String> {
    if sound.duration <= 0.0 {
        return Err("The length of this file is unknown, so its silence cannot be cut.".into());
    }
    let log = tools::run(tools, file, listen(&format!("silencedetect=noise={threshold}dB:d=0.005")), sound.duration, |f| progress(f / 2.0)).await?;
    let [first, last] = silences(&log);
    let (start, end) = cut(first, last, sound.duration, sides, keep)?;
    let mut filter = format!("atrim=start={start:.6}");
    if sound.duration - end >= 0.001 {
        filter.push_str(&format!(":end={end:.6}"));
    }
    filter.push_str(",asetpts=PTS-STARTPTS");
    let draft = write(tools, file, sound, &filter, end - start, |f| progress((1.0 + f) / 2.0)).await?;
    let path = tools::keep(draft, file, "trimmed", None).await?;
    Ok((path, format!("Cut {start:.2} s at the start and {:.2} s at the end", sound.duration - end)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "[Parsed_ebur128_0 @ 0x1] Summary:\n\n  Integrated loudness:\n    I:         -23.1 LUFS\n    Threshold: -33.3 LUFS\n\n  Loudness range:\n    LRA:         4.2 LU\n    Threshold: -43.3 LUFS\n    LRA low:   -25.0 LUFS\n\n  Sample peak:\n    Peak:       -6.0 dBFS\n\n  True peak:\n    Peak:       -5.5 dBFS\n";

    #[test]
    fn the_summary_is_read() {
        let found = summary(LOG).unwrap();
        assert_eq!(found, Loudness { integrated: -23.1, range: 4.2, sample_peak: -6.0, true_peak: -5.5 });
        assert_eq!(found.facts()[2], ("True Peak".into(), "-5.5 dBTP".into()));
        let silent = summary("Summary:\n I: -70.0 LUFS\n Sample peak:\n Peak: -inf dBFS\n").unwrap();
        assert_eq!((db(silent.sample_peak, "dBFS"), db(silent.true_peak, "dBTP")), ("-inf dBFS".into(), "unknown".into()));
        assert!(summary("nothing").is_none() && summary("Summary: привет").is_none());
    }

    #[test]
    fn a_plan_keeps_peaks_below_the_ceiling() {
        let measured = summary(LOG).unwrap();
        assert!(matches!(plan(&measured, -20.0, -1.0, false), Ok(Plan::Gain(g)) if (g - 3.1).abs() < 1e-9));
        assert!(plan(&measured, -14.0, -1.0, false).unwrap_err().contains("+9.1 dB"));
        assert_eq!(plan(&measured, -14.0, -1.0, true), Ok(Plan::Limit));
        assert!(plan(&measured, -4.0, -1.0, true).unwrap_err().contains("limiter works"));
        assert!(plan(&measured, -23.1, -1.0, true).unwrap_err().contains("already"));
        assert!(plan(&Loudness { integrated: -70.0, ..measured }, -14.0, -1.0, true).unwrap_err().contains("silent"));
        assert_eq!([-14.0, -14.55, -0.04, 0.0].map(short), ["-14", "-14.6", "0", "0"]);
    }

    #[test]
    fn a_missed_target_is_said() {
        let new = |integrated, true_peak| Loudness { integrated, range: 1.0, sample_peak: true_peak, true_peak };
        assert_eq!(loudness_result(&new(-14.1, -1.2), -14.0, -1.0), "now -14.1 LUFS, true peak -1.2 dBTP");
        let missed = loudness_result(&new(-17.0, 0.5), -14.0, -1.0);
        assert!(missed.contains("target of -14.0 LUFS was not reached") && missed.contains("above the ceiling of -1.0 dBTP"), "{missed}");
        assert_eq!(peak_result(-1.1, -1.0, "dBFS"), "peak now at -1.1 dBFS");
        assert_eq!(peak_result(-0.1, -3.0, "dBFS"), "peak now at -0.1 dBFS instead of -3.0 dBFS, because encoding changed it");
    }

    #[test]
    fn the_second_pass_uses_only_numbers() {
        let log = "x\n{\n\"input_i\" : \"-23.00\",\n\"input_tp\" : \"-5.5\",\n\"input_lra\" : \"4\",\n\"input_thresh\" : \"-33\",\n\"target_offset\" : \"0.1\"\n}\n";
        assert_eq!(second_pass(log).unwrap(), ":measured_I=-23:measured_TP=-5.5:measured_LRA=4:measured_thresh=-33:offset=0.1");
        assert_eq!(second_pass(&log.replace("-23.00", "-inf")), None);
        assert!(second_pass("}{").is_none() && second_pass("").is_none());
    }

    #[test]
    fn silence_is_cut_only_at_the_chosen_ends() {
        let text = "[s] silence_start: -0.01\n[s] silence_end: 1.5 | silence_duration: 1.5\n[s] silence_start: 4\n[s] silence_end: 5 | x\n[s] silence_start: 9\n";
        let log = Log { head: text.into(), tail: text.into() };
        let [first, last] = silences(&log);
        assert_eq!((first, last), (Some((0.0, Some(1.5))), Some((9.0, None))));
        assert_eq!(cut(first, last, 10.0, (true, true), 0.5), Ok((1.0, 9.5)));
        assert_eq!(cut(first, last, 10.0, (true, false), 0.0), Ok((1.5, 10.0)));
        assert_eq!(cut(first, last, 10.0, (false, true), 0.0), Ok((0.0, 9.0)));
        assert!(cut(Some((4.0, Some(5.0))), Some((4.0, Some(5.0))), 10.0, (true, true), 0.0).unwrap_err().contains("no silence"));
        assert!(cut(Some((0.0, None)), Some((0.0, None)), 10.0, (true, true), 0.0).unwrap_err().contains("whole"));
        assert_eq!(silences(&Log::default()), [None, None]);
    }

    #[test]
    fn a_new_file_is_like_the_old_one() {
        let sound = |codec: &str, format: &str| Sound { codec: codec.into(), format: format.into(), rate: 44100, bit_rate: 192_000, bits: 24, duration: 1.0 };
        assert_eq!(encoder(&sound("mp3", "fltp")).join(" "), "-c:a libmp3lame -b:a 192000 -ar 44100");
        assert_eq!(encoder(&sound("pcm_s24le", "s32")).join(" "), "-c:a pcm_s24le -ar 44100");
        assert_eq!(encoder(&sound("flac", "s32")).join(" "), "-c:a flac -sample_fmt s32 -bits_per_raw_sample 24 -ar 44100");
        assert!(coarse(&sound("pcm_s16le", "s16")) && coarse(&sound("flac", "s16")) && !coarse(&sound("mp3", "fltp")));
    }
}
