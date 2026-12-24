use crate::config::TypingProfile;
use crate::models::TypingTelemetry;
use serde::{Deserialize, Serialize};

/// Discrete human-like input actions emitted by the Rust cadence scheduler.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TypingStep {
    /// Move pointer smoothly along a cubic Bézier trajectory point (normalized 0..1).
    MovePointer { x: f64, y: f64, delay_ms: u64 },
    /// Type a single ASCII or non-CJK character.
    InsertChar { ch: String, delay_ms: u64 },
    /// Simulate Chinese/CJK IME composition (`compositionstart` -> `update` -> `end` + commit).
    ImeCommit {
        preedit: String,
        committed: String,
        delay_ms: u64,
    },
    /// Paste a URL or link snippet atomically via ClipboardEvent('paste') like a real user.
    PasteText { text: String, delay_ms: u64 },
    /// Press Backspace (used after realistic typo simulation).
    Backspace { delay_ms: u64 },
    /// Press Shift+Enter to insert newline without accidentally submitting Gemini chat.
    NewLineShiftEnter { delay_ms: u64 },
    /// Pause for thinking / sentence boundary / paragraph breath.
    Pause { reason: String, delay_ms: u64 },
    /// Final review pause before clicking Send.
    PreSubmitPause { delay_ms: u64 },
    /// Click Send button.
    Submit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypingPlan {
    pub target_text: String,
    pub steps: Vec<TypingStep>,
    pub telemetry: TypingTelemetry,
}

fn is_cjk(c: char) -> bool {
    matches!(
        c,
        '\u{3040}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{AC00}'..='\u{D7AF}'
    )
}

fn is_sentence_end(c: char) -> bool {
    matches!(c, '.' | '?' | '!' | '。' | '？' | '！')
}

fn is_clause_punct(c: char) -> bool {
    matches!(c, ',' | ';' | ':' | '，' | '；' | '：' | '、' | ')' | '）')
}

/// Adjacent QWERTY neighbor keys for plausible, reversible typos.
fn neighbor_key(c: char, rng: &mut fastrand::Rng) -> Option<char> {
    let lower = c.to_ascii_lowercase();
    let neighbors = match lower {
        'a' => "sqwz",
        'b' => "vghn",
        'c' => "xdfv",
        'd' => "serfcx",
        'e' => "wsdr",
        'f' => "drtgvc",
        'g' => "ftyhbv",
        'h' => "gyujnb",
        'i' => "ujko",
        'j' => "huikmn",
        'k' => "jiolm",
        'l' => "kop",
        'm' => "njk",
        'n' => "bhjm",
        'o' => "iklp",
        'p' => "ol",
        'q' => "wa",
        'r' => "edft",
        's' => "awedxz",
        't' => "rfgy",
        'u' => "yhji",
        'v' => "cfgb",
        'w' => "qase",
        'x' => "zsdc",
        'y' => "tghu",
        'z' => "asx",
        _ => return None,
    };
    let bytes = neighbors.as_bytes();
    let idx = rng.usize(0..bytes.len());
    let n = bytes[idx] as char;
    if c.is_ascii_uppercase() {
        Some(n.to_ascii_uppercase())
    } else {
        Some(n)
    }
}

fn rand_range_u64(rng: &mut fastrand::Rng, range: (u64, u64)) -> u64 {
    if range.1 <= range.0 {
        return range.0;
    }
    rng.u64(range.0..=range.1)
}

/// Approximate right-skewed human keystroke delay using sum of uniform samples (log-normal shape).
fn sample_char_delay_ms(rng: &mut fastrand::Rng, base_cpm: u32, jitter_ratio: f64) -> u64 {
    let base_ms = 60_000.0 / (base_cpm.max(60) as f64);
    let u = (rng.f64() + rng.f64() + rng.f64()) / 3.0; // bell in [0,1], mean 0.5
    let centered = (u - 0.5) * 2.0; // [-1, 1]
    // Slightly right-skewed burst vs hesitation
    let factor = if centered >= 0.0 {
        1.0 + centered * jitter_ratio * 1.45
    } else {
        (1.0 + centered * jitter_ratio * 0.72).max(0.32)
    };
    (base_ms * factor).round().clamp(28.0, 1400.0) as u64
}

/// Generate a normalized cubic Bézier pointer trajectory from a resting point
/// toward the input box area (for authentic pointer events + SVG plot).
pub fn generate_bezier_pointer_path(
    rng: &mut fastrand::Rng,
    start: (f64, f64),
    end: (f64, f64),
    steps: usize,
) -> Vec<(f64, f64)> {
    let steps = steps.max(4);
    let mid_x = (start.0 + end.0) * 0.5;
    let spread = 0.08 + rng.f64() * 0.14;
    let c1 = (
        (mid_x + (rng.f64() - 0.5) * spread * 2.0).clamp(0.02, 0.98),
        (start.1 + (end.1 - start.1) * 0.25 + (rng.f64() - 0.5) * spread).clamp(0.02, 0.98),
    );
    let c2 = (
        (mid_x + (rng.f64() - 0.5) * spread * 2.0).clamp(0.02, 0.98),
        (start.1 + (end.1 - start.1) * 0.78 + (rng.f64() - 0.5) * spread).clamp(0.02, 0.98),
    );

    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        // Ease-in-out timing parameter so cursor accelerates then settles near target.
        let linear_t = i as f64 / steps as f64;
        let t = linear_t * linear_t * (3.0 - 2.0 * linear_t);
        let u = 1.0 - t;
        let x = u * u * u * start.0
            + 3.0 * u * u * t * c1.0
            + 3.0 * u * t * t * c2.0
            + t * t * t * end.0;
        let y = u * u * u * start.1
            + 3.0 * u * u * t * c1.1
            + 3.0 * u * t * t * c2.1
            + t * t * t * end.1;
        pts.push((x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)));
    }
    pts
}

/// Build a full human-like typing schedule whose net character edits
/// ALWAYS reconstruct `text` verbatim (normalizing `\r\n` -> `\n`).
pub fn build_typing_plan(text: &str, profile: &TypingProfile, seed: u64) -> TypingPlan {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut rng = fastrand::Rng::with_seed(seed);
    let mut steps = Vec::new();
    let mut delay_samples = Vec::new();

    // Pointer glide toward prompt composer box near bottom center.
    let start = (0.18 + rng.f64() * 0.25, 0.22 + rng.f64() * 0.28);
    let end = (0.42 + rng.f64() * 0.16, 0.80 + rng.f64() * 0.08);
    let pointer_path = generate_bezier_pointer_path(&mut rng, start, end, profile.bezier_move_steps);
    let mut total_ms: u64 = 0;

    for (x, y) in &pointer_path {
        let d = rng.u64(14..=36);
        total_ms += d;
        steps.push(TypingStep::MovePointer {
            x: *x,
            y: *y,
            delay_ms: d,
        });
    }

    // Fast clipboard-paste path: glide pointer -> atomic ClipboardEvent('paste') -> brief review pause -> submit.
    if profile.preset == crate::config::TypingPreset::Paste {
        if !normalized.is_empty() {
            let paste_delay = rng.u64(180..=420);
            total_ms += paste_delay;
            delay_samples.push(paste_delay);
            steps.push(TypingStep::PasteText {
                text: normalized.clone(),
                delay_ms: paste_delay,
            });
        }
        let pre_submit = rand_range_u64(&mut rng, profile.pre_submit_pause_ms);
        total_ms += pre_submit;
        steps.push(TypingStep::PreSubmitPause {
            delay_ms: pre_submit,
        });
        steps.push(TypingStep::Submit);
        let key_events = usize::from(!normalized.is_empty());
        return TypingPlan {
            target_text: normalized.clone(),
            steps,
            telemetry: TypingTelemetry {
                total_chars: normalized.chars().count(),
                estimated_duration_ms: total_ms,
                actual_duration_ms: 0,
                key_events,
                ime_chunks: 0,
                pause_count: 1,
                typo_corrections: 0,
                delay_samples_ms: delay_samples,
                pointer_path,
            },
        };
    }

    let chars: Vec<char> = normalized.chars().collect();
    let mut i = 0usize;
    let mut ime_chunks = 0usize;
    let mut pause_count = 0usize;
    let mut typo_corrections = 0usize;
    let mut in_code_fence = false;

    while i < chars.len() {
        let ch = chars[i];

        // Track fenced code blocks at line start so inline backticks never flip fence state.
        if ch == '`'
            && (i == 0 || chars[i - 1] == '\n')
            && i + 2 < chars.len()
            && chars[i + 1] == '`'
            && chars[i + 2] == '`'
        {
            in_code_fence = !in_code_fence;
        }

        if ch == '\n' {
            let d = rand_range_u64(&mut rng, profile.newline_pause_ms);
            total_ms += d;
            pause_count += 1;
            delay_samples.push(d);
            steps.push(TypingStep::NewLineShiftEnter { delay_ms: d });
            i += 1;
            continue;
        }

        // Paste http(s) URLs atomically outside fenced code blocks (matches human copy-paste and avoids URL typos).
        if !in_code_fence && starts_with_url(&chars[i..]) {
            let mut end_idx = i;
            while end_idx < chars.len() && !is_url_terminator(chars[end_idx]) {
                end_idx += 1;
            }
            // Strip trailing punctuation characters that belong to surrounding prose rather than the URL.
            while end_idx > i && is_trailing_url_punct(chars[end_idx - 1]) {
                end_idx -= 1;
            }
            let url: String = chars[i..end_idx].iter().collect();
            if url.len() > "http://a".len() {
                let d = rng.u64(140..=360);
                total_ms += d;
                pause_count += 1;
                delay_samples.push(d);
                steps.push(TypingStep::PasteText {
                    text: url,
                    delay_ms: d,
                });
                i = end_idx;
                continue;
            }
        }

        // Group contiguous CJK characters into realistic Pinyin IME composition commits.
        if is_cjk(ch) {
            let min_c = profile.ime_chunk_chars.0.max(1);
            let max_c = profile.ime_chunk_chars.1.max(min_c);
            let target_len = rng.usize(min_c..=max_c);
            let mut end_idx = i;
            while end_idx < chars.len()
                && end_idx - i < target_len
                && is_cjk(chars[end_idx])
            {
                end_idx += 1;
            }
            let committed: String = chars[i..end_idx].iter().collect();
            let preedit = format!("{}'", committed.chars().take(1).collect::<String>());
            let d = rand_range_u64(&mut rng, profile.ime_compose_ms)
                + (end_idx - i) as u64 * rng.u64(35..=95);
            total_ms += d;
            ime_chunks += 1;
            delay_samples.push(d);
            steps.push(TypingStep::ImeCommit {
                preedit,
                committed,
                delay_ms: d,
            });
            i = end_idx;

            if rng.f64() < profile.thinking_pause_prob * 0.7 {
                let p = rand_range_u64(&mut rng, profile.thinking_pause_ms);
                total_ms += p;
                pause_count += 1;
                delay_samples.push(p);
                steps.push(TypingStep::Pause {
                    reason: "thinking".into(),
                    delay_ms: p,
                });
            }
            continue;
        }

        // Optional reversible typo for ASCII letters outside code blocks.
        if !in_code_fence && ch.is_ascii_alphabetic() && rng.f64() < profile.typo_prob {
            if let Some(wrong) = neighbor_key(ch, &mut rng) {
                let d_wrong = sample_char_delay_ms(&mut rng, profile.base_cpm, profile.jitter_ratio);
                let d_notice = rng.u64(160..=420);
                let d_bs = rng.u64(75..=170);
                total_ms += d_wrong + d_notice + d_bs;
                typo_corrections += 1;
                delay_samples.push(d_wrong);
                steps.push(TypingStep::InsertChar {
                    ch: wrong.to_string(),
                    delay_ms: d_wrong,
                });
                steps.push(TypingStep::Pause {
                    reason: "notice_typo".into(),
                    delay_ms: d_notice,
                });
                steps.push(TypingStep::Backspace { delay_ms: d_bs });
            }
        }

        let d = sample_char_delay_ms(&mut rng, profile.base_cpm, profile.jitter_ratio);
        total_ms += d;
        delay_samples.push(d);
        steps.push(TypingStep::InsertChar {
            ch: ch.to_string(),
            delay_ms: d,
        });

        if is_sentence_end(ch) {
            let p = rand_range_u64(&mut rng, profile.sentence_pause_ms);
            total_ms += p;
            pause_count += 1;
            steps.push(TypingStep::Pause {
                reason: "sentence_end".into(),
                delay_ms: p,
            });
        } else if is_clause_punct(ch) {
            let p = rand_range_u64(&mut rng, profile.punctuation_pause_ms);
            total_ms += p;
            pause_count += 1;
            steps.push(TypingStep::Pause {
                reason: "clause_pause".into(),
                delay_ms: p,
            });
        } else if ch == ' ' && rng.f64() < profile.thinking_pause_prob {
            let p = rand_range_u64(&mut rng, profile.thinking_pause_ms);
            total_ms += p;
            pause_count += 1;
            steps.push(TypingStep::Pause {
                reason: "thinking".into(),
                delay_ms: p,
            });
        }

        i += 1;
    }

    // Brief pause before submitting so the interaction looks like a quick glance check.
    let pre_submit = rand_range_u64(&mut rng, profile.pre_submit_pause_ms);
    total_ms += pre_submit;
    pause_count += 1;
    steps.push(TypingStep::PreSubmitPause {
        delay_ms: pre_submit,
    });
    steps.push(TypingStep::Submit);

    // Downsample delay waveform cleanly to <= 96 points for crisp SVG rendering.
    let compact_samples = downsample_u64(&delay_samples, 96);
    let key_events = steps
        .iter()
        .filter(|s| {
            matches!(
                s,
                TypingStep::InsertChar { .. }
                    | TypingStep::ImeCommit { .. }
                    | TypingStep::PasteText { .. }
                    | TypingStep::Backspace { .. }
                    | TypingStep::NewLineShiftEnter { .. }
            )
        })
        .count();

    TypingPlan {
        target_text: normalized.clone(),
        steps,
        telemetry: TypingTelemetry {
            total_chars: normalized.chars().count(),
            estimated_duration_ms: total_ms,
            actual_duration_ms: 0,
            key_events,
            ime_chunks,
            pause_count,
            typo_corrections,
            delay_samples_ms: compact_samples,
            pointer_path,
        },
    }
}

/// Replay a typing plan logically and reconstruct the final editor text.
/// Used by unit tests and pre-submit integrity checks.
pub fn reconstruct_text(steps: &[TypingStep]) -> String {
    let mut buf = String::new();
    for step in steps {
        match step {
            TypingStep::InsertChar { ch, .. } => buf.push_str(ch),
            TypingStep::ImeCommit { committed, .. } => buf.push_str(committed),
            TypingStep::PasteText { text, .. } => buf.push_str(text),
            TypingStep::Backspace { .. } => {
                buf.pop();
            }
            TypingStep::NewLineShiftEnter { .. } => buf.push('\n'),
            TypingStep::MovePointer { .. }
            | TypingStep::Pause { .. }
            | TypingStep::PreSubmitPause { .. }
            | TypingStep::Submit => {}
        }
    }
    buf
}

fn downsample_u64(src: &[u64], max_points: usize) -> Vec<u64> {
    if src.len() <= max_points || max_points == 0 {
        return src.to_vec();
    }
    let step = src.len() as f64 / max_points as f64;
    (0..max_points)
        .map(|i| {
            let start = (i as f64 * step).floor() as usize;
            let end = (((i + 1) as f64 * step).ceil() as usize).min(src.len());
            if end <= start {
                src[start.min(src.len() - 1)]
            } else {
                let sum: u64 = src[start..end].iter().sum();
                sum / (end - start) as u64
            }
        })
        .collect()
}

fn starts_with_url(slice: &[char]) -> bool {
    const HTTPS: [char; 8] = ['h', 't', 't', 'p', 's', ':', '/', '/'];
    const HTTP: [char; 7] = ['h', 't', 't', 'p', ':', '/', '/'];
    let match_prefix = |p: &[char]| {
        slice.len() >= p.len()
            && slice[..p.len()]
                .iter()
                .zip(p.iter())
                .all(|(a, b)| a.to_ascii_lowercase() == *b)
    };
    match_prefix(&HTTPS) || match_prefix(&HTTP)
}

fn is_url_terminator(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            ')' | ']' | '>' | '}' | '"' | '\'' | '`' | '。' | '，' | '；' | '：' | '！' | '？'
                | '）' | '】' | '」' | '』' | '、' | '》' | '”' | '’'
        )
}

fn is_trailing_url_punct(c: char) -> bool {
    matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | '*' | '_')
}
