// InventoryX — disk usage treemap for Unraid.
// A port of Disk Inventory X (Tjark Derlien) to Linux.
//
// This program is free software; you can redistribute it and/or modify it under the
// terms of the GNU General Public License as published by the Free Software Foundation;
// either version 3 of the License, or any later version.

mod api;
mod auth;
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
    eprintln!("usage: inventoryx serve [--socket PATH | --listen ADDR:PORT] [--index-dir auto|off|PATH]\n       inventoryx scan PATH\n\
               login (needed for any --listen address except loopback): IX_USER and IX_PASSWORD or IX_PASSWORD_FILE,\n\
               or none at all (the default: login off, only while nothing can be deleted; IX_AUTH=on|off overrides);\n\
               IX_ALLOWED_HOSTS: comma separated names the server may be reached by");
    std::process::exit(2);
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

/// Login and allowed host names from the environment. `delete_roots`: deleting is set up.
fn read_access(delete_roots: bool) -> Result<http::Access, String> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let from_file = match var("IX_PASSWORD_FILE") {
        Some(p) => Some(std::fs::read_to_string(&p).map_err(|e| format!("IX_PASSWORD_FILE {p}: {e}"))?
                        .trim_end_matches(['\r', '\n']).to_string()),
        None => None,
    };
    // Deleting always needs the login; IX_DELETE_ROOTS (the folders that may be deleted from)
    // therefore rules out IX_AUTH=off.
    let (auth, auth_off) = auth::Auth::setup(var("IX_AUTH").as_deref(), var("IX_USER"),
                                             var("IX_PASSWORD").or(from_file), delete_roots)?;
    let hosts = var("IX_ALLOWED_HOSTS").map(|v| {
        v.split(',').map(str::trim).filter(|h| !h.is_empty()).map(String::from).collect()
    });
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
            let mut listen = http::Listen::Tcp("127.0.0.1:7878".into());
            let mut store = api::Store::Off;
            let mut rest = args[1..].chunks(2);
            for pair in &mut rest {
                match (pair[0].as_str(), pair.get(1)) {
                    ("--socket", Some(p)) => listen = http::Listen::Unix(p.clone()),
                    ("--listen", Some(a)) => listen = http::Listen::Tcp(a.clone()),
                    ("--index-dir", Some(d)) => store = match d.as_str() {
                        "off" | "" => api::Store::Off,
                        "auto" => api::Store::Auto,
                        path if path.starts_with('/') => api::Store::Dir(path.into()),
                        _ => usage(),
                    },
                    _ => usage(),
                }
            }
            let mut platform = platform::Platform::detect();
            // On Unraid the program is reached only through the web UI's login.
            if platform.is_unraid() && !matches!(listen, http::Listen::Unix(_)) {
                eprintln!("inventoryx: on Unraid use --socket; a network port would bypass the login");
                std::process::exit(2);
            }
            let roots = std::env::var("IX_DELETE_ROOTS").map_or(Ok(Vec::new()), |v| parse_delete_roots(&v)).unwrap_or_else(|e| fail(e));
            if !roots.is_empty() {
                match platform.synology.as_mut() {
                    Some(syn) => syn.delete_roots = roots.clone(),
                    None => fail("IX_DELETE_ROOTS needs IX_HOST_ROOT: deleting is only available on the Synology".into()),
                }
            }
            let access = read_access(!roots.is_empty()).unwrap_or_else(|e| fail(e));
            log::info(&format!("version {} starting", env!("CARGO_PKG_VERSION")));
            match &env_file {
                Some((path, names)) => log::info(&format!("settings read from {path}: {}", if names.is_empty() { "none".to_string() } else { names.join(", ") })),
                None => match std::env::var("IX_ENV_FILE") {
                    Ok(p) if !p.is_empty() => log::info(&format!("no settings file at {p} (copy .env.example to .env next to docker-compose.yml); using the defaults")),
                    _ => log::info("settings from the environment of the container (no IX_ENV_FILE)"),
                },
            }
            if access.auth_off {
                log::info("WARNING: login is OFF (IX_AUTH=off, or no IX_USER set): anyone who can reach this port can see \
                           the drives. Fine while they are mounted read-only; deleting needs the login.");
            }
            log::info(&format!("login: {}; allowed host names: {}",
                access.auth.as_ref().map_or("off".to_string(), |a| format!("on, user \"{}\"", a.user())),
                access.hosts.as_ref().map_or("any".to_string(), |h| h.join(", "))));
            log::info(&match &listen {
                http::Listen::Tcp(a) => format!("listening on {a}"),
                http::Listen::Unix(p) => format!("listening on socket {p}"),
            });
            let app = api::App::new(platform, store, access.auth.clone());
            app.load_saved();
            app.log_startup();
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
}
