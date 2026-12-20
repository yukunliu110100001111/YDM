//! Texts shown by the Rust side (menu bar, notifications) in the UI
//! language from the settings ("" = follow the system).

use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Zh,
}

#[cfg(target_os = "macos")]
fn system_locale() -> Option<String> {
    let out = std::process::Command::new("/usr/bin/defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(windows)]
fn system_locale() -> Option<String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new(crate::paths::powershell())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "(Get-UICulture).Name",
        ])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn system_locale() -> Option<String> {
    None
}

fn locale_is_chinese(locale: &str) -> bool {
    locale
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|s| !s.is_empty())
        .is_some_and(|s| s.eq_ignore_ascii_case("zh"))
}

fn system_is_chinese() -> bool {
    static ZH: OnceLock<bool> = OnceLock::new();
    *ZH.get_or_init(|| {
        let from_env = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .find(|v| !v.is_empty() && v != "C" && v != "POSIX");
        from_env
            .or_else(system_locale)
            .as_deref()
            .is_some_and(locale_is_chinese)
    })
}

pub fn resolve(setting: &str) -> Lang {
    match setting {
        "zh" => Lang::Zh,
        "en" => Lang::En,
        _ if system_is_chinese() => Lang::Zh,
        _ => Lang::En,
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Text {
    Show,
    PauseAll,
    ResumeAll,
    Quit,
    Completed,
    Failed,
    Expired,
    ExpiredBody,
}

pub fn tr(lang: Lang, t: Text) -> &'static str {
    use Text::*;
    match (lang, t) {
        (Lang::En, Show) => "Show YDM",
        (Lang::En, PauseAll) => "Pause All",
        (Lang::En, ResumeAll) => "Resume All",
        (Lang::En, Quit) => "Quit YDM",
        (Lang::En, Completed) => "Download complete",
        (Lang::En, Failed) => "Download failed",
        (Lang::En, Expired) => "Download link expired",
        (Lang::En, ExpiredBody) => "refresh the address from the browser",
        (Lang::Zh, Show) => "显示 YDM",
        (Lang::Zh, PauseAll) => "全部暂停",
        (Lang::Zh, ResumeAll) => "全部继续",
        (Lang::Zh, Quit) => "退出 YDM",
        (Lang::Zh, Completed) => "下载完成",
        (Lang::Zh, Failed) => "下载失败",
        (Lang::Zh, Expired) => "下载链接已过期",
        (Lang::Zh, ExpiredBody) => "请从浏览器重新获取地址",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_parses_system_language_list_and_region_tags() {
        assert!(locale_is_chinese("zh_CN.UTF-8"));
        assert!(locale_is_chinese("zh-Hans-CN\r\n"));
        assert!(locale_is_chinese("(\n  \"zh-Hant\", \"en\"\n)"));
        assert!(!locale_is_chinese("(\n  \"en-GB\", \"zh-Hant\"\n)"));
        assert!(!locale_is_chinese("C.UTF-8"));
    }

    #[test]
    fn explicit_language_wins() {
        assert_eq!(resolve("zh"), Lang::Zh);
        assert_eq!(resolve("en"), Lang::En);
        assert_eq!(tr(Lang::Zh, Text::Completed), "下载完成");
        assert_eq!(tr(Lang::En, Text::Quit), "Quit YDM");
    }
}
