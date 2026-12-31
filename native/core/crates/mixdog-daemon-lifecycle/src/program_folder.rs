//! A folder a test lays programs out in and starts them from.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "a test's own folder and processes, outside any runtime")]

use std::fmt;
use std::io;
use std::io::Write;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use crate::server_ensure::lies_under;
use crate::verdict::OsProcessTable;
use crate::verdict::ProcessIdentity;
use crate::verdict::ProcessInfo;
use crate::verdict::ProcessTable;
use crate::verdict::terminate;

/// How many times the programs of a folder are ended before one that still runs is a failure. One started while the others were
/// being ended is found by the next look, and what the tests start is three generations deep (the terminal program, the core, its
/// helpers): a program found after that many rounds is started again by a process that is not of the folder.
const ROUNDS: usize = 10;

/// The programs that run the script files the tests lay out, by the name of their own file.
const SCRIPT_RUNNERS: [&str; 6] = ["sh", "bash", "dash", "zsh", "node", "cmd"];

/// A folder of its own name, gone once this is dropped, also while a failed test unwinds. A core outlives the program that
/// started it, and Windows does not delete the file of a running program, so what runs from the folder is ended first, and with
/// it what it started from elsewhere: a `git` of the core would go on writing into the folder while it is removed.
///
/// Drop it after the program that starts others from it has ended: nothing else can start one between the last look at the
/// process table and the removal.
pub struct ProgramFolder(tempfile::TempDir);

impl ProgramFolder {
    pub fn new(parent: &Path, prefix: &str) -> Self {
        Self(tempfile::Builder::new().prefix(prefix).tempdir_in(parent).unwrap_or_else(|error| panic!("a folder in {}: {error}", parent.display())))
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    /// `program` laid out in the folder under the file name `name`: a hard link, else a copy.
    ///
    /// A symbolic link on macOS. The system reads all of a new executable before its first start, one executable at a time on the
    /// whole machine, and starts made together share that check only when they run one file under one path: eight tests that each
    /// started a hard link of the 760 MB `mixdogd` of a development build queued for eight checks, the last for 50 s.
    pub fn place(&self, program: &Path, name: &str) -> PathBuf {
        let placed = self.path().join(name);
        #[cfg(target_os = "macos")]
        let laid_out = program.canonicalize().and_then(|program| std::os::unix::fs::symlink(program, &placed));
        #[cfg(not(target_os = "macos"))]
        let laid_out = std::fs::hard_link(program, &placed).or_else(|_| std::fs::copy(program, &placed).map(drop));
        laid_out.unwrap_or_else(|error| panic!("laying out {}: {error}", program.display()));
        placed
    }

    /// Whether a process runs a file of the folder, by the folder's path: what others run from another name of the same file does not
    /// count.
    pub fn runs_any(&self) -> io::Result<bool> {
        Ok(!programs_in(self.path())?.is_empty())
    }

    /// Ends every process that runs a file of the folder and those it started ([`programs_in`]), and returns once the system has
    /// confirmed each exit and the process table holds none; an error names what still runs after [`ROUNDS`] rounds, or refused its kill.
    /// The end of a killed program is waited for however long the machine takes: one that never ends is the test's time limit, and what
    /// is written here names it then.
    pub fn end_programs(&self) -> io::Result<()> {
        end_all(
            || programs_in(self.path()),
            |program| {
                // Not `eprintln!`: what the test harness captures is lost with a test that is ended for its time.
                let _ = writeln!(io::stderr(), "ending {program}");
                terminate(program.identity, Duration::ZERO, None)
            },
        )
    }
}

impl Drop for ProgramFolder {
    fn drop(&mut self) {
        let Err(error) = self.end_programs().and_then(|()| std::fs::remove_dir_all(self.path())) else { return };
        let left = format!("{} is left behind: {error}", self.path().display());
        if std::thread::panicking() {
            eprintln!("{left}");
        } else {
            panic!("{left}");
        }
    }
}

/// A process that runs a file of the folder or was started by one that does, and the file it runs.
struct Program {
    identity: ProcessIdentity,
    file: PathBuf,
}

impl fmt::Display for Program {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (process {})", self.file.display(), self.identity.pid)
    }
}

fn end_all(mut look: impl FnMut() -> io::Result<Vec<Program>>, mut end: impl FnMut(&Program) -> io::Result<bool>) -> io::Result<()> {
    for round in 0.. {
        let running = look()?;
        if running.is_empty() {
            break;
        }
        if round == ROUNDS {
            let names: Vec<String> = running.iter().map(Program::to_string).collect();
            return Err(io::Error::other(format!("still running after {ROUNDS} rounds of ending them: {}", names.join(", "))));
        }
        for program in &running {
            if !end(program)? {
                return Err(io::Error::other(format!("{program} could not be killed")));
            }
        }
    }
    Ok(())
}

/// The processes that run a file inside `folder`: their own executable or, for a script runner, the script they were started with;
/// and those that descend from them. Never this process or one it descends from.
fn programs_in(folder: &Path) -> io::Result<Vec<Program>> {
    // The folder as the tests name it, and with its links and Windows short names resolved, as the system may.
    let names = [folder.to_path_buf(), std::fs::canonicalize(folder)?];
    let processes = processes()?;
    let own = own_line(&processes, std::process::id(), |pid| Ok(OsProcessTable.query(u64::from(pid))?.map(|info| info.identity.start_ms)))?;
    let mut programs: Vec<Program> = Vec::new();
    for &(pid, _) in processes.iter().filter(|(pid, _)| !own.contains(pid)) {
        // The identity is read before the files: a pid given out again in between is no longer it, and `terminate` ends nothing.
        let Some(info) = OsProcessTable.query(u64::from(pid))? else { continue };
        let Some((executable, script)) = started(&info) else { continue };
        let file = files_run(executable, script).into_iter().find(|file| names.iter().any(|name| is_inside(file, name)));
        programs.extend(file.map(|file| Program { identity: info.identity, file }));
    }
    let mut at = 0;
    let mut children = Vec::new();
    while let Some(parent) = programs.get(at).map(|program| program.identity) {
        at += 1;
        for &(pid, _) in processes.iter().filter(|(_, started_by)| *started_by == parent.pid) {
            if own.contains(&pid) || programs.iter().any(|program| program.identity.pid == pid) {
                continue;
            }
            // One older than the process its parent's pid names now was started by an earlier holder of that pid.
            let Some(info) = OsProcessTable.query(u64::from(pid))?.filter(|info| info.identity.start_ms >= parent.start_ms) else { continue };
            programs.push(Program { identity: info.identity, file: info.image.unwrap_or_default() });
            children.push((pid, parent.pid));
        }
    }
    // Windows gives a pid out again at once: what was asked about is the listed child only while the pid is still listed as one.
    if cfg!(windows) && !children.is_empty() {
        let now = self::processes()?;
        children.retain(|child| !now.contains(child));
        programs.retain(|program| !children.iter().any(|(pid, _)| *pid == program.identity.pid));
    }
    Ok(programs)
}

/// `me` and the processes it descends from. Windows keeps the pid of a parent that has ended and gives it out again: a process
/// younger than its child is not its parent.
fn own_line(processes: &[(u32, u32)], me: u32, start_ms: impl Fn(u32) -> io::Result<Option<u64>>) -> io::Result<Vec<u32>> {
    let mut line = vec![me];
    let mut child = (me, start_ms(me)?);
    while let Some(&(_, parent)) = processes.iter().find(|(pid, _)| *pid == child.0) {
        let start = start_ms(parent)?;
        if line.contains(&parent) || start.is_none() || start > child.1 {
            break;
        }
        line.push(parent);
        child = (parent, start);
    }
    Ok(line)
}

fn files_run(executable: PathBuf, script: Option<PathBuf>) -> Vec<PathBuf> {
    let runner = executable.file_stem().is_some_and(|name| SCRIPT_RUNNERS.iter().any(|runner| name.eq_ignore_ascii_case(runner)));
    std::iter::once(executable).chain(script.filter(|_| runner)).collect()
}

/// By the components of the whole path, none of which leads out of the folder again.
fn is_inside(file: &Path, folder: &Path) -> bool {
    lies_under(file, folder) && !file.components().any(|part| part == Component::ParentDir)
}

/// Every process, with the pid of the one that started it.
#[cfg(windows)]
fn processes() -> io::Result<Vec<(u32, u32)>> {
    crate::server_ensure::processes()
}

/// Every process, with the pid of the one that started it.
#[cfg(target_os = "linux")]
fn processes() -> io::Result<Vec<(u32, u32)>> {
    let mut processes = Vec::new();
    for entry in std::fs::read_dir("/proc")? {
        let entry = entry?;
        let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse().ok()) else { continue };
        // One that has ended since the listing has no `stat`.
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else { continue };
        // `pid (name) state ppid ...`: the name may hold spaces and parentheses, so it is cut at the last `)`.
        let parent = stat.rfind(')').and_then(|end| stat[end + 1..].split_whitespace().nth(1)?.parse().ok());
        processes.push((pid, parent.unwrap_or(0)));
    }
    Ok(processes)
}

/// Every process, with the pid of the one that started it.
#[cfg(target_os = "macos")]
fn processes() -> io::Result<Vec<(u32, u32)>> {
    let output = std::process::Command::new("ps").args(["-axo", "pid=,ppid="]).output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!("ps ended with {}", output.status)));
    }
    let row = |line: &str| {
        let mut pids = line.split_whitespace().map(str::parse);
        Some((pids.next()?.ok()?, pids.next()?.ok()?))
    };
    Ok(String::from_utf8_lossy(&output.stdout).lines().filter_map(row).collect())
}

/// The executable of a process and the script it names to it, were it a script runner; `None` when the system keeps them from this
/// user.
#[cfg(target_os = "linux")]
fn started(info: &ProcessInfo) -> Option<(PathBuf, Option<PathBuf>)> {
    use std::os::unix::ffi::OsStrExt;
    let arguments = std::fs::read(format!("/proc/{}/cmdline", info.identity.pid)).ok()?;
    let script = arguments.split(|byte| *byte == 0).nth(1).map(|script| PathBuf::from(std::ffi::OsStr::from_bytes(script)));
    Some((info.image.clone()?, script))
}

/// The executable of a process and the script it names to it, were it a script runner; `None` when the system keeps them from this
/// user. By the path it was executed by: the image macOS reports is the file [`ProgramFolder::place`] linked, outside the folder.
#[cfg(target_os = "macos")]
fn started(info: &ProcessInfo) -> Option<(PathBuf, Option<PathBuf>)> {
    let (executable, arguments) = mixdog_launch::process::macos::program_args(info.identity.pid)?;
    Some((executable, arguments.into_iter().nth(1).map(PathBuf::from)))
}

/// The executable of a process and the script it names to it, were it a script runner; `None` when the system keeps them from this
/// user.
#[cfg(windows)]
fn started(info: &ProcessInfo) -> Option<(PathBuf, Option<PathBuf>)> {
    let executable = info.image.clone()?;
    let cmd = executable.file_stem().is_some_and(|name| name.eq_ignore_ascii_case("cmd"));
    let script = script_of(info.command_line.as_deref().unwrap_or_default(), cmd);
    Some((executable, script))
}

/// The script a command line names: its first argument or, for `cmd`, the first word of the command after `/c` or `/k`.
#[cfg(windows)]
fn script_of(line: &str, cmd: bool) -> Option<PathBuf> {
    let (_, mut rest) = word(line)?;
    if cmd {
        loop {
            let (option, after) = word(rest)?;
            rest = after;
            if option.eq_ignore_ascii_case("/c") || option.eq_ignore_ascii_case("/k") {
                break;
            }
            if !option.starts_with('/') {
                return None;
            }
        }
        // `/c ""script" arguments"`: the first quote is that of the whole command.
        rest = rest.trim_start();
        rest = if rest.starts_with("\"\"") { &rest[1..] } else { rest };
    }
    word(rest).map(|(script, _)| PathBuf::from(script))
}

/// The first word of a command line, without its quotes (a path holds none), and what follows it.
#[cfg(windows)]
fn word(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    match line.strip_prefix('"') {
        Some(quoted) => Some(quoted.split_once('"').unwrap_or((quoted, ""))),
        None if line.is_empty() => None,
        None => Some(line.split_once(char::is_whitespace).unwrap_or((line, ""))),
    }
}

#[cfg(test)]
mod tests {
    use std::process::Child;
    use std::process::Command;
    use std::process::Stdio;

    use super::*;

    /// A started program that runs until it is ended, and otherwise ends with success; ended with the guard.
    struct Waiting(Child);

    impl Waiting {
        fn start(command: &mut Command) -> Self {
            Self(command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap())
        }
        fn runs(&mut self) -> bool {
            self.0.try_wait().unwrap().is_none()
        }
        fn was_ended(&mut self) -> bool {
            !self.0.wait().unwrap().success()
        }
    }

    impl Drop for Waiting {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// Lays out a program in `dir` that waits: a system program on Windows, elsewhere a script for `sh`.
    fn waits_in(dir: &Path) -> Command {
        let program = dir.join("waits.exe");
        if cfg!(windows) {
            std::fs::copy(r"C:\Windows\System32\ping.exe", &program).unwrap();
            let mut command = Command::new(&program);
            command.args(["-n", "120", "127.0.0.1"]);
            command
        } else {
            std::fs::write(&program, "read line\nexit 0\n").unwrap();
            let mut command = Command::new("sh");
            command.arg(&program);
            command
        }
    }

    /// Drops a folder; whether the program `beside` starts next to it, given the folder's path, still runs.
    fn outlives_the_folder(beside: impl FnOnce(&Path) -> Waiting) -> bool {
        let parent = tempfile::tempdir().unwrap();
        let folder = ProgramFolder::new(parent.path(), "programs-");
        let mut program = beside(folder.path());
        drop(folder);
        program.runs()
    }

    #[test]
    fn dropping_the_folder_ends_the_program_that_runs_from_it_and_removes_it() {
        let parent = tempfile::tempdir().unwrap();
        let folder = ProgramFolder::new(parent.path(), "programs-");
        let mut program = Waiting::start(&mut waits_in(folder.path()));
        drop(folder);
        assert_eq!(std::fs::read_dir(parent.path()).unwrap().count(), 0, "the folder is gone");
        assert!(program.was_ended(), "the program was ended, not left to end by itself");
    }

    #[cfg(unix)]
    #[test]
    fn what_a_program_of_the_folder_started_from_elsewhere_is_ended_with_it() {
        let parent = tempfile::tempdir().unwrap();
        let folder = ProgramFolder::new(parent.path(), "programs-");
        let script = folder.path().join("starts.sh");
        std::fs::write(&script, "sleep 120 &\necho $!\nread line\n").unwrap();
        let mut program = Waiting(Command::new("sh").arg(&script).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap());
        let mut started = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(program.0.stdout.as_mut().unwrap()), &mut started).unwrap();
        let started = started.trim().parse().unwrap();
        assert!(OsProcessTable.query(started).unwrap().is_some());
        drop(folder);
        assert!(program.was_ended());
        assert!(OsProcessTable.query(started).unwrap().is_none(), "what it started still runs");
    }

    #[test]
    fn a_program_of_a_folder_whose_name_begins_with_this_ones_is_left_running() {
        assert!(outlives_the_folder(|folder| {
            let mut longer = folder.as_os_str().to_owned();
            longer.push("x");
            std::fs::create_dir(&longer).unwrap();
            Waiting::start(&mut waits_in(Path::new(&longer)))
        }));
    }

    #[test]
    fn a_program_of_a_folder_of_the_same_name_in_another_checkout_is_left_running() {
        let elsewhere = tempfile::tempdir().unwrap();
        assert!(outlives_the_folder(|folder| {
            let same = elsewhere.path().join(folder.file_name().unwrap());
            std::fs::create_dir(&same).unwrap();
            Waiting::start(&mut waits_in(&same))
        }));
    }

    #[test]
    fn a_process_that_only_mentions_the_folder_is_left_running() {
        assert!(outlives_the_folder(|folder| {
            let file = folder.join("waits.exe");
            #[cfg(windows)]
            let mut command = {
                use std::os::windows::process::CommandExt;
                let mut command = Command::new("cmd.exe");
                command.raw_arg(format!("/d /c \"set /p line= & rem {}\"", file.display()));
                command
            };
            #[cfg(unix)]
            let mut command = {
                let mut command = Command::new("sh");
                command.args(["-c", "read line; exit 0"]).arg(&file);
                command
            };
            Waiting::start(&mut command)
        }));
    }

    #[test]
    fn neither_this_process_nor_one_it_descends_from_is_of_the_folder_its_program_lies_in() {
        let own = std::env::current_exe().unwrap();
        let folder = own.parent().unwrap();
        assert!(is_inside(&own, folder));
        let found = programs_in(folder).unwrap();
        assert!(found.iter().all(|program| program.identity.pid != std::process::id()), "this process");

        // 40 <- 30 <- 20, whose parent's pid 10 names a younger process now; 50 is a child of 40
        let table = [(50, 40), (40, 30), (30, 20), (20, 10), (10, 1), (1, 0)];
        let start = |pid: u32| Ok(Some(if pid == 10 { 99 } else { u64::from(pid) }));
        assert_eq!(own_line(&table, 40, start).unwrap(), [40, 30, 20]);
    }

    #[test]
    fn a_program_that_is_started_again_every_time_fails_with_its_name() {
        let mut ended = 0;
        let again = || Ok(vec![Program { identity: ProcessIdentity { pid: 4242, start_ms: 1 }, file: PathBuf::from("mixdogd") }]);
        let error = end_all(again, |_| {
            ended += 1;
            Ok(true)
        })
        .unwrap_err();
        assert!(error.to_string().ends_with(": mixdogd (process 4242)"), "{error}");
        assert_eq!(ended, ROUNDS);
    }

    #[test]
    fn a_file_counts_for_what_runs_it_and_only_inside_the_folder() {
        let folder = Path::new(if cfg!(windows) { r"C:\t\programs-ab" } else { "/t/programs-ab" });
        let script = folder.join("ask.mjs");
        let run = |executable: &str| files_run(PathBuf::from(executable), Some(script.clone())).iter().any(|file| is_inside(file, folder));
        assert!(run("node") && run("sh") && run("cmd.exe"));
        assert!(!run("tail") && !run("notepad.exe") && !run("mixdog"));
        assert!(!is_inside(&folder.join("..").join("other").join("mixdogd"), folder));
        assert!(!is_inside(Path::new("programs-ab"), folder));
    }

    /// Not a test: the program of the next one, which runs a copy of this binary.
    #[cfg(unix)]
    #[test]
    fn reads_its_input() {
        if std::env::var_os("MIXDOG_PROGRAM_FOLDER_CHILD").is_some() {
            std::io::read_to_string(std::io::stdin()).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_executable_of_the_folder_is_ended_by_its_own_path() {
        let parent = tempfile::tempdir().unwrap();
        let folder = ProgramFolder::new(parent.path(), "programs-");
        let program = folder.place(&std::env::current_exe().unwrap(), "mixdogd");
        let mut command = Command::new(&program);
        command.args(["--exact", "program_folder::tests::reads_its_input"]).env("MIXDOG_PROGRAM_FOLDER_CHILD", "1");
        let mut program = Waiting::start(&mut command);
        drop(folder);
        assert!(program.was_ended());
    }

    #[cfg(windows)]
    #[test]
    fn a_program_started_by_a_path_of_another_case_is_ended() {
        let parent = tempfile::tempdir().unwrap();
        let folder = ProgramFolder::new(parent.path(), "programs-");
        let program = waits_in(folder.path()).get_program().to_string_lossy().to_uppercase();
        let mut program = Waiting::start(Command::new(program).args(["-n", "120", "127.0.0.1"]));
        drop(folder);
        assert_eq!(std::fs::read_dir(parent.path()).unwrap().count(), 0, "the folder is gone");
        assert!(program.was_ended());
    }

    #[cfg(windows)]
    #[test]
    fn a_batch_file_of_the_folder_is_ended_with_its_runner() {
        let parent = tempfile::tempdir().unwrap();
        let folder = ProgramFolder::new(parent.path(), "programs-");
        let batch = folder.path().join("waits.cmd");
        std::fs::write(&batch, "@set /p line=\r\n@exit /b 0\r\n").unwrap();
        let mut runner = Waiting::start(&mut Command::new(&batch));
        drop(folder);
        assert!(runner.was_ended());
    }

    #[cfg(windows)]
    #[test]
    fn the_script_of_a_command_line_is_the_one_its_runner_was_started_with() {
        let script = |line: &str, cmd: bool| script_of(line, cmd).map(|script| script.to_string_lossy().into_owned());
        let batch = r#""C:\Windows\cmd.exe" /e:ON /v:OFF /d /c ""C:\a b\stand-in.cmd" --x "1 2"""#;
        assert_eq!(script(batch, true).as_deref(), Some(r"C:\a b\stand-in.cmd"));
        assert_eq!(script(r"cmd /c C:\t\x.cmd y", true).as_deref(), Some(r"C:\t\x.cmd"));
        assert_eq!(script(r#"cmd /d /c "type C:\t\x.cmd""#, true).as_deref(), Some(r"type C:\t\x.cmd"));
        assert_eq!(script(r"cmd C:\t\x.cmd", true), None);
        assert_eq!(script(r#"node "C:\a b\ask.mjs" y"#, false).as_deref(), Some(r"C:\a b\ask.mjs"));
        assert_eq!(script(r"node --require C:\t\x.js y", false).as_deref(), Some("--require"));
        assert_eq!(script("node", false), None);
    }
}
