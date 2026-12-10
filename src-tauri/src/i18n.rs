//! User-facing text in English and Simplified Chinese, chosen from the
//! system language. Input names (HDMI 1, USB-C…) and the technical detail of
//! an error are not translated.

use std::fmt::Display;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Zh,
}

impl Lang {
    pub fn system() -> Lang {
        sys_locale::get_locale().map_or(Lang::En, |tag| Lang::from_tag(&tag))
    }

    /// Any Chinese locale gets Chinese; everything else gets English.
    pub fn from_tag(tag: &str) -> Lang {
        let language = tag.split(['-', '_']).next().unwrap_or_default();
        if language.eq_ignore_ascii_case("zh") {
            Lang::Zh
        } else {
            Lang::En
        }
    }

    fn pick(self, en: &'static str, zh: &'static str) -> &'static str {
        match self {
            Lang::En => en,
            Lang::Zh => zh,
        }
    }

    pub fn quit(self) -> &'static str {
        self.pick("Quit DisplaySwitch", "退出 DisplaySwitch")
    }

    pub fn open_config(self) -> &'static str {
        self.pick("Open Config File", "打开配置文件")
    }

    pub fn settings(self) -> &'static str {
        self.pick("Settings…", "设置…")
    }

    pub fn settings_title(self) -> &'static str {
        self.pick("DisplaySwitch Settings", "DisplaySwitch 设置")
    }

    pub fn autostart_failed(self, error: impl Display) -> String {
        match self {
            Lang::En => format!("Could not change start at login: {error}"),
            Lang::Zh => format!("无法更改开机自动启动：{error}"),
        }
    }

    pub fn hotkey_empty(self) -> &'static str {
        self.pick("Set a key combination", "请设置快捷键")
    }

    pub fn hotkey_unrecognized(self) -> &'static str {
        self.pick("This key cannot be used in a hotkey", "这个按键不能用作快捷键")
    }

    pub fn hotkey_no_modifier(self) -> &'static str {
        self.pick(
            "Include at least one modifier key (Ctrl, Alt, Shift…)",
            "快捷键必须包含至少一个修饰键（Ctrl、Alt、Shift 等）",
        )
    }

    pub fn hotkey_duplicate(self, row: usize) -> String {
        match self {
            Lang::En => format!("Same key combination as hotkey {row}"),
            Lang::Zh => format!("与第 {row} 条快捷键重复"),
        }
    }

    pub fn choose_displays(self) -> &'static str {
        self.pick("Choose the display to control…", "请选择要控制的显示器…")
    }

    pub fn hotkey_display_not_controlled(self) -> &'static str {
        self.pick(
            "This hotkey's display is not one of the controlled displays",
            "这条快捷键指定的显示器不在受控显示器里",
        )
    }

    pub fn ambiguous_displays(self, display: &str) -> String {
        match self {
            Lang::En => format!(
                "Two {display} displays cannot be told apart, so neither is controlled. Try other ports or cables."
            ),
            Lang::Zh => format!("有两台 {display} 无法区分，因此都不会被控制。可以试试换接口或换线。"),
        }
    }

    pub fn not_in_cycle(self, display: &str, input: &str) -> String {
        match self {
            Lang::En => {
                format!("{display} is on {input}, which this hotkey does not switch between. Nothing was changed.")
            }
            Lang::Zh => format!("{display} 当前在 {input}，不在这条快捷键的切换范围内，没有做任何切换。"),
        }
    }

    pub fn input_list_invalid(self, display: &str) -> String {
        match self {
            Lang::En => format!("{display}: every input needs a name and a different number from 0 to 255"),
            Lang::Zh => format!("{display}：每个输入源都要有名称，编号必须是 0 到 255 且互不相同"),
        }
    }

    pub fn toggle_needs_two(self) -> &'static str {
        self.pick(
            "Choose at least two inputs to switch between, or none for all of them",
            "请至少选择两个输入源来回切换，或者一个都不选（表示全部）",
        )
    }

    pub fn reading_inputs(self) -> &'static str {
        self.pick("Reading inputs…", "正在读取输入源…")
    }

    pub fn no_display_found(self) -> &'static str {
        self.pick("No DDC/CI display found", "未找到支持 DDC/CI 的显示器")
    }

    pub fn no_display_to_switch(self) -> &'static str {
        self.pick("No display to switch", "没有可切换的显示器")
    }

    pub fn switch_failed(self, display: &str, input: &str, error: impl Display) -> String {
        match self {
            Lang::En => format!("Could not switch {display} to {input}: {error}"),
            Lang::Zh => format!("无法将 {display} 切换到 {input}：{error}"),
        }
    }

    pub fn read_failed(self, display: &str, error: impl Display) -> String {
        match self {
            Lang::En => format!("Could not read the current input of {display}: {error}"),
            Lang::Zh => format!("无法读取 {display} 的当前输入源：{error}"),
        }
    }

    pub fn list_failed(self, error: impl Display) -> String {
        match self {
            Lang::En => format!("Cannot list displays: {error}"),
            Lang::Zh => format!("无法列出显示器：{error}"),
        }
    }

    pub fn ddc_unavailable(self, error: impl Display) -> String {
        match self {
            Lang::En => format!("DDC/CI is unavailable: {error}"),
            Lang::Zh => format!("DDC/CI 不可用：{error}"),
        }
    }

    pub fn config_invalid(self, error: impl Display) -> String {
        match self {
            Lang::En => format!("config.json is not valid: {error}"),
            Lang::Zh => format!("config.json 格式有误：{error}"),
        }
    }

    pub fn config_unreadable(self, error: impl Display) -> String {
        match self {
            Lang::En => format!("Cannot read config.json: {error}"),
            Lang::Zh => format!("无法读取 config.json：{error}"),
        }
    }

    pub fn config_unwritable(self, error: impl Display) -> String {
        match self {
            Lang::En => format!("Cannot write config.json: {error}"),
            Lang::Zh => format!("无法写入 config.json：{error}"),
        }
    }

    pub fn hotkey_invalid(self, shortcut: &str, error: impl Display) -> String {
        match self {
            Lang::En => format!("Hotkey \"{shortcut}\" is not valid: {error}"),
            Lang::Zh => format!("快捷键“{shortcut}”无效：{error}"),
        }
    }

    pub fn hotkey_unavailable(self, shortcut: &str, error: impl Display) -> String {
        match self {
            Lang::En => format!("Hotkey \"{shortcut}\" could not be registered: {error}"),
            Lang::Zh => format!("快捷键“{shortcut}”注册失败：{error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_locales_get_chinese_and_the_rest_english() {
        for tag in ["zh-Hans-US", "zh-CN", "zh_CN.UTF-8", "zh", "ZH-Hant-TW"] {
            assert_eq!(Lang::from_tag(tag), Lang::Zh, "{tag}");
        }
        for tag in ["en-US", "ja-JP", "zha", "", "C"] {
            assert_eq!(Lang::from_tag(tag), Lang::En, "{tag}");
        }
    }

    #[test]
    fn menu_labels_are_translated() {
        assert_eq!(Lang::Zh.quit(), "退出 DisplaySwitch");
        assert_eq!(Lang::Zh.open_config(), "打开配置文件");
        assert_eq!(Lang::En.quit(), "Quit DisplaySwitch");
        assert_eq!(
            Lang::Zh.switch_failed("DELL U3223QE", "HDMI 1", "timeout"),
            "无法将 DELL U3223QE 切换到 HDMI 1：timeout"
        );
    }
}
