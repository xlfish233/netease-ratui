//! WSL/WSLg 音频通路检查（对应 TESTING.md「WSL 音频」runbook）。
//!
//! 四段递进验证：环境 → 纯 Pulse（paplay）→ ALSA→Pulse（aplay）→ rodio 直放
//! （应用实际音频栈）。会生成并播放 2 秒 440Hz 测试音，宿主扬声器应能听到蜂鸣。

use rodio::{Decoder, OutputStreamBuilder, Sink};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

const SAMPLE_RATE: u32 = 44100;
const SECONDS: u32 = 2;

struct Report {
    failures: Vec<String>,
}

impl Report {
    fn ok(&self, msg: &str) {
        println!("[PASS] {msg}");
    }

    fn bad(&mut self, msg: &str, hint: &str) {
        println!("[FAIL] {msg}");
        if !hint.is_empty() {
            println!("       修复: {hint}");
        }
        self.failures.push(msg.to_owned());
    }
}

/// 生成 2 秒 440Hz 16bit 单声道 WAV（手写文件头，零依赖）
fn make_tone(path: &Path) -> std::io::Result<()> {
    let samples: Vec<i16> = (0..SAMPLE_RATE * SECONDS)
        .map(|t| {
            let phase = 2.0 * std::f32::consts::PI * 440.0 * t as f32 / SAMPLE_RATE as f32;
            (12000.0 * phase.sin()) as i16
        })
        .collect();
    let data_len = (samples.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    File::create(path)?.write_all(&wav)
}

fn run_stage(report: &mut Report, name: &str, cmd: &str, tone: &Path) {
    println!("\n== {name} ==");
    let status = Command::new(cmd).arg(tone).status();
    match status {
        Ok(s) if s.success() => report.ok(&format!("{name} — 退出码 0")),
        Ok(s) => report.bad(&format!("{name} — 退出码 {}", s.code().unwrap_or(-1)), ""),
        Err(e) => report.bad(&format!("{name} — 无法执行: {e}"), ""),
    }
}

fn main() {
    let mut report = Report {
        failures: Vec::new(),
    };

    println!("== 环境 ==");
    let pulse_ok =
        std::env::var("PULSE_SERVER").is_ok() || Path::new("/mnt/wslg/PulseServer").exists();
    if pulse_ok {
        report.ok("WSLg PulseAudio 服务");
    } else {
        report.bad(
            "WSLg PulseAudio 服务",
            "确认在 WSLg 环境（/mnt/wslg/PulseServer 存在）",
        );
    }

    for tool in ["paplay", "aplay"] {
        if Command::new(tool).arg("--version").output().is_ok() {
            report.ok(&format!("{tool} 可用"));
        } else {
            report.bad(
                &format!("{tool} 可用"),
                &format!("安装 pulseaudio-utils / alsa-utils（{tool}）"),
            );
        }
    }

    let plugin = [
        "/usr/lib/alsa-lib/libasound_module_pcm_pulse.so",
        "/usr/lib/x86_64-linux-gnu/alsa-lib/libasound_module_pcm_pulse.so",
    ]
    .iter()
    .find(|p| Path::new(p).exists());
    if plugin.is_some() {
        report.ok("ALSA pulse 插件");
    } else {
        report.bad(
            "ALSA pulse 插件",
            "Arch/CachyOS: sudo pacman -S alsa-plugins；Debian 系: sudo apt install libasound2-plugins",
        );
    }

    let asoundrc = PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".asoundrc");
    let routed = std::fs::read_to_string(&asoundrc)
        .map(|s| s.contains("type pulse"))
        .unwrap_or(false);
    if routed {
        report.ok("~/.asoundrc 默认设备指向 pulse");
    } else {
        report.bad(
            "~/.asoundrc 默认设备指向 pulse",
            "写入两行：pcm.!default { type pulse } / ctl.!default { type pulse }",
        );
    }

    let tone = std::env::temp_dir().join("ncm_audio_check.wav");
    if let Err(e) = make_tone(&tone) {
        report.bad(&format!("生成测试音失败: {e}"), "");
        summarize(&report);
        std::process::exit(1);
    }

    run_stage(&mut report, "纯 Pulse 通路 (paplay)", "paplay", &tone);
    run_stage(
        &mut report,
        "ALSA→Pulse 通路 (aplay，应用实际走的路)",
        "aplay",
        &tone,
    );

    // 第 4 段：rodio 直放 = 应用的完整音频栈（rodio → ALSA default → Pulse）
    println!("\n== rodio 直放（应用实际音频栈） ==");
    match OutputStreamBuilder::open_default_stream() {
        Ok(stream) => {
            let sink = Sink::connect_new(stream.mixer());
            match File::open(&tone)
                .map_err(|e| e.to_string())
                .and_then(|f| Decoder::new(BufReader::new(f)).map_err(|e| e.to_string()))
            {
                Ok(decoder) => {
                    sink.append(decoder);
                    sink.sleep_until_end();
                    report.ok("rodio 打开默认输出并播放测试音");
                }
                Err(e) => report.bad(&format!("解码测试音失败: {e}"), ""),
            }
        }
        Err(e) => report.bad(
            &format!("rodio 打开默认输出失败: {e}"),
            "检查 ~/.asoundrc 与 ALSA pulse 插件（上面两项）",
        ),
    }

    summarize(&report);
    std::process::exit(if report.failures.is_empty() { 0 } else { 1 });
}

fn summarize(report: &Report) {
    let mut out = String::new();
    if report.failures.is_empty() {
        let _ = writeln!(
            out,
            "\nALL PASS — 宿主扬声器应能听到三声蜂鸣（paplay / aplay / rodio 各一声）"
        );
    } else {
        let _ = writeln!(out, "\n{} 项未通过", report.failures.len());
    }
    print!("{out}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_wav_is_valid_riff() {
        let path = std::env::temp_dir().join(format!("ncm_tone_test_{}.wav", std::process::id()));
        make_tone(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(bytes.len(), 44 + (SAMPLE_RATE * SECONDS * 2) as usize);
        let _ = std::fs::remove_file(&path);
    }
}
