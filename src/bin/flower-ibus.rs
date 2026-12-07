use std::process::ExitCode;

#[cfg(target_os = "linux")]
#[path = "ibus/linux.rs"]
mod linux;

fn main() -> ExitCode {
    const USAGE: &str = "用法：flower-ibus --ibus\n通常由 IBus 根据组件描述启动。";
    let mut args = std::env::args_os().skip(1);
    let arg = args.next();
    if args.next().is_none() {
        match arg.as_deref().and_then(|arg| arg.to_str()) {
            Some("--help" | "-h") => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            #[cfg(target_os = "linux")]
            Some("--ibus") => return linux::run(),
            _ => {}
        }
    }
    eprintln!("{USAGE}");
    ExitCode::FAILURE
}
