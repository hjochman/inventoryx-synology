// InventoryX — disk usage treemap for Synology.
// A port of Disk Inventory X (Tjark Derlien) to Linux.
//
// This program is free software; you can redistribute it and/or modify it under the
// terms of the GNU General Public License as published by the Free Software Foundation;
// either version 3 of the License, or any later version.

mod api;
mod auth;
mod dsm;
mod envfile;
mod health;
mod guard;
mod remove;
mod http;
mod index;
mod known;
mod kinds;
mod layout;
mod log;
mod persist;
mod platform;
mod scan;
mod stats;

use std::sync::Arc;

fn usage() -> ! {
    eprintln!("usage: inventoryx serve [--listen ADDR:PORT] [--index-dir off|PATH]\n       inventoryx scan PATH\n\
               login page (IX_AUTH=dsm is the default: the accounts of the NAS, group IX_DSM_GROUP, checked at IX_DSM_URL;\n\
               IX_AUTH=local: IX_USER and IX_PASSWORD or IX_PASSWORD_FILE; IX_AUTH=off: no login, only while nothing can be deleted);\n\
               IX_ALLOWED_HOSTS: comma separated names the server may be reached by");
    std::process::exit(2);
}

/// Stops the server at once on SIGTERM (`docker stop`) and SIGINT (Ctrl-C). A process that is
/// PID 1 ignores these signals unless it has a handler, and Docker would wait ten seconds for
/// nothing before it kills the container. Only async-signal-safe calls are made in the handler.
fn stop_on_signals() {
    extern "C" fn stop(_: libc::c_int) {
        const MSG: &[u8] = b"inventoryx: stopping (signal received)\n";
        unsafe {
            libc::write(2, MSG.as_ptr().cast(), MSG.len());
            libc::_exit(0);
        }
    }
    for sig in [libc::SIGTERM, libc::SIGINT] {
        unsafe { libc::signal(sig, stop as extern "C" fn(libc::c_int) as libc::sighandler_t); }
    }
}

/// `IX_DELETE_ROOTS`: absolute folders, separated by commas. Spaces around a name and empty
/// names are dropped, `..` is refused, and so is `/`. They are resolved (links) when used.
fn parse_delete_roots(value: &str) -> Result<Vec<Vec<u8>>, String> {
    let mut roots: Vec<Vec<u8>> = Vec::new();
    for r in value.split(',').map(str::trim).filter(|r| !r.is_empty()) {
        let clean = r.trim_end_matches('/');
        if !r.starts_with('/') || clean.is_empty() || clean.split('/').any(|c| c == ".." || c == ".") {
            return Err(format!("IX_DELETE_ROOTS: \"{r}\" must be an absolute folder such as /host/volumeUSB1/usbshare1-1, \
                                not / and without .. or ."));
        }
        if !roots.iter().any(|x| x == clean.as_bytes()) { roots.push(clean.as_bytes().to_vec()); }
    }
    Ok(roots)
}

/// `IX_KEEP_SCANS`: how many unpinned saved scans are kept per drive; 0 keeps every scan.
fn parse_keep_scans(value: &str) -> Result<usize, String> {
    value.trim().parse::<usize>().map_err(|_| format!(
        "IX_KEEP_SCANS: \"{value}\" must be a whole number of scans to keep per drive (0 keeps all of them)"))
}

/// `IX_SESSION_HOURS`: the longest a login lasts, whole hours from 1 to 720.
fn parse_session_hours(value: &str) -> Result<u64, String> {
    value.trim().parse::<u64>().ok().filter(|h| (1..=720).contains(h)).ok_or_else(|| format!(
        "IX_SESSION_HOURS: \"{value}\" must be a whole number of hours from 1 to 720"))
}

/// Login and allowed host names from the environment. `delete_roots`: deleting is set up.
/// `data_dir`: where the fingerprint of DSM's certificate is kept.
fn read_access(delete_roots: bool, data_dir: Option<std::path::PathBuf>) -> Result<http::Access, String> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let from_file = match var("IX_PASSWORD_FILE") {
        Some(p) => Some(std::fs::read_to_string(&p).map_err(|e| format!("IX_PASSWORD_FILE {p}: {e}"))?
                        .trim_end_matches(['\r', '\n']).to_string()),
        None => None,
    };
    let hosts = var("IX_ALLOWED_HOSTS").map(|v| {
        v.split(',').map(str::trim).filter(|h| !h.is_empty()).map(String::from).collect()
    });
    let hours = var("IX_SESSION_HOURS").map_or(Ok(12), |v| parse_session_hours(&v))?;
    // The NAS from inside the container: the host's address as Docker names it (compose adds it).
    let dsm = || {
        let url = var("IX_DSM_URL").unwrap_or_else(|| "https://host.docker.internal:5001".into());
        let group = var("IX_DSM_GROUP").unwrap_or_else(|| "administrators".into());
        dsm::Dsm::new(&url, &group, data_dir.map(|d| d.join("dsm-cert.sha256")), var("IX_DSM_CERT_SHA256").as_deref())
    };
    // Deleting always needs the login; IX_DELETE_ROOTS (the folders that may be deleted from)
    // therefore rules out IX_AUTH=off.
    let (auth, auth_off) = auth::Auth::setup(var("IX_AUTH").as_deref(), var("IX_USER"), var("IX_PASSWORD").or(from_file),
                                             delete_roots, std::time::Duration::from_secs(hours * 3600), dsm)?;
    Ok(http::Access { auth: auth.map(Arc::new), hosts, auth_off })
}

fn fail(e: String) -> ! {
    eprintln!("inventoryx: {e}");
    std::process::exit(2)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Settings written in the `.env` file count at every start, not only when the container is created.
    let env_file = if matches!(args.first().map(String::as_str), Some("serve" | "health")) {
        envfile::load().unwrap_or_else(|e| fail(e))
    } else { None };
    match args.first().map(String::as_str) {
        Some("health") => std::process::exit(health::run(7878)),
        Some("serve") => {
            let mut listen = String::from("127.0.0.1:7878");
            let mut store = api::Store::Off;
            let mut rest = args[1..].chunks(2);
            for pair in &mut rest {
                match (pair[0].as_str(), pair.get(1)) {
                    ("--listen", Some(a)) => listen = a.clone(),
                    ("--index-dir", Some(d)) => store = match d.as_str() {
                        "off" | "" => api::Store::Off,
                        path if path.starts_with('/') => api::Store::Dir(path.into()),
                        _ => usage(),
                    },
                    _ => usage(),
                }
            }
            let mut platform = platform::Platform::detect();
            let roots = std::env::var("IX_DELETE_ROOTS").map_or(Ok(Vec::new()), |v| parse_delete_roots(&v)).unwrap_or_else(|e| fail(e));
            if !roots.is_empty() {
                match platform.synology.as_mut() {
                    Some(syn) => syn.delete_roots = roots.clone(),
                    None => fail("IX_DELETE_ROOTS needs IX_HOST_ROOT: deleting is only available on the Synology".into()),
                }
            }
            let data_dir = match &store {
                api::Store::Off => None,
                api::Store::Dir(d) => Some(d.clone()),
            };
            let access = read_access(!roots.is_empty(), data_dir).unwrap_or_else(|e| fail(e));
            let keep_scans = match std::env::var("IX_KEEP_SCANS").ok().filter(|v| !v.trim().is_empty()) {
                Some(v) => parse_keep_scans(&v).unwrap_or_else(|e| fail(e)),
                None => api::DEFAULT_KEEP_SCANS,
            };
            log::info(&format!("version {} starting", env!("CARGO_PKG_VERSION")));
            match &env_file {
                Some((path, names)) => log::info(&format!("settings read from {path}: {}", if names.is_empty() { "none".to_string() } else { names.join(", ") })),
                None => match std::env::var("IX_ENV_FILE") {
                    Ok(p) if !p.is_empty() => log::info(&format!("no settings file at {p} (copy .env.example to .env next to docker-compose.yml); using the defaults")),
                    _ => log::info("settings from the environment of the container (no IX_ENV_FILE)"),
                },
            }
            if access.auth_off {
                log::info("WARNING: login is OFF (IX_AUTH=off): anyone who can reach this port can see \
                           the drives. Fine while they are mounted read-only; deleting needs the login.");
            }
            if let Some(a) = access.auth.as_ref().filter(|a| a.dsm().is_some()) {
                log::info("login: the browser sends the password to this server, which sends it to DSM over HTTPS; \
                           reach this page over HTTPS too (DSM reverse proxy)");
                // Asks DSM once in the background, so the log shows whether address and certificate are right.
                let a = a.clone();
                let _ = std::thread::Builder::new().name("dsm-probe".into()).spawn(move || { if let Some(d) = a.dsm() { d.probe(); } });
            }
            log::info(&format!("login: {}; allowed host names: {}",
                access.auth.as_ref().map_or("off".to_string(), |a| format!("on, {}", a.describe())),
                access.hosts.as_ref().map_or("any".to_string(), |h| h.join(", "))));
            log::info(&format!("listening on {listen}"));
            stop_on_signals();
            let app = api::App::new(platform, store, access.auth.clone());
            app.set_keep_scans(keep_scans);
            app.housekeeping();
            app.load_saved();
            app.log_startup();
            app.spawn_housekeeping();
            let handler = Arc::new(move |req| app.handle(req));
            if let Err(e) = http::serve(listen, handler, access) {
                eprintln!("inventoryx: {e}");
                std::process::exit(1);
            }
        }
        Some("scan") => {
            let Some(path) = args.get(1) else { usage() };
            let p = platform::Platform::detect();
            let Some(spec) = p.spec_for(&format!("path:{path}")) else { usage() };
            let progress = Arc::new(scan::Progress::default());
            match scan::start(spec, Arc::new(kinds::KindTable::new()), progress) {
                Ok(ix) => {
                    let r = &ix.nodes[0];
                    println!("{} files, {} nodes, {} bytes on disk, {} logical, {} unreadable, {:.2}s, index {} MB",
                             r.files, ix.nodes.len(), r.physical, r.logical, ix.unreadable,
                             ix.duration.as_secs_f64(), ix.memory_bytes() / 1_000_000);
                }
                Err(e) => { eprintln!("inventoryx: {e}"); std::process::exit(1); }
            }
        }
        _ => usage(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_roots_are_cleaned_and_checked() {
        let roots = |v: &str| parse_delete_roots(v).map(|r| r.into_iter().map(|x| String::from_utf8(x).unwrap()).collect::<Vec<_>>());
        assert_eq!(roots("").unwrap(), Vec::<String>::new());
        assert_eq!(roots(" , ,").unwrap(), Vec::<String>::new());
        assert_eq!(roots("/host/volumeUSB1/usbshare1-1").unwrap(), ["/host/volumeUSB1/usbshare1-1"]);
        assert_eq!(roots(" /host/a/ , ,/host/b//,/host/a ").unwrap(), ["/host/a", "/host/b"]);
        for bad in ["relative/path", "/", "//", "/host/../etc", "/host/a/..", "/host/./a", "host", "/host/a,../b", "/host/a, b"] {
            assert!(roots(bad).is_err(), "{bad}");
        }
        assert!(roots("/host/a,/").unwrap_err().contains("IX_DELETE_ROOTS"));
    }

    #[test]
    fn keep_scans_is_a_whole_number() {
        assert_eq!(parse_keep_scans("30"), Ok(30));
        assert_eq!(parse_keep_scans(" 0 "), Ok(0));
        for bad in ["-1", "ten", "1.5", "3 scans"] {
            assert!(parse_keep_scans(bad).unwrap_err().contains("IX_KEEP_SCANS"), "{bad}");
        }
    }

    #[test]
    fn session_hours_are_a_whole_number_of_hours() {
        assert_eq!(parse_session_hours("12"), Ok(12));
        assert_eq!(parse_session_hours(" 720 "), Ok(720));
        for bad in ["0", "721", "-1", "half", "1.5", ""] {
            assert!(parse_session_hours(bad).unwrap_err().contains("IX_SESSION_HOURS"), "{bad}");
        }
    }
}
