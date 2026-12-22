use super::*;
#[test]
fn size_budget_accounts_for_audio_and_rejects_bad_intervals() {
    let edit = Edit {
        limit_mb: Some(10),
        audio: Soundtrack::Silent,
        portrait: None,
        at_frames: [false; 2],
    };
    let v = Share { start: 1., end: 31., edit };
    let a = Share { edit: Edit { audio: Soundtrack::Track(0), ..edit }, ..v };
    assert_eq!(v.bitrate().unwrap_or_default() - a.bitrate().unwrap_or_default(), 128);
    for bad in [
        Share { edit: Edit { limit_mb: Some(0), ..edit }, ..v },
        Share { edit: Edit { limit_mb: Some(501), ..edit }, ..v },
        Share { edit: Edit { audio: Soundtrack::Mix([0; 4]), ..edit }, ..v },
        Share { edit: Edit { portrait: Some(101), ..edit }, ..v },
        Share { end: 0., ..v },
        Share { start: f64::NAN, ..v },
        Share { end: 1e9, ..v },
    ] {
        assert!(bad.bitrate().is_err());
    }
}

#[test]
#[ignore = "requires FFmpeg and VOID_STEP_MEDIA VFR pattern with 2 tracks"]
fn export_one_track_or_muted() -> Result<(), StorageError> {
    let fixture =
        std::env::var_os("VOID_STEP_MEDIA").ok_or_else(|| StorageError::msg("VOID_STEP_MEDIA"))?;
    let dir = std::env::temp_dir().join(format!(
        "void-share-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_micros()
    ));
    fs::create_dir(&dir)?;
    let source = dir.join("Тест с пробелами.mp4");
    fs::copy(fixture, &source)?;
    let input = fs::read(&source)?;
    let edit = Edit {
        limit_mb: Some(1),
        audio: Soundtrack::Track(1),
        portrait: None,
        at_frames: [false; 2],
    };
    let v = Share { start: 0.43, end: 5.63, edit };
    for audio in [Soundtrack::Track(1), Soundtrack::Silent] {
        let out = Share { edit: Edit { audio, ..edit }, ..v }.save(&dir, &source)?;
        assert!(fs::metadata(&out)?.len() <= 1_000_000);
        assert!(
            (check(&out, Some(1 + usize::from(audio != Soundtrack::Silent)))? - 5.2).abs() < 0.12
        );
        assert_ne!(out, source);
        fs::remove_file(out)?;
    }
    for audio in [Soundtrack::Track(99), Soundtrack::Mix([0, 0, 100, 0])] {
        assert!(Share { edit: Edit { audio, ..edit }, ..v }.save(&dir, &source).is_err());
    }
    assert_eq!(fs::read_dir(&dir)?.count(), 1);
    assert_eq!(fs::read(&source)?, input);
    fs::remove_file(&source)?;
    fs::remove_dir(dir)?;
    Ok(())
}

#[test]
fn only_requested_inputs_are_connected_to_one_limited_output() {
    let filter = mix_filter([0, 100, 0, 37]);
    assert!(filter.contains("[0:a:1]"));
    assert!(filter.contains("[0:a:3]"));
    assert!(!filter.contains("[0:a:0]"));
    assert!(!filter.contains("[0:a:2]"));
    assert!(filter.contains("volume=37/100"));
    assert!(filter.contains("[a1][a3]amix=inputs=2"));
    assert!(filter.contains("latency=1"));
}

fn create_pattern(source: &Path) -> Result<(), StorageError> {
    run_command(
        tool("ffmpeg")?.args([
          "-v","error","-nostdin","-n",
          "-f","lavfi","-i",
          "color=red:s=320x180:r=30:d=2,drawbox=x=110:w=100:h=180:c=lime:t=fill,drawbox=x=220:w=100:h=180:c=blue:t=fill",
          "-f","lavfi","-i","sine=frequency=400:sample_rate=48000:duration=2",
          "-f","lavfi","-i","sine=frequency=1000:sample_rate=48000:duration=2",
          "-map","0:v","-map","1:a","-map","2:a","-c:v","libopenh264","-b:v","800k","-c:a","aac",
          "-metadata","title=private-sample","-metadata:s:a:0","handler_name=private-audio"
        ]).arg(source), Duration::from_secs(30)
    )?;
    Ok(())
}

fn check_tones(path: &Path, target: f64) -> Result<(), StorageError> {
    let raw = run_command(
        tool("ffmpeg")?.args(["-nostdin", "-v", "error", "-i"]).arg(path).args([
            "-ss", "0.2", "-t", "0.5", "-map", "0:a:0", "-vn", "-ac", "1", "-ar", "48000", "-f",
            "f32le", "-",
        ]),
        Duration::from_secs(15),
    )?;
    assert_eq!(raw.len(), 24_000 * 4);
    let strength = |hz: f64| {
        let mut sin = 0.;
        let mut cos = 0.;
        for (i, bytes) in (0_u32..).zip(raw.as_chunks::<4>().0) {
            let (s, c) = (f64::from(i) * std::f64::consts::TAU * hz / 48_000.).sin_cos();
            let x = f64::from(f32::from_le_bytes(*bytes));
            sin = x.mul_add(s, sin);
            cos = x.mul_add(c, cos);
        }
        sin.hypot(cos)
    };
    let a = strength(400.);
    let b = strength(1000.);
    assert!(a > 100.);
    assert!((b / a - target).abs() < 0.04, "tone ratio {a} {b}, expected {target}");
    Ok(())
}

fn check_position(path: &Path, channel: usize) -> Result<(), StorageError> {
    let rgb = run_command(
        tool("ffmpeg")?.args(["-v", "error", "-nostdin", "-xerror", "-i"]).arg(path).args([
            "-an",
            "-vf",
            "scale=1:1:flags=area",
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "rgb24",
            "-f",
            "rawvideo",
            "-",
        ]),
        Duration::from_secs(15),
    )?;
    assert_eq!(rgb.len(), 30 * 3, "selecting exactly thirty frames");
    for sample in rgb.as_chunks::<3>().0 {
        assert!(sample[channel] > 190, "Unexpected color {sample:?}");
    }
    let data = clean_metadata(path)?;
    assert_eq!(data["streams"][0]["width"], 1080);
    assert_eq!(data["streams"][0]["height"], 1920);
    Ok(())
}

fn clean_metadata(path: &Path) -> Result<serde_json::Value, StorageError> {
    let meta = run_command(
        tool("ffprobe")?
            .args([
                "-v",
                "error",
                "-show_entries",
                "format_tags:stream=width,height:stream_tags",
                "-of",
                "json",
            ])
            .arg(path),
        Duration::from_secs(5),
    )?;
    assert!(!String::from_utf8_lossy(&meta).contains("private-"));
    Ok(serde_json::from_slice(&meta)?)
}

#[test]
#[ignore = "requires the bundled FFmpeg with lavfi and libopenh264"]
fn portrait_and_mix_match_the_selected_region_frames_and_gains() -> Result<(), StorageError> {
    let dir = std::env::temp_dir().join(format!(
        "void-mix-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_micros()
    ));
    fs::create_dir(&dir)?;
    let src = dir.join("Микшер.mp4");
    create_pattern(&src)?;
    let original = fs::read(&src)?;
    for (channel, position, gain) in [(0, 0, 0), (1, 50, 25), (2, 100, 100)] {
        let opt = Share {
            start: 0.400_001,
            end: 1.400_001,
            edit: Edit {
                limit_mb: None,
                audio: Soundtrack::Mix([100, gain, 0, 0]),
                portrait: Some(position),
                at_frames: [false; 2],
            },
        };
        let out = opt.save(&dir, &src)?;
        check_position(&out, channel)?;
        check_tones(&out, f64::from(gain) / 100.)?;
        fs::remove_file(&out)?;
    }
    let single = Share {
        start: 0.4,
        end: 1.4,
        edit: Edit {
            limit_mb: None,
            audio: Soundtrack::Track(0),
            portrait: None,
            at_frames: [false; 2],
        },
    }
    .save(&dir, &src)?;
    let data = clean_metadata(&single)?;
    assert_eq!(data["streams"][0]["width"], 320);
    check_tones(&single, 0.)?;
    fs::remove_file(&single)?;
    assert_eq!(fs::read(&src)?, original);
    assert_eq!(fs::read_dir(&dir)?.count(), 1);
    fs::remove_file(&src)?;
    fs::remove_dir(&dir)?;
    Ok(())
}

fn presentation_times(file: &Path) -> Result<Vec<f64>, StorageError> {
    let raw = run_command(
        tool("ffprobe")?
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "packet=pts_time",
                "-of",
                "csv=p=0",
            ])
            .arg(file),
        Duration::from_secs(10),
    )?;
    let mut times = String::from_utf8_lossy(&raw)
        .lines()
        .map(str::parse::<f64>)
        .collect::<Result<Vec<_>, _>>()?;
    times.sort_unstable_by(f64::total_cmp);
    Ok(times)
}

#[test]
#[ignore = "requires FFmpeg and VOID_STEP_MEDIA pattern or a VFR clip with audio"]
fn exact_vfr_export_includes_the_paused_start_and_excludes_the_end() -> Result<(), StorageError> {
    let fixture =
        std::env::var_os("VOID_STEP_MEDIA").ok_or_else(|| StorageError::msg("VOID_STEP_MEDIA"))?;
    let dir = std::env::temp_dir().join(format!(
        "void-vfr-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_micros(),
    ));
    fs::create_dir(&dir)?;
    let src = dir.join("С метками времени.mp4");
    fs::copy(&fixture, &src)?;
    let times = presentation_times(&src)?;
    assert!(times.len() >= 221);
    for (lo, hi, between) in [(0, 30, false), (43, 129, false), (163, 220, false), (81, 156, true)]
    {
        let at = |i: usize| {
            if between { f64::midpoint(times[i], times[i + 1]) } else { times[i] + 0.000_001 }
        };
        let share = Share {
            start: at(lo),
            end: at(hi),
            edit: Edit {
                limit_mb: None,
                audio: Soundtrack::Track(0),
                portrait: None,
                at_frames: [between; 2],
            },
        };
        let out = share.save(&dir, &src)?;
        let actual = presentation_times(&out)?;
        assert_eq!(actual.len(), hi - lo, "source frames {lo}..{hi}");
        // 60 kHz ticks in the output and microsecond rounding in both probes.
        let error = times[lo..hi]
            .iter()
            .zip(&actual)
            .map(|(&a, &b)| (a - times[lo] - b).abs())
            .fold(0.0, f64::max);
        eprintln!("VFR {lo}..{hi} · {} frames · max PTS error {error:.6}s", actual.len());
        assert!(error < 0.000_03);
        fs::remove_file(out)?;
    }
    assert_eq!(fs::metadata(&src)?.len(), fs::metadata(fixture)?.len());
    fs::remove_file(src)?;
    fs::remove_dir(dir)?;
    Ok(())
}
