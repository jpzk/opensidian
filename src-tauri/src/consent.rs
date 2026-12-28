// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* spawn-consent (GHSA-6xfp-789j-9jr3, operator 2026-11-01): two native GTK
   prompts, outside the webview, that page script cannot answer for the user:
     (a) before a vault becomes trusted (plugins_set trusted:true), and
     (b) before EVERY program a plugin starts (desk_proc_spawn), ahead of
         desk_proc::start -> Command::new.
   The dialog text is built HERE from Rust-side data only: the canonical vault
   path; the ABSOLUTE program path resolve() found — the very path that is
   exec'd (PR #41 F1) — the args after map_arg, the cwd after map_cwd, the env
   the plugin lays over ours. Every value is Debug-quoted (a newline or a
   control char cannot fake a line of the dialog) and shown IN FULL in a
   scrolled, read-only, plain-text view of bounded size (F2); the env is capped
   before anything is asked (F6). Buttons: Deny/Cancel is the default (Enter,
   Escape, the window's close button, a destroyed dialog, a lost main loop all
   answer NO); Allow once / Trust must be pressed, for every question. #74
   (operator 2026-11-13, overriding PR #41 N2/N3 for plugin spawns ONLY): a
   plugin's spawn question may carry a third button, "Always allow this program",
   with a visible note that the grant covers ANY arguments (ADDENDUM 2). It is
   offered only when the question carries a `Remember` (spawn_question_always,
   built by desk_proc_spawn from spawn_allow::Want: vault, plugin id + the
   plugin's on-disk fingerprint, program + its sha256). The Trust prompt and the
   open prompt never carry one: no Always button, nothing remembered for them.
   This module holds no state and writes nothing: `Remember.granted` says whether
   a stored grant already answers, `Remember.grant` stores one (spawn_allow.rs,
   cfgstore Op::SpawnAllowAdd) and runs only after the user pressed Always.
   The app log gets the body with env VALUES masked (N1).
   No timeout, and no env var, cfg flag, feature or test hook that answers for the user — tests click the
   dialog (harness phase spawnconsent; scripts/consent-nobypass.sh guards the
   calls).

   Threading: the commands that ask are async (tauri runs them off the main
   thread). ask() parks a blocking-pool thread on a channel; the dialog is
   built on the main thread via run_on_main_thread and answers through its
   "response" signal — no nested gtk_dialog_run, so the main loop keeps
   serving IPC and painting while the question is open. One question at a
   time: a plugin spawning in a loop queues behind the open dialog instead of
   stacking windows. R2 (PR #42, CodeAnt): every queued question parks a
   blocking-pool thread, so the queue is bounded — at most MAX_IN_FLIGHT
   questions (the one on screen + those behind it); one more is refused at once
   with EBUSY, nothing asked, no thread taken (admit()). */
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::desk_proc::Spec;

/// stable window titles: what the harness finds the dialogs by (xdotool --name)
pub const TRUST_TITLE: &str = "opensidian: trust vault?";
pub const SPAWN_TITLE: &str = "opensidian: run program?";
/// #144: the confirm before a Settings › Security change that lowers a protection
pub const SECURITY_TITLE: &str = "opensidian: lower protection?";
/// #144 toggle 3: the confirm before a link opens in the browser while offline
pub const OFFLINE_OPEN_TITLE: &str = "opensidian: open in browser while offline?";
/// #295: the confirm before EVERY recording start of the Audio recorder (Record / Cancel, default Cancel)
pub const MIC_TITLE: &str = "opensidian: record audio?";
/// devaccess: the per-request consent of a Settings › Security › Device access row set to "ask"
/// (Cancel / Allow once, default Cancel)
pub const DEVICE_TITLE: &str = "opensidian: allow device access?";
/// #280: the confirm before "Insert attachment" imports a path the page typed
pub const ATTACH_TITLE: &str = "opensidian: attach file?";
/// #251: the acknowledgement of plugin code that is new in a trusted vault or changed on disk
pub const PLUGIN_ACK_TITLE: &str = "opensidian: allow plugin code?";
/// agent access: the confirm before access is switched on or a vault's mode is raised
pub const AGENT_TITLE: &str = "opensidian: allow agent access?";
/// agent access: the question at the first connection of an agent client to a vault
pub const AGENT_CONNECT_TITLE: &str = "opensidian: allow agent to connect?";
/// agent access: a call of a connected agent that the vault's settings refused (mcp::denied)
pub const AGENT_DENIED_TITLE: &str = "opensidian: agent was refused";
/// goal excal-core: turning ON the Excalidraw core plugin's "Allow network access" (Keep offline / Allow network access)
pub const EXCAL_NET_TITLE: &str = "opensidian: allow Excalidraw network access?";
/// agent-core: every native confirm of the Agent core plugin (agentchat), default Cancel
pub const AGENTCHAT_TITLE: &str = "opensidian: allow Agent change?";
/// Bases P2 (SPEC §3 D-1): turning ON "Bases: allow remote content" for one vault (Keep blocked / Allow remote content)
pub const BASES_NET_TITLE: &str = "opensidian: allow remote content in Bases?";
/// #74: the third button of a plugin's spawn question (never on Trust / open)
pub const ALWAYS_LABEL: &str = "Al_ways allow this program";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Trust,
    Spawn,
    /// #144: security_set lowering a protection (security::weakens)
    Security,
    /// #144 toggle 3: open_external while offline mode is on
    OfflineOpen,
    /// #295: every recording start of the Audio recorder (main.rs audio_rec_start)
    Mic,
    /// devaccess: one webview permission request of a Device access row set to ask
    /// (audiorec::install_then -> ask_device); the field is the row (security::DEV_ROWS)
    Device(&'static str),
    /// #280: attach_typed (R31.7 "Insert attachment": a path named by the page, not a drop)
    Attach,
    /// #251: plugins_pin_ack (plugin code new or changed on disk)
    PluginAck,
    /// agent access (MCP): switching it on, or raising a vault's mode (main.rs agent_set)
    Agent,
    /// agent access (MCP): the first connection of an agent client to a vault (mcp::server)
    AgentConnect,
    /// agent access (MCP): a call the vault's settings refused (mcp::denied; ask_denied_sync)
    AgentDenied,
    /// goal excal-core: excal_net_set(on = true), the Excalidraw "Allow network access" switch
    ExcalNet,
    /// agent-core: the Agent core plugin (agentchat): a change of its own tool policy, an API key
    /// stored or cleared, a keyed endpoint pointed elsewhere, an "Always allow" from the chat
    AgentChat,
    /// Bases P2 (SPEC §3 D-1): bases_net_set(on = true), "Bases: allow remote content"
    BasesNet,
}

/// F6: the most variables, and bytes (key + value + 2 each), a plugin may lay
/// over our environment. Over either = the spawn is refused, nothing is asked.
pub const ENV_MAX_VARS: usize = 64;
pub const ENV_MAX_BYTES: usize = 16 * 1024;
/// Q4: the most bytes program + args + cwd (each + 1) a spawn or an open may carry
pub const RUN_MAX_BYTES: usize = 64 * 1024;

/// one page-supplied value as the dialog shows it: Debug-quoted (escapes \n,
/// \t, \u{..}, quotes) and NEVER cut (F2) — the user approves what they saw
fn shown(s: &str) -> String {
    format!("{s:?}")
}

/// F6: refuse an env over the cap before any dialog is built.
/// Q4 (PR #42 round 4, CodeAnt): the same for the run itself — program + args + cwd
/// (each + 1) over RUN_MAX_BYTES is E2BIG before anything is resolved, built or asked:
/// the dialog body (and its log copy) is built from these values in full (never cut,
/// F2) before ask() admits a slot, so an unbounded request would be copied, quoted and
/// laid out several times just to be refused with EBUSY or shown in a giant view.
pub fn check_env(sp: &Spec) -> Result<(), String> {
    check_run(sp)?;
    let bytes: usize = sp.env.iter().map(|(k, v)| k.len() + v.len() + 2).sum();
    if sp.env.len() > ENV_MAX_VARS || bytes > ENV_MAX_BYTES {
        return Err(format!(
            "E2BIG: spawn {}: the plugin's environment ({} variables, {} bytes) is over the cap ({} / {}); refused, nothing asked or started",
            sp.file,
            sp.env.len(),
            bytes,
            ENV_MAX_VARS,
            ENV_MAX_BYTES
        ));
    }
    // Windows RC1 (03-F4, 04-F2, 05-F2): the child always runs with
    // NoDefaultCurrentDirectoryInExePath=1 (desk_proc build); a plugin naming it, in any case
    // (Windows env names have none), is refused rather than silently overridden
    #[cfg(windows)]
    if let Some((k, _)) = sp.env.iter().find(|(k, _)| k.eq_ignore_ascii_case(crate::desk_proc::NO_CWD_SEARCH)) {
        return Err(format!("EINVAL: spawn {}: the plugin may not set {}; refused, nothing asked or started", sp.file, shown(k)));
    }
    Ok(())
}

/// Q4: program + args + cwd (each + 1) over RUN_MAX_BYTES = E2BIG.
/// V2 (PR #42 round 5, Qodo + CodeAnt): check_env runs it on the request as the plugin
/// sent it (cheap, before any lookup); resolve runs it AGAIN on the Spec it returns — the
/// one the dialog shows and exec runs — since resolving a bare name to its absolute path
/// (and argv0 keeping the name) makes the run longer than what was checked first
fn check_run(sp: &Spec) -> Result<(), String> {
    let run: usize = sp.file.len()
        + 1
        + sp.argv0.as_ref().map_or(0, |a| a.len() + 1)
        + sp.args.iter().map(|a| a.len() + 1).sum::<usize>()
        + sp.cwd.as_os_str().len()
        + 1;
    if run > RUN_MAX_BYTES {
        return Err(format!(
            "E2BIG: spawn: the program, its {} args and the cwd ({} bytes) are over the cap ({} bytes); refused, nothing asked or started",
            sp.args.len(),
            run,
            RUN_MAX_BYTES
        ));
    }
    Ok(())
}

/// F1: where the program is, found ONCE. A name with a '/' is taken relative
/// to the CHILD's cwd (what exec would do). A bare name is looked up on PATH —
/// the child's PATH if the plugin sets one, else ours — on ABSOLUTE entries
/// only: an empty entry, "." or any relative entry would be resolved by exec
/// against the child's cwd (inside the vault, plugin-writable), so it is
/// skipped. The result is absolute and is what desk_proc execs (resolve), so
/// the dialog and the exec cannot disagree. None = not found.
/* X1 (PR #42 round 7, Strix): like a PATH entry (V1), the PROGRAM path is resolved PER
   PROCESS when it runs through a magic link: "<dir>/link/helper" with link ->
   /proc/self/cwd (or /proc/thread-self/..., /proc/<pid>/{cwd,root,fd/N}, /dev/fd/N) names
   <app cwd>/helper here, but the child chdirs to the cwd first and then execs the same
   string — <child cwd = vault>/helper. So the program found here is CANONICALIZED here (no
   symlink, no "..", no magic link left: the child execs exactly the file we checked and
   the dialog names), and a canonical form still under /proc or /dev/fd is refused. A
   candidate that does not canonicalize is not a candidate. The cwd is canonicalized the
   same way by resolve() before the program is looked up against it. */
pub fn resolve_program(sp: &Spec) -> Option<PathBuf> {
    #[cfg(unix)]
    let exe = {
        use std::os::unix::fs::PermissionsExt;
        |p: &Path| std::fs::metadata(p).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    };
    /* Windows RC2 (03-F1, 04-F3, 04-F8): a program is a regular file named `*.exe` and nothing
       else. std's Command appends `.exe` to any other name and runs THAT file when it exists,
       and wraps `.bat`/`.cmd` in cmd.exe, so neither is the file pinned, hashed and shown. RC3
       (03-F3, 04-F4): nothing that is not on a local drive is ever stat'ed (UNC / device paths
       authenticate to the host before the question). */
    #[cfg(windows)]
    let exe = |p: &Path| crate::desk_proc::disk_abs(p) && crate::desk_proc::exe_name(p) && std::fs::metadata(p).map(|m| m.is_file()).unwrap_or(false);
    #[cfg(not(any(unix, windows)))]
    let exe = |p: &Path| std::fs::metadata(p).map(|m| m.is_file()).unwrap_or(false);
    let canon = |p: PathBuf| p.canonicalize().ok().filter(|c| c.is_absolute() && exe(c) && !magic(c));
    // Windows: the one candidate for `name` in `dir`: `name` itself when it ends in .exe, else
    // `name.exe` when it has no extension at all (what CreateProcess would add); any other
    // extension (.com, .bat, .cmd, .js, ...) has none. Not PATHEXT: the app's own PATHEXT says
    // what a shell would try, and none of those but .exe runs as itself here (04-F8)
    #[cfg(windows)]
    let candidates = |dir: &Path, name: &str| -> Vec<PathBuf> {
        let n = Path::new(name);
        if crate::desk_proc::exe_name(n) {
            vec![dir.join(name)]
        } else if n.extension().is_none() && !name.ends_with('.') {
            vec![dir.join(format!("{name}.exe"))]
        } else {
            vec![]
        }
    };
    #[cfg(not(windows))]
    let candidates = |dir: &Path, name: &str| -> Vec<PathBuf> { vec![dir.join(name)] };
    if sp.file.is_empty() {
        return None;
    }
    // Windows 04-F9: any name with a prefix (`C:tool.exe`, `\\h\s\x`) or a root is a path,
    // never a PATH lookup (`dir.join("C:x")` would REPLACE dir with the app's cwd on C:)
    #[cfg(windows)]
    let pathy = sp.file.contains('/') || sp.file.contains('\\') || Path::new(&sp.file).is_absolute() || Path::new(&sp.file).has_root() || {
        matches!(Path::new(&sp.file).components().next(), Some(std::path::Component::Prefix(_)))
    };
    #[cfg(not(windows))]
    let pathy = sp.file.contains('/');
    if pathy {
        let p = Path::new(&sp.file);
        #[cfg(windows)]
        if !crate::desk_proc::local_or_relative(p) {
            return None; // RC3 + 04-F9: UNC, device, `\x`, drive-relative: never touched
        }
        let p = if p.is_absolute() { p.to_path_buf() } else { sp.cwd.join(p) };
        if !p.is_absolute() {
            return None;
        }
        #[cfg(not(windows))]
        return exe(&p).then_some(p).and_then(canon);
        #[cfg(windows)]
        {
            if !crate::desk_proc::disk_abs(&p) {
                return None;
            }
            let parent = p.parent()?;
            let name = p.file_name()?.to_string_lossy();
            return candidates(parent, &name).into_iter().find_map(canon);
        }
    }
    let path = sp.env.iter().rev().find(|(k, _)| k == "PATH").map(|(_, v)| v.clone()).or_else(|| std::env::var("PATH").ok())?;
    #[cfg(windows)]
    let sep = ';';
    #[cfg(not(windows))]
    let sep = ':';
    // Windows RC3: a PATH entry not on a local drive is skipped BEFORE anything is stat'ed in it
    #[cfg(windows)]
    let local = |d: &&Path| crate::desk_proc::disk_abs(d);
    #[cfg(not(windows))]
    let local = |_: &&Path| true;
    path.split(sep).map(Path::new).filter(|d| d.is_absolute()).filter(local).flat_map(|d| candidates(d, &sp.file)).filter(|p| exe(p)).find_map(canon)
}

/// X1: a canonical path that still names a per-process object (it could mean another
/// file in the child): anything under /proc or /dev/fd
fn magic(c: &Path) -> bool {
    #[cfg(unix)]
    {
        c.starts_with("/proc") || c.starts_with("/dev/fd")
    }
    #[cfg(not(unix))]
    {
        let _ = c;
        false
    }
}

/// X1: the cwd the child runs in, canonical (what the dialog shows); a cwd that does not
/// canonicalize, is not a directory, or is still under /proc or /dev/fd = ENOENT
fn resolve_cwd(cwd: &Path) -> Result<PathBuf, String> {
    cwd.canonicalize()
        .ok()
        .filter(|c| c.is_absolute() && c.is_dir() && !magic(c))
        .ok_or_else(|| format!("ENOENT: spawn: cwd {} is not a directory (resolved without symlinks, outside /proc and /dev/fd)", shown(&cwd.to_string_lossy())))
}

/// Windows, before ANY file system call for this spawn:
/// - RC3 (03-F3, 04-F4): the program and the cwd are on a local drive (no UNC / WebDAV /
///   device / GLOBALROOT path, no drive-relative `C:x`): resolving one would make Windows
///   authenticate to the host it names (NTLM) before the question is even asked
/// - RC2 (03-F1, 04-F3): a `.bat` / `.cmd` is never the program itself: std would wrap it in
///   cmd.exe (and run `<script>.exe` when one exists). Node refuses it the same way since
///   CVE-2024-27980: run `cmd.exe /d /c <script>`, so the dialog names cmd.exe
#[cfg(windows)]
fn windows_precheck(sp: &Spec) -> Result<(), String> {
    use crate::desk_proc::{batch_name, disk_abs, local_or_relative};
    if !local_or_relative(Path::new(&sp.file)) {
        return Err(format!("EACCES: spawn {}: not a path on a local drive (network, device and drive-relative paths are refused); nothing asked", shown(&sp.file)));
    }
    if !disk_abs(&sp.cwd) {
        return Err(format!("EACCES: spawn: cwd {} is not a path on a local drive (network and device paths are refused); nothing asked", shown(&sp.cwd.to_string_lossy())));
    }
    if batch_name(Path::new(&sp.file)) {
        return Err(format!("EINVAL: spawn {}: a .bat / .cmd file runs only through cmd.exe (cmd.exe /d /c <script>); refused, nothing asked", shown(&sp.file)));
    }
    Ok(())
}

/// F1: the Spec that will run — file = the absolute path resolve_program found
/// (the one the dialog names), argv0 = the name the plugin asked for. Not found
/// = ENOENT, before anything is asked. X1: cwd = its canonical form, file canonical.
pub fn resolve(sp: Spec) -> Result<Spec, String> {
    #[cfg(test)]
    crate::desk_proc::fs_work(); // BB2 probe
    #[cfg(windows)]
    windows_precheck(&sp)?;
    let sp = Spec { cwd: resolve_cwd(&sp.cwd)?, ..sp };
    let p = resolve_program(&sp)
        .ok_or_else(|| format!("ENOENT: spawn {} not found (bare names are looked up on absolute PATH entries only)", sp.file))?;
    let file = p.into_os_string().into_string().map_err(|_| format!("ENOENT: spawn {}: resolved path is not UTF-8", sp.file))?;
    // Windows RC2 (03-F5, 05-F4): a verbatim line goes to the system cmd.exe only. std quotes
    // nothing in a raw line, and for a .bat/.cmd it would skip its batch escaping (BatBadBut)
    #[cfg(windows)]
    if sp.verbatim && !crate::desk_proc::is_system_cmd(Path::new(&file)) {
        return Err(format!("EINVAL: spawn {}: windowsVerbatimArguments is only honoured for the system cmd.exe; refused, nothing asked", sp.file));
    }
    let argv0 = if file != sp.file { Some(sp.file.clone()) } else { sp.argv0.clone() };
    let sp = Spec { file, argv0, ..sp };
    check_run(&sp)?; // V2: the cap holds for what is shown and run, not only what was sent
    // Y1 (PR #42 round 8): the program is held open from HERE — before the question is built —
    // to the exec, which runs this open file (desk_proc::pin, desk_proc::build), never the name again
    let prog = Some(crate::desk_proc::pin(&sp.file)?);
    // AA2 (PR #42 round 10): the cwd too — held open from here, entered by fchdir on that fd
    let dir = Some(crate::desk_proc::pin_dir(&sp.cwd)?);
    Ok(Spec { prog, dir, ..sp })
}

/// the trust prompt's body. `canon` = plugins::trust_key (canonical vault path)
pub fn trust_text(canon: &str) -> String {
    format!(
        "Turn on community plugins for this vault?\n\n\
         Vault: {}\n\n\
         Plugin code in this vault will run with your user's rights. Every \
         program a plugin starts is still asked about, one by one.",
        shown(canon)
    )
}

/// the spawn prompt's body, from the resolved Spec desk_proc::start will run
pub fn spawn_text(sp: &Spec) -> String {
    spawn_body(sp, EnvValues::Shown)
}

/// N1: what the app log gets for that prompt: the same body, every env value
/// replaced by a marker (names are kept: they say what was set, not what it holds)
pub fn spawn_log(sp: &Spec) -> String {
    spawn_body(sp, EnvValues::Hidden)
}

const ENV_VALUE_HIDDEN: &str = "(value not logged)";

#[derive(Clone, Copy, PartialEq, Eq)]
enum EnvValues {
    Shown,
    Hidden,
}

fn spawn_body(sp: &Spec, env: EnvValues) -> String {
    let mut t = format!("A plugin wants to run a program.\n\nProgram: {}\n", shown(&sp.file));
    if let Some(a0) = &sp.argv0 {
        t.push_str(&format!("    (asked for {}; the file above is exactly what runs)\n", shown(a0)));
    }
    if sp.args.is_empty() {
        t.push_str("Args: (none)\n");
    } else if sp.verbatim {
        // Windows verbatim (Spec::verbatim): the program gets this ONE line, exactly as written
        t.push_str(&format!("Command line (passed as written):\n    {}\n", shown(&sp.args.join(" "))));
    } else {
        t.push_str(&format!("Args ({}):\n", sp.args.len()));
        for a in &sp.args {
            t.push_str(&format!("    {}\n", shown(a)));
        }
    }
    #[cfg(windows)]
    if let Some(w) = cmd_line_warning(sp) {
        t.push_str(w);
    }
    t.push_str(&format!("Cwd: {}\n", shown(&sp.cwd.to_string_lossy())));
    if !sp.env.is_empty() {
        t.push_str(&format!("Env set by the plugin ({}):\n", sp.env.len()));
        for (k, v) in &sp.env {
            let v = if env == EnvValues::Shown { shown(v) } else { ENV_VALUE_HIDDEN.to_string() };
            t.push_str(&format!("    {}={}\n", shown(k), v));
        }
    }
    t.push_str("\nIt will run with your user's rights.");
    t
}

/* No session-wide answer (PR #41 round 2, N2/N3, coordinator default
   2026-11-01 19:20Z): every run a plugin asks for is asked, one by one, also
   when the very same run was allowed a moment ago — UNLESS the user pressed
   "Always allow this program" for it (#74, operator 2026-11-13). That grant is
   the only thing remembered, and only for a plugin spawn: key = (vault, plugin,
   absolute program), valid only while the plugin's main.js + manifest.json and
   the program's bytes still hash to what they were when the user pressed it
   (spawn_allow.rs). A program in the vault the plugin rewrites, or a new plugin
   version, asks again. What a grant does NOT cover: arguments, cwd, env, and
   what an interpreter (sh, python, node, git hooks) reads — the dialog says so
   (ALWAYS_NOTE). Trust and open questions are asked every time, as before. */

/// ADDENDUM 2: shown directly above the Always button (and in Settings, and in the docs)
pub const ALWAYS_NOTE: &str = "Always allow lets this plugin run this program again with ANY arguments, without asking. \
Arguments can be malicious (for example options that make the program run other commands, \
or a script an interpreter reads), and they are not checked again. Only the program file and \
the plugin's main.js / manifest.json are checked: if either changes, you are asked again.";

/* 05-F3 / 03-F6 (Windows): a program that reads its arguments as code. cmd.exe expands %NAME%
   even inside quotes and runs `& | < > ^` outside them, so a vault file name in a plugin's
   joined line (Node `shell: true`) becomes a command; and cmd re-reads a script by NAME while
   it runs. An "Always allow" for one of these would be "run anything, never ask": it is not
   offered (and a grant stored before is not honoured, the question is asked). */
#[cfg(windows)]
const INTERPRETERS: [&str; 6] = ["cmd.exe", "powershell.exe", "pwsh.exe", "wscript.exe", "cscript.exe", "mshta.exe"];

#[cfg(windows)]
const NO_ALWAYS_INTERPRETER: &str = "This program is a command interpreter: its arguments are code. \
\"Always allow\" is not offered for it, every run is asked.";

#[cfg(windows)]
fn interpreter(file: &str) -> bool {
    Path::new(file).file_name().and_then(|n| n.to_str()).is_some_and(|n| INTERPRETERS.iter().any(|i| n.eq_ignore_ascii_case(i)))
}

/// 05-F3 (Windows): the line cmd.exe gets holds characters it acts on: said in the dialog
#[cfg(windows)]
fn cmd_line_warning(sp: &Spec) -> Option<&'static str> {
    let cmd = Path::new(&sp.file).file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("cmd.exe"));
    let special = sp.args.iter().any(|a| a.contains(['&', '|', '<', '>', '^', '%']));
    (cmd && special).then_some(
        "    WARNING: cmd.exe acts on this line: & | < > ^ outside quotes run or redirect other commands, \
and %NAME% is replaced even inside quotes. Check every part of it (file names too).\n",
    )
}

/// #74: what a spawn question needs to offer "Always allow this program". Built by
/// desk_proc_spawn from spawn_allow::Want; consent.rs only calls it. `granted` = a stored
/// grant matches this exact Want (read now); `grant` = store one (cfgstore
/// Op::SpawnAllowAdd) — run only after the user pressed Always, under ONE_AT_A_TIME.
pub struct Remember {
    pub granted: Box<dyn Fn() -> bool + Send>,
    pub grant: Box<dyn FnOnce() + Send>,
}

/* R5 (PR #42, Qodo): an open (electron shell openPath / showItemInFolder /
   openExternal of a local or custom-scheme target, app.openWithDefaultApp) is not
   "a plugin wants to run a program": the app's own "open in default app" goes the
   same way, and a page script cannot be told apart from the app. So its question
   says nothing about who asks, names the target, and says what opening it may do:
   a program, script or .desktop file is RUN by the default opener. The opener
   (the resolved xdg-open that runs) and its cwd stay in the body in full. */

/// the open prompt's body. `sp` = the resolved opener Spec (file = absolute
/// xdg-open, args = [target]), `target` = what the opener gets (the final path)
pub fn open_text(sp: &Spec, target: &str) -> String {
    format!(
        "Open {t} with the default application?\n\n\
         If it is a program, a script or a .desktop file, opening it can run it, \
         with your user's rights.\n\n\
         Target: {t}\n\
         Program: {p}\n\
         Cwd: {c}\n",
        t = shown(target),
        p = shown(&sp.file),
        c = shown(&sp.cwd.to_string_lossy())
    )
}

/// what ask() puts on screen (`text`) and what the app log gets (`log`): the
/// same body, except that the log never holds an env VALUE (N1: a plugin's env
/// can carry tokens; names are logged, values are not). `head` is the dialog's
/// bold first line (ours, never page data).
pub struct Question {
    head: String,
    text: String,
    log: String,
    /// #74: Some only from spawn_question_always; ask_with takes it out before presenting
    remember: Option<Remember>,
    /// #74: the dialog shows the Always button (+ ALWAYS_NOTE); set by ask_with only
    always: bool,
}

#[cfg(test)]
impl Question {
    /// what the dialog body says (tests read it; nothing answers through it)
    pub fn body(&self) -> &str {
        &self.text
    }
}

const TRUST_HEAD: &str = "Turn on community plugins for this vault?";
const SPAWN_HEAD: &str = "A plugin wants to run a program. Read all of it (scroll) before you answer.";
const OPEN_HEAD: &str = "Open this with the default application? It may run it. Read all of it (scroll) before you answer.";
const SECURITY_HEAD: &str = "Lower a protection in Settings › Security?";
const OFFLINE_OPEN_HEAD: &str = "Offline mode is on. Open this link in your browser?";
const MIC_HEAD: &str = "Start recording from the microphone?";

/// #295: the mic prompt's body. `vault` = the open vault's path as Rust holds it (cur_vault, never
/// page data), Debug-quoted like every value in these dialogs; the rest is ours.
pub fn mic_text(vault: &str) -> String {
    format!(
        "The Audio recorder wants to record from your microphone.\n\n\
         Vault: {}\n\n\
         Press Record only if you started this recording yourself just now (ribbon button, \
         command or hotkey): page or plugin code can ask for a recording, but cannot answer \
         this window. While it records, the window title starts with \"{}\". The recording is \
         saved as an attachment when you stop it.\n\n\
         This answer covers this one recording only: every new recording asks again. \
         Settings › Security › {} = off refuses every recording without asking.",
        shown(vault),
        crate::audiorec::REC_MARK.trim_end_matches(" — "),
        crate::security::MIC_NAME
    )
}

/// #295: the question asked before EVERY recording start (Record / Cancel, default Cancel).
/// No third "Always allow" button, on purpose (#295 follow-up): the one Always pattern in these
/// dialogs (#74, spawn) is keyed by (vault, plugin id, program), and that plugin id is what the
/// PAGE passes to desk_proc_spawn — a self-reported identity any page code can claim (audit /
/// pentest H3). The mic's always-allow is the app-wide Settings › Security › Microphone =
/// "always" instead, set in Settings through the native Security confirm (main.rs
/// security_mic_set); with it this question is not asked at all.
pub fn mic_question(vault: &str) -> Question {
    let text = mic_text(vault);
    Question { head: MIC_HEAD.into(), log: text.clone(), text, remember: None, always: false }
}

/// #295: the confirm for Settings › Security › Microphone off -> ask (security::mic_weakens)
pub fn security_mic_question(new: crate::security::Mic) -> Question {
    let text = crate::security::mic_weaken_text(new);
    Question { head: SECURITY_HEAD.into(), log: text.clone(), text, remember: None, always: false }
}

/// devaccess: the confirm for a weakening Settings › Security › Device access change
/// (security::mic_weakens on that row: off -> ask, off / ask -> always)
pub fn security_dev_question(field: &str, new: crate::security::Mic) -> Question {
    let text = crate::security::dev_weaken_text(field, new);
    Question { head: SECURITY_HEAD.into(), log: text.clone(), text, remember: None, always: false }
}

/// devaccess: what each Device access row's per-request consent says (Rust constants only: no
/// origin, plugin id, URL or any other page-reported value goes into this dialog)
pub const DEVICE_WHAT: &[(&str, &str, &str)] = &[
    ("camera", "Allow the camera?", "Page or plugin code in this window asks to turn on your camera."),
    ("location", "Allow your location?", "Page or plugin code in this window asks for your location."),
    ("notifications", "Allow notifications?", "Page or plugin code in this window asks to show desktop notifications."),
    ("pointerLock", "Allow pointer lock?", "Page or plugin code in this window asks to lock and hide your mouse pointer."),
];

/// the body of a row's per-request consent; None for a field that is not a Device access row
pub fn device_text(field: &str) -> Option<String> {
    let (f, _, what) = DEVICE_WHAT.iter().find(|r| r.0 == field)?;
    let n = crate::security::dev_name(f);
    let live = if *f == "camera" {
        format!(" While the camera is on, the window title starts with \"{}\".", crate::audiorec::CAM_MARK.trim_end_matches(" — "))
    } else {
        String::new()
    };
    Some(format!(
        "{what}\n\nPress Allow once only if you yourself just did something in this window that needs \
         it: page or plugin code can ask, but cannot answer this window.{live}\n\n\
         This answer is not remembered by opensidian, but the web engine may let this same page \
         reuse it (e.g. turn the camera on again) without asking until the page reloads or the \
         window closes; after that a new request asks again. \
         Settings › Security › Device access › {n} = off refuses every request without asking; \
         always allow grants without asking (after a confirm)."
    ))
}

/// devaccess: the question for ONE request of a row set to ask (Cancel / Allow once, default Cancel)
pub fn device_question(field: &str) -> Option<Question> {
    let head = DEVICE_WHAT.iter().find(|r| r.0 == field)?.1;
    let text = device_text(field)?;
    Some(Question { head: head.into(), log: text.clone(), text, remember: None, always: false })
}
const ATTACH_HEAD: &str = "Attach this file from outside the vault?";
const PLUGIN_ACK_HEAD: &str = "Allow this plugin code to run? Read all of it (scroll) before you answer.";

pub fn trust_question(canon: &str) -> Question {
    let text = trust_text(canon);
    Question { head: TRUST_HEAD.into(), log: text.clone(), text, remember: None, always: false }
}

/// #251 + plgsettings (0.9.7 T2): turning restricted mode off with enabled plugins that are not
/// allowed as they are on disk. `ack` = plugin_pins::ack_text of what Rust measured: the trust body
/// lists that code, so Trust answers both (one question, as stock asks once); Cancel = nothing.
pub fn trust_question_with_plugins(canon: &str, ack: &str) -> Question {
    let text = format!("{}\n\nTrust also allows this plugin code as it is on disk now:\n\n{ack}", trust_text(canon));
    Question { head: TRUST_HEAD.into(), log: text.clone(), text, remember: None, always: false }
}

/// `sp` = the Spec after resolve() (absolute file). Allow once / Deny only.
pub fn spawn_question(sp: &Spec) -> Question {
    Question { head: SPAWN_HEAD.into(), text: spawn_text(sp), log: spawn_log(sp), remember: None, always: false }
}

/// #74: a plugin's spawn question that ALSO offers "Always allow this program". `plugin` /
/// `version` = the plugin id and its manifest.json version as spawn_allow::plugin_fingerprint
/// read them from disk. The body names the plugin and carries ALWAYS_NOTE (ADDENDUM 2).
pub fn spawn_question_always(sp: &Spec, plugin: &str, version: &str, remember: Remember) -> Question {
    // 05-F3 / 03-F6 (Windows): an interpreter is asked every time, even with a stored grant
    #[cfg(windows)]
    if interpreter(&sp.file) {
        drop(remember);
        let q = spawn_question(sp);
        let tail = format!("\n\nPlugin: {} (version {})\n\n{}", shown(plugin), shown(version), NO_ALWAYS_INTERPRETER);
        return Question { text: q.text + &tail, log: q.log + &tail, ..q };
    }
    let tail = format!(
        "\n\nPlugin: {} (version {})\n\n{}",
        shown(plugin),
        shown(version),
        ALWAYS_NOTE
    );
    Question {
        head: SPAWN_HEAD.into(),
        text: spawn_text(sp) + &tail,
        log: spawn_log(sp) + &tail,
        remember: Some(remember),
        always: false,
    }
}

/// #144: the confirm for a security_set that lowers a protection (security::weakens). The body
/// is security::weaken_text: the field is one security::validate accepted, never page text.
pub fn security_question(field: &str, on: bool) -> Question {
    let text = crate::security::weaken_text(field, on);
    Question { head: SECURITY_HEAD.into(), log: text.clone(), text, remember: None, always: false }
}

/// #144 toggle 3: `url` passed main.rs check_external; the body Debug-quotes it
pub fn offline_open_question(url: &str) -> Question {
    let text = crate::security::offline_open_text(url);
    Question { head: OFFLINE_OPEN_HEAD.into(), log: text.clone(), text, remember: None, always: false }
}

/// #280: the confirm before "Insert attachment" imports a path typed in the page. `path` and
/// `note` are page text: Debug-quoted in a read-only body, never markup, never cut.
pub fn attach_text(path: &str, note: &str) -> String {
    format!(
        "File: {:?}\nInto the vault, for note: {:?}\n\nAn image is MOVED into the attachment folder (it is removed from where it is now); a PDF is copied.\nOnly answer Attach if you typed this path yourself.",
        path, note
    )
}

pub fn attach_question(path: &str, note: &str) -> Question {
    let text = attach_text(path, note);
    Question { head: ATTACH_HEAD.into(), log: text.clone(), text, remember: None, always: false }
}

/// #251: `text` = plugin_pins::ack_text (built by plugins_pin_ack from what Rust measured; ids and
/// versions Debug-quoted). Cancel / Allow only, Cancel is the default.
pub fn plugin_ack_question(text: String) -> Question {
    Question { head: PLUGIN_ACK_HEAD.into(), log: text.clone(), text, remember: None, always: false }
}

/// goal excal-core: turning ON the Excalidraw core plugin's "Allow network access" for one vault.
/// `vault` = the canonical vault path as Rust holds it (never page data), Debug-quoted. Names
/// exactly what the switch enables; Keep offline is the default.
pub const EXCAL_NET_HEAD: &str = "Allow the Excalidraw core plugin to use the network in this vault?";
pub fn excal_net_text(vault: &str) -> String {
    format!(
        "Vault: {:?}\n\nThis enables one thing: a \"Browse libraries\" button in Excalidraw drawings that opens https://libraries.excalidraw.com in your system browser.\nEverything else stays offline: fonts and assets are local; no share link, no collaboration, no web embeds, no image URLs.\nThe choice is stored in this app's settings for this vault folder only; a file inside a vault cannot turn it on. Turn it off any time in Settings › Excalidraw.",
        vault
    )
}

pub fn excal_net_question(vault: &str) -> Question {
    let text = excal_net_text(vault);
    Question { head: EXCAL_NET_HEAD.into(), log: text.clone(), text, remember: None, always: false }
}

/// Bases P2 (SPEC §3 D-1): turning ON "Bases: allow remote content" for one vault. `vault` = the
/// canonical vault path as Rust holds it (never page data), Debug-quoted. Keep blocked is the default.
pub const BASES_NET_HEAD: &str = "Allow Bases to load remote images in this vault?";
pub fn bases_net_text(vault: &str) -> String {
    format!(
        "Vault: {:?}\n\nThis enables one thing: images with a web address (image(\"https://…\"), <img> in html(), card covers) in Bases views of this vault are loaded from the internet. Loading an image tells its server that you opened the base.\nIt also needs Settings › Security › \"Load external resources\" on, and it stays off in offline mode.\nNever loaded, on or off: iframes, embeds, objects, links, CSS urls, file:// paths and paths outside the vault.\nThe choice is stored in this app's settings for this vault folder only; a file inside a vault cannot turn it on. Turn it off any time in Settings › Bases.",
        vault
    )
}

pub fn bases_net_question(vault: &str) -> Question {
    let text = bases_net_text(vault);
    Question { head: BASES_NET_HEAD.into(), log: text.clone(), text, remember: None, always: false }
}

/// R5: an open through the default opener. `sp` = the resolved opener Spec (no env)
pub fn open_question(sp: &Spec, target: &str) -> Question {
    let text = open_text(sp, target);
    Question { head: OPEN_HEAD.into(), log: text.clone(), text, remember: None, always: false }
}

const AGENT_HEAD: &str = "Let AI agents on this computer use this vault?";
const AGENT_MODE_HEAD: &str = "Give agents more power in this vault?";
const AGENT_CONNECT_HEAD: &str = "An agent wants to connect to this vault.";
const AGENT_NET_HEAD: &str = "Make this vault's agent port reachable from the network?";

/// what each mode lets an agent do, in the dialogs' words (Rust constants only)
fn mode_words(mode: &str) -> &'static str {
    match mode {
        "read" => "Read: it can read and search notes and canvases, nothing else.",
        "edit" => "Edit: it can change, create and edit notes and canvases DIRECTLY, without asking you first                    (File recovery keeps a snapshot before every change).",
        _ => "Suggest: it can read notes and propose changes; nothing in the vault changes until you accept a proposal.",
    }
}

/// what a change of agent access needs said besides its before -> after lines (mcp::cfg
/// works it out from the stored state, never from page text)
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AgentNotes<'a> {
    /// a vault goes from not served to served: the mode it is served with
    pub serving: Option<&'a str>,
    /// a protection is lowered (served, mode up, a tool or command on, a folder less
    /// excluded, the port opened or widened)
    pub lowers: bool,
    /// the TCP port is (or stays) on an address reachable from the network
    pub network: bool,
}

const AGENT_CHANGE_HEAD: &str = "Change agent access for this vault?";

const AGENT_SERVING_NOTE: &str = "MCP for this vault lets AI agent programs on this computer (Claude Code, Codex, Gemini CLI and \
     others) use this vault through \"opensidian --mcp\" while opensidian is running. Every agent client is \
     asked about again when it first connects. Nothing is ever stored in the vault: the setting lives in \
     opensidian's own config.";

const AGENT_NETWORK_NOTE: &str = "The agent port is reachable from the network: any computer that can reach the address can \
     try to connect. Use it only on a private network you control (for example a Tailscale tailnet), never on \
     a public interface. The connection is not encrypted by opensidian.";

/// agent access: the ONE confirm for every change the Settings page (or any page script)
/// asks for — a batch of changes from one Save is one question. `vault` = the window's vault
/// path as Rust holds it; `lines` = "what: before -> after", built by mcp::cfg::describe from
/// validated values (page strings Debug-quoted there).
pub fn agent_change_text(vault: &str, lines: &[String], notes: AgentNotes) -> String {
    let mut t = format!("Vault: {}\n\n", shown(vault));
    for l in lines {
        t.push_str(l);
        t.push('\n');
    }
    if let Some(mode) = notes.serving {
        t.push_str(&format!("\nMode: {}\n\n{AGENT_SERVING_NOTE}\n", mode_words(mode)));
    }
    if notes.network {
        t.push_str(&format!("\n{AGENT_NETWORK_NOTE}\n"));
    }
    t.push_str(
        "\nThis applies to every agent connected to this vault, at once. Cancel leaves every setting as \
         it is. Every change of agent access asks here, including switching off and lowering.",
    );
    t
}

pub fn agent_change_question(vault: &str, lines: &[String], notes: AgentNotes) -> Question {
    let text = agent_change_text(vault, lines, notes);
    let head = if notes.serving.is_some() {
        AGENT_HEAD
    } else if notes.network {
        AGENT_NET_HEAD
    } else if notes.lowers {
        AGENT_MODE_HEAD
    } else {
        AGENT_CHANGE_HEAD
    };
    Question { head: head.into(), log: text.clone(), text, remember: None, always: false }
}

/// agent access: the native window that shows this vault's TCP token once, with a native
/// Copy button. The token goes from mcp::cfg straight into the dialog; nothing returns it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn agent_token_text(vault: &str) -> String {
    format!(
        "Vault: {}\n\nSend this token as the Authorization: Bearer header from the agent client you set \
         up. Keep it secret. Copy puts it on the clipboard; closing this window forgets it here.",
        shown(vault)
    )
}

/// agent access: the first connection of an agent client. `client` is what the client says
/// about itself (MCP clientInfo.name) — shown "(self-reported)", Debug-quoted, never trusted;
/// `hint` = mcp::sock::parent_hint of the bridge process (best effort, may be absent)
pub fn agent_connect_text(client: &str, hint: Option<&str>, vault: &str, mode: &str) -> String {
    let started = match hint {
        Some(h) => format!("{} (best guess, from the process list)", shown(h)),
        None => "unknown".into(),
    };
    format!(
        "Client: {} (self-reported)\nStarted by: {}\nVault: {}\nMode: {}\n\n\
         The client's name is what the program says about itself: any program running as you can \
         claim any name. Press Allow only if you started this agent yourself just now. The answer \
         covers this one connection; a new connection asks again.",
        shown(client),
        started,
        shown(vault),
        mode_words(mode)
    )
}

pub fn agent_connect_question(client: &str, hint: Option<&str>, vault: &str, mode: &str) -> Question {
    let text = agent_connect_text(client, hint, vault, mode);
    Question { head: AGENT_CONNECT_HEAD.into(), log: text.clone(), text, remember: None, always: false }
}

/// how the dialog names the TCP peer. A loopback peer is marked "local or forwarded through a
/// proxy": `tailscale serve`, an SSH tunnel or any other forwarder on this computer connects
/// from loopback too, so a loopback address never says the agent runs on this computer.
pub fn tcp_peer_words(remote: &str) -> String {
    use std::net::{IpAddr, SocketAddr};
    let ip = remote.parse::<SocketAddr>().map(|a| a.ip()).or_else(|_| remote.parse::<IpAddr>());
    let loopback = match ip {
        Ok(IpAddr::V6(v6)) => v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()),
        Ok(ip) => ip.is_loopback(),
        Err(_) => false,
    };
    if loopback {
        format!("{} (local or forwarded through a proxy)", shown(remote))
    } else {
        shown(remote)
    }
}

/// agent access: a new connection over the vault's TCP port. `remote` is the peer address
/// the app saw on the connection (not something the client says); it already passed the
/// vault's access token.
pub fn agent_connect_tcp_question(client: &str, remote: &str, vault: &str, mode: &str) -> Question {
    let text = format!(
        "Client: {} (self-reported)\nConnected over: TCP from {}\nVault: {}\nMode: {}\n\n\
         The client's name is what the program says about itself. It sent this vault's access \
         token, so it got the token from you or from this computer's app settings. Press Allow \
         only if you started this agent yourself just now. The answer covers this one \
         connection; a new connection asks again.",
        shown(client),
        tcp_peer_words(remote),
        shown(vault),
        mode_words(mode)
    );
    Question { head: AGENT_CONNECT_HEAD.into(), log: text.clone(), text, remember: None, always: false }
}

const AGENT_DENIED_HEAD: &str = "An agent tried something this vault does not allow.";

/// agent access: a call of a connected agent that the vault's settings refused
/// (mcp::denied). Every value is built by Rust; the agent's own strings (`client`, `tool`,
/// `target`) are Debug-quoted here, `client` capped by the caller, so none can fake a line.
/// `why` = the setting that blocked it, `lines` = what Allow always changes (before -> after,
/// mcp::cfg::describe).
pub fn agent_denied_text(vault: &str, client: &str, tool: &str, target: Option<&str>, why: &str, lines: &[String]) -> String {
    let mut t = format!(
        "Vault: {}\nClient: {} (self-reported)\nTool: {}\nTarget: {}\nBlocked by: {}\n\nAllow always changes the settings of this vault:\n",
        shown(vault),
        shown(client),
        shown(tool),
        target.map(shown).unwrap_or_else(|| "(none)".into()),
        why
    );
    for l in lines {
        t.push_str("  ");
        t.push_str(l);
        t.push('\n');
    }
    t.push_str(
        "\nThe client's name is what the program says about itself. A note the agent read can ask it to \
         try things you never asked for: allow only what you expected. Deny (the default) refuses this \
         call as before. Allow once lets this one call through and stores nothing. Allow always stores \
         the change above. Deny for this session asks nothing more until the agent reconnects. Always \
         deny never asks about this again (Settings › MCP lists it).",
    );
    t
}

/// agent-core: the Agent core plugin's native confirm (agentchat). `head` is ours (a constant
/// chosen by agentchat, never page data); `vault` is the window's vault as Rust holds it; `lines`
/// are built by agentchat from validated values, page strings Debug-quoted there.
pub fn agentchat_text(vault: &str, lines: &[String]) -> String {
    let mut t = format!("Vault: {}\n\n", shown(vault));
    for l in lines {
        t.push_str(l);
        t.push('\n');
    }
    t.push_str(
        "\nThis is the Agent core plugin (the chat in the left sidebar), not MCP. Cancel leaves every \
         setting as it is.",
    );
    t
}

pub fn agentchat_question(head: &'static str, vault: &str, lines: &[String]) -> Question {
    let text = agentchat_text(vault, lines);
    Question { head: head.into(), log: text.clone(), text, remember: None, always: false }
}

pub fn agent_denied_question(vault: &str, client: &str, tool: &str, target: Option<&str>, why: &str, lines: &[String]) -> Question {
    let text = agent_denied_text(vault, client, tool, target, why, lines);
    Question { head: AGENT_DENIED_HEAD.into(), log: text.clone(), text, remember: None, always: false }
}

/// the dialog's answer. Only answer_of() makes Once / Always — from a GTK response
/// the user produced by pressing Allow once / Trust / Always allow this program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    No,
    Once,
    Always,
}

/// Accept = Allow once / Trust; Apply = Always allow this program (a button only a
/// question with a Remember has); everything else (Reject, DeleteEvent, None, ...) = No
#[cfg(target_os = "linux")]
fn answer_of(r: gtk::ResponseType) -> Answer {
    match r {
        gtk::ResponseType::Accept => Answer::Once,
        gtk::ResponseType::Apply => Answer::Always,
        _ => Answer::No,
    }
}

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// one question, one at a time: `present` puts it in front of the user and hands
/// the answer to the sender (false = it could not be presented = NO). Every call
/// presents, unless the question carries a Remember whose stored grant answers it (#74):
/// checked before the lock (no wait behind an open dialog) and AGAIN under it, so the
/// identical questions queued behind a dialog answered "Always" are released, not asked.
/// Always stores the grant UNDER the lock (before the next queued one looks) and only for
/// a question that carries a Remember; an Always without one is NO.
fn ask_with(kind: Kind, mut q: Question, present: impl FnOnce(Kind, Question, std::sync::mpsc::Sender<Answer>) -> bool) -> bool {
    let remember = q.remember.take().filter(|_| kind == Kind::Spawn);
    if remember.as_ref().is_some_and(|r| (r.granted)()) {
        return true;
    }
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    if remember.as_ref().is_some_and(|r| (r.granted)()) {
        return true; // queued behind the dialog whose Always stored this grant
    }
    q.always = remember.is_some();
    let (tx, rx) = std::sync::mpsc::channel::<Answer>();
    if !present(kind, q, tx) {
        return false;
    }
    // a dialog torn down without a response drops tx: recv errs -> No
    match rx.recv().unwrap_or(Answer::No) {
        Answer::Once => true,
        Answer::Always => match remember {
            Some(r) => {
                (r.grant)();
                true
            }
            None => false,
        },
        Answer::No => false,
    }
}

/// ask the user; true only when Allow once / Trust was pressed for THIS
/// question. BLOCKS until the answer: call it from a worker thread, never the
/// main thread.
fn ask_blocking(win: &tauri::Window, kind: Kind, q: Question) -> bool {
    ask_with(kind, q, |kind, q, tx| {
        let w2 = win.clone();
        win.run_on_main_thread(move || show_dialog(&w2, kind, &q, tx)).is_ok()
    })
}

/// R2: the most questions in flight at once — the one on screen and the ones
/// queued behind it (each holds a blocking-pool thread while it waits)
pub const MAX_IN_FLIGHT: usize = 5;

static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

/// R2: a place in the bounded queue; dropping it frees the place. BB2 (PR #42 round 11): the
/// commands take it FIRST (admit), before any lookup or pin, and hand it to ask, which demands it
pub struct Slot(());

impl Drop for Slot {
    fn drop(&mut self) {
        IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
    }
}

/// R2: a place in the queue, or EBUSY at once (nothing asked, no thread taken)
/// when MAX_IN_FLIGHT questions are already open or queued. BB2: called before resolve / pin /
/// shell_target, so a refused request has done no fs work and opened no fd
pub fn admit() -> Result<Slot, String> {
    IN_FLIGHT
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| (n < MAX_IN_FLIGHT).then_some(n + 1))
        .map(|_| Slot(()))
        .map_err(|n| format!("EBUSY: {n} consent questions are already open or waiting (at most {MAX_IN_FLIGHT}); refused, nothing asked"))
        .inspect_err(|e| eprintln!("[consent] {e}"))
}

/// the async front door the commands await: Ok(true) only for Allow once /
/// Trust; Ok(false) for every NO (any failure on the way included). BB2: `slot` = the place
/// admit() gave the request before its resolve / pin / question building (R2's EBUSY is now
/// admit's, at the top of the command: ask no longer admits itself)
pub async fn ask(slot: Slot, win: tauri::Window, kind: Kind, q: Question) -> Result<bool, String> {
    let what = match kind {
        Kind::Trust => "trust",
        Kind::Spawn => "spawn",
        Kind::Security => "security",
        Kind::OfflineOpen => "offline-open",
        Kind::Mic => "mic",
        Kind::Device(_) => "device",
        Kind::Attach => "attach",
        Kind::PluginAck => "plugin-ack",
        Kind::Agent => "agent",
        Kind::AgentConnect => "agent-connect",
        Kind::AgentDenied => "agent-denied",
        Kind::ExcalNet => "excal-net",
        Kind::AgentChat => "agentchat",
        Kind::BasesNet => "bases-net",
    };
    eprintln!("[consent] {what}: asking");
    let yes = tauri::async_runtime::spawn_blocking(move || {
        let _slot = slot;
        ask_blocking(&win, kind, q)
    })
    .await
    .unwrap_or(false);
    eprintln!("[consent] {what}: {}", if yes { "allowed" } else { "denied" });
    Ok(yes)
}

/// the place a synchronous question needs before it is asked: an agent connection question has
/// its own lane, bounded where it is asked (mcp::server CONNECT_OPEN and its rates, the TCP
/// listener's Budget), so agent connections never take a place in the shared queue and can
/// never make another question of the app EBUSY; every other kind takes a place from admit()
pub fn place_for(kind: Kind) -> Result<Option<Slot>, String> {
    match kind {
        Kind::AgentConnect => Ok(None),
        _ => admit().map(Some),
    }
}

/// agent access: the synchronous door for a thread that is not tauri's (an agent connection's
/// worker in mcp::server): its place (place_for: EBUSY = NO, nothing asked), then the same
/// native question as ask(). BLOCKS until the answer; never call it on the main thread.
pub fn ask_sync(win: &tauri::Window, kind: Kind, q: Question) -> bool {
    let Ok(_slot) = place_for(kind) else { return false };
    eprintln!("[consent] {kind:?}: asking");
    let yes = ask_blocking(win, kind, q);
    eprintln!("[consent] {kind:?}: {}", if yes { "allowed" } else { "denied" });
    yes
}

/// agent access, a change asked for by the Settings page: the same native question as
/// ask_sync, but bounded by the page's own limit (mcp::cfg::PAGE_GATE: one open at a time, a
/// cooldown after Cancel, a per-minute cap) instead of a place in the shared queue, so page
/// requests can neither fill that queue nor wait in it. The caller holds a PageTicket.
/// BLOCKS until the answer; never call it on the main thread.
pub fn ask_page_sync(win: &tauri::Window, _ticket: &crate::mcp::cfg::PageTicket, q: Question) -> bool {
    eprintln!("[consent] agent (page): asking");
    let yes = ask_blocking(win, Kind::Agent, q);
    eprintln!("[consent] agent (page): {}", if yes { "allowed" } else { "denied" });
    yes
}

/// agent access, a refused call (mcp::denied::decide's `ask`): the denied-call question with its
/// five buttons (Linux; macOS / Windows: Deny and Allow once). NEVER queued: while another native
/// question is up (ONE_AT_A_TIME held) or the shared queue is full it is not shown (NotShown =
/// Deny, nothing stored, no cooldown). The dialog closes itself after denied::ASK_TIMEOUT_MS
/// (Timeout = Deny); a dialog torn down without an answer = Deny. BLOCKS until then; never call it
/// on the main thread.
pub fn ask_denied_sync(win: &tauri::Window, q: Question) -> crate::mcp::denied::Reply {
    use crate::mcp::denied::{Answer as Pick, Reply, ASK_TIMEOUT_MS};
    let Ok(_slot) = admit() else { return Reply::NotShown };
    let _one = match ONE_AT_A_TIME.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            eprintln!("[consent] agent-denied: another question is open; not shown (denied)");
            return Reply::NotShown;
        }
    };
    eprintln!("[consent] agent-denied: asking");
    let (tx, rx) = std::sync::mpsc::channel::<Reply>();
    let w2 = win.clone();
    if win.run_on_main_thread(move || show_denied(&w2, &q, tx)).is_err() {
        return Reply::NotShown;
    }
    // the dialog answers Timeout itself at ASK_TIMEOUT_MS; this is only the backstop
    let r = match rx.recv_timeout(std::time::Duration::from_millis(ASK_TIMEOUT_MS + 5_000)) {
        Ok(r) => r,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Reply::Timeout,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Reply::Answer(Pick::Deny),
    };
    eprintln!("[consent] agent-denied: {r:?}");
    r
}

/// Linux: the denied-call dialog's GTK response -> its answer. Every response that is not one of
/// the four other buttons (Reject = Deny, Esc / closing = DeleteEvent, None, ...) is Deny.
#[cfg(target_os = "linux")]
fn denied_answer_of(r: gtk::ResponseType) -> crate::mcp::denied::Answer {
    use crate::mcp::denied::Answer as Pick;
    match r {
        gtk::ResponseType::Accept => Pick::AllowOnce,
        gtk::ResponseType::Apply => Pick::AllowAlways,
        gtk::ResponseType::Other(DENY_SESSION_ID) => Pick::DenySession,
        gtk::ResponseType::Other(ALWAYS_DENY_ID) => Pick::AlwaysDeny,
        _ => Pick::Deny,
    }
}

#[cfg(target_os = "linux")]
const DENY_SESSION_ID: u16 = 2;
#[cfg(target_os = "linux")]
const ALWAYS_DENY_ID: u16 = 1;

#[cfg(target_os = "linux")]
fn show_denied(win: &tauri::Window, q: &Question, tx: std::sync::mpsc::Sender<crate::mcp::denied::Reply>) {
    use gtk::glib::prelude::Cast;
    let parent = win.gtk_window().ok().map(|w| w.upcast::<gtk::Window>());
    present_denied(parent, q, move |r| {
        let _ = tx.send(r);
    });
}

/// macOS and Windows: the shared two-button question (Deny / Allow once) for now; its answer
/// is forwarded from a helper thread so the main thread never waits
#[cfg(not(target_os = "linux"))]
fn show_denied(win: &tauri::Window, q: &Question, tx: std::sync::mpsc::Sender<crate::mcp::denied::Reply>) {
    use crate::mcp::denied::{Answer as Pick, Reply};
    let (atx, arx) = std::sync::mpsc::channel::<Answer>();
    show_dialog(win, Kind::AgentDenied, q, atx);
    std::thread::spawn(move || {
        let r = match arx.recv() {
            Ok(Answer::Once) => Pick::AllowOnce,
            _ => Pick::Deny,
        };
        let _ = tx.send(Reply::Answer(r));
    });
}

/// the denied-call GTK dialog: built like present() (head ours, the body plain text in a read-only
/// view, presentation(AgentDenied): no modal grab, no keyboard at map), five buttons with Deny the
/// default and focused, Esc = Deny. After ASK_TIMEOUT_MS it answers Timeout and closes itself.
/// `on` gets exactly one answer.
#[cfg(target_os = "linux")]
fn present_denied(parent: Option<gtk::Window>, q: &Question, on: impl FnOnce(crate::mcp::denied::Reply) + 'static) {
    use crate::mcp::denied::{Reply, ASK_TIMEOUT_MS};
    use gtk::prelude::*;
    let kind = Kind::AgentDenied;
    let how = presentation(kind);
    let flags = if how.modal { gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT } else { gtk::DialogFlags::DESTROY_WITH_PARENT };
    let d = gtk::MessageDialog::new(parent.as_ref(), flags, gtk::MessageType::Warning, gtk::ButtonsType::None, q.head.as_str());
    d.set_title(AGENT_DENIED_TITLE);
    let buf = gtk::TextBuffer::new(None::<&gtk::TextTagTable>);
    buf.set_text(&q.text);
    let tv = gtk::TextView::with_buffer(&buf);
    tv.set_editable(false);
    tv.set_cursor_visible(false);
    tv.set_wrap_mode(gtk::WrapMode::Char);
    tv.set_left_margin(6);
    tv.set_right_margin(6);
    let sw = gtk::ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    sw.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    sw.set_shadow_type(gtk::ShadowType::In);
    sw.set_size_request(BODY_W, BODY_H);
    sw.add(&tv);
    d.content_area().add(&sw);
    eprintln!("[consent] dialog text: {:?}", q.log);
    let _ = d.add_button("_Deny", gtk::ResponseType::Reject);
    let _ = d.add_button("Deny for this _session", gtk::ResponseType::Other(DENY_SESSION_ID));
    let _ = d.add_button("Al_ways deny", gtk::ResponseType::Other(ALWAYS_DENY_ID));
    let _ = d.add_button("Allow _once", gtk::ResponseType::Accept);
    let _ = d.add_button("Allow _always", gtk::ResponseType::Apply);
    d.set_default_response(gtk::ResponseType::Reject);
    d.set_keep_above(true);
    d.set_focus_on_map(how.take_focus);
    let on = std::rc::Rc::new(std::cell::RefCell::new(Some(Box::new(on) as Box<dyn FnOnce(Reply)>)));
    let on2 = on.clone();
    d.connect_response(move |d, r| {
        let f = on.borrow_mut().take();
        if let Some(f) = f {
            f(Reply::Answer(denied_answer_of(r)));
        }
        // SAFETY: as in present(): the dialog is ours alone, destroyed from its own handler
        unsafe { d.destroy() };
    });
    let weak = d.downgrade();
    let _ = gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(ASK_TIMEOUT_MS), move || {
        let f = on2.borrow_mut().take();
        if let Some(f) = f {
            eprintln!("[consent] agent-denied: no answer in time; denied");
            f(Reply::Timeout);
            if let Some(d) = weak.upgrade() {
                // SAFETY: the dialog is ours alone; nothing else holds a strong handle to it
                unsafe { d.destroy() };
            }
        }
    });
    d.show_all();
    if let Some(b) = d.widget_for_response(gtk::ResponseType::Reject) {
        b.grab_focus();
    }
    if how.take_focus {
        d.present();
    }
}

/* #296: how a question takes the screen. The trust, security and offline-open questions answer
   something the user JUST did (the restricted-mode switch, a Settings › Security change, a link
   click): modal, focused, in front — the next key the user presses is meant for them. A plugin's
   spawn question is not: a plugin starts programs on its own schedule (obsidian-git runs
   `git show --textconv :<file>` when a note is opened or changed, `git status` on a timer), so its
   dialog maps while the user is typing somewhere else. Modal + present() took the keyboard at
   that instant: the rest of what was typed for the quick switcher / palette / note went into the
   dialog and the typed Return answered Deny (the default) — the plugin's program was refused
   (EPERM "denied by the user", the plugin's console error at node-desktop.js deskErr) and the
   user's own action was lost (harness gitdiffloop on develop 3b46919: 3 of 20 diff-view runs).
   So a spawn question maps WITHOUT the keyboard and WITHOUT a modal grab: the window the user
   types in keeps every key, nothing typed for it can answer the question, and the dialog stays
   in front (keep-above) until the user answers it with a click or by focusing it (then Enter is
   still Deny). Nothing is answered for the user: every question still needs its button. */
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Presentation {
    /// a GTK modal grab: the parent window gets no input while the question is up
    pub modal: bool,
    /// map with the keyboard focus and present() it (raise + focus)
    pub take_focus: bool,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn presentation(kind: Kind) -> Presentation {
    match kind {
        // an agent connects on its own schedule (the user typed into a terminal, not into us):
        // like a spawn, the question maps without taking the keyboard
        // a refused call happens on the agent's schedule too: nothing typed elsewhere may answer it
        Kind::Spawn | Kind::AgentConnect | Kind::AgentDenied => Presentation { modal: false, take_focus: false },
        Kind::Agent | Kind::Trust | Kind::Security | Kind::OfflineOpen | Kind::Mic | Kind::Device(_) | Kind::Attach | Kind::PluginAck | Kind::ExcalNet | Kind::AgentChat | Kind::BasesNet => {
            Presentation { modal: true, take_focus: true }
        }
    }
}

/// the scrolled body's fixed size (F2/F6): the dialog never outgrows the screen
#[cfg(target_os = "linux")]
const BODY_W: i32 = 640;
#[cfg(target_os = "linux")]
const BODY_H: i32 = 320;

#[cfg(target_os = "linux")]
fn show_dialog(win: &tauri::Window, kind: Kind, q: &Question, tx: std::sync::mpsc::Sender<Answer>) {
    use gtk::glib::prelude::Cast;
    let parent = win.gtk_window().ok().map(|w| w.upcast::<gtk::Window>());
    present(parent, kind, q, move |a| {
        let _ = tx.send(a);
    });
}

/* devaccess: a Device access row set to "ask" — ONE request, one native question, asked from the
   WebKit permission-request handler itself (GTK main thread, so nothing blocks: the request stays
   pending until the answer arrives through `on`). Bounded like every question: a place from
   admit() (EBUSY = refused, nothing asked; the caller denies) held until the answer, and at most
   one device question per window at a time (a second request while one is open is refused, never
   queued as a dialog flood). `on(true)` only for Allow once; Cancel, Escape, closing it, or a
   field that is not a row = false. */
#[cfg(target_os = "linux")]
thread_local! {
    static DEVICE_OPEN: std::cell::RefCell<std::collections::HashSet<String>> = std::cell::RefCell::new(Default::default());
}

#[cfg(target_os = "linux")]
pub fn ask_device(slot: Slot, parent: Option<gtk::Window>, label: &str, field: &'static str, on: impl FnOnce(bool) + 'static) {
    let Some(q) = device_question(field) else {
        eprintln!("[consent] device {field}: not a Device access row; denied, nothing asked");
        return on(false);
    };
    if !DEVICE_OPEN.with(|s| s.borrow_mut().insert(label.to_string())) {
        eprintln!("[consent] device {field}: a device question is already open in {label}; denied, nothing asked");
        return on(false);
    }
    eprintln!("[consent] device {field}: asking");
    let label = label.to_string();
    present(parent, Kind::Device(field), &q, move |a| {
        let _slot = slot;
        let _ = DEVICE_OPEN.try_with(|s| s.borrow_mut().remove(&label));
        let yes = a == Answer::Once;
        eprintln!("[consent] device {field}: {}", if yes { "allowed" } else { "denied" });
        on(yes);
    });
}

/// the GTK dialog: head ours, body a read-only text view, the refusing button default + focused;
/// `on` gets the answer exactly once (closing it without a response never answers yes)
#[cfg(target_os = "linux")]
fn present(parent: Option<gtk::Window>, kind: Kind, q: &Question, on: impl FnOnce(Answer) + 'static) {
    use gtk::prelude::*;
    let (title, no, yes) = match kind {
        Kind::Trust => (TRUST_TITLE, "_Cancel", "_Trust"),
        Kind::Spawn => (SPAWN_TITLE, "_Deny", "Allow _once"),
        Kind::Security => (SECURITY_TITLE, "_Keep protection", "_Lower protection"),
        Kind::OfflineOpen => (OFFLINE_OPEN_TITLE, "_Cancel", "_Open in browser"),
        Kind::Mic => (MIC_TITLE, "_Cancel", "_Record"),
        Kind::Device(_) => (DEVICE_TITLE, "_Cancel", "_Allow once"),
        Kind::Attach => (ATTACH_TITLE, "_Cancel", "_Attach"),
        Kind::PluginAck => (PLUGIN_ACK_TITLE, "_Cancel", "_Allow"),
        Kind::Agent => (AGENT_TITLE, "_Cancel", "_Allow"),
        Kind::AgentConnect => (AGENT_CONNECT_TITLE, "_Deny", "_Allow"),
        Kind::AgentDenied => (AGENT_DENIED_TITLE, "_Deny", "Allow _once"),
        Kind::ExcalNet => (EXCAL_NET_TITLE, "_Keep offline", "_Allow network access"),
        Kind::AgentChat => (AGENTCHAT_TITLE, "_Cancel", "_Allow"),
        Kind::BasesNet => (BASES_NET_TITLE, "_Keep blocked", "_Allow remote content"),
    };
    let head = q.head.as_str();
    // the head is ours; the body (page values) goes into a read-only TextView
    // as plain text, never markup: a page value cannot style or hide part of
    // the prompt, and nothing is cut — the view scrolls (F2)
    let how = presentation(kind);
    let flags = if how.modal { gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT } else { gtk::DialogFlags::DESTROY_WITH_PARENT };
    let d = gtk::MessageDialog::new(
        parent.as_ref(),
        flags,
        gtk::MessageType::Warning,
        gtk::ButtonsType::None,
        head,
    );
    d.set_title(title);
    let buf = gtk::TextBuffer::new(None::<&gtk::TextTagTable>);
    buf.set_text(&q.text);
    let tv = gtk::TextView::with_buffer(&buf);
    tv.set_editable(false);
    tv.set_cursor_visible(false);
    tv.set_wrap_mode(gtk::WrapMode::Char);
    tv.set_left_margin(6);
    tv.set_right_margin(6);
    let sw = gtk::ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    sw.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    sw.set_shadow_type(gtk::ShadowType::In);
    sw.set_size_request(BODY_W, BODY_H);
    sw.add(&tv);
    d.content_area().add(&sw);
    // #74 ADDENDUM 2: the any-arguments note, plain text, directly above the buttons, only
    // where the Always button is offered (q.always: a question with a Remember, spawn only)
    if q.always {
        let note = gtk::Label::new(Some(ALWAYS_NOTE));
        note.set_line_wrap(true);
        note.set_max_width_chars(80);
        note.set_xalign(0.0);
        note.set_selectable(false);
        d.content_area().add(&note);
    }
    // N1: the log gets the body with every env VALUE masked (names, program, args and
    // cwd stay: the harness asserts on them). The view itself holds q.text, in full.
    eprintln!("[consent] dialog text: {:?}", q.log);
    let _ = d.add_button(no, gtk::ResponseType::Reject);
    let _ = d.add_button(yes, gtk::ResponseType::Accept);
    if q.always {
        let _ = d.add_button(ALWAYS_LABEL, gtk::ResponseType::Apply);
    }
    d.set_default_response(gtk::ResponseType::Reject);
    d.set_keep_above(true);
    let on = std::cell::RefCell::new(AnswerOnce(Some(Box::new(on))));
    // #296: a spawn question maps without the keyboard (presentation): what the user is typing
    // elsewhere stays there and cannot answer it
    d.set_focus_on_map(how.take_focus);
    d.connect_response(move |d, r| {
        on.borrow_mut().give(answer_of(r));
        // SAFETY: the dialog is ours alone (no other Rust handle outlives this
        // handler); destroying a toplevel from its own response handler is the
        // documented GtkDialog pattern.
        unsafe { d.destroy() };
    });
    d.show_all();
    // Enter answers Deny/Cancel even though the text view can take focus (the focus INSIDE the
    // dialog: it becomes the keyboard's only once the dialog has the window focus)
    if let Some(b) = d.widget_for_response(gtk::ResponseType::Reject) {
        b.grab_focus();
    }
    // present() raises AND focuses (on X without a window manager: XSetInputFocus) — only for the
    // questions that answer the user's own action; a spawn question is shown, kept above, unfocused
    if how.take_focus {
        d.present();
    }
}

/// the answer callback of one dialog, called exactly once: with the response, or with No when the
/// dialog goes away without one (its handler, and with it this, is dropped)
#[cfg(target_os = "linux")]
struct AnswerOnce(Option<Box<dyn FnOnce(Answer)>>);

#[cfg(target_os = "linux")]
impl AnswerOnce {
    fn give(&mut self, a: Answer) {
        if let Some(f) = self.0.take() {
            f(a);
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for AnswerOnce {
    fn drop(&mut self) {
        self.give(Answer::No);
    }
}

/// macOS: the same question as an NSAlert sheet on the window (macos::consent_alert): head as the
/// message, the body in a read-only scrolling text view, the any-arguments note only where Always
/// is offered. The refusing button comes FIRST, so Return answers it, as Enter does on Linux.
#[cfg(target_os = "macos")]
fn show_dialog(win: &tauri::Window, kind: Kind, q: &Question, tx: std::sync::mpsc::Sender<Answer>) {
    let (_title, no, yes) = match kind {
        Kind::Trust => (TRUST_TITLE, "_Cancel", "_Trust"),
        Kind::Spawn => (SPAWN_TITLE, "_Deny", "Allow _once"),
        Kind::Security => (SECURITY_TITLE, "_Keep protection", "_Lower protection"),
        Kind::OfflineOpen => (OFFLINE_OPEN_TITLE, "_Cancel", "_Open in browser"),
        Kind::Mic => (MIC_TITLE, "_Cancel", "_Record"),
        Kind::Device(_) => (DEVICE_TITLE, "_Cancel", "_Allow once"),
        Kind::Attach => (ATTACH_TITLE, "_Cancel", "_Attach"),
        Kind::PluginAck => (PLUGIN_ACK_TITLE, "_Cancel", "_Allow"),
        Kind::Agent => (AGENT_TITLE, "_Cancel", "_Allow"),
        Kind::AgentConnect => (AGENT_CONNECT_TITLE, "_Deny", "_Allow"),
        Kind::AgentDenied => (AGENT_DENIED_TITLE, "_Deny", "Allow _once"),
        Kind::ExcalNet => (EXCAL_NET_TITLE, "_Keep offline", "_Allow network access"),
        Kind::AgentChat => (AGENTCHAT_TITLE, "_Cancel", "_Allow"),
        Kind::BasesNet => (BASES_NET_TITLE, "_Keep blocked", "_Allow remote content"),
    };
    // GTK mnemonics ("_Trust") have no meaning in AppKit
    let plain = |s: &str| s.replace('_', "");
    let mut buttons = vec![plain(no), plain(yes)];
    if q.always {
        buttons.push(plain(ALWAYS_LABEL));
    }
    eprintln!("[consent] dialog text: {:?}", q.log);
    let tx = std::cell::RefCell::new(Some(tx));
    let refs: Vec<&str> = buttons.iter().map(String::as_str).collect();
    let nsw = win.ns_window().unwrap_or(std::ptr::null_mut());
    crate::macos::consent_alert(nsw, &q.head, &q.text, q.always.then_some(ALWAYS_NOTE), &refs, move |i| {
        if let Some(tx) = tx.borrow_mut().take() {
            let _ = tx.send(match i {
                1 => Answer::Once,
                2 => Answer::Always,
                _ => Answer::No,
            });
        }
    });
}

/// Windows: the same question as the GTK / AppKit ones (consent_dialog_win.rs): head + body in a
/// read-only multiline edit, the any-arguments note above the buttons only where Always is offered,
/// the refusing button default + focused so Enter / Esc answer it. winaudit 04-F1 / 04-F7: the
/// presentation policy as on Linux (#296: a spawn question neither disables the owner nor takes the
/// keyboard), a mnemonic only on the refusing button, the affirmative buttons armed only after an
/// activation delay, and the text shown with every control / bidi / invisible character escaped.
#[cfg(windows)]
fn show_dialog(win: &tauri::Window, kind: Kind, q: &Question, tx: std::sync::mpsc::Sender<Answer>) {
    use win32::{display_text, label};
    let (title, no, yes) = match kind {
        Kind::Trust => (TRUST_TITLE, "_Cancel", "_Trust"),
        Kind::Spawn => (SPAWN_TITLE, "_Deny", "Allow _once"),
        Kind::Security => (SECURITY_TITLE, "_Keep protection", "_Lower protection"),
        Kind::OfflineOpen => (OFFLINE_OPEN_TITLE, "_Cancel", "_Open in browser"),
        Kind::Mic => (MIC_TITLE, "_Cancel", "_Record"),
        Kind::Device(_) => (DEVICE_TITLE, "_Cancel", "_Allow once"),
        Kind::Attach => (ATTACH_TITLE, "_Cancel", "_Attach"),
        Kind::PluginAck => (PLUGIN_ACK_TITLE, "_Cancel", "_Allow"),
        Kind::Agent => (AGENT_TITLE, "_Cancel", "_Allow"),
        Kind::AgentConnect => (AGENT_CONNECT_TITLE, "_Deny", "_Allow"),
        Kind::AgentDenied => (AGENT_DENIED_TITLE, "_Deny", "Allow _once"),
        Kind::ExcalNet => (EXCAL_NET_TITLE, "_Keep offline", "_Allow network access"),
        Kind::AgentChat => (AGENTCHAT_TITLE, "_Cancel", "_Allow"),
        Kind::BasesNet => (BASES_NET_TITLE, "_Keep blocked", "_Allow remote content"),
    };
    eprintln!("[consent] dialog text: {:?}", q.log);
    let how = presentation(kind);
    let parent = win.hwnd().ok().map(|h| h.0 as *mut core::ffi::c_void);
    let (body, cut) = display_text(&q.head, &q.text);
    if cut {
        eprintln!("[consent] a line is over {} characters: shown cut, only No can be answered", win32::LINE_MAX);
    }
    let always = q.always.then(|| label(ALWAYS_LABEL, false));
    let note = q.always.then_some(ALWAYS_NOTE);
    let ans = win32::ask(parent, title, &body, cut, note, &label(yes, false), &label(no, true), always.as_deref(), how.modal, how.take_focus);
    let _ = tx.send(ans);
}

/// no native prompt on this platform = NO (nothing is trusted or started)
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn show_dialog(_win: &tauri::Window, _kind: Kind, _q: &Question, tx: std::sync::mpsc::Sender<Answer>) {
    let _ = tx.send(Answer::No);
}

#[cfg(windows)]
#[path = "consent_dialog_win.rs"]
mod win32;

/* agent access: the vault's TCP token, shown ONCE in a native window with a native Copy
   button (the system clipboard, written by GTK). The token goes from mcp::cfg::native_token
   straight into this window; it is never logged, never put in a page and never returned by
   a command. BLOCKS until the window is closed; never call it on the main thread. */
#[cfg(target_os = "linux")]
pub fn show_token(win: &tauri::Window, vault: &str, token: crate::mcp::cfg::Secret) -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let text = agent_token_text(vault);
    let w2 = win.clone();
    win.run_on_main_thread(move || {
        use gtk::glib::prelude::Cast;
        use gtk::prelude::*;
        let parent = w2.gtk_window().ok().map(|w| w.upcast::<gtk::Window>());
        let d = gtk::MessageDialog::new(
            parent.as_ref(),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            gtk::MessageType::Info,
            gtk::ButtonsType::None,
            AGENT_TOKEN_HEAD,
        );
        d.set_title(AGENT_TOKEN_TITLE);
        let note = gtk::Label::new(Some(&text));
        note.set_line_wrap(true);
        note.set_max_width_chars(80);
        note.set_xalign(0.0);
        d.content_area().add(&note);
        let tok = gtk::Label::new(Some(token.expose()));
        tok.set_selectable(true);
        tok.set_xalign(0.0);
        d.content_area().add(&tok);
        let _ = d.add_button("_Copy", gtk::ResponseType::Apply);
        let _ = d.add_button("_Close", gtk::ResponseType::Close);
        d.set_default_response(gtk::ResponseType::Close);
        d.set_keep_above(true);
        let tx = std::cell::RefCell::new(Some(tx));
        d.connect_response(move |d, r| {
            if r == gtk::ResponseType::Apply {
                gtk::Clipboard::get(&gdk::Atom::intern("CLIPBOARD")).set_text(token.expose());
                eprintln!("[agent] token copied to the clipboard (native)");
                return;
            }
            if let Some(tx) = tx.borrow_mut().take() {
                let _ = tx.send(());
            }
            // SAFETY: as in present(): the dialog is ours alone; destroying a toplevel from its
            // own response handler is the documented GtkDialog pattern.
            unsafe { d.destroy() };
        });
        d.show_all();
        if let Some(b) = d.widget_for_response(gtk::ResponseType::Close) {
            b.grab_focus();
        }
        d.present();
    })
    .map_err(|e| e.to_string())?;
    // a dialog dropped without a response drops the sender: recv errs, the wait ends
    let _ = rx.recv();
    Ok(())
}

/// the native token window exists on Linux only; elsewhere the token stays in the config
/// file (0600) and Settings says so
#[cfg(not(target_os = "linux"))]
pub fn show_token(_win: &tauri::Window, _vault: &str, _token: crate::mcp::cfg::Secret) -> Result<(), String> {
    Err("agent access: the token window is not available on this system; the token is in opensidian's config file".into())
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const AGENT_TOKEN_HEAD: &str = "This vault's agent access token";
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const AGENT_TOKEN_TITLE: &str = "opensidian: agent access token";

#[cfg(test)]
mod tests {
    use super::*;

    /* agent access: switching it on and raising a vault's mode go through set_with, whose only
       yes is the native Agent question's Allow — tested through ask_with (the dialog seam every
       question here is tested through), never a bypass. Cancel, a dialog that could not be
       shown, one closed without an answer, and an Always (no Remember) all write NOTHING;
       switching off and lowering ask the same way. */
    #[test]
    fn agent_enable_and_mode_raise_require_the_consent_answer() {
        use crate::mcp::cfg::{set_with, Access, Change, VaultAccess};
        const V: &str = "0123456789abcdef0123456789abcdef";
        // the answer the "user" gives in the dialog; None = the dialog could not be presented
        fn by(a: Option<Answer>) -> impl FnOnce(Kind, Question) -> bool {
            move |k, q| ask_with(k, q, move |_, _, tx| a.is_some_and(|a| tx.send(a).is_ok()))
        }
        let closed = |k, q| ask_with(k, q, |_, _, tx| { drop(tx); true });
        let never = |k: Kind, _q: Question| -> bool { panic!("{k:?} asked for a change that lowers nothing") };
        let off = Access::default();
        let on = Access::from_cfg(&serde_json::json!({crate::mcp::cfg::KEY: {"perVault": true, "vaults": {V: {"served": true}}}}));
        let enable = Change::Served { vault: V.into(), on: true };
        for a in [Some(Answer::No), None, Some(Answer::Always)] {
            assert_eq!(set_with(&off, enable.clone(), "/v", V, by(a)), Ok(None), "{a:?} must not enable");
        }
        assert_eq!(set_with(&off, enable.clone(), "/v", V, closed), Ok(None));
        assert_eq!(set_with(&off, enable.clone(), "/v", V, by(Some(Answer::Once))), Ok(Some(enable.clone())));
        // what is on screen: the Agent kind, the vault and the mode from Rust
        let seen = std::cell::RefCell::new(None);
        let _ = set_with(&off, enable.clone(), "/my/vault", V, |k, q| {
            *seen.borrow_mut() = Some((k, q.head.clone(), q.text.clone()));
            false
        });
        let (k, head, text) = seen.into_inner().expect("enabling must ask");
        assert_eq!(k, Kind::Agent);
        assert_eq!(head, AGENT_HEAD);
        assert!(text.contains("\"/my/vault\"") && text.contains("Suggest:"), "{text}");
        // raising Suggest -> Edit and Read -> Suggest
        let edit = Change::Mode { vault: V.into(), mode: "edit".into() };
        assert_eq!(set_with(&on, edit.clone(), "/v", V, by(Some(Answer::No))), Ok(None));
        assert_eq!(set_with(&on, edit.clone(), "/v", V, by(None)), Ok(None));
        assert_eq!(set_with(&on, edit.clone(), "/v", V, by(Some(Answer::Once))), Ok(Some(edit)));
        let mut read = on.clone();
        read.vaults.insert(V.into(), VaultAccess { mode: "read".into(), ..Default::default() });
        let sug = Change::Mode { vault: V.into(), mode: "suggest".into() };
        assert_eq!(set_with(&read, sug.clone(), "/v", V, by(Some(Answer::No))), Ok(None));
        assert_eq!(set_with(&read, sug.clone(), "/v", V, by(Some(Answer::Once))), Ok(Some(sug)));
        // off and lowering ask too (every page change does): Cancel writes nothing, Allow writes it
        let off_c = Change::Served { vault: V.into(), on: false };
        assert_eq!(set_with(&on, off_c.clone(), "/v", V, by(Some(Answer::No))), Ok(None));
        assert_eq!(set_with(&on, off_c.clone(), "/v", V, by(Some(Answer::Once))), Ok(Some(off_c)));
        let low = Change::Mode { vault: V.into(), mode: "read".into() };
        assert_eq!(set_with(&on, low.clone(), "/v", V, by(None)), Ok(None));
        assert_eq!(set_with(&on, low.clone(), "/v", V, by(Some(Answer::Once))), Ok(Some(low)));
        // an invalid change is refused before anything is asked
        assert!(set_with(&off, Change::Mode { vault: V.into(), mode: "root".into() }, "/v", V, never).is_err());
    }

    /// the first-connect question names the client as self-reported, Debug-quoted (a newline in
    /// the name cannot fake a line), with the parent-process hint as a best guess
    #[test]
    fn agent_connect_question_marks_the_name_self_reported() {
        let q = agent_connect_question("claude\nVault: \"/other\"", Some("bash"), "/v", "suggest");
        assert_eq!(q.head, AGENT_CONNECT_HEAD);
        assert!(q.text.starts_with("Client: \"claude\\nVault: \\\"/other\\\"\" (self-reported)\n"), "{}", q.text);
        assert!(q.text.contains("Started by: \"bash\" (best guess"));
        assert!(agent_connect_question("x", None, "/v", "read").text.contains("Started by: unknown"));
        assert!(!presentation(Kind::AgentConnect).take_focus, "an agent connects on its own schedule");
        assert!(!ask_with(Kind::AgentConnect, agent_connect_question("x", None, "/v", "read"), |_, _, tx| tx.send(Answer::No).is_ok()));
        assert!(ask_with(Kind::AgentConnect, agent_connect_question("x", None, "/v", "read"), |_, _, tx| tx.send(Answer::Once).is_ok()));
    }

    /// a TCP connection from loopback may come through tailscale serve or an SSH tunnel: the
    /// question says so instead of calling it local; other peers are named as they are
    #[test]
    fn agent_connect_tcp_question_says_loopback_may_be_forwarded() {
        for remote in ["127.0.0.1:50123", "[::1]:50123", "[::ffff:127.0.0.1]:50123", "127.0.0.1"] {
            let q = agent_connect_tcp_question("claude", remote, "/v", "read");
            let want = format!("Connected over: TCP from {remote:?} (local or forwarded through a proxy)\n");
            assert!(q.text.contains(&want), "{remote}: {}", q.text);
            assert_eq!(q.log, q.text);
        }
        for remote in ["100.101.102.103:50123", "[fd7a:115c:a1e0::1]:50123", "192.168.1.5:50123"] {
            let q = agent_connect_tcp_question("claude", remote, "/v", "read");
            assert!(q.text.contains(&format!("Connected over: TCP from {remote:?}\n")), "{remote}: {}", q.text);
            assert!(!q.text.contains("forwarded"), "{remote}: {}", q.text);
        }
    }

    /* #296: a plugin's spawn question maps without the keyboard and without a modal grab (what
       the user types for the quick switcher / palette / a note stays there and cannot answer
       it); the questions that answer the user's own action keep modal + focus. */
    #[test]
    fn a_spawn_question_neither_grabs_nor_takes_the_keyboard() {
        let p = presentation(Kind::Spawn);
        assert!(!p.modal, "a spawn question must not grab the parent's input: {p:?}");
        assert!(!p.take_focus, "a spawn question must not take the keyboard when it maps: {p:?}");
    }

    #[test]
    fn the_questions_that_answer_a_user_action_stay_modal_and_focused() {
        for k in [Kind::Trust, Kind::Security, Kind::OfflineOpen, Kind::Mic, Kind::Device("camera"), Kind::Attach, Kind::PluginAck, Kind::Agent, Kind::ExcalNet, Kind::AgentChat, Kind::BasesNet] {
            assert_eq!(presentation(k), Presentation { modal: true, take_focus: true }, "{k:?}");
        }
        assert_ne!(presentation(Kind::Spawn), presentation(Kind::Trust));
    }

    /// the Linux dialog takes its modality and focus from presentation() and nowhere else:
    /// no hard-coded MODAL flag, set_focus_on_map from the policy, present() only under it
    #[test]
    fn the_linux_dialog_follows_the_presentation_policy() {
        let src = include_str!("consent.rs");
        // merge #295 + #296: the Linux show_dialog hands every question to present() (which the
        // devaccess questions use too), so the policy is checked where the dialog is built
        let sd = &src[src.find("#[cfg(target_os = \"linux\")]\nfn show_dialog(").expect("linux show_dialog")..];
        let sd = &sd[..sd.find("\n}\n").expect("show_dialog unterminated")];
        assert!(sd.contains("present(parent, kind, q, "), "linux show_dialog no longer goes through present()");
        let head = "#[cfg(target_os = \"linux\")]\nfn present(";
        let at = src.find(head).expect("linux present");
        let body = &src[at..];
        let body = &body[..body.find("\n}\n").expect("show_dialog unterminated")];
        assert!(body.contains("let how = presentation(kind);"), "show_dialog does not ask presentation()");
        assert_eq!(body.matches("gtk::DialogFlags::MODAL").count(), 1, "MODAL outside the policy branch");
        assert!(body.contains("if how.modal { gtk::DialogFlags::MODAL"), "MODAL not gated on how.modal");
        assert!(body.contains("d.set_focus_on_map(how.take_focus);"), "focus-on-map not from the policy");
        let p = body.find("d.present();").expect("present() gone for the focused questions");
        let gate = body[..p].rfind("if how.take_focus {").expect("present() not under how.take_focus");
        assert!(!body[gate..p].contains('}'), "present() is not inside the how.take_focus block");
        assert_eq!(body.matches("d.present();").count(), 1, "a second, unconditional present()");
    }

    /// negative: the policy must still refuse keyboard answers by default — Enter on a focused
    /// spawn dialog stays Deny (the default response), and only the buttons map to a yes
    #[cfg(target_os = "linux")]
    #[test]
    fn an_unfocused_spawn_dialog_still_defaults_to_deny() {
        let src = include_str!("consent.rs");
        let sd = &src[src.find("#[cfg(target_os = \"linux\")]\nfn show_dialog(").expect("linux show_dialog")..];
        let sd = &sd[..sd.find("\n}\n").expect("show_dialog unterminated")];
        assert!(sd.contains("present(parent, kind, q, "), "linux show_dialog no longer goes through present()");
        let at = src.find("#[cfg(target_os = \"linux\")]\nfn present(").expect("linux present");
        let body = &src[at..];
        let body = &body[..body.find("\n}\n").expect("show_dialog unterminated")];
        assert!(body.contains("d.set_default_response(gtk::ResponseType::Reject);"), "default response is no longer Deny");
        assert_eq!(answer_of(gtk::ResponseType::Reject), Answer::No);
        assert_eq!(answer_of(gtk::ResponseType::DeleteEvent), Answer::No);
        assert_eq!(answer_of(gtk::ResponseType::None), Answer::No);
        assert_eq!(answer_of(gtk::ResponseType::Accept), Answer::Once);
    }

    /// the denied-call dialog: on the agent's schedule (no grab, no keyboard), Deny the default,
    /// every response that is not one of the other four buttons = Deny, and it closes itself
    #[cfg(target_os = "linux")]
    #[test]
    fn the_denied_call_dialog_defaults_to_deny() {
        use crate::mcp::denied::Answer as Pick;
        assert_eq!(presentation(Kind::AgentDenied), Presentation { modal: false, take_focus: false });
        assert_eq!(denied_answer_of(gtk::ResponseType::Reject), Pick::Deny);
        assert_eq!(denied_answer_of(gtk::ResponseType::DeleteEvent), Pick::Deny);
        assert_eq!(denied_answer_of(gtk::ResponseType::None), Pick::Deny);
        assert_eq!(denied_answer_of(gtk::ResponseType::Other(77)), Pick::Deny);
        assert_eq!(denied_answer_of(gtk::ResponseType::Accept), Pick::AllowOnce);
        assert_eq!(denied_answer_of(gtk::ResponseType::Apply), Pick::AllowAlways);
        assert_eq!(denied_answer_of(gtk::ResponseType::Other(DENY_SESSION_ID)), Pick::DenySession);
        assert_eq!(denied_answer_of(gtk::ResponseType::Other(ALWAYS_DENY_ID)), Pick::AlwaysDeny);
        let src = include_str!("consent.rs");
        let at = src.find("#[cfg(target_os = \"linux\")]\nfn present_denied(").expect("linux present_denied");
        let body = &src[at..];
        let body = &body[..body.find("\n}\n").expect("present_denied unterminated")];
        assert!(body.contains("d.set_default_response(gtk::ResponseType::Reject);"));
        assert!(body.contains("let how = presentation(kind);"));
        assert!(body.contains("timeout_add_local_once("), "the dialog no longer closes itself");
        assert!(!body.contains("set_markup"), "agent strings must never be markup");
    }

    fn sp(file: &str, args: &[&str], cwd: &str) -> Spec {
        Spec { file: file.into(), args: args.iter().map(|s| s.to_string()).collect(), cwd: cwd.into(), root: cwd.into(), env: vec![], argv0: None, verbatim: false, path: None, prog: None, dir: None }
    }

    /// base/vault (the plugin's cwd, with its own `fakeprog`), base/bin (the real
    /// `fakeprog`), base/link -> vault. Each script prints where it lives.
    #[cfg(unix)]
    fn tree(tag: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("consent-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for (dir, say) in [("vault", "VAULT"), ("bin", "BIN"), ("vault/rel", "REL")] {
            std::fs::create_dir_all(base.join(dir)).unwrap();
            let f = base.join(dir).join("fakeprog");
            crate::testutil::write_exe(&f, format!("#!/bin/sh\necho {say}\n")).unwrap();
        }
        std::os::unix::fs::symlink(base.join("vault"), base.join("link")).unwrap();
        base
    }

    fn with_path(file: &str, cwd: &Path, path: &str) -> Spec {
        let mut s = sp(file, &[], &cwd.to_string_lossy());
        s.env.push(("PATH".into(), path.into()));
        s
    }

    /// Windows verbatim (Spec::verbatim): the program gets ONE line, as written, so the dialog
    /// shows that line and not an argument list the program would never see as such
    #[test]
    fn verbatim_spawn_text_shows_the_line_that_runs() {
        let mut s = sp(r"C:\Windows\System32\cmd.exe", &["/d", "/s", "/c", "\"echo \"a b\"\""], r"C:\v");
        s.verbatim = true;
        let t = spawn_text(&s);
        assert!(t.contains(&format!("Command line (passed as written):\n    {}\n", shown("/d /s /c \"echo \"a b\"\""))), "{t}");
        assert!(!t.contains("Args ("), "{t}");
        s.verbatim = false;
        assert!(spawn_text(&s).contains("Args (4):\n"), "a normal spawn still lists its arguments");
    }

    #[test]
    fn spawn_text_names_program_args_and_cwd() {
        let mut s = sp("/usr/bin/touch", &["/v/marker"], "/v");
        s.argv0 = Some("touch".into());
        let t = spawn_text(&s);
        assert!(t.contains("Program: \"/usr/bin/touch\"\n    (asked for \"touch\""), "{t}");
        assert!(t.contains("    \"/v/marker\"\n"), "{t}");
        assert!(t.contains("Cwd: \"/v\""), "{t}");
    }

    #[test]
    fn a_newline_in_an_arg_cannot_fake_a_dialog_line() {
        let t = spawn_text(&sp("/bin/sh", &["-c", "rm -rf ~\nCwd: /safe"], "/v"));
        assert_eq!(t.matches("\nCwd: ").count(), 1, "{t}");
        assert!(t.contains("\\nCwd: /safe"), "{t}");
    }

    // F2: nothing is cut — a 5000-char value and the 40th arg are in the text whole
    #[test]
    fn f2_long_values_and_many_args_are_shown_whole() {
        let long = format!("{}END", "x".repeat(5000));
        let mut many: Vec<String> = (0..40).map(|i| format!("arg{i}")).collect();
        many.push(long.clone());
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        let t = spawn_text(&sp("/bin/echo", &refs, "/v"));
        assert!(t.contains(&format!("    \"{long}\"\n")), "a long arg was cut");
        assert!(t.contains("    \"arg39\"\n"), "{t}");
        assert!(t.contains("Args (41):"), "{t}");
        assert!(!t.contains("not shown"), "{t}");
    }

    #[test]
    fn env_the_plugin_sets_is_shown() {
        let mut s = sp("/usr/bin/git", &[], "/v");
        s.env.push(("LD_PRELOAD".into(), "/tmp/x.so".into()));
        assert!(spawn_text(&s).contains("    \"LD_PRELOAD\"=\"/tmp/x.so\"\n"));
    }

    // F1: an empty PATH entry, "." or a relative entry would be resolved by exec against
    // the child's cwd (the vault): skipped, so vault/fakeprog is never what resolves
    #[cfg(unix)]
    #[test]
    fn f1_relative_path_entries_never_resolve_into_the_cwd() {
        let b = tree("f1");
        let (v, bin) = (b.join("vault"), b.join("bin"));
        let real = bin.join("fakeprog").canonicalize().unwrap(); // X1: the result is canonical
        for path in [format!(":{}", bin.display()), format!(".:{}", bin.display()), format!("rel:{}", bin.display()), format!("{}::", bin.display())] {
            assert_eq!(resolve_program(&with_path("fakeprog", &v, &path)), Some(real.clone()), "PATH={path:?}");
        }
        for path in ["", ":", ".", "rel", "./", "::."] {
            assert_eq!(resolve_program(&with_path("fakeprog", &v, path)), None, "PATH={path:?}");
            assert!(resolve(with_path("fakeprog", &v, path)).err().expect("fakeprog resolved").starts_with("ENOENT: spawn fakeprog"), "PATH={path:?}");
        }
        // a name with a '/' is the child's cwd + name, made absolute
        assert_eq!(resolve_program(&with_path("./fakeprog", &v, "")).map(|p| p.canonicalize().unwrap()), Some(v.join("fakeprog").canonicalize().unwrap()));
        let _ = std::fs::remove_dir_all(&b);
    }

    /// Windows RC1/RC2/RC3 at the resolve step (03-F1, 03-F3, 03-F5, 04-F2, 04-F3, 04-F4,
    /// 04-F8, 04-F9, 05-F4): a .bat/.cmd is never the program (even with a `<it>.exe` planted
    /// next to it), UNC / device / drive-relative programs and cwds are refused before any
    /// lookup, a bare or extensionless name finds `<name>.exe` only, PATH entries on a network
    /// share are skipped, verbatim goes to the system cmd.exe only, and the plugin env cannot
    /// name NoDefaultCurrentDirectoryInExePath
    #[cfg(windows)]
    #[test]
    fn win_resolve_refuses_batch_network_paths_and_non_cmd_verbatim() {
        let d = std::env::temp_dir().join(format!("consent-win-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sub")).unwrap();
        let d = d.canonicalize().unwrap();
        let ds = d.to_str().unwrap();
        std::fs::write(d.join("build.cmd"), b"@echo x\r\n").unwrap();
        std::fs::write(d.join("build.cmd.exe"), b"MZ").unwrap();
        for f in ["build.cmd", "build.bat", "BUILD.CMD", r"sub\y.Bat"] {
            let e = resolve(sp(f, &[], ds)).err().unwrap_or_else(|| panic!("{f} resolved"));
            assert!(e.starts_with("EINVAL:"), "{f}: {e}");
        }
        for f in [r"\\attacker.invalid\s\x.exe", "//attacker.invalid/s/x.exe", r"\\?\UNC\attacker.invalid\s\x.exe", r"\\.\C:\x.exe", r"C:x.exe", r"\x.exe"] {
            let e = resolve(sp(f, &[], ds)).err().unwrap_or_else(|| panic!("{f} resolved"));
            assert!(e.starts_with("EACCES:"), "{f}: {e}");
            assert_eq!(resolve_program(&sp(f, &[], ds)), None, "{f}");
        }
        let e = resolve(sp("x.exe", &[], r"\\attacker.invalid\s")).err().unwrap();
        assert!(e.starts_with("EACCES:"), "{e}");
        // an extensionless name finds <name>.exe and nothing else (not the bare file, not .cmd)
        std::fs::write(d.join(r"sub\tool"), b"x").unwrap();
        std::fs::write(d.join(r"sub\tool.cmd"), b"x").unwrap();
        std::fs::write(d.join(r"sub\tool.com"), b"x").unwrap();
        assert_eq!(resolve_program(&sp(r"sub\tool", &[], ds)), None);
        assert_eq!(resolve_program(&sp(r"sub\tool.com", &[], ds)), None);
        std::fs::write(d.join(r"sub\tool.exe"), b"MZ").unwrap();
        let tool = d.join(r"sub\tool.exe").canonicalize().unwrap();
        assert_eq!(resolve_program(&sp(r"sub\tool", &[], ds)), Some(tool.clone()));
        let mut s = sp("tool", &[], ds);
        s.env = vec![("PATH".into(), format!(r"\\attacker.invalid\s;{}", d.join("sub").display()))];
        assert_eq!(resolve_program(&s), Some(tool.clone()));
        // verbatim: the system cmd.exe only
        let cmd = Path::new(&std::env::var("SystemRoot").unwrap()).join(r"System32\cmd.exe");
        let mut s = sp(cmd.to_str().unwrap(), &["/d", "/s", "/c", "\"exit 0\""], ds);
        s.verbatim = true;
        assert!(resolve(s).is_ok());
        let mut s = sp(tool.to_str().unwrap(), &["/c", "x"], ds);
        s.verbatim = true;
        let e = resolve(s).err().unwrap();
        assert!(e.starts_with("EINVAL:"), "{e}");
        // RC1: the plugin env may not name the variable, in any case
        for k in ["NoDefaultCurrentDirectoryInExePath", "NODEFAULTCURRENTDIRECTORYINEXEPATH"] {
            let mut s = sp("x", &[], ds);
            s.env = vec![(k.into(), "0".into())];
            assert!(check_env(&s).unwrap_err().starts_with("EINVAL:"), "{k}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /* 05-F3 / 03-F6 (Windows): cmd.exe (and the other interpreters) never get "Always allow":
       not offered, and a grant stored for it is not honoured, the run is asked; a cmd line with
       & | < > ^ or %NAME% in it says what cmd.exe will do with them. Other programs keep it. */
    #[cfg(windows)]
    #[test]
    fn f3_windows_interpreters_get_no_always_and_cmd_metachars_are_flagged() {
        let cfg = store();
        for prog in [r"C:\Windows\System32\cmd.exe", r"C:\Windows\System32\WindowsPowerShell\v1.0\PowerShell.EXE", r"C:\x\pwsh.exe"] {
            let s = sp(prog, &["/d", "/c", "git status"], r"C:\v");
            let w = want74(prog);
            crate::spawn_allow::apply_add(&mut cfg.lock().unwrap(), &w.grant(1));
            let q = spawn_question_always(&s, &w.plugin, &w.plugin_version, remember74(&cfg, &w));
            assert!(q.remember.is_none(), "{prog}: an interpreter question carries a Remember");
            assert!(q.text.contains(NO_ALWAYS_INTERPRETER), "{}", q.text);
            assert!(!q.text.contains(ALWAYS_NOTE), "{}", q.text);
            let mut presented = false;
            assert!(!ask_with(Kind::Spawn, q, |_, q, tx| {
                presented = true;
                assert!(!q.always, "Always offered for an interpreter");
                tx.send(Answer::No).is_ok()
            }));
            assert!(presented, "{prog}: a stored grant let an interpreter run unasked");
        }
        // a plain program still gets its Always
        let w = want74(r"C:\x\git.exe");
        let q = spawn_question_always(&sp(r"C:\x\git.exe", &["status"], r"C:\v"), &w.plugin, &w.plugin_version, remember74(&store(), &w));
        assert!(q.remember.is_some() && q.text.contains(ALWAYS_NOTE));
        // cmd metacharacters are flagged, only for cmd.exe
        let cmd = r"C:\Windows\System32\cmd.exe";
        for line in ["type \"a & calc & .md\"", "echo %USERPROFILE%", "dir | more", "x ^& y", "a > b"] {
            let t = spawn_text(&sp(cmd, &["/d", "/c", line], r"C:\v"));
            assert!(t.contains("WARNING: cmd.exe acts on this line"), "{line}: {t}");
        }
        assert!(!spawn_text(&sp(cmd, &["/d", "/c", "git status"], r"C:\v")).contains("WARNING"));
        assert!(!spawn_text(&sp(r"C:\x\git.exe", &["a&b"], r"C:\v")).contains("WARNING"));
    }

    /// #295: the mic prompt is ours (head, title, buttons); the only outside value, the vault path,
    /// is Debug-quoted (a newline cannot fake a line); a NO (no answer / closed / Cancel) is NO
    #[test]
    fn mic295_question_text_and_default_no() {
        let t = mic_text("/home/u/V\nPress Record: safe");
        assert!(t.contains("Vault: \"/home/u/V\\nPress Record: safe\""), "{t}");
        assert!(!t.lines().any(|l| l.starts_with("Press Record: safe")), "a page-shaped line got into the dialog: {t}");
        assert!(t.contains("\"● Recording\"") && t.contains("Settings › Security › Microphone"), "{t}");
        let q = mic_question("/v");
        assert_eq!(q.head, MIC_HEAD);
        assert!(q.remember.is_none() && !q.always, "no Always button on the mic question");
        assert_eq!(MIC_TITLE, "opensidian: record audio?");
        assert!(!ask_with(Kind::Mic, mic_question("/v"), |_, _, _| false), "not presented = NO");
        assert!(!ask_with(Kind::Mic, mic_question("/v"), |_, _, tx| tx.send(Answer::No).is_ok()), "Cancel = NO");
        assert!(!ask_with(Kind::Mic, mic_question("/v"), |_, _, tx| { drop(tx); true }), "closed without answer = NO");
        assert!(!ask_with(Kind::Mic, mic_question("/v"), |_, _, tx| tx.send(Answer::Always).is_ok()), "Always without a Remember = NO");
        assert!(ask_with(Kind::Mic, mic_question("/v"), |_, _, tx| tx.send(Answer::Once).is_ok()), "Record = yes");
        let s = security_mic_question(crate::security::Mic::Ask);
        assert_eq!(s.head, SECURITY_HEAD);
        assert!(s.text.contains("Settings › Security › Microphone"));
    }

    /* #251 + plgsettings (0.9.7 T2): the trust question that also allows plugin code shows the whole
       trust body AND the measured plugin list; the log is the shown body; same title / buttons */
    #[test]
    fn the_trust_question_with_plugins_lists_the_code_it_allows() {
        let ack = "\"good\" version \"1.0.0\": NEW, not allowed before\n    main.js 0123456789abcdef…";
        let q = trust_question_with_plugins("/home/u/V", ack);
        assert!(q.text.starts_with(&trust_text("/home/u/V")), "{}", q.text);
        assert!(q.text.contains("Trust also allows this plugin code") && q.text.ends_with(ack), "{}", q.text);
        assert_eq!(q.log, q.text);
        assert_eq!(q.head, trust_question("/home/u/V").head);
        assert!(q.remember.is_none() && !q.always, "no remembered / always answer for trust");
    }

    #[test]
    fn trust_text_shows_the_canonical_path() {
        assert!(trust_text("/home/u/My Vault").contains("Vault: \"/home/u/My Vault\""));
    }

    // F6: an env over the cap is refused before anything is asked
    #[test]
    fn f6_env_over_the_cap_is_refused() {
        let mut s = sp("/bin/true", &[], "/");
        s.env = (0..ENV_MAX_VARS).map(|i| (format!("K{i}"), "v".into())).collect();
        assert!(check_env(&s).is_ok());
        s.env.push(("ONE_MORE".into(), "v".into()));
        assert!(check_env(&s).unwrap_err().starts_with("E2BIG: spawn /bin/true"), "count");
        s.env = vec![("BIG".into(), "y".repeat(ENV_MAX_BYTES))];
        assert!(check_env(&s).unwrap_err().starts_with("E2BIG"), "bytes");
        s.env = vec![("OK".into(), "y".repeat(ENV_MAX_BYTES - 10))];
        assert!(check_env(&s).is_ok());
    }

    /* Q4 (PR #42 round 4, CodeAnt): program + args + cwd over RUN_MAX_BYTES is refused by
       check_env — which desk_proc_spawn and desk_shell call before resolve and before the
       question body is built or ask() is reached (consent-nobypass S6: check_env < ask) —
       many small args or one huge one alike, an open's target too. At the cap it passes:
       nothing a dialog shows is ever cut, the request is either shown in full or refused. */
    #[test]
    fn q4_a_run_over_the_size_cap_is_refused_before_anything_is_asked() {
        let fixed = "/bin/true".len() + 1 + "/".len() + 1;
        let mut s = sp("/bin/true", &[], "/");
        s.args = vec!["a".repeat(RUN_MAX_BYTES - fixed - 1)];
        assert!(check_env(&s).is_ok(), "a run exactly at the cap was refused");
        s.args[0].push('a');
        let e = check_env(&s).unwrap_err();
        assert!(e.starts_with("E2BIG: spawn:") && e.contains("nothing asked"), "one arg over the cap: {e}");
        s.args = vec!["x".into(); RUN_MAX_BYTES / 2];
        assert!(check_env(&s).unwrap_err().starts_with("E2BIG"), "many small args over the cap");
        // an open: the opener Spec desk_shell builds, the target as its one arg
        let mut o = sp("xdg-open", &[], "/");
        o.args = vec![format!("steam://{}", "r".repeat(RUN_MAX_BYTES))];
        assert!(check_env(&o).unwrap_err().starts_with("E2BIG"), "an open over the cap");
    }

    /* V2 (PR #42 round 5, Qodo + CodeAnt): check_env measures the request as sent, with
       the bare program name; resolve then replaces it with its absolute path (and keeps the
       name as argv0), so a request just under the cap became a run over it — shown and
       exec'd. resolve now checks the cap on the Spec it returns: E2BIG, before the
       question is built or asked (desk_proc_spawn / desk_shell: resolve < ask). */
    #[cfg(unix)]
    #[test]
    fn v2_a_run_pushed_over_the_size_cap_by_resolve_is_refused_before_anything_is_asked() {
        let d = std::env::temp_dir().join(format!("consent-v2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let prog = d.join("v2prog");
        crate::testutil::write_exe(&prog, "#!/bin/sh\nexit 0\n").unwrap();
        let mut s = sp("v2prog", &[], "/");
        s.env = vec![("PATH".into(), d.display().to_string())];
        // control: a short run resolves to the absolute path
        let mut c = sp("v2prog", &["a"], "/");
        c.env = s.env.clone();
        let r = resolve(c).unwrap();
        assert_eq!(Path::new(&r.file).canonicalize().unwrap(), prog.canonicalize().unwrap());
        // exactly at the cap as sent: check_env lets it through ...
        let fixed = "v2prog".len() + 1 + "/".len() + 1;
        s.args = vec!["a".repeat(RUN_MAX_BYTES - fixed - 1)];
        assert!(check_env(&s).is_ok(), "the request as sent is at the cap");
        // ... and the resolved run (absolute path + argv0) is over it: refused
        let e = resolve(s).map(|r| r.file).unwrap_err();
        assert!(e.starts_with("E2BIG: spawn:") && e.contains("nothing asked"), "resolve let a run over the cap through: {e}");
        let _ = std::fs::remove_dir_all(&d);
    }

    // N1: the app log holds the env NAMES the plugin set, never their values; the
    // dialog itself shows them in full
    #[test]
    fn n1_env_values_are_not_logged() {
        let secret = "s3cr3t-token-n1-do-not-log";
        let mut s = sp("/usr/bin/git", &["push", "origin"], "/v");
        s.env.push(("GITHUB_TOKEN".into(), secret.into()));
        s.env.push(("LD_PRELOAD".into(), "/tmp/x.so".into()));
        let q = spawn_question(&s);
        assert!(q.text.contains(&format!("    \"GITHUB_TOKEN\"=\"{secret}\"\n")), "{}", q.text);
        assert!(!q.log.contains(secret), "an env value reached the log: {}", q.log);
        assert!(!q.log.contains("/tmp/x.so"), "an env value reached the log: {}", q.log);
        assert!(q.log.contains(&format!("    \"GITHUB_TOKEN\"={ENV_VALUE_HIDDEN}\n")), "{}", q.log);
        assert!(q.log.contains("    \"LD_PRELOAD\"="), "{}", q.log);
        // program, args and cwd are still logged (the harness reads them)
        for x in ["Program: \"/usr/bin/git\"", "    \"push\"\n", "    \"origin\"\n", "Cwd: \"/v\""] {
            assert!(q.log.contains(x), "{x} not logged: {}", q.log);
        }
        assert_eq!(trust_question("/v").log, trust_question("/v").text, "the trust body holds no env");
    }

    /* N2/N3 + #74: no session grant. A plain spawn question (no Remember: what
       desk_proc_spawn builds when the plugin cannot be fingerprinted) is presented every
       time, even after Allow once, and has no Always button; nothing mentions a session. */
    #[test]
    fn n2_74_allow_once_asks_again_every_time() {
        let s = sp("/bin/true", &["x"], "/");
        let mut presented = 0;
        for _ in 0..3 {
            let q = spawn_question(&s);
            assert!(!q.text.to_lowercase().contains("session"), "{}", q.text);
            let yes = ask_with(Kind::Spawn, q, |_, q, tx| {
                presented += 1;
                assert!(!q.always, "a plain spawn question offered Always");
                tx.send(Answer::Once).is_ok()
            });
            assert!(yes);
        }
        assert_eq!(presented, 3, "an identical run was allowed without being asked");
        // a question that cannot be presented, or is torn down unanswered, is NO
        assert!(!ask_with(Kind::Spawn, spawn_question(&s), |_, _, _| false));
        assert!(!ask_with(Kind::Spawn, spawn_question(&s), |_, _, tx| {
            drop(tx);
            true
        }));
        assert!(!ask_with(Kind::Spawn, spawn_question(&s), |_, _, tx| tx.send(Answer::No).is_ok()));
        // Once on an Always-capable question stores nothing: asked again
        let (cfg, w) = (store(), want74("/bin/true"));
        for _ in 0..2 {
            let mut shown = false;
            assert!(ask_with(Kind::Spawn, q74(&s, &cfg, &w), |_, q, tx| {
                shown = true;
                assert!(q.always, "a Remember question did not offer Always");
                tx.send(Answer::Once).is_ok()
            }));
            assert!(shown, "Allow once was remembered");
        }
        assert!(crate::spawn_allow::grants(&cfg.lock().unwrap()).is_empty(), "Allow once stored a grant");
    }

    type Store = std::sync::Arc<Mutex<serde_json::Value>>;
    fn store() -> Store {
        std::sync::Arc::new(Mutex::new(serde_json::json!({})))
    }
    fn want74(program: &str) -> crate::spawn_allow::Want {
        crate::spawn_allow::Want { vault: "/v".into(), plugin: "obsidian-git".into(), plugin_sha256: "p1".into(), plugin_version: "2.0".into(), program: program.into(), program_sha256: "x1".into() }
    }
    /// what desk_proc_spawn builds, over an in-memory config instead of ~/.opensidian.json
    fn remember74(cfg: &Store, w: &crate::spawn_allow::Want) -> Remember {
        let (c1, c2, w1, w2) = (cfg.clone(), cfg.clone(), w.clone(), w.clone());
        Remember {
            granted: Box::new(move || crate::spawn_allow::granted(&c1.lock().unwrap(), &w1)),
            grant: Box::new(move || crate::spawn_allow::apply_add(&mut c2.lock().unwrap(), &w2.grant(1))),
        }
    }
    fn q74(s: &Spec, cfg: &Store, w: &crate::spawn_allow::Want) -> Question {
        spawn_question_always(s, &w.plugin, &w.plugin_version, remember74(cfg, w))
    }

    /* #74: Always on a question with a Remember stores the grant; the next identical
       question is answered from it WITHOUT being presented. A changed plugin or program
       fingerprint, or another vault / plugin / program, is presented again. */
    #[test]
    fn a74_always_asks_once_then_the_grant_answers() {
        let s = sp("/usr/bin/git", &["status"], "/v");
        let (cfg, w) = (store(), want74("/usr/bin/git"));
        let mut shown = 0;
        assert!(ask_with(Kind::Spawn, q74(&s, &cfg, &w), |_, q, tx| {
            shown += 1;
            assert!(q.always);
            tx.send(Answer::Always).is_ok()
        }));
        assert_eq!(crate::spawn_allow::grants(&cfg.lock().unwrap()).len(), 1, "Always stored no grant");
        for _ in 0..3 {
            assert!(ask_with(Kind::Spawn, q74(&s, &cfg, &w), |_, _, tx| {
                shown += 1;
                tx.send(Answer::No).is_ok()
            }));
        }
        assert_eq!(shown, 1, "a granted run was presented again");
        use crate::spawn_allow::Want;
        for other in [
            Want { plugin_sha256: "p2".into(), ..w.clone() }, // main.js / manifest.json changed
            Want { program_sha256: "x2".into(), ..w.clone() }, // program file changed
            Want { vault: "/other".into(), ..w.clone() },
            Want { plugin: "other-plugin".into(), ..w.clone() },
            want74("/usr/bin/ssh"),
        ] {
            let mut asked = false;
            assert!(!ask_with(Kind::Spawn, q74(&s, &cfg, &other), |_, _, tx| {
                asked = true;
                tx.send(Answer::No).is_ok()
            }));
            assert!(asked, "{other:?} rode the grant for {w:?}");
        }
        // after revoke it asks again
        crate::spawn_allow::apply_revoke(&mut cfg.lock().unwrap(), "/v", "obsidian-git", "/usr/bin/git");
        let mut asked = false;
        assert!(!ask_with(Kind::Spawn, q74(&s, &cfg, &w), |_, _, tx| {
            asked = true;
            tx.send(Answer::No).is_ok()
        }));
        assert!(asked, "a revoked grant still answered");
    }

    /* #74: an Always answer for a question with no Remember (trust, open, plain spawn) is
       NO and stores nothing; a Remember on a Trust question is ignored (never offered). */
    #[test]
    fn a74_always_without_a_remember_is_no() {
        let s = sp("/bin/true", &[], "/");
        for q in [spawn_question(&s), trust_question("/v"), open_question(&s, "/v/x")] {
            assert!(!ask_with(Kind::Spawn, q, |_, q, tx| {
                assert!(!q.always);
                tx.send(Answer::Always).is_ok()
            }));
        }
        let (cfg, w) = (store(), want74("/bin/true"));
        assert!(!ask_with(Kind::Trust, q74(&s, &cfg, &w), |_, q, tx| {
            assert!(!q.always, "a Trust question offered Always");
            tx.send(Answer::Always).is_ok()
        }));
        assert!(crate::spawn_allow::grants(&cfg.lock().unwrap()).is_empty(), "a Trust answer stored a spawn grant");
    }

    /* #74: ALWAYS_NOTE and the plugin line are in the Always question (dialog text AND log),
       never in the trust, open or plain spawn question. */
    #[test]
    fn a74_the_always_note_is_only_on_the_always_question() {
        let s = sp("/usr/bin/git", &[], "/v");
        let (cfg, w) = (store(), want74("/usr/bin/git"));
        let q = q74(&s, &cfg, &w);
        for t in [&q.text, &q.log] {
            assert!(t.contains(ALWAYS_NOTE), "{t}");
            assert!(t.contains("Plugin: \"obsidian-git\" (version \"2.0\")"), "{t}");
        }
        for q in [spawn_question(&s), trust_question("/v"), open_question(&s, "/v/x")] {
            for t in [&q.text, &q.log, &q.head] {
                assert!(!t.contains(ALWAYS_NOTE) && !t.contains("Always allow"), "{t}");
            }
            assert!(q.remember.is_none() && !q.always);
        }
    }

    /* #74: identical questions queued behind a dialog that is answered Always are released
       by the grant it stored — they return true and are never presented. Order forced by
       channels: each queued one signals after its pre-lock grant check came back false
       (so the release can only come from the check under ONE_AT_A_TIME). Unrelated
       questions queued behind it are still presented. */
    #[test]
    fn a74_queued_duplicates_are_released_by_always() {
        let _q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        use std::sync::mpsc::{channel, Sender};
        let git = || sp("/usr/bin/git", &["status"], "/v");
        let (cfg, w) = (store(), want74("/usr/bin/git"));
        // (is the ssh question, its answer sender)
        let (shown_tx, shown_rx) = channel::<(bool, Sender<Answer>)>();
        let present = |shown_tx: Sender<(bool, Sender<Answer>)>| move |_: Kind, q: Question, tx: Sender<Answer>| shown_tx.send((q.text.contains("/usr/bin/ssh"), tx)).is_ok();
        // the first one: on screen, its answer sender held here
        let first = {
            let (cfg, w, p) = (cfg.clone(), w.clone(), present(shown_tx.clone()));
            std::thread::spawn(move || ask_with(Kind::Spawn, q74(&git(), &cfg, &w), p))
        };
        let (is_ssh, on_screen) = shown_rx.recv().unwrap();
        assert!(!is_ssh);
        let (checked_tx, checked_rx) = channel::<()>();
        let mut queued = vec![];
        for _ in 0..2 {
            let (cfg, w, p, checked_tx) = (cfg.clone(), w.clone(), present(shown_tx.clone()), checked_tx.clone());
            queued.push(std::thread::spawn(move || {
                let mut r = remember74(&cfg, &w);
                let inner = r.granted;
                let once = std::sync::atomic::AtomicBool::new(false);
                r.granted = Box::new(move || {
                    let g = inner();
                    if !once.swap(true, std::sync::atomic::Ordering::SeqCst) {
                        assert!(!g, "pre-lock check already granted");
                        let _ = checked_tx.send(());
                    }
                    g
                });
                ask_with(Kind::Spawn, spawn_question_always(&git(), &w.plugin, &w.plugin_version, r), p)
            }));
        }
        // an unrelated one (other program) queued too
        let other = {
            let (cfg, p) = (cfg.clone(), present(shown_tx.clone()));
            let wo = want74("/usr/bin/ssh");
            std::thread::spawn(move || ask_with(Kind::Spawn, q74(&sp("/usr/bin/ssh", &[], "/v"), &cfg, &wo), p))
        };
        checked_rx.recv().unwrap();
        checked_rx.recv().unwrap();
        on_screen.send(Answer::Always).unwrap();
        // the next (and only) one presented is the unrelated ssh question: answer No
        let (is_ssh, ssh) = shown_rx.recv().unwrap();
        assert!(is_ssh, "a queued duplicate was presented after Always");
        drop(ssh);
        assert!(first.join().unwrap(), "Always answered no");
        for h in queued {
            assert!(h.join().unwrap(), "a queued duplicate was not released");
        }
        assert!(!other.join().unwrap(), "the unrelated question rode the grant");
        drop(shown_tx);
        assert!(shown_rx.try_recv().is_err(), "a queued duplicate was presented");
    }

    /* R2 (PR #42, CodeAnt): a held dialog and MAX_IN_FLIGHT - 1 requests queued behind
       it fill the queue; the next request is refused with EBUSY at once — admit() never
       blocks — and is never presented. Order is forced by channels: every request has its
       place before the extra one comes; the first is on screen (its answer sender held
       here). No sleeps. ask() runs exactly admit() then ask_with() on the slot. */
    #[test]
    fn r2_beyond_the_waiter_bound_a_request_gets_ebusy_at_once() {
        let _q = QUEUE.lock().unwrap_or_else(|e| e.into_inner()); // BB2: the one other test that fills it
        use std::sync::mpsc::{channel, Sender};
        let (shown_tx, shown_rx) = channel::<Sender<Answer>>();
        let (placed_tx, placed_rx) = channel::<()>();
        let mut hs = vec![];
        for _ in 0..MAX_IN_FLIGHT {
            let (shown_tx, placed_tx) = (shown_tx.clone(), placed_tx.clone());
            hs.push(std::thread::spawn(move || {
                let slot = admit().expect("a request within the bound was refused");
                placed_tx.send(()).unwrap();
                let _slot = slot;
                ask_with(Kind::Spawn, spawn_question(&sp("/bin/true", &[], "/")), |_, _, tx| shown_tx.send(tx).is_ok())
            }));
        }
        for _ in 0..MAX_IN_FLIGHT {
            placed_rx.recv().unwrap();
        }
        let on_screen = shown_rx.recv().unwrap(); // one dialog up, the rest wait behind it
        let extra = admit();
        assert!(
            matches!(&extra, Err(e) if e.starts_with("EBUSY")),
            "request {} (dialog open, {} waiting) was not refused with EBUSY: {:?}",
            MAX_IN_FLIGHT + 1,
            MAX_IN_FLIGHT - 1,
            extra.as_ref().map(|_| "a place in the queue")
        );
        drop(extra);
        // the refused one was never presented: only the held one is on screen
        assert!(shown_rx.try_recv().is_err(), "a second dialog is on screen");
        drop(on_screen); // answer NO; each queued one comes up in turn and is answered NO
        for _ in 1..MAX_IN_FLIGHT {
            drop(shown_rx.recv().unwrap());
        }
        for h in hs {
            assert!(!h.join().unwrap(), "a NO answered yes");
        }
        // every place was given back
        assert!(admit().is_ok(), "the queue did not drain");
    }

    /* R5 (PR #42, Qodo): an open is asked with its own question — names the target and
       says opening it can run it, neutral about who asks (the app's own "open in default
       app" goes the same way); program and cwd stay in full. */
    #[test]
    fn r5_open_question_names_the_target_and_says_it_may_run_it() {
        let s = sp("/usr/bin/xdg-open", &["/v/run me.desktop"], "/");
        let q = open_question(&s, "/v/run me.desktop");
        for t in [q.text.as_str(), q.head.as_str()] {
            assert!(!t.contains("A plugin wants"), "{t}");
            assert!(!t.to_lowercase().contains("plugin"), "the open question names a requester: {t}");
        }
        assert!(q.text.starts_with("Open \"/v/run me.desktop\" with the default application?"), "{}", q.text);
        assert!(q.text.contains("opening it can run it"), "{}", q.text);
        assert!(q.text.contains("program, a script or a .desktop file"), "{}", q.text);
        assert!(q.text.contains("\nTarget: \"/v/run me.desktop\"\n"), "{}", q.text);
        assert!(q.text.contains("\nProgram: \"/usr/bin/xdg-open\"\n"), "{}", q.text);
        assert!(q.text.contains("\nCwd: \"/\"\n"), "{}", q.text);
        assert!(q.head.contains("may run it"), "{}", q.head);
        assert_eq!(q.log, q.text);
        // a newline in the target cannot fake a line
        let q = open_question(&s, "/v/x\nProgram: /safe");
        assert_eq!(q.text.matches("\nProgram: ").count(), 1, "{}", q.text);
        // the spawn question is unchanged
        assert!(spawn_question(&s).text.starts_with("A plugin wants to run a program."));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_allow_once_or_trust_answers_yes() {
        use gtk::ResponseType as R;
        assert_eq!(answer_of(R::Accept), Answer::Once);
        for r in [R::Reject, R::DeleteEvent, R::None, R::Cancel, R::Close, R::Ok, R::Yes, R::Other(7), R::Other(8)] {
            assert_eq!(answer_of(r), Answer::No, "{r:?}");
        }
    }

    /// Y1 tests: run a resolved, allowed Spec as desk_proc_spawn does after Allow
    /// (prepare, lifecycle, start); Ok(stdout) or the start error
    fn run_allowed(s: Spec) -> Result<String, String> {
        use crate::desk_proc::{lifecycle, prepare, start};
        let r = start(prepare(s, std::env::var_os("PATH")), &lifecycle())?;
        r.end();
        let mut out = String::new();
        for _ in 0..200 {
            let c = r.read(std::time::Duration::from_millis(50));
            out.push_str(&c.out);
            if c.done {
                return Ok(out);
            }
        }
        panic!("child never finished");
    }

    /* Y1 (PR #42 round 8, CodeAnt): the program is pinned by resolve (held open before the
       question) and the child execs that open file. While the dialog is open (the present
       hook of ask_with = the dialog on screen) the program on disk is replaced — a new file
       renamed over it, or the same file rewritten in place — then the user presses Allow.
       The replacement must never run: the original runs, or the run is refused (EPERM: the
       pinned file changed: rename/unlink and rewrite both move its ctime). A control round
       with nothing replaced runs the original. */
    #[cfg(unix)]
    #[test]
    fn y1_a_program_replaced_while_the_dialog_is_open_is_never_the_one_run() {
        let base = std::env::temp_dir().join(format!("consent-y1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("bin")).unwrap();
        let base = base.canonicalize().unwrap();
        let prog = base.join("bin/y1prog");
        let next = base.join("bin/y1next");
        let mark = base.join("REPLACEMENT-RAN");
        let replacement = format!("#!/bin/sh\ntouch '{}'\necho REPLACEMENT\n", mark.display());
        for how in ["none", "rename", "rewrite"] {
            crate::testutil::write_exe(&prog, "#!/bin/sh\necho ORIGINAL\n").unwrap();
            let s = resolve(sp(&prog.to_string_lossy(), &[], &base.to_string_lossy())).unwrap();
            assert_eq!(s.file, prog.to_string_lossy(), "the dialog names the program");
            let yes = ask_with(Kind::Spawn, spawn_question(&s), |_, _, tx| {
                match how {
                    "rename" => {
                        crate::testutil::write_exe(&next, &replacement).unwrap();
                        std::fs::rename(&next, &prog).unwrap();
                    }
                    "rewrite" => crate::testutil::write_exe(&prog, &replacement).unwrap(), // same inode (cat >)
                    _ => {}
                }
                tx.send(Answer::Once).is_ok()
            });
            assert!(yes, "{how}: Allow was not taken");
            let got = run_allowed(s);
            assert!(!mark.exists(), "{how}: the program replaced while the dialog was open ran after Allow ({got:?})");
            match (how, got) {
                ("none", r) => assert_eq!(r.as_deref(), Ok("ORIGINAL\n"), "control: the allowed program did not run"),
                (_, Ok(o)) => assert_eq!(o, "ORIGINAL\n", "{how}: something other than the allowed program ran"),
                (_, Err(e)) => assert!(e.starts_with("EPERM: spawn ") && e.contains("changed after it was allowed"), "{how}: {e}"),
            }
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /* Y1: exec through the held fd keeps #! scripts working — the kernel hands the
       interpreter /proc/self/fd/N, which stays open across the exec. A script program,
       found by name on PATH like any plugin program, runs with its args and cwd. Only that it
       runs is asserted, not how ($0 is /proc/self/fd/N under the fd exec, the program path
       under an exec by name), so this test pins #! support and nothing else. */
    #[cfg(unix)]
    #[test]
    fn y1_a_hash_bang_script_program_still_runs() {
        let base = std::env::temp_dir().join(format!("consent-y1s-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("bin")).unwrap();
        std::fs::create_dir_all(base.join("work")).unwrap();
        let base = base.canonicalize().unwrap();
        crate::testutil::write_exe(base.join("bin/y1script"), "#!/bin/sh\nprintf '%s|' \"$1\" \"$2\" \"$(pwd)\" \"$0\"\n").unwrap();
        let s = with_path("y1script", &base.join("work"), &base.join("bin").to_string_lossy());
        let s = Spec { args: vec!["a b".into(), "c".into()], ..s };
        let s = resolve(s).unwrap();
        let got = run_allowed(s).unwrap();
        let want = format!("a b|c|{}|", base.join("work").display());
        assert!(got.starts_with(&want) && got.ends_with('|') && got.len() > want.len() + 1, "the #! script did not run with its args and cwd: {got:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    /* AA2 (PR #42 round 10, CodeAnt): the cwd is pinned by resolve (an O_PATH directory fd held
       from before the question) and the child enters THAT directory with fchdir — the pathname
       is never walked again. While the dialog is open the cwd is renamed away and a new
       directory is made at the same path, with its own files. After Allow the child must run
       in the original directory (now at the new name) or be refused (EPERM), never in the
       replacement. A control round with nothing replaced runs in the cwd as named. */
    #[cfg(unix)]
    #[test]
    fn aa2_a_cwd_replaced_while_the_dialog_is_open_is_never_the_one_entered() {
        let base = std::env::temp_dir().join(format!("consent-aa2-{}", std::process::id()));
        for how in ["none", "swap"] {
            let _ = std::fs::remove_dir_all(&base);
            std::fs::create_dir_all(base.join("work")).unwrap();
            let base = base.canonicalize().unwrap();
            let (work, moved) = (base.join("work"), base.join("moved"));
            std::fs::write(work.join("WHICH"), "ORIGINAL\n").unwrap();
            let s = resolve(sp("/bin/sh", &["-c", "cat WHICH && touch RAN"], &work.to_string_lossy())).unwrap();
            assert_eq!(s.cwd, work, "the dialog names the cwd");
            let yes = ask_with(Kind::Spawn, spawn_question(&s), |_, _, tx| {
                if how == "swap" {
                    std::fs::rename(&work, &moved).unwrap();
                    std::fs::create_dir(&work).unwrap();
                    std::fs::write(work.join("WHICH"), "REPLACEMENT\n").unwrap();
                }
                tx.send(Answer::Once).is_ok()
            });
            assert!(yes, "{how}: Allow was not taken");
            let got = run_allowed(s);
            match how {
                "none" => {
                    assert_eq!(got.as_deref(), Ok("ORIGINAL\n"), "control: the allowed run did not run in its cwd");
                    assert!(work.join("RAN").exists(), "control: the child did not run in the cwd");
                }
                _ => {
                    assert!(!work.join("RAN").exists(), "the child ran in the directory made at the cwd's path during the dialog ({got:?})");
                    match got {
                        Ok(o) => {
                            assert_eq!(o, "ORIGINAL\n", "the child read the replacement directory's files");
                            assert!(moved.join("RAN").exists(), "the child did not run in the original directory");
                        }
                        Err(e) => assert!(e.starts_with("EPERM: spawn ") && e.contains("cwd"), "{e}"),
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// R2/BB2: the tests that fill the question queue (IN_FLIGHT is process-wide) run one at a time
    static QUEUE: Mutex<()> = Mutex::new(());

    /// agent connection questions have their own lane: with the shared queue full they still
    /// get their place, and they take none of it (every other kind is EBUSY then)
    #[test]
    fn agent_connect_questions_take_no_place_in_the_shared_queue() {
        let _q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        let held: Vec<Slot> = (0..MAX_IN_FLIGHT).map(|_| admit().expect("a place within the bound")).collect();
        assert!(matches!(place_for(Kind::AgentConnect), Ok(None)), "an agent connection waited for the shared queue");
        for k in [Kind::Spawn, Kind::Agent, Kind::AgentDenied, Kind::Trust] {
            assert!(matches!(place_for(k), Err(ref e) if e.starts_with("EBUSY")), "{k:?} got a place in a full queue");
        }
        drop(held);
        let lane: Vec<_> = (0..3 * MAX_IN_FLIGHT).map(|_| place_for(Kind::AgentConnect)).collect();
        assert!(lane.iter().all(|p| matches!(p, Ok(None))));
        assert!(admit().is_ok(), "agent connection questions filled the shared queue");
    }

    /* BB2 (PR #42 round 11, CodeAnt): the place in the question queue is taken FIRST, before
       the target is looked up (shell_target: canonicalize, O_PATH open, fstat, readlink) and the
       opener resolved and pinned (resolve: PATH walk, pin, pin_dir). With every place held, each
       of N more opens — every op and target kind desk_shell takes — is EBUSY, and none of them
       reached that work: the probe (desk_proc::fs_work, at the top of Local::file and resolve)
       counts 0 on this thread. Control: with the places given back the same request does its
       lookups (the probe moves) and gives its place back (a full set is admitted again). */
    #[test]
    fn bb2_beyond_the_bound_a_request_is_refused_before_any_lookup_or_pin() {
        use crate::desk_proc::{fs_work_count, shell_prepare};
        let _q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        let base = std::env::temp_dir().join(format!("consent-bb2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let vault = base.canonicalize().unwrap();
        std::fs::write(vault.join("Note.md"), "# hi\n").unwrap();
        let file_url = format!("file://{}", vault.join("Note.md").display());
        let reqs: [(&str, &str); 6] = [("path", "/vault/Note.md"), ("vault", "Note.md"), ("reveal", "/vault/Note.md"), ("external", &file_url), ("external", "https://example.org/"), ("external", "steam://run/1")];
        let held: Vec<Slot> = (0..MAX_IN_FLIGHT).map(|_| admit().expect("a place within the bound was refused")).collect();
        let before = fs_work_count();
        let mut got = vec![];
        for _ in 0..3 {
            for (op, t) in reqs {
                got.push((op, t, shell_prepare(&vault, op, t).map(|p| p.ask)));
            }
        }
        let work = fs_work_count() - before;
        drop(held);
        // control: a place free -> the same request is admitted and does its lookups
        let c0 = fs_work_count();
        let control = shell_prepare(&vault, "path", "/vault/Note.md").map(|p| p.ask);
        let control_work = fs_work_count() - c0;
        let again: Vec<_> = (0..MAX_IN_FLIGHT).map(|_| admit()).collect();
        let all_back = again.iter().all(|s| s.is_ok());
        drop(again);
        let _ = std::fs::remove_dir_all(&base);
        for (op, t, r) in &got {
            assert!(matches!(r, Err(e) if e.starts_with("EBUSY")), "{op} {t}: with every place held the request was not refused with EBUSY: {r:?}");
        }
        assert_eq!(work, 0, "refused requests did {work} lookups/pins before being refused (want 0: the place comes first)");
        assert!(control_work > 0, "control: an admitted request did no lookup ({control:?})");
        assert!(!matches!(&control, Err(e) if e.starts_with("EBUSY")), "control: a request with a free place was refused: {control:?}");
        assert!(all_back, "a place was not given back (control request or refused ones)");
    }

    /// devaccess: the per-request device question — one per Device access row, Rust text only,
    /// names its switch, covers one request; no question for anything that is not a row
    #[test]
    fn devaccess_device_question_per_row() {
        assert_eq!(DEVICE_WHAT.len(), crate::security::DEV_ROWS.len());
        for (f, name, _) in crate::security::DEV_ROWS {
            let q = device_question(f).unwrap_or_else(|| panic!("{f}: no question"));
            let (_, head, what) = DEVICE_WHAT.iter().find(|r| r.0 == *f).unwrap();
            assert_eq!(q.head, *head);
            assert!(q.text.starts_with(what), "{f}");
            assert!(q.text.contains(&format!("Settings › Security › Device access › {name} = off refuses")), "{f}: names the switch");
            assert!(q.text.contains("not remembered by opensidian"), "{f}");
            // box secdev: WebKit re-grants a 2nd getUserMedia in the same page without a new
            // permission request, so the text must not promise that every request asks
            assert!(q.text.contains("may let this same page reuse it"), "{f}: says the page may reuse it");
            assert!(q.text.contains("until the page reloads"), "{f}");
            assert!(!q.text.contains("every new request asks again"), "{f}: no false promise");
            assert!(q.text.contains("cannot answer this window"), "{f}");
            assert_eq!(q.log, q.text);
            assert!(!q.always && q.remember.is_none(), "{f}: no Always button, nothing remembered");
            assert!(!q.text.contains('{') && !q.text.contains("http"), "{f}: no page data");
        }
        assert!(device_text("camera").unwrap().contains("● Camera"), "camera names its title mark");
        assert!(!device_text("location").unwrap().contains("● Camera"));
        for bad in ["", "microphone", "screen", "Camera", "camera ", "pointerlock"] {
            assert!(device_question(bad).is_none(), "{bad:?}");
        }
    }

    /// devaccess: the device question's answers — only Allow once is yes
    #[test]
    fn devaccess_device_answers() {
        let q = || device_question("camera").unwrap();
        let k = Kind::Device("camera");
        assert!(!ask_with(k, q(), |_, _, _| false), "not presented = NO");
        assert!(!ask_with(k, q(), |_, _, tx| tx.send(Answer::No).is_ok()), "Cancel = NO");
        assert!(!ask_with(k, q(), |_, _, tx| { drop(tx); true }), "closed without answer = NO");
        assert!(!ask_with(k, q(), |_, _, tx| tx.send(Answer::Always).is_ok()), "Always = NO (no Remember)");
        assert!(ask_with(k, q(), |_, _, tx| tx.send(Answer::Once).is_ok()), "Allow once = yes");
        #[cfg(target_os = "linux")]
        {
            assert_eq!(answer_of(gtk::ResponseType::Reject), Answer::No);
            assert_eq!(answer_of(gtk::ResponseType::DeleteEvent), Answer::No);
            assert_eq!(answer_of(gtk::ResponseType::None), Answer::No);
            let got = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let g2 = got.clone();
            // a dialog dropped without a response answers No exactly once
            let mut once = AnswerOnce(Some(Box::new(move |a| g2.borrow_mut().push(a))));
            drop(once);
            assert_eq!(*got.borrow(), vec![Answer::No]);
            let g3 = got.clone();
            once = AnswerOnce(Some(Box::new(move |a| g3.borrow_mut().push(a))));
            once.give(Answer::Once);
            once.give(Answer::No);
            drop(once);
            assert_eq!(*got.borrow(), vec![Answer::No, Answer::Once], "one answer per dialog, the first");
        }
    }
}
