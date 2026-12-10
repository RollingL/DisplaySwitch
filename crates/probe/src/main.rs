//! DDC/CI diagnostic for DisplaySwitch.
//!
//! By default it only reads: it lists displays, reads each one's current
//! input several times with timings, reads the capabilities string, and
//! writes everything, raw error codes included, to `probe-log.txt` beside
//! the executable. Nothing is written to a display unless `--switch-test`
//! is given.

use std::fs::File;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};

use ddc_core::{
    default_backend, default_fallback, input_value, resolve_inputs, Capabilities, DdcBackend, DdcChannel, DisplayInfo,
    InputSource, Manager, WorkerConfig, VCP_INPUT_SOURCE,
};

const USAGE: &str = "\
displayswitch-probe [选项]

  （无选项）            只读诊断：不会改变显示器的任何设置
  --switch-test [N]     切换测试：只对一台显示器，把输入源切到 N（默认 17 =
                        HDMI 1），等 15 秒后切回原来的输入源。有多台显示器时
                        会先让你选择是哪一台
  --display <ID>        切换测试针对的显示器 ID（省略则在窗口里选择）
  --log <文件>          日志文件路径（默认：程序所在文件夹的 probe-log.txt）
  --no-pause            结束时不等待按回车
  --help                显示本说明";

const SWITCH_WAIT: Duration = Duration::from_secs(15);
const SWITCH_BACK_ATTEMPTS: u32 = 6;
const SWITCH_BACK_GAP: Duration = Duration::from_secs(2);
const READ_BACK_WAIT: Duration = Duration::from_secs(2);
const READ_BACK_ATTEMPTS: u32 = 5;
const READ_BACK_GAP: Duration = Duration::from_secs(1);

struct Options {
    switch_to: Option<u8>,
    display: Option<String>,
    log: PathBuf,
    pause: bool,
}

fn parse_args() -> Result<Option<Options>, String> {
    let default_log = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("probe-log.txt")))
        .unwrap_or_else(|| PathBuf::from("probe-log.txt"));
    let mut options = Options {
        switch_to: None,
        display: None,
        log: default_log,
        pause: true,
    };
    let mut args = std::env::args().skip(1).peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" | "/?" => return Ok(None),
            "--no-pause" => options.pause = false,
            "--display" => options.display = Some(args.next().ok_or("--display 后面需要显示器 ID")?),
            "--log" => options.log = PathBuf::from(args.next().ok_or("--log 后面需要文件路径")?),
            "--switch-test" => {
                let target = match args.peek().filter(|next| !next.starts_with("--")) {
                    Some(text) => text
                        .parse::<u8>()
                        .map_err(|_| format!("无法识别的输入源编号：{text}"))?,
                    None => 17,
                };
                if args.peek().is_some_and(|next| !next.starts_with("--")) {
                    args.next();
                }
                options.switch_to = Some(target);
            }
            other => return Err(format!("无法识别的选项：{other}")),
        }
    }
    Ok(Some(options))
}

/// Prints to the console and to the log file, flushing every line so that
/// the log is complete up to the moment of a crash or a forced close.
struct Report {
    file: Option<File>,
    problems: u32,
}

impl Report {
    fn line(&mut self, text: impl AsRef<str>) {
        let text = text.as_ref();
        println!("{text}");
        if let Some(file) = &mut self.file {
            let _ = writeln!(file, "{text}");
            let _ = file.flush();
        }
    }

    fn section(&mut self, title: &str) {
        self.line("");
        self.line(format!("==== {title} ===="));
    }

    fn problem(&mut self, text: impl AsRef<str>) {
        self.problems += 1;
        self.line(format!("  [问题] {}", text.as_ref()));
    }
}

fn command_output(program: &str, args: &[&str]) -> String {
    match Command::new(program).args(args).output() {
        Ok(output) => String::from_utf8_lossy(&output.stdout).trim().to_string(),
        Err(error) => format!("(无法运行 {program}: {error})"),
    }
}

/// The version number out of `cmd /c ver`. Its other words are in the
/// system's own code page, which is not UTF-8 on, for example, a Chinese
/// Windows, so only the ASCII number is kept.
fn windows_version(ver_output: &[u8]) -> String {
    let text: String = ver_output
        .iter()
        .map(|b| if b.is_ascii() { *b as char } else { ' ' })
        .collect();
    text.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .find(|word| word.matches('.').count() >= 2)
        .unwrap_or("?")
        .to_string()
}

fn system_description() -> Vec<String> {
    let mut lines = vec![format!(
        "系统类型: {} / {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    )];
    if cfg!(windows) {
        let version = match Command::new("cmd").args(["/c", "ver"]).output() {
            Ok(output) => windows_version(&output.stdout),
            Err(error) => format!("(无法运行 ver: {error})"),
        };
        lines.push(format!("系统版本: Windows {version}"));
    } else if cfg!(target_os = "macos") {
        lines.push(format!(
            "系统版本: macOS {}",
            command_output("sw_vers", &["-productVersion"])
        ));
    }
    let epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    lines.push(format!("时间 (Unix 秒): {epoch}"));
    lines
}

fn timed<T>(action: impl FnOnce() -> T) -> (T, Duration) {
    let started = Instant::now();
    let value = action();
    (value, started.elapsed())
}

fn describe_input(value: u8) -> String {
    format!("{value} (0x{value:02X}) {}", InputSource::from_value(value).name)
}

/// Reads everything worth knowing from one display. Returns its current input.
fn inspect(report: &mut Report, backend: &dyn DdcBackend, display: &DisplayInfo) -> Option<u8> {
    report.section(&format!("显示器 {}  [{}]", display.name, display.id));
    if display.id.0.starts_with("WIN-") {
        report.line("  注意: 没有读到 EDID，显示器 ID 是按接口位置临时生成的");
    }
    let (channel, took) = timed(|| backend.open(&display.id));
    let mut channel = match channel {
        Ok(channel) => {
            report.line(format!("  打开 DDC 通道: 成功，耗时 {took:.1?}"));
            channel
        }
        Err(error) => {
            report.problem(format!("打开 DDC 通道失败，耗时 {took:.1?}: {error}"));
            return None;
        }
    };

    let mut current = None;
    for run in 1..=5 {
        let (result, took) = timed(|| channel.get_vcp(VCP_INPUT_SOURCE));
        match result {
            Ok(value) => {
                current = Some(input_value(value));
                report.line(format!(
                    "  读当前输入源 第{run}次: 原始值 {:#06x} (最大值 {:#06x}) -> {}，耗时 {took:.1?}",
                    value.current,
                    value.maximum,
                    describe_input(input_value(value))
                ));
            }
            Err(error) => report.problem(format!("读当前输入源 第{run}次失败，耗时 {took:.1?}: {error}")),
        }
        sleep(Duration::from_millis(60));
    }

    let (result, took) = timed(|| channel.get_vcp(0x10));
    match result {
        Ok(value) => report.line(format!(
            "  读亮度 (VCP 0x10，仅作对照): {} / {}，耗时 {took:.1?}",
            value.current, value.maximum
        )),
        Err(error) => report.line(format!("  读亮度 (VCP 0x10，仅作对照) 失败，耗时 {took:.1?}: {error}")),
    }
    sleep(Duration::from_millis(60));

    let (capabilities, took) = timed(|| channel.capabilities());
    match &capabilities {
        Ok(text) => {
            report.line(format!("  读 capabilities: 成功，{} 字节，耗时 {took:.1?}", text.len()));
            report.line(format!("    {text}"));
            match Capabilities::parse(text) {
                Ok(parsed) => report.line(format!(
                    "  解析: 型号 {:?}，MCCS {:?}，{} 个 VCP 代码",
                    parsed.model.as_deref().unwrap_or("?"),
                    parsed.mccs_version.as_deref().unwrap_or("?"),
                    parsed.vcp.len()
                )),
                Err(error) => report.problem(format!("capabilities 无法解析: {error}")),
            }
        }
        Err(error) => report.problem(format!("读 capabilities 失败，耗时 {took:.1?}: {error}")),
    }

    let list = resolve_inputs(capabilities.as_deref().ok(), &default_fallback());
    report.line(format!("  可用输入源 (来源: {:?}):", list.origin));
    for input in list.inputs {
        let marker = if current == Some(input.value) {
            "   <- 当前"
        } else {
            ""
        };
        report.line(format!("    {}{marker}", describe_input(input.value)));
    }
    current
}

/// The same reads through the worker thread the app uses.
fn inspect_through_worker(report: &mut Report, backend: std::sync::Arc<dyn DdcBackend>, displays: &[DisplayInfo]) {
    report.section("通过工作线程读取（主程序使用的路径）");
    let manager = Manager::new(backend, WorkerConfig::default());
    for display in displays {
        let worker = match manager.worker(&display.id) {
            Ok(worker) => worker,
            Err(error) => {
                report.problem(format!("{}: 无法启动工作线程: {error}", display.name));
                continue;
            }
        };
        for run in 1..=3 {
            let (result, took) = timed(|| worker.get_vcp(VCP_INPUT_SOURCE));
            match result {
                Ok(value) => report.line(format!(
                    "  {} 第{run}次: {}，耗时 {took:.1?}",
                    display.name,
                    describe_input(input_value(value))
                )),
                Err(error) => report.problem(format!("{} 第{run}次失败，耗时 {took:.1?}: {error}", display.name)),
            }
        }
    }
}

fn set_input(channel: &mut dyn DdcChannel, input: u8) -> (Result<(), ddc_core::Error>, Duration) {
    timed(|| channel.set_vcp(VCP_INPUT_SOURCE, input as u16))
}

/// Reads the input back after a write and compares it with what was
/// written. A display that is changing input does not answer for a couple of
/// seconds, so this waits and then tries several times. Anything other than
/// reading the expected input counts as a problem.
fn read_back(report: &mut Report, backend: &dyn DdcBackend, display: &DisplayInfo, expected: u8) {
    sleep(READ_BACK_WAIT);
    let mut last_error = None;
    for attempt in 1..=READ_BACK_ATTEMPTS {
        let (result, took) = timed(|| backend.open(&display.id).and_then(|mut c| c.get_vcp(VCP_INPUT_SOURCE)));
        match result {
            Ok(value) if input_value(value) == expected => {
                report.line(format!(
                    "  回读 第{attempt}次: 原始值 {:#06x} -> {}，与写入一致，耗时 {took:.1?}",
                    value.current,
                    describe_input(input_value(value))
                ));
                return;
            }
            Ok(value) => {
                report.line(format!(
                    "  回读 第{attempt}次: 原始值 {:#06x} -> {}，与写入的 {} 不一致，耗时 {took:.1?}",
                    value.current,
                    describe_input(input_value(value)),
                    describe_input(expected)
                ));
                last_error = Some(format!("读到的是 {}", describe_input(input_value(value))));
            }
            Err(error) => {
                report.line(format!("  回读 第{attempt}次: 读取失败，耗时 {took:.1?}: {error}"));
                last_error = Some(format!("读取失败: {error}"));
            }
        }
        sleep(READ_BACK_GAP);
    }
    report.problem(format!(
        "!!! 写入 {} 后回读不符（{}）。请看屏幕上实际显示的是哪个输入源，并记下来。",
        describe_input(expected),
        last_error.unwrap_or_default()
    ));
}

/// Asks which display to test when there are several. `None` if the answer
/// is not one of them.
fn choose_display(report: &mut Report, displays: &[DisplayInfo], currents: &[Option<u8>]) -> Option<usize> {
    report.line("  有多台显示器，切换测试只针对一台。");
    for (index, (display, current)) in displays.iter().zip(currents).enumerate() {
        let current = current.map_or_else(|| "读不到".to_string(), describe_input);
        report.line(format!(
            "    {}. {}  [{}]  当前: {current}",
            index + 1,
            display.name,
            display.id
        ));
    }
    print!("  请输入要测试的显示器编号，然后按回车（直接按回车 = 不做切换测试）: ");
    let _ = io::stdout().flush();
    let mut answer = String::new();
    let _ = io::stdin().read_line(&mut answer);
    let chosen = answer
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|n| (1..=displays.len()).contains(n));
    report.line(format!("  选择: {:?}", answer.trim()));
    chosen.map(|n| n - 1)
}

/// Switches one display away and back. This is the only code that writes.
fn switch_test(report: &mut Report, backend: &dyn DdcBackend, display: &DisplayInfo, original: Option<u8>, to: u8) {
    report.section(&format!("切换测试: {}  [{}]", display.name, display.id));
    let (away, back) = match original {
        // Already on the target: go to DisplayPort 1 and come back instead.
        Some(current) if current == to => (15, current),
        Some(current) => (to, current),
        None => {
            report.problem("没有读到当前输入源，跳过切换测试（不知道该切回哪里）");
            return;
        }
    };
    report.line(format!(
        "  计划: {} -> {} -> 等 {} 秒 -> {}",
        describe_input(back),
        describe_input(away),
        SWITCH_WAIT.as_secs(),
        describe_input(back)
    ));
    report.line("  如果画面没有自动回来: 用显示器上的按键切回，或在另一台电脑上切回。");

    match backend.open(&display.id) {
        Ok(mut channel) => {
            let (result, took) = set_input(channel.as_mut(), away);
            match result {
                Ok(()) => report.line(format!("  切到 {}: 命令已发出，耗时 {took:.1?}", describe_input(away))),
                Err(error) => {
                    report.problem(format!("切到 {} 失败，耗时 {took:.1?}: {error}", describe_input(away)));
                    return;
                }
            }
        }
        Err(error) => {
            report.problem(format!("打开 DDC 通道失败: {error}"));
            return;
        }
    }
    read_back(report, backend, display, away);

    let waited = READ_BACK_WAIT.as_secs();
    for remaining in (1..=SWITCH_WAIT.as_secs().saturating_sub(waited)).rev() {
        if remaining % 5 == 0 {
            report.line(format!("  等待中，还有 {remaining} 秒…"));
        }
        sleep(Duration::from_secs(1));
    }

    // While it shows the other input the display may be gone from this
    // computer's point of view, so look for it afresh on every attempt.
    for attempt in 1..=SWITCH_BACK_ATTEMPTS {
        let (listed, took) = timed(|| backend.enumerate());
        match &listed {
            Ok(list) => report.line(format!(
                "  切回 第{attempt}次: 枚举到 {} 台显示器 {:?}，耗时 {took:.1?}",
                list.len(),
                list.iter().map(|d| d.id.0.as_str()).collect::<Vec<_>>()
            )),
            Err(error) => report.line(format!("  切回 第{attempt}次: 枚举失败: {error}")),
        }
        match backend.open(&display.id) {
            Ok(mut channel) => {
                let (result, took) = set_input(channel.as_mut(), back);
                match result {
                    Ok(()) => {
                        report.line(format!("  切回 {}: 命令已发出，耗时 {took:.1?}", describe_input(back)));
                        drop(channel);
                        read_back(report, backend, display, back);
                        return;
                    }
                    Err(error) => report.line(format!("  切回 第{attempt}次: 写入失败，耗时 {took:.1?}: {error}")),
                }
            }
            Err(error) => report.line(format!("  切回 第{attempt}次: 打不开 DDC 通道: {error}")),
        }
        sleep(SWITCH_BACK_GAP);
    }
    report.problem("!!! 没能从这台电脑切回。请用显示器按键或另一台电脑切回，这是有用的测试结果。");
}

fn run(options: &Options, report: &mut Report) {
    report.line(format!("DisplaySwitch 诊断程序 {}", env!("CARGO_PKG_VERSION")));
    for line in system_description() {
        report.line(line);
    }
    report.line(match options.switch_to {
        None => "模式: 只读（不会改变显示器设置）".to_string(),
        Some(to) => format!("模式: 只读 + 切换测试（目标 {}）", describe_input(to)),
    });

    let backend = match default_backend() {
        Ok(backend) => backend,
        Err(error) => {
            report.problem(format!("这个系统没有可用的 DDC 后端: {error}"));
            return;
        }
    };

    report.section("系统报告的显示设备");
    let notes = backend.diagnostics();
    if notes.is_empty() {
        report.line("  (这个系统没有额外信息)");
    }
    for note in notes {
        report.line(format!("  {note}"));
    }

    report.section("枚举显示器");
    let (displays, took) = timed(|| backend.enumerate());
    let displays = match displays {
        Ok(displays) => displays,
        Err(error) => {
            report.problem(format!("枚举失败，耗时 {took:.1?}: {error}"));
            return;
        }
    };
    report.line(format!("  找到 {} 台，耗时 {took:.1?}", displays.len()));
    for display in &displays {
        report.line(format!(
            "  - {}  [{}]  厂商 {:?} 型号码 {:#06x} 序列号 {:#010x}",
            display.name, display.id, display.manufacturer, display.product_code, display.serial_number
        ));
        report.line(format!(
            "      连接位置: {}  别名: {}",
            display.location.as_deref().unwrap_or("(未知)"),
            display
                .alias
                .as_ref()
                .map_or("(无)".to_string(), |alias| alias.to_string())
        ));
        if display.ambiguous {
            report.problem(format!(
                "{} 与另一台相同的显示器无法区分，程序不会控制它们",
                display.name
            ));
        }
    }
    if displays.is_empty() {
        report.problem("没有找到支持 DDC/CI 的显示器");
        return;
    }

    let currents: Vec<Option<u8>> = displays
        .iter()
        .map(|display| inspect(report, backend.as_ref(), display))
        .collect();
    inspect_through_worker(report, backend.clone(), &displays);

    if let Some(to) = options.switch_to {
        // Exactly one display is ever written to.
        let chosen = match &options.display {
            Some(id) => {
                let found = displays.iter().position(|d| &d.id.0 == id);
                if found.is_none() {
                    report.problem(format!("没有找到 ID 为 {id} 的显示器，不做切换测试"));
                }
                found
            }
            None if displays.len() == 1 => Some(0),
            None => {
                report.section("切换测试: 选择显示器");
                let chosen = choose_display(report, &displays, &currents);
                if chosen.is_none() {
                    report.line("  没有选择显示器，不做切换测试。");
                }
                chosen
            }
        };
        if let Some(index) = chosen {
            switch_test(report, backend.as_ref(), &displays[index], currents[index], to);
        }
    }
}

fn main() {
    let options = match parse_args() {
        Ok(Some(options)) => options,
        Ok(None) => return println!("{USAGE}"),
        Err(message) => {
            eprintln!("{message}\n\n{USAGE}");
            std::process::exit(2);
        }
    };

    let file = File::create(&options.log).and_then(|mut file| {
        // A byte-order mark makes Windows Notepad read the Chinese text correctly.
        file.write_all("\u{FEFF}".as_bytes())?;
        Ok(file)
    });
    let log_error = file.as_ref().err().map(|e| e.to_string());
    let mut report = Report {
        file: file.ok(),
        problems: 0,
    };
    if let Some(error) = log_error {
        report.problem(format!("无法创建日志文件 {}: {error}", options.log.display()));
    }

    run(&options, &mut report);

    report.section("结束");
    report.line(format!("发现的问题数: {}", report.problems));
    report.line(format!("日志文件: {}", options.log.display()));
    report.line("请把这个日志文件带回。");

    if options.pause {
        println!("\n按回车键关闭窗口…");
        let _ = io::stdin().read_line(&mut String::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_survives_a_non_utf8_code_page() {
        // "Microsoft Windows [版本 10.0.26200.9974]" as a GBK console prints it.
        let gbk = b"\r\nMicrosoft Windows [\xb0\xe6\xb1\xbe 10.0.26200.9974]\r\n";
        assert_eq!(windows_version(gbk), "10.0.26200.9974");
        assert_eq!(
            windows_version(b"Microsoft Windows [Version 10.0.26100.33828]"),
            "10.0.26100.33828"
        );
        assert_eq!(windows_version(b""), "?");
    }
}
