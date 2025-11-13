use anyhow::Result;
use clap::{Parser, ValueEnum};
use hound;
use std::f64::consts::PI;
use std::fs::File;
use std::io::{Write};

/// Simple, didactic theremin model:
/// Right hand -> pitch via C_ant(d) = k/(d + d0) -> f_var(d) -> f_audio = |f_var - f_ref|
/// Left hand  -> amplitude envelope A(t)
#[derive(Parser, Debug)]
#[command(version, about)]
struct Args {
    /// Output WAV path
    #[arg(long, default_value = "out.wav")]
    out_wav: String,

    /// Output CSV path (t, d_right, d_left, C_ant, f_var, f_audio, amp)
    #[arg(long, default_value = "trace.csv")]
    out_csv: String,

    /// Sample rate (Hz)
    #[arg(long, default_value_t = 48_000)]
    sample_rate: u32,

    /// Duration in seconds (ignored in --mode notes; computed from notes * note_ms)
    #[arg(long, default_value_t = 10.0)]
    seconds: f64,

    /// Mode: gliss (continuous sweep) or notes (discrete target pitches)
    #[arg(long, value_enum, default_value_t = Mode::Gliss)]
    mode: Mode,

    /// Comma-separated note names for --mode notes (e.g., A4,B4,C5)
    #[arg(long, default_value = "A4,B4,C5")]
    notes: String,

    /// Milliseconds per note for --mode notes
    #[arg(long, default_value_t = 500)]
    note_ms: u32,

    /// Reference oscillator frequency (Hz), e.g., ~500 kHz
    #[arg(long, default_value_t = 500_000.0)]
    f_ref: f64,

    /// Inductance L (H) of variable oscillator tank
    #[arg(long, default_value_t = 100e-6)]
    L: f64,

    /// Static tank capacitance excluding hand (F)
    #[arg(long, default_value_t = 10e-12)]
    C0: f64,

    /// Capacitance scale k in C_ant(d) = k/(d + d0) (F·m)
    #[arg(long, default_value_t = 3e-12)]
    k: f64,

    /// Distance offset d0 in meters (FUDGE to fit reality)
    #[arg(long, default_value_t = 0.03)]
    d0: f64,

    /// Right-hand min distance (m)
    #[arg(long, default_value_t = 0.10)]
    dmin: f64,

    /// Right-hand max distance (m)
    #[arg(long, default_value_t = 0.60)]
    dmax: f64,

    /// Left-hand min/max for volume (m)
    #[arg(long, default_value_t = 0.05)]
    vmin: f64,
    #[arg(long, default_value_t = 0.40)]
    vmax: f64,

    /// Output amplitude (0..1)
    #[arg(long, default_value_t = 0.9)]
    gain: f64,
}

#[derive(Copy, Clone, Eq, PartialEq, ValueEnum, Debug)]
enum Mode { Gliss, Notes }

fn main() -> Result<()> {
    let args = Args::parse();
    run(args)
}

fn run(a: Args) -> Result<()> {
    let fs = a.sample_rate as f64;

    // Build time base
    let total_samples: usize = match a.mode {
        Mode::Gliss => (a.seconds * fs).round() as usize,
        Mode::Notes => {
            let n = parse_notes(&a.notes).len().max(1);
            ((a.note_ms as f64 / 1000.0) * fs * n as f64).round() as usize
        }
    };

    // Prepare audio writer
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: a.sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut wav = hound::WavWriter::create(&a.out_wav, spec)?;

    let mut csv = File::create(&a.out_csv)?;
    writeln!(csv, "t_s,d_right_m,d_left_m,Cant_F,fvar_Hz,faudio_Hz,amp")?;

    // Trajectories
    let (right_d, left_d, amp_envelope, faudio_target) = match a.mode {
        Mode::Gliss => gliss_trajectories(&a, total_samples, fs),
        Mode::Notes => notes_trajectories(&a, total_samples, fs),
    };

    // Audio render: phase accumulation at variable frequency
    let mut phase = 0.0f64;
    for n in 0..total_samples {
        let t = n as f64 / fs;

        // Right hand -> C_ant -> f_var
        let d = right_d[n];
        let c_ant = a.k / (d + a.d0);
        let c_total = a.C0 + c_ant;
        let f_var = 1.0 / (2.0 * PI * (a.L * c_total).sqrt());

        // Beat to audio; optional target glide from notes mode
        let mut f_audio = (f_var - a.f_ref).abs();
        if let Some(f_tgt) = faudio_target.as_ref() {
            // Gentle 1st-order lag towards target to avoid zipper
            f_audio = 0.85 * f_audio + 0.15 * f_tgt[n].abs();
        }

        // Left hand -> amplitude
        let amp = amp_envelope[n];

        phase += 2.0 * PI * f_audio / fs;
        // keep phase in [-pi, pi] to avoid drift
        if phase > PI { phase -= 2.0 * PI; }

        let sample = (a.gain * amp * phase.sin()) as f64;
        let i16samp = (sample * i16::MAX as f64) as i16;
        wav.write_sample(i16samp)?;

        writeln!(csv, "{:.9},{:.6},{:.6},{:.12},{:.3},{:.3},{:.3}",
                 t, d, left_d[n], c_ant, f_var, f_audio, amp)?;
    }

    wav.finalize()?;
    eprintln!("Wrote {} and {}", &a.out_wav, &a.out_csv);
    Ok(())
}

/// Right-hand gliss from dmin->dmax->dmin; left hand slow tremolo gate.
fn gliss_trajectories(a: &Args, n: usize, fs: f64)
-> (Vec<f64>, Vec<f64>, Vec<f64>, Option<Vec<f64>>) {
    let mut d_r = vec![0.0; n];
    let mut d_l = vec![0.0; n];
    let mut amp = vec![0.0; n];

    // one full triangle over the clip
    for i in 0..n {
        let x = i as f64 / (n - 1) as f64;
        let tri = if x < 0.5 { x/0.5 } else { (1.0 - x)/0.5 }; // 0..1..0
        d_r[i] = a.dmax * (1.0 - tri) + a.dmin * tri;
    }

    // left-hand periodic gate (slow sine mapped to [vmin, vmax])
    for i in 0..n {
        let t = i as f64 / fs;
        d_l[i] = (a.vmin + a.vmax)/2.0 + (a.vmax - a.vmin)/2.0 * (0.5 * t).sin();
        // amplitude: closer to antenna -> quieter (invert; tweak to taste)
        amp[i] = map_volume(d_l[i], a.vmin, a.vmax);
    }

    (d_r, d_l, amp, None)
}

/// Notes mode: map target audio notes to right-hand distances by inverting LC model.
/// We assume f_var(d) ≈ f_ref + f_audio_target (positive branch).
fn notes_trajectories(a: &Args, n: usize, fs: f64)
-> (Vec<f64>, Vec<f64>, Vec<f64>, Option<Vec<f64>>) {
    let notes = parse_notes(&a.notes);
    let note_len = ((a.note_ms as f64 / 1000.0) * fs).round() as usize;
    let mut faudio = vec![0.0; n];
    let mut d_r = vec![a.dmax; n];
    let mut d_l = vec![a.vmax; n]; // start loud-open
    let mut amp = vec![0.0; n];

    for (j, f_note) in notes.iter().enumerate() {
        let start = j * note_len;
        let end = ((j+1)*note_len).min(n);
        for i in start..end {
            // simple glide at note boundaries
            let local = (i - start) as f64 / (note_len.max(1) as f64);
            let f_target = *f_note; // Hz
            faudio[i] = smoothstep_glide(f_target, local);

            // Invert LC for distance:
            // C_total = 1/( (2π f_var)^2 L ), f_var = f_ref + f_audio
            let f_var = a.f_ref + faudio[i];
            let c_total = 1.0 / ( (2.0*PI*f_var).powi(2) * a.L );
            let c_ant = (c_total - a.C0).max(1e-15); // avoid negatives
            let d = (a.k / c_ant) - a.d0;
            d_r[i] = d.clamp(a.dmin, a.dmax);

            // simple ADSR-ish amp using left hand fixed open
            amp[i] = 0.9 * amp.get(i.wrapping_sub(1)).copied().unwrap_or(0.0) + 0.1 * map_volume(a.vmax, a.vmin, a.vmax);
            d_l[i] = a.vmax;
        }
    }
    (d_r, d_l, amp, Some(faudio))
}

// Volume mapping: closer -> quieter (map distance to [0,1])
fn map_volume(d: f64, vmin: f64, vmax: f64) -> f64 {
    let x = ((d - vmin) / (vmax - vmin)).clamp(0.0, 1.0);
    // ease curve so “fully open” is forgiving
    x.sqrt()
}

// Tiny easing to reduce clicks at note boundaries
fn smoothstep_glide(target: f64, u: f64) -> f64 {
    let s = u*u*(3.0 - 2.0*u);
    // 10ms of micro-glide at start and end baked into u already by short note_len
    target * s
}

// Parse a small set of note names (C,C#,D,... with octave), default A4=440 reference
fn parse_notes(csv_names: &str) -> Vec<f64> {
    csv_names
        .split(',')
        .filter_map(|name| note_hz(name.trim()))
        .collect()
}

// Very small parser (12-TET)
fn note_hz(name: &str) -> Option<f64> {
    let map = [
        ("C",0),("C#",1),("Db",1),("D",2),("D#",3),("Eb",3),("E",4),("F",5),
        ("F#",6),("Gb",6),("G",7),("G#",8),("Ab",8),("A",9),("A#",10),("Bb",10),("B",11)
    ];
    // split letters and octave
    let (letters, octave_str) = name.trim().split_at(name.len().saturating_sub(1));
    // Handle two-digit octave (e.g., C10)
    let (note_part, oct_part) = if let Some(pos) = letters.find(|c: char| c.is_ascii_digit()) {
        letters.split_at(pos)
    } else {
        (letters, octave_str)
    };
    let octave: i32 = oct_part.parse().ok()?;
    let semitone = map.iter().find(|(n,_)| *n==note_part)?.1;
    let midi = (octave + 1)*12 + semitone; // MIDI C-1 = 0
    let a4 = 69;
    let freq = 440.0 * 2f64.powf((midi as f64 - a4 as f64)/12.0);
    Some(freq)
}
