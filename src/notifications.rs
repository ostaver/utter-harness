//! Native OS desktop notifications and completion sound playback.
//!
//! Uses OS-native facilities with no extra audio or notification crates and
//! never blocks the GPUI thread.

use std::path::Path;
#[cfg(not(test))]
use std::path::PathBuf;

const FINISH_SFX_MP3: &[u8] = include_bytes!("../assets/system/sfx/transition.mp3");
const MAX_TITLE_CHARS: usize = 120;
const SOUND_FILE_NAME: &str = "utter-harness-finish.mp3";

fn clean_chat_title(raw: &str) -> String {
    let single_line: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.is_empty() {
        return "Untitled chat".to_owned();
    }
    let mut chars = single_line.chars();
    let truncated: String = chars.by_ref().take(MAX_TITLE_CHARS).collect();
    if chars.next().is_some() {
        format!("{truncated}...")
    } else {
        truncated
    }
}

pub(crate) fn format_notification_body(chat_title: &str, succeeded: bool) -> String {
    let title = clean_chat_title(chat_title);
    if succeeded {
        format!("Agent finished: {title}")
    } else {
        format!("Agent stopped with error: {title}")
    }
}

#[cfg(not(test))]
fn sound_cache_path() -> PathBuf {
    std::env::temp_dir().join(SOUND_FILE_NAME)
}

pub(crate) fn stage_sound_file_at(path: &Path) -> std::io::Result<()> {
    if let Ok(meta) = std::fs::metadata(path)
        && meta.is_file()
        && meta.len() == FINISH_SFX_MP3.len() as u64
    {
        return Ok(());
    }
    std::fs::write(path, FINISH_SFX_MP3)
}

/// Show a native OS notification and play the bundled completion chime on a
/// detached background thread.
pub fn notify_agent_finished(chat_title: &str, succeeded: bool) {
    #[cfg(test)]
    {
        let _ = (chat_title, succeeded);
    }
    #[cfg(not(test))]
    {
        let title = "Utter Harness".to_owned();
        let body = format_notification_body(chat_title, succeeded);
        let _ = std::thread::Builder::new()
            .name("utter-notify".into())
            .spawn(move || {
                let sound_path = sound_cache_path();
                let sound_ready = stage_sound_file_at(&sound_path).is_ok();
                dispatch_os_notification(
                    &title,
                    &body,
                    sound_ready.then_some(sound_path.as_path()),
                );
            });
    }
}

#[cfg(all(not(test), windows))]
fn dispatch_os_notification(title: &str, body: &str, sound_path: Option<&Path>) {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // Windows PowerShell's registered AUMID delivers a native Windows 10/11 toast
    // even for unpacked development builds without an installed shortcut.
    const PS_SCRIPT: &str = r#"
$ErrorActionPreference = 'SilentlyContinue'
$title = $env:UTTER_NOTIF_TITLE
$body = $env:UTTER_NOTIF_BODY
$sound = $env:UTTER_NOTIF_SOUND

try {
    [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
    [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null
    $xml = New-Object Windows.Data.Xml.Dom.XmlDocument
    $xml.LoadXml('<toast><visual><binding template="ToastText02"><text id="1"></text><text id="2"></text></binding></visual><audio silent="true"/></toast>')
    $texts = $xml.GetElementsByTagName('text')
    $texts.Item(0).InnerText = $title
    $texts.Item(1).InnerText = $body
    $toast = [Windows.UI.Notifications.ToastNotification]::new($xml)
    $notifier = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe')
    $notifier.Show($toast)
} catch {}

if ($sound -and (Test-Path -LiteralPath $sound)) {
    try {
        Add-Type -AssemblyName presentationCore
        $player = New-Object System.Windows.Media.MediaPlayer
        $player.Open([Uri]::new($sound))
        $player.Volume = 0.7
        $player.Play()
        $elapsed = 0
        while (-not $player.NaturalDuration.HasTimeSpan -and $elapsed -lt 1000) {
            Start-Sleep -Milliseconds 50
            $elapsed += 50
        }
        if ($player.NaturalDuration.HasTimeSpan) {
            $waitMs = [Math]::Min(5000, [Math]::Ceiling($player.NaturalDuration.TimeSpan.TotalMilliseconds) + 200)
            Start-Sleep -Milliseconds $waitMs
        } else {
            Start-Sleep -Milliseconds 1500
        }
        $player.Close()
    } catch {}
}
"#;

    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-WindowStyle",
        "Hidden",
        "-Command",
        PS_SCRIPT,
    ])
    .env("UTTER_NOTIF_TITLE", title)
    .env("UTTER_NOTIF_BODY", body)
    .creation_flags(CREATE_NO_WINDOW);
    if let Some(path) = sound_path {
        cmd.env("UTTER_NOTIF_SOUND", path);
    }
    let _ = cmd.output();
}

#[cfg(all(not(test), target_os = "macos"))]
fn dispatch_os_notification(title: &str, body: &str, sound_path: Option<&Path>) {
    use std::process::Command;

    let _ = Command::new("osascript")
        .args([
            "-e",
            "display notification (system attribute \"UTTER_NOTIF_BODY\") with title (system attribute \"UTTER_NOTIF_TITLE\")",
        ])
        .env("UTTER_NOTIF_TITLE", title)
        .env("UTTER_NOTIF_BODY", body)
        .output();

    if let Some(path) = sound_path {
        let _ = Command::new("afplay").arg(path).output();
    }
}

#[cfg(all(not(test), target_os = "linux"))]
fn dispatch_os_notification(title: &str, body: &str, sound_path: Option<&Path>) {
    use std::process::Command;

    let _ = Command::new("notify-send")
        .args(["--app-name=Utter Harness", "--", title, body])
        .output();

    if let Some(path) = sound_path {
        let played = Command::new("paplay")
            .arg(path)
            .status()
            .is_ok_and(|s| s.success())
            || Command::new("ffplay")
                .args(["-nodisp", "-autoexit", "-loglevel", "quiet"])
                .arg(path)
                .status()
                .is_ok_and(|s| s.success());
        if !played {
            let _ = Command::new("mpg123").arg("-q").arg(path).status();
        }
    }
}

#[cfg(all(not(test), not(any(windows, target_os = "macos", target_os = "linux"))))]
fn dispatch_os_notification(_title: &str, _body: &str, _sound_path: Option<&Path>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_truncates_notification_body() {
        assert_eq!(
            format_notification_body("Implement\n  Memory   TODO", true),
            "Agent finished: Implement Memory TODO"
        );
        assert_eq!(
            format_notification_body("   ", true),
            "Agent finished: Untitled chat"
        );
        assert_eq!(
            format_notification_body("Build fix", false),
            "Agent stopped with error: Build fix"
        );
        let long = "a".repeat(MAX_TITLE_CHARS + 10);
        let body = format_notification_body(&long, true);
        assert!(body.ends_with("..."));
        assert!(body.len() < "Agent finished: ".len() + MAX_TITLE_CHARS + 10);
    }

    #[test]
    fn stages_embedded_sound_file_with_exact_bytes() {
        let dir = std::env::temp_dir().join(format!("utter-sfx-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(SOUND_FILE_NAME);
        stage_sound_file_at(&path).unwrap();
        let written = std::fs::read(&path).unwrap();
        assert_eq!(written.len(), FINISH_SFX_MP3.len());
        assert_eq!(written.as_slice(), FINISH_SFX_MP3);
        let _ = std::fs::remove_dir_all(dir);
    }
}
