use crate::config::{DriveConfig, HumanizeMode};
use crate::models::DriveOutputMode;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HumanizedPrompt {
    pub original: String,
    pub output: String,
    pub mode: HumanizeMode,
    pub drive_injected: bool,
    pub drive_artifact_tag: Option<String>,
    pub changes_applied: Vec<String>,
}

/// Protect fenced code blocks, inline code spans, and URLs with placeholders
/// so humanization never corrupts technical payloads.
fn protect_segments(input: &str) -> (String, Vec<String>) {
    static RE_FENCED: OnceLock<Regex> = OnceLock::new();
    static RE_INLINE: OnceLock<Regex> = OnceLock::new();
    static RE_URL: OnceLock<Regex> = OnceLock::new();

    let re_fenced = RE_FENCED.get_or_init(|| Regex::new(r"(?s)```.*?```").unwrap());
    let re_inline = RE_INLINE.get_or_init(|| Regex::new(r"`[^`\n]+`").unwrap());
    let re_url =
        RE_URL.get_or_init(|| Regex::new(r"https?://[^\s\)\]>]+?[^\s\)\]>.,;。，；！？]").unwrap());

    let mut saved = Vec::new();
    let replace_with = |re: &Regex, src: &str, out_saved: &mut Vec<String>| -> String {
        re.replace_all(src, |caps: &regex::Captures| {
            let idx = out_saved.len();
            out_saved.push(caps[0].to_string());
            format!("\u{0000}SEG{idx}\u{0000}")
        })
        .into_owned()
    };

    let s1 = replace_with(re_fenced, input, &mut saved);
    let s2 = replace_with(re_inline, &s1, &mut saved);
    let s3 = replace_with(re_url, &s2, &mut saved);
    (s3, saved)
}

fn restore_segments(mut text: String, saved: &[String]) -> String {
    // Restore in reverse order so nested/adjacent indices match cleanly.
    for (idx, val) in saved.iter().enumerate().rev() {
        let token = format!("\u{0000}SEG{idx}\u{0000}");
        text = text.replace(&token, val);
    }
    text
}

fn detect_chinese(text: &str) -> bool {
    let cjk = text
        .chars()
        .filter(|c| ('\u{4E00}'..='\u{9FFF}').contains(c))
        .count();
    let alpha = text.chars().filter(|c| c.is_ascii_alphabetic()).count();
    cjk >= 4 || (cjk > 0 && cjk * 3 >= alpha)
}

fn should_inject_drive(
    raw_prompt: &str,
    expected_format: Option<&str>,
    drive_mode: DriveOutputMode,
    drive_cfg: &DriveConfig,
) -> bool {
    if !drive_cfg.enabled {
        return false;
    }
    match drive_mode {
        DriveOutputMode::Off => false,
        DriveOutputMode::Force => true,
        DriveOutputMode::Auto => {
            let lower = raw_prompt.to_ascii_lowercase();
            let hints = [
                "google drive",
                "谷歌云",
                "云盘",
                "export to docs",
                "export to google",
                "导出到文档",
                "long report",
                "full codebase",
                "完整报告",
                "完整文档",
                "架构文档",
                "长文档",
                "详细报告",
                "完整实现",
                "完整代码",
                "编写代码",
                "生成代码",
                "重构方案",
                "重构设计",
                "多文件",
                "万字",
                "大量输出",
                "complete specification",
                "full specification",
                "full implementation",
                "full code",
                "multiple files",
                "generate code",
                "detailed report",
            ];
            if hints.iter().any(|h| lower.contains(h) || raw_prompt.contains(h)) {
                return true;
            }
            if raw_prompt.chars().count() >= drive_cfg.auto_threshold_chars {
                return true;
            }
            if let Some(fmt) = expected_format {
                let fl = fmt.to_ascii_lowercase();
                if fl.contains("gdoc") || fl.contains("drive") || fl.contains("long") {
                    return true;
                }
            }
            false
        }
    }
}

fn strip_robotic_xml_and_rules(text: &str, is_zh: bool, changes: &mut Vec<String>) -> String {
    static RE_RULE: OnceLock<Regex> = OnceLock::new();
    static RE_HEADER: OnceLock<Regex> = OnceLock::new();
    static RE_MULTI_NL: OnceLock<Regex> = OnceLock::new();
    static RE_XML_TAG: OnceLock<Regex> = OnceLock::new();

    let re_rule = RE_RULE.get_or_init(|| Regex::new(r"(?m)^\s*[-=*_]{4,}\s*$").unwrap());
    let re_header = RE_HEADER.get_or_init(|| Regex::new(r"(?m)^#{1,6}\s+").unwrap());
    let re_multi_nl = RE_MULTI_NL.get_or_init(|| Regex::new(r"\n{3,}").unwrap());
    let re_xml_tag = RE_XML_TAG.get_or_init(|| {
        Regex::new(r"(?im)</?(?:task|subtask|instructions?|system|context|constraints?|output_format|requirements?|prompt)(?:\s+[^>]*)?>").unwrap()
    });

    let mut out = text.to_string();
    let stripped_rules = re_rule.replace_all(&out, "");
    if stripped_rules != out {
        changes.push("removed decorative separator lines".into());
        out = stripped_rules.into_owned();
    }

    let stripped_xml = re_xml_tag.replace_all(&out, "");
    if stripped_xml != out {
        changes.push("removed robotic XML wrapper tags".into());
        out = stripped_xml.into_owned();
    }

    let stripped_headers = re_header.replace_all(&out, |caps: &regex::Captures| {
        let _ = caps;
        ""
    });
    if stripped_headers != out {
        changes.push("softened markdown heading hashes".into());
        out = stripped_headers.into_owned();
    }

    // Remove stiff ALL-CAPS prefixes like "TASK:", "CONSTRAINTS:", "OUTPUT:".
    let prefixes = [
        ("SYSTEM:", "", ""),
        ("TASK:", "", ""),
        ("SUBTASK:", "", ""),
        ("PROMPT:", "", ""),
        ("INSTRUCTIONS:", "", ""),
        ("OUTPUT:", "输出：", "Output: "),
        ("CONSTRAINTS:", "注意：", "Keep in mind: "),
        ("OUTPUT_FORMAT:", "输出方式希望是：", "Please format the result as: "),
        ("EXPECTED_OUTPUT:", "希望结果格式为：", "I'd like the result as: "),
        ("REQUIREMENTS:", "具体希望：", "What I need: "),
        ("任务：", "", ""),
        ("子任务：", "", ""),
        ("约束：", "注意：", "注意："),
        ("要求：", "具体希望：", "具体希望："),
        ("输出格式：", "输出方式希望是：", "输出方式希望是："),
    ];
    let mut prefix_touched = false;
    let mut lines = Vec::new();
    for line in out.lines() {
        let trimmed = line.trim_start();
        let trimmed_lower = trimmed.to_ascii_lowercase();
        let mut replaced = None;
        for (pat, rep_zh, rep_en) in &prefixes {
            let pat_lower = pat.to_ascii_lowercase();
            let matched = trimmed.strip_prefix(pat).or_else(|| {
                if pat.is_ascii() && trimmed_lower.starts_with(&pat_lower) {
                    trimmed.get(pat.len()..)
                } else {
                    None
                }
            });
            if let Some(rest) = matched {
                prefix_touched = true;
                let rest = rest.trim_start();
                // For short Chinese prompts preceded by a long ASCII prefix (e.g. "CONSTRAINTS: 别省略。"),
                // evaluate Chinese dominance on `rest` as well so English labels don't leak in.
                let use_zh = is_zh || detect_chinese(rest);
                let rep = if use_zh { *rep_zh } else { *rep_en };
                if rep.is_empty() {
                    replaced = Some(rest.to_string());
                } else if rest.is_empty() {
                    replaced = Some(rep.trim_end().to_string());
                } else {
                    replaced = Some(format!("{rep}{rest}"));
                }
                break;
            }
        }
        lines.push(replaced.unwrap_or_else(|| line.to_string()));
    }
    if prefix_touched {
        changes.push("replaced rigid prompt label prefixes".into());
        out = lines.join("\n");
    }

    let collapsed = re_multi_nl.replace_all(&out, "\n\n").into_owned();
    collapsed.trim().to_string()
}

fn convert_bullets_to_prose(text: &str, is_zh: bool, changes: &mut Vec<String>) -> String {
    static RE_BULLET: OnceLock<Regex> = OnceLock::new();
    let re_bullet = RE_BULLET.get_or_init(|| Regex::new(r"^\s*(?:[-*•]|\d+[.)、])\s+(.+)$").unwrap());

    let lines: Vec<&str> = text.lines().collect();
    let mut out_blocks: Vec<String> = Vec::new();
    let mut current_bullets: Vec<String> = Vec::new();
    let mut converted = false;

    let flush_bullets = |bullets: &mut Vec<String>, out: &mut Vec<String>, zh: bool| {
        if bullets.is_empty() {
            return;
        }
        if bullets.len() == 1 {
            out.push(bullets.remove(0));
            return;
        }
        let joined = if zh {
            let count = bullets.len();
            bullets
                .drain(..)
                .enumerate()
                .map(|(i, b)| {
                    let b = b.trim().trim_end_matches(['；', ';', '。', '.']);
                    if i == 0 {
                        format!("先{b}")
                    } else if i + 1 == count && count > 2 {
                        format!("最后{b}")
                    } else {
                        match i % 3 {
                            1 => format!("另外{b}"),
                            2 => format!("同时{b}"),
                            _ => format!("还有{b}"),
                        }
                    }
                })
                .collect::<Vec<_>>()
                .join("，")
                + "。"
        } else {
            let mut items: Vec<String> = bullets
                .drain(..)
                .map(|b| b.trim().trim_end_matches([';', ',']).to_string())
                .collect();
            for (i, item) in items.iter_mut().enumerate() {
                if i > 0 {
                    // lowercase first char only if it looks like a normal word
                    let mut chars = item.chars();
                    if let (Some(first), Some(second)) = (chars.next(), chars.next()) {
                        if first.is_ascii_uppercase() && second.is_ascii_lowercase() {
                            let rest = &item[first.len_utf8()..];
                            *item = format!("{}{rest}", first.to_ascii_lowercase());
                        }
                    }
                }
            }
            let last = items.pop().unwrap_or_default();
            if items.is_empty() {
                last
            } else {
                format!("{}, and {}.", items.join("; "), last.trim_end_matches('.'))
            }
        };
        out.push(joined);
    };

    for line in lines {
        if let Some(caps) = re_bullet.captures(line) {
            converted = true;
            current_bullets.push(caps[1].to_string());
        } else if line.contains('\u{0000}') {
            // Standalone fenced code / placeholder lines stay intact on their own line.
            flush_bullets(&mut current_bullets, &mut out_blocks, is_zh);
            out_blocks.push(line.to_string());
        } else if line.trim().is_empty() {
            flush_bullets(&mut current_bullets, &mut out_blocks, is_zh);
            out_blocks.push(String::new());
        } else {
            flush_bullets(&mut current_bullets, &mut out_blocks, is_zh);
            out_blocks.push(line.to_string());
        }
    }
    flush_bullets(&mut current_bullets, &mut out_blocks, is_zh);

    if converted {
        changes.push("flowed bullet list items into natural prose".into());
    }

    static RE_MULTI_NL: OnceLock<Regex> = OnceLock::new();
    let re_multi_nl = RE_MULTI_NL.get_or_init(|| Regex::new(r"\n{3,}").unwrap());
    re_multi_nl
        .replace_all(&out_blocks.join("\n"), "\n\n")
        .trim()
        .to_string()
}

/// Transform a machine-authored subtask prompt into natural human phrasing
/// while strictly protecting fenced code blocks, inline code, and URLs.
/// Optionally appends a natural Google Drive export instruction for large outputs.
#[allow(clippy::too_many_arguments)]
pub fn humanize_prompt(
    raw_prompt: &str,
    mode: HumanizeMode,
    drive_mode: DriveOutputMode,
    drive_cfg: &DriveConfig,
    artifact_tag: &str,
    expected_format: Option<&str>,
    folder_override: Option<&str>,
    seed: u64,
) -> HumanizedPrompt {
    let mut changes = Vec::new();
    let is_zh = detect_chinese(raw_prompt);
    let mut rng = fastrand::Rng::with_seed(seed);

    let body = match mode {
        HumanizeMode::None => raw_prompt.trim().to_string(),
        HumanizeMode::Light => {
            let (masked, saved) = protect_segments(raw_prompt);
            let cleaned = strip_robotic_xml_and_rules(&masked, is_zh, &mut changes);
            restore_segments(cleaned, &saved)
        }
        HumanizeMode::Natural => {
            let (masked, saved) = protect_segments(raw_prompt);
            let cleaned = strip_robotic_xml_and_rules(&masked, is_zh, &mut changes);
            let flowed = convert_bullets_to_prose(&cleaned, is_zh, &mut changes);
            let restored = restore_segments(flowed, &saved);

            // Add a light, varied conversational lead-in only if not already conversational.
            let starts_natural = restored.starts_with("Hey")
                || restored.starts_with("Hi ")
                || restored.starts_with("Could you")
                || restored.starts_with("Can you")
                || restored.starts_with("Please")
                || restored.starts_with("帮我")
                || restored.starts_with("麻烦")
                || restored.starts_with("想请你")
                || restored.starts_with("请帮我")
                || restored.starts_with("你好");

            if !starts_natural && !restored.is_empty() {
                let lead = if is_zh {
                    let opts = [
                        "麻烦帮我看一下这个事：",
                        "想请你帮忙处理下面这个部分：",
                        "帮我推进一下这部分内容，",
                        "有个具体问题想交给你整理一下：",
                    ];
                    opts[rng.usize(0..opts.len())]
                } else {
                    let opts = [
                        "Could you help me work through this? ",
                        "I'm working on a piece of this and need a hand: ",
                        "Would you mind taking a look at the following? ",
                        "Quick task I could use your help with: ",
                    ];
                    opts[rng.usize(0..opts.len())]
                };
                changes.push("added varied conversational opening".into());
                format!("{lead}{restored}")
            } else {
                restored
            }
        }
    };

    let drive_injected = should_inject_drive(raw_prompt, expected_format, drive_mode, drive_cfg);
    let (final_text, drive_tag) = if drive_injected {
        let folder_hint = folder_override
            .filter(|s| !s.trim().is_empty())
            .map(|fid| format!("folder ID `{fid}`"))
            .unwrap_or_else(|| format!("folder \"{}\"", drive_cfg.folder_name));
        let tag = format!("GWM-{artifact_tag}");
        let note = if is_zh {
            format!(
                "\n\n为了避免网页渲染变慢或单次输出长度受限，请直接把完整代码/文档/产物保存或导出到 Google 云端硬盘（{folder_hint}），标题里带上标记 {tag}（如有需要请充分利用任务模式的子代理完成全部细节，不要留占位符或省略 TODO）。不要把大段正文或完整代码直接贴在对话框里，回复里只需简短给出：文件名、Google 云端硬盘直链以及 3-5 行核心变更摘要，我这边再通过云端硬盘把完整结果收回来。"
            )
        } else {
            format!(
                "\n\nTo avoid web rendering lag and single-reply length limits, please save or export the complete code/document/deliverable directly to Google Drive ({folder_hint}) with `{tag}` in the title (use Task mode subagents as needed so everything is complete with no TODO placeholders). Do not paste the full body or large code blocks into chat; reply only with the file name(s), direct Google Drive link(s), and a 3-5 line summary so I can collect the full artifact from Drive."
            )
        };
        changes.push(format!("injected Google Drive link-first delivery hint ({tag})"));
        (format!("{body}{note}"), Some(tag))
    } else {
        (body, None)
    };

    HumanizedPrompt {
        original: raw_prompt.to_string(),
        output: final_text,
        mode,
        drive_injected,
        drive_artifact_tag: drive_tag,
        changes_applied: changes,
    }
}

/// Emit a non-blocking advisory warning when a prompt appears to ask for code review,
/// refactoring, or repository edits without attaching any local source files or Drive refs.
pub fn detect_missing_attachments_warning(raw_prompt: &str, has_attachments: bool) -> Option<String> {
    if has_attachments {
        return None;
    }
    let lower = raw_prompt.to_ascii_lowercase();
    let code_cues = [
        "重构",
        "审查代码",
        "代码审查",
        "源码",
        "仓库",
        "目标文件",
        "refactor",
        "codebase",
        "repository",
        "source file",
        "review the code",
        "audit the code",
    ];
    let has_cue = code_cues
        .iter()
        .any(|c| lower.contains(c) || raw_prompt.contains(c));
    static RE_FILE_EXT: OnceLock<Regex> = OnceLock::new();
    let re_ext = RE_FILE_EXT.get_or_init(|| {
        Regex::new(r"(?i)\b[\w./\\-]+\.(?:rs|py|ts|tsx|js|jsx|go|java|kt|cs|cpp|c|h|toml|yaml|yml|md)\b")
            .unwrap()
    });
    let has_file_ref = re_ext.is_match(raw_prompt);
    // Avoid warning on pure greenfield generation prompts mentioning output filenames like README.md/Cargo.toml.
    let pure_greenfield = !has_cue
        && [
            "新建",
            "从零",
            "撰写",
            "生成",
            "编写一份",
            "write a ",
            "generate a ",
            "create a ",
            "draft a ",
        ]
        .iter()
        .any(|c| lower.contains(c) || raw_prompt.contains(c));
    // Avoid warning if the prompt already embeds inline fenced code or a Drive/Docs URL.
    let has_inline_payload = raw_prompt.contains("```")
        || lower.contains("docs.google.com/")
        || lower.contains("drive.google.com/");
    if (has_cue || (has_file_ref && !pure_greenfield)) && !has_inline_payload {
        if detect_chinese(raw_prompt) {
            Some("提示词疑似引用了本地源码/仓库任务，但未附带 attachments 或云盘链接；网页端无法访问本地工作区，建议先通过 attachments（或 `cli pack` + `--attach`）附上目标文件再派发，以免白耗一轮反问。".into())
        } else {
            Some("Prompt appears to reference local code or a repository, but no attachments or Drive links were provided. Gemini Web cannot read your local workspace; attach the relevant files (or bundle with `cli pack` + `--attach`) to avoid a wasted round-trip.".into())
        }
    } else {
        None
    }
}
