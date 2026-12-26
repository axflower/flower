#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::ExitCode;

use flower::engine::CandidatePreference;
use flower::user_dictionary::{DictionaryStore, WordAction};

#[path = "../startup.rs"]
mod startup;

#[cfg(windows)]
#[path = "flower-settings/maintenance.rs"]
mod maintenance;

#[cfg(target_os = "windows")]
#[path = "../ai/inference.rs"]
mod ai_inference;

const USAGE: &str = "Flower 设置程序

用法：
  flower-settings
  flower-settings --help
  flower-settings --writing
  flower-settings --start-input-method
  flower-settings --set-default
  flower-settings --check-update
  flower-settings --update-lexicon
  flower-settings --startup-input-method
  flower-settings --enable-startup
  flower-settings --disable-startup
  flower-settings ai probe <bundle-directory>
  flower-settings dictionary status
  flower-settings dictionary backup <new-file.flowerbak>
  flower-settings dictionary check-backup <file.flowerbak>
  flower-settings dictionary restore <file.flowerbak> --replace
  flower-settings dictionary check-import <path> [--domain <name>]
  flower-settings dictionary import <path> [--domain <name>]
  flower-settings dictionary export <path> [--domain <name>]
  flower-settings dictionary remove <canonical-pinyin> <text> [--domain <name>]
  flower-settings dictionary domain <name> on|off
  flower-settings dictionary learning on|off
  flower-settings dictionary pause-history on|off
  flower-settings dictionary word <add|pin|lower|hide|reset|forget|delete> <canonical-pinyin> <text>
  flower-settings dictionary clear-learning
  flower-settings unicode U+<hex>

无参数打开设置窗口。词典管理仅操作当前用户本地数据，不提权。
--check-update 询问一次后自动下载、校验并在原目录更新，成功后清理旧版本目录。
--update-lexicon 只更新可独立升级的词库包，保存到当前用户数据目录。
--writing 打开在线帮写面板，需在模型 API 设置中配置地址、协议、模型 ID 和密钥。
先在设置 → AI 功能勾选“在线写作”（默认关闭），保存开关立即生效，无需重切Flower。
更换模型仍需重新切换Flower读取新模型快照。
润色还须子开关开启；选中文字按 Ctrl+Shift+2 查看候选浮层，可在设置关闭。
扩写：选中1–500字按 Ctrl+Shift+3，选择约100–2000字，生成预览后明确替换原选区。
帮写/润色/扩写快捷键可直接按键录入，默认 Ctrl+Shift+1 / Ctrl+Shift+2 / Ctrl+Shift+3。
面板不自动联网生成，不读取剪贴板；独立启动时只提供手动输入和复制。
backup 创建完整词典备份，含未加密的学习历史，请妥善保管。
check-backup 只检查备份。restore --replace 会替换当前词典并先为现有词典保留恢复副本。
check-import 预检导入数量和容量，不写入词典。重复词以文件中的最后一行为准。
导入/导出使用三列 TSV（拼音、文字、正整数权重）；读音以单引号分音。
选词顺序默认本地保存；成功选中前移一位，完整逐段组词可记忆。
关闭学习会停止新增。清空会删除自动词和排序，保留手工个人词条及专业词库。
pause-history on 暂停学习并在输入时隐藏历史，off 恢复原设置。
word forget 只清除该读音下的自动学习，保留手工词和置顶、降权或隐藏设置。
修改后请重新切换到 Flower 输入法使设置生效。";

#[derive(Debug, PartialEq)]
enum Command {
    Gui,
    Writing,
    StartInputMethod,
    SetDefault,
    CheckUpdate,
    UpdateLexicon,
    MigrateStartup(PathBuf),
    StartupInputMethod,
    EnableStartup,
    DisableStartup,
    AiServer,
    AiProbe(PathBuf),
    Help,
    Unicode(char),
    Status,
    Backup(PathBuf),
    CheckBackup(PathBuf),
    Restore(PathBuf),
    CheckImport(PathBuf, Option<String>),
    Import(PathBuf, Option<String>),
    Export(PathBuf, Option<String>),
    Remove(String, String, Option<String>),
    Domain(String, bool),
    Learning(bool),
    PauseHistory(bool),
    ClearLearning,
    Word(WordAction, String, String),
}

fn text(value: &OsStr) -> Result<String, String> {
    value
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| "命令、词语和域名必须是有效 Unicode。".to_owned())
}

fn switch(value: &OsStr) -> Result<bool, String> {
    match value.to_str() {
        Some("on") => Ok(true),
        Some("off") => Ok(false),
        _ => Err("开关参数只能是 on 或 off。".to_owned()),
    }
}

fn domain(args: &[OsString]) -> Result<Option<String>, String> {
    match args {
        [] => Ok(None),
        [flag, name] if flag == "--domain" => {
            let name = text(name)?;
            if name.is_empty() {
                return Err("域名不能为空。".to_owned());
            }
            Ok(Some(name))
        }
        _ => Err("可选参数必须为 --domain <name>。".to_owned()),
    }
}

fn unicode_scalar(value: &str) -> Result<char, String> {
    let invalid = || "码点必须为 U+<十六进制>，且为非控制字符的 Unicode 标量。".to_owned();
    let hex = value.strip_prefix("U+").ok_or_else(invalid)?;
    if hex.is_empty() || hex.len() > 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let scalar = u32::from_str_radix(hex, 16)
        .ok()
        .and_then(char::from_u32)
        .ok_or_else(invalid)?;
    if scalar.is_control() {
        return Err(invalid());
    }
    Ok(scalar)
}

fn parse(args: &[OsString]) -> Result<Command, String> {
    match args {
        [] => Ok(Command::Gui),
        [arg] if arg == "--writing" => Ok(Command::Writing),
        [arg] if arg == "--start-input-method" => Ok(Command::StartInputMethod),
        [arg] if arg == "--set-default" => Ok(Command::SetDefault),
        [arg] if arg == "--check-update" => Ok(Command::CheckUpdate),
        [arg] if arg == "--update-lexicon" => Ok(Command::UpdateLexicon),
        [arg, old] if arg == "--migrate-startup" && PathBuf::from(old).is_absolute() => {
            Ok(Command::MigrateStartup(old.into()))
        }
        [arg] if arg == "--startup-input-method" => Ok(Command::StartupInputMethod),
        [arg] if arg == "--enable-startup" => Ok(Command::EnableStartup),
        [arg] if arg == "--disable-startup" => Ok(Command::DisableStartup),
        [arg] if arg == "--ai-server" => Ok(Command::AiServer),
        [cmd, op, path] if cmd == "ai" && op == "probe" && !path.is_empty() => {
            Ok(Command::AiProbe(PathBuf::from(path)))
        }
        [arg] if arg == "--help" || arg == "-h" => Ok(Command::Help),
        [cmd, value] if cmd == "unicode" => Ok(Command::Unicode(unicode_scalar(&text(value)?)?)),
        [cmd, rest @ ..] if cmd == "dictionary" => match rest {
            [op] if op == "status" => Ok(Command::Status),
            [op, path] if op == "backup" && !path.is_empty() => Ok(Command::Backup(path.into())),
            [op, path] if op == "check-backup" && !path.is_empty() => {
                Ok(Command::CheckBackup(path.into()))
            }
            [op, path, flag] if op == "restore" && !path.is_empty() && flag == "--replace" => {
                Ok(Command::Restore(path.into()))
            }
            [op, action, pinyin, word] if op == "word" => {
                let action = match text(action)?.as_str() {
                    "add" => WordAction::Add,
                    "pin" => WordAction::Prefer(CandidatePreference::Pin),
                    "lower" => WordAction::Prefer(CandidatePreference::Lower),
                    "hide" => WordAction::Prefer(CandidatePreference::Hide),
                    "reset" => WordAction::Reset,
                    "forget" => WordAction::Forget,
                    "delete" => WordAction::Delete,
                    _ => return Err("个人词操作无效。".to_owned()),
                };
                Ok(Command::Word(action, text(pinyin)?, text(word)?))
            }
            [op] if op == "clear-learning" => Ok(Command::ClearLearning),
            [op, value] if op == "pause-history" => Ok(Command::PauseHistory(switch(value)?)),
            [op, value] if op == "learning" => Ok(Command::Learning(switch(value)?)),
            [op, name, value] if op == "domain" => {
                let name = text(name)?;
                if name.is_empty() {
                    return Err("域名不能为空。".to_owned());
                }
                Ok(Command::Domain(name, switch(value)?))
            }
            [op, path, tail @ ..] if op == "import" || op == "export" || op == "check-import" => {
                if path.is_empty() {
                    return Err("文件路径不能为空。".to_owned());
                }
                let name = domain(tail)?;
                if op == "check-import" {
                    Ok(Command::CheckImport(PathBuf::from(path), name))
                } else if op == "import" {
                    Ok(Command::Import(PathBuf::from(path), name))
                } else {
                    Ok(Command::Export(PathBuf::from(path), name))
                }
            }
            [op, pinyin, word, tail @ ..] if op == "remove" => {
                Ok(Command::Remove(text(pinyin)?, text(word)?, domain(tail)?))
            }
            _ => Err("词典子命令或参数无效。".to_owned()),
        },
        _ => Err("不支持的命令或参数。".to_owned()),
    }
}

#[cfg(target_os = "windows")]
fn require_non_elevated() -> Result<(), String> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .map_err(|e| e.to_string())?;
        let mut elevation = TOKEN_ELEVATION::default();
        let mut returned = 0;
        let result = GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        );
        let _ = CloseHandle(token);
        result.map_err(|e| e.to_string())?;
        if returned != std::mem::size_of::<TOKEN_ELEVATION>() as u32
            || elevation.TokenIsElevated != 0
        {
            return Err("启动 Flower 拒绝提升令牌；请由原始普通用户运行。".into());
        }
    }
    Ok(())
}

fn start_input_method() -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        require_non_elevated()?;
        flower::platform::registration::enable().map_err(|e| e.to_string())?;
        println!("已为当前用户启用 Flower，请按 Win+Space 手动切换；尚未切换当前焦点的输入法。");
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    Err("启动 Flower 输入法仅支持 Windows 10/11 x64。".to_owned())
}

fn execute(command: Command) -> Result<(), String> {
    match command {
        Command::MigrateStartup(previous) => {
            #[cfg(windows)]
            {
                require_non_elevated()?;
                let current =
                    flower::platform::registration::validate_current_settings_installation()?;
                return startup::migrate_previous(&previous, &current);
            }
            #[cfg(not(windows))]
            {
                let _ = previous;
                return Err("仅支持 Windows".into());
            }
        }
        Command::SetDefault | Command::CheckUpdate => {
            #[cfg(windows)]
            return maintenance::run(command == Command::SetDefault);
            #[cfg(not(windows))]
            return Err("此操作仅支持 Windows。".into());
        }
        Command::UpdateLexicon => {
            #[cfg(windows)]
            return maintenance::run_lexicon();
            #[cfg(not(windows))]
            return Err("此操作仅支持 Windows。".into());
        }
        Command::StartupInputMethod | Command::EnableStartup | Command::DisableStartup => {
            #[cfg(windows)]
            {
                require_non_elevated()?;
                let path =
                    flower::platform::registration::validate_current_settings_installation()?;
                return match command {
                    Command::StartupInputMethod => flower::platform::registration::enable()
                        .map(|_| ())
                        .map_err(|e| e.to_string()),
                    Command::EnableStartup => startup::set(&path, true),
                    Command::DisableStartup => startup::set(&path, false),
                    _ => unreachable!(),
                };
            }
            #[cfg(not(windows))]
            return Err("自启动仅支持 Windows。".into());
        }
        Command::AiServer => {
            #[cfg(target_os = "windows")]
            {
                require_non_elevated()?;
                return ai_inference::run_server();
            }
            #[cfg(not(target_os = "windows"))]
            return Err("离线 AI 仅支持 Windows x64。".to_owned());
        }
        Command::AiProbe(bundle) => {
            #[cfg(target_os = "windows")]
            {
                use std::io::Read;
                require_non_elevated()?;
                let mut input = String::new();
                std::io::stdin()
                    .take(4097)
                    .read_to_string(&mut input)
                    .map_err(|_| "无法读取测试输入。")?;
                if input.len() > 4096 {
                    return Err("测试输入过长。".into());
                }
                let corrected = ai_inference::probe(&bundle, input.trim_end_matches(['\r', '\n']))?;
                println!(
                    "{}",
                    serde_json::to_string(&flower::ai::Response {
                        id: 0,
                        corrected,
                        reading: String::new()
                    })
                    .map_err(|_| "无法序列化测试结果。")?
                );
                return Ok(());
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = bundle;
                return Err("离线 AI 仅支持 Windows x64。".to_owned());
            }
        }
        Command::StartInputMethod => return start_input_method(),
        Command::CheckBackup(path) => {
            let data = DictionaryStore::inspect_backup(&path).map_err(|e| e.to_string())?;
            println!(
                "备份校验通过。个人词 {} 条，专业词库 {} 个，自动词 {} 条，排序记录 {} 条。",
                data.entries.len(),
                data.domains.len(),
                data.auto_phrases.len(),
                data.rankings.len()
            );
            return Ok(());
        }
        Command::Help => {
            println!("{USAGE}");
            return Ok(());
        }
        Command::Unicode(scalar) => {
            print!("{scalar}");
            return Ok(());
        }
        Command::Gui => {
            #[cfg(target_os = "windows")]
            {
                // 上次更新没删掉的旧版本目录在这里再清一次；不是完整安装时自动跳过。
                maintenance::clean_installed_versions();
                return flower::platform::settings_ui::run_settings_app();
            }
            #[cfg(not(target_os = "windows"))]
            return Err("Flower 设置窗口目前仅支持 Windows 10/11 x64。".to_owned());
        }
        Command::Writing => {
            #[cfg(target_os = "windows")]
            {
                return flower::platform::writing_ui::run_writing_app(
                    flower::writing::Task::draft(),
                );
            }
            #[cfg(not(target_os = "windows"))]
            return Err("Flower 在线写作窗口目前仅支持 Windows 10/11 x64。".to_owned());
        }
        _ => {}
    }
    let store = DictionaryStore::for_current_user().map_err(|e| e.to_string())?;
    let result = match command {
        Command::Status => {
            let data = store.load().map_err(|e| e.to_string())?;
            println!(
                "格式版本：{}\n代次：{}\n记住选词顺序：{}\n暂停学习并隐藏历史：{}\n个人词条：{}\n排序作用域：{}\n自动记忆词语：{}",
                data.schema_version,
                data.generation,
                if data.adaptive_ranking_enabled {
                    "开启"
                } else {
                    "关闭"
                },
                if data.history_paused { "是" } else { "否" },
                data.entries.len(),
                data.rankings.len(),
                data.auto_phrases.len()
            );
            for item in data.domains {
                println!(
                    "专业词库：{}（{}，{} 条）",
                    item.name,
                    if item.enabled { "启用" } else { "停用" },
                    item.entries.len()
                );
            }
            return Ok(());
        }
        Command::Backup(path) => {
            store.backup(&path).map_err(|e| e.to_string())?;
            println!("已备份完整词典。文件含未加密的学习历史，请妥善保管。");
            return Ok(());
        }
        Command::Restore(path) => {
            if let Some(recovery) = store.restore_backup(&path).map_err(|e| e.to_string())? {
                println!("恢复前的词典已另存至 {}", recovery.display());
            }
            Ok(())
        }
        Command::CheckImport(path, name) => {
            let preview = store
                .preview_import(&path, name.as_deref())
                .map_err(|e| e.to_string())?;
            println!("{}仅预检，未写入。", preview.report());
            return Ok(());
        }
        Command::Import(path, name) => {
            let preview = store
                .preview_import(&path, name.as_deref())
                .map_err(|e| e.to_string())?;
            let report = store.apply_import(preview).map_err(|e| e.to_string())?;
            println!("{report}");
            if report.changed() {
                println!("已导入。新建的专业词库需先启用，再重新切换到 Flower。");
            }
            return Ok(());
        }
        Command::Export(path, name) => store.export_tsv(&path, name.as_deref()),
        Command::Remove(pinyin, word, name) => store.remove_entry(&pinyin, &word, name.as_deref()),
        Command::Domain(name, enabled) => store.set_domain_enabled(&name, enabled),
        Command::Learning(enabled) => store.set_learning_enabled(enabled),
        Command::PauseHistory(paused) => store.set_history_paused(paused),
        Command::Word(action, pinyin, word) => store.manage_word(&pinyin, &word, action),
        Command::ClearLearning => store.clear_learning(),
        _ => unreachable!(),
    };
    result.map_err(|e| e.to_string())?;
    println!("操作完成。修改后请重新切换到 Flower 输入法使设置生效。");
    Ok(())
}

#[cfg(any(target_os = "windows", test))]
fn wants_cli_console(command: &Result<Command, String>, silent: bool) -> bool {
    !silent
        && !matches!(
            command,
            Ok(Command::Gui
                | Command::Writing
                | Command::AiServer
                | Command::StartInputMethod
                | Command::SetDefault
                | Command::CheckUpdate
                | Command::UpdateLexicon
                | Command::MigrateStartup(_)
                | Command::StartupInputMethod
                | Command::EnableStartup
                | Command::DisableStartup)
        )
}

#[cfg(target_os = "windows")]
fn prepare_command_console(command: &Result<Command, String>, silent: bool) {
    use windows::Win32::System::Console::{
        AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };

    if !wants_cli_console(command, silent) {
        return;
    }
    // Keep explicitly inherited pipes/files (including CLI tests and AI probes)
    // intact. A GUI-subsystem executable must not allocate a console just to
    // print help; only an existing parent console may be attached.
    let has_output = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
        .into_iter()
        .any(|kind| unsafe { GetStdHandle(kind) }.is_ok_and(|handle| !handle.is_invalid()));
    if !has_output {
        let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let command = parse(&args);
    // Even malformed login invocations must never show UI or print user paths.
    let silent = args.iter().any(|arg| arg == "--startup-input-method");
    #[cfg(target_os = "windows")]
    prepare_command_console(&command, silent);
    // Only the interactive "set as the default input method" request reports a
    // failure in a dialog. The installer drives --enable-startup and
    // --disable-startup in the background: a startup entry left by another
    // installation must never stop an installation with a message box, so those
    // two only leave their exit code for the installer log.
    let only_start = matches!(&command, Ok(Command::StartInputMethod));
    match command.and_then(execute) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if silent {
                return ExitCode::FAILURE;
            }
            eprintln!("Flower 设置程序失败：{error}\n\n{USAGE}");
            if only_start {
                #[cfg(target_os = "windows")]
                unsafe {
                    use windows::core::w;
                    use windows::Win32::UI::WindowsAndMessaging::{
                        MessageBoxW, MB_ICONERROR, MB_OK,
                    };
                    MessageBoxW(
                        None,
                        w!("Flower 操作失败。请以普通用户身份运行，确认本次安装完整且没有其他安装的自启动项；未更改默认输入法。"),
                        w!("Flower 启动失败"),
                        MB_OK | MB_ICONERROR,
                    );
                }
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gui_and_background_modes_never_request_a_console() {
        for mode in [
            Command::Gui,
            Command::Writing,
            Command::AiServer,
            Command::StartInputMethod,
            Command::SetDefault,
            Command::CheckUpdate,
            Command::UpdateLexicon,
            Command::MigrateStartup(PathBuf::new()),
            Command::StartupInputMethod,
            Command::EnableStartup,
            Command::DisableStartup,
        ] {
            assert!(!wants_cli_console(&Ok(mode), false));
        }
        assert!(wants_cli_console(&Ok(Command::Help), false));
        assert!(wants_cli_console(&Err("invalid command".into()), false));
        assert!(!wants_cli_console(&Err("invalid startup".into()), true));
    }
    fn command(args: &[&str]) -> Result<Command, String> {
        parse(&args.iter().map(OsString::from).collect::<Vec<_>>())
    }
    #[test]
    fn strict_arguments() {
        for (flag, expected) in [
            ("--writing", Command::Writing),
            ("--startup-input-method", Command::StartupInputMethod),
            ("--enable-startup", Command::EnableStartup),
            ("--disable-startup", Command::DisableStartup),
        ] {
            assert_eq!(command(&[flag]).unwrap(), expected);
            assert!(command(&[flag, "extra"]).is_err());
            assert!(command(&[flag, "--help"]).is_err());
            assert!(command(&[flag, flag]).is_err());
        }
        assert_eq!(command(&[]).unwrap(), Command::Gui);
        assert!(command(&["--polish"]).is_err());
        assert_eq!(
            command(&["--start-input-method"]).unwrap(),
            Command::StartInputMethod
        );
        assert!(command(&["--start-input-method", "extra"]).is_err());
        for (flag, mode) in [
            ("--set-default", Command::SetDefault),
            ("--check-update", Command::CheckUpdate),
            ("--update-lexicon", Command::UpdateLexicon),
        ] {
            assert_eq!(command(&[flag]).unwrap(), mode);
            assert!(command(&[flag, "extra"]).is_err());
        }
        assert!(command(&["--migrate-startup", "relative"]).is_err());
        assert!(command(&["--start-input-method", "--help"]).is_err());
        assert_eq!(command(&["--ai-server"]).unwrap(), Command::AiServer);
        assert!(command(&["--ai-server", "extra"]).is_err());
        assert_eq!(
            command(&["ai", "probe", "fixed-bundle"]).unwrap(),
            Command::AiProbe(PathBuf::from("fixed-bundle"))
        );
        assert!(command(&["ai", "probe"]).is_err());
        assert!(command(&["dictionary", "status", "--help"]).is_err());
        assert_eq!(
            command(&["dictionary", "backup", "name.flowerbak"]).unwrap(),
            Command::Backup("name.flowerbak".into())
        );
        assert_eq!(
            command(&["dictionary", "check-backup", "name.flowerbak"]).unwrap(),
            Command::CheckBackup("name.flowerbak".into())
        );
        assert_eq!(
            command(&["dictionary", "restore", "name.flowerbak", "--replace"]).unwrap(),
            Command::Restore("name.flowerbak".into())
        );
        assert!(command(&["dictionary", "restore", "name.flowerbak"]).is_err());
        assert!(command(&["dictionary", "restore", "", "--replace"]).is_err());
        assert!(command(&["dictionary", "restore", "a", "--force"]).is_err());
        assert!(command(&["dictionary", "backup", "a", "--replace"]).is_err());
        assert!(command(&["dictionary", "check-backup", ""]).is_err());
        assert!(command(&["--help", "extra"]).is_err());
        assert!(command(&["dictionary", "learning", "yes"]).is_err());
        assert_eq!(
            command(&["dictionary", "pause-history", "on"]).unwrap(),
            Command::PauseHistory(true)
        );
        assert_eq!(
            command(&["dictionary", "pause-history", "off"]).unwrap(),
            Command::PauseHistory(false)
        );
        assert!(command(&["dictionary", "pause-history", "yes"]).is_err());
        assert!(command(&["dictionary", "pause-history", "on", "off"]).is_err());
        assert_eq!(
            command(&["dictionary", "word", "forget", "hui'yi", "会议"]).unwrap(),
            Command::Word(WordAction::Forget, "hui'yi".into(), "会议".into())
        );
        assert!(command(&["dictionary", "word", "forget", "hui'yi"]).is_err());
        assert!(command(&["dictionary", "import", "a.tsv", "--domain"]).is_err());
        assert_eq!(
            command(&["dictionary", "check-import", "a.tsv", "--domain", "医学"]).unwrap(),
            Command::CheckImport("a.tsv".into(), Some("医学".into()))
        );
        assert!(command(&["dictionary", "check-import", "a.tsv", "--domain"]).is_err());
        assert!(command(&["dictionary", "check-import", ""]).is_err());
        assert_eq!(
            command(&["dictionary", "remove", "ni'hao", "你好", "--domain", "医学"]).unwrap(),
            Command::Remove("ni'hao".into(), "你好".into(), Some("医学".into()))
        );
    }
    #[test]
    fn unicode_validation() {
        assert_eq!(unicode_scalar("U+20000").unwrap(), '\u{20000}');
        for value in [
            "U+D800", "U+110000", "U+0000", "U+007F", "U+009F", "U+", "U+-1", "20000",
        ] {
            assert!(unicode_scalar(value).is_err(), "{value}");
        }
    }
    #[cfg(windows)]
    #[test]
    fn non_unicode_paths_are_preserved() {
        use std::os::windows::ffi::OsStringExt;
        let path = OsString::from_wide(&[0xd800, 0x2e, 0x74]);
        assert_eq!(
            parse(&["dictionary".into(), "import".into(), path.clone()]).unwrap(),
            Command::Import(PathBuf::from(path.clone()), None)
        );
        assert!(parse(&["dictionary".into(), "domain".into(), path, "on".into()]).is_err());
    }
}
