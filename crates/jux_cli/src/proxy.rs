//! Quick dispatch for the hardlink names installed by `jux jdk setup-proxies`.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result};
use jux_cache::JuxDirs;
use jux_jdk::JdkManager;

const X_ALIAS: &str = "juxx";

const TOOLS: &[&str] = &[
    "java",
    "javac",
    "jar",
    "javadoc",
    "jshell",
    "jdeps",
    "jcmd",
    "jfr",
    "javap",
    "jps",
    "jstack",
    "jmap",
    "jinfo",
    "jstat",
    "keytool",
    "jlink",
    "jmod",
    "jpackage",
    "serialver",
    "rmiregistry",
];

fn tool_name(argv0: &OsStr) -> Option<&'static str> {
    let name = Path::new(argv0).file_name()?.to_str()?;
    #[cfg(windows)]
    let name = if name
        .get(name.len().saturating_sub(4)..)
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(".exe"))
    {
        &name[..name.len() - 4]
    } else {
        name
    };
    TOOLS.iter().copied().chain([X_ALIAS]).find(|tool| {
        if cfg!(windows) {
            tool.eq_ignore_ascii_case(name)
        } else {
            *tool == name
        }
    })
}

pub(crate) fn try_dispatch_argv0() -> Option<ExitCode> {
    let mut args = env::args_os();
    let tool = tool_name(&args.next()?)?;
    if tool == X_ALIAS {
        return Some(crate::x_cmd::argv0(args));
    }
    let result = (|| {
        let first = args.next();
        let (spec, first) = match first.as_deref() {
            Some(arg) if arg.as_encoded_bytes().starts_with(b"+") => {
                let arg = arg.to_str().context("toolchain spec must be valid UTF-8")?;
                (Some(&arg[1..]), None)
            }
            _ => (None, first.as_deref()),
        };
        let cwd = env::current_dir()?;
        let executable = JdkManager::discover()?.resolve_tool(&cwd, spec, tool)?;
        let mut command = Command::new(&executable);
        command.args(first).args(args);
        if let Some(home) = executable.parent().and_then(Path::parent) {
            command.env("JAVA_HOME", home);
        }
        execute(&mut command).with_context(|| format!("cannot run {}", executable.display()))
    })();
    Some(match result {
        Ok(code) => code,
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "jux {tool}: {error:#}");
            ExitCode::from(2)
        }
    })
}

#[cfg(unix)]
fn execute(command: &mut Command) -> io::Result<ExitCode> {
    use std::os::unix::process::CommandExt;
    Err(command.exec())
}

#[cfg(windows)]
fn execute(command: &mut Command) -> io::Result<ExitCode> {
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler,
    };

    unsafe extern "system" fn ignore_interrupt(event: u32) -> i32 {
        i32::from(matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT))
    }

    // SAFETY: the callback uses the console ABI, is static, and touches no shared state.
    if unsafe { SetConsoleCtrlHandler(Some(ignore_interrupt), 1) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let status = command.status()?;
    std::process::exit(status.code().unwrap_or(1));
}

pub(crate) fn setup_proxy_links() -> Result<PathBuf> {
    let executable = env::current_exe()?.canonicalize()?;
    let bin = JuxDirs::discover()?.bin_dir();
    fs::create_dir_all(&bin).with_context(|| format!("cannot create {}", bin.display()))?;
    let mut missing = Vec::new();
    for tool in TOOLS.iter().copied().chain([X_ALIAS]) {
        let link = bin.join(format!("{tool}{}", env::consts::EXE_SUFFIX));
        match fs::symlink_metadata(&link) {
            Ok(_) if same_file::is_same_file(&executable, &link).unwrap_or(false) => (),
            Ok(metadata) if metadata.is_file() && copy_matches(&executable, &link)? => (),
            Ok(_) => anyhow::bail!("will not replace existing {}", link.display()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => missing.push(link),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot inspect {}", link.display()));
            }
        }
    }
    for link in missing {
        jux_cache::materialize_executable_link(&executable, &link)
            .with_context(|| format!("cannot create proxy {}", link.display()))?;
    }
    Ok(bin)
}

fn copy_matches(source: &Path, target: &Path) -> io::Result<bool> {
    use std::io::Read as _;

    let mut source = fs::File::open(source)?;
    let mut target = fs::File::open(target)?;
    let mut length = source.metadata()?.len();
    if length != target.metadata()?.len() {
        return Ok(false);
    }
    let mut left = [0; 8192];
    let mut right = [0; 8192];
    while length != 0 {
        let count = usize::try_from(length)
            .unwrap_or(usize::MAX)
            .min(left.len());
        source.read_exact(&mut left[..count])?;
        target.read_exact(&mut right[..count])?;
        if left[..count] != right[..count] {
            return Ok(false);
        }
        length -= u64::try_from(count).expect("8 KiB fits in u64");
    }
    Ok(true)
}
