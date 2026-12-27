// Start as administrator at sign-in, without Windows asking each time: a task in
// Windows' Task Scheduler ("Ping Island") instead of the usual Run entry. The kill
// switch, blocked apps and exact app usage all need administrator.
//
// Making or removing the task needs administrator itself. A normal copy starts this
// exe once more as administrator with --task-on / --task-off (Windows asks), which
// does just that and quits; see helper().

use super::*;
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};

const TASK: &str = "Ping Island";
const WAIT_MS: u32 = 20_000; // for the helper to finish (the prompt itself isn't counted)

fn this_exe() -> String {
    std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default()
}

/// The task is there and starts this exe (not one that has since been moved away).
pub fn on() -> bool {
    let made_for = CONFIG.lock().unwrap().admin_start.clone();
    !made_for.is_empty() && made_for == this_exe()
}

/// Makes or removes the task, and the Run entry the other way round, so the widget
/// starts once either way. False if Windows' prompt was declined or it failed.
pub fn set(on: bool) -> bool {
    let ok = if apps::exact() { change_task(on) } else { helper(if on { "--task-on" } else { "--task-off" }) };
    if ok {
        let mut cfg = CONFIG.lock().unwrap().clone();
        cfg.admin_start = if on { this_exe() } else { String::new() };
        *CONFIG.lock().unwrap() = cfg.clone();
        save_config(&cfg);
        set_autostart(!on);
    }
    ok
}

/// Runs this exe as administrator for one small job (Windows asks first) and waits
/// for it. True if it was allowed and worked.
pub fn helper(job: &str) -> bool {
    run("runas", &this_exe(), &format!("{job} {}", files::arg())) == Some(0)
}

/// Started as such a helper: do the job. None = a normal start.
pub fn helper_job() -> Option<i32> {
    let ok = match std::env::args().nth(1)?.as_str() {
        "--task-on" => change_task(true),
        "--task-off" => change_task(false),
        "--unblock" => killswitch::remove_kept(),
        _ => return None,
    };
    Some(if ok { 0 } else { 1 })
}

fn change_task(on: bool) -> bool {
    if !on {
        return schtasks(&format!("/Delete /F /TN \"{TASK}\""));
    }
    // From a file: only the full form can say "no time limit" and "on battery too".
    let file = std::env::temp_dir().join(format!("pingisland-task-{}.xml", std::process::id()));
    let bytes: Vec<u8> = std::iter::once(0xFEFFu16).chain(task_xml().encode_utf16()).flat_map(u16::to_le_bytes).collect();
    if std::fs::write(&file, bytes).is_err() {
        return false;
    }
    let ok = schtasks(&format!("/Create /F /TN \"{TASK}\" /XML \"{}\"", file.display()));
    let _ = std::fs::remove_file(&file);
    ok
}

fn task_xml() -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let var = |n: &str| std::env::var(n).unwrap_or_default();
    let user = esc(&format!("{}\\{}", var("USERDOMAIN"), var("USERNAME")));
    let exe = esc(&this_exe());
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Starts Ping Island as administrator at sign-in (for its kill switch).</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{exe}</Command></Exec></Actions>
</Task>
"#
    )
}

fn schtasks(args: &str) -> bool {
    let mut dir = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(dir.as_mut_ptr(), dir.len() as u32) } as usize;
    let exe = format!("{}\\schtasks.exe", String::from_utf16_lossy(&dir[..n.min(dir.len())]));
    run("open", &exe, args) == Some(0)
}

/// Starts a program hidden, waits for it, and gives its exit code.
fn run(verb: &str, file: &str, args: &str) -> Option<u32> {
    let (verb, file, args) = (wide(verb), wide(file), wide(args));
    unsafe {
        let mut info: SHELLEXECUTEINFOW = zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = args.as_ptr();
        info.nShow = SW_HIDE;
        if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
            return None;
        }
        let mut code = 1u32;
        let done = WaitForSingleObject(info.hProcess, WAIT_MS) == 0;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        done.then_some(code)
    }
}
