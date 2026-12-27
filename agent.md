# Hinweise für Agenten und Mitwirkende

Lies diese Datei zuerst, dann [`PLAN.md`](PLAN.md) für Ziele und Phasen (die Anmeldung mit Dialog und DSM steht in [`PLAN-LOGIN.md`](PLAN-LOGIN.md)) und [`CHANGELOG.md`](CHANGELOG.md) für den Stand.

## Projekt

Web-Oberfläche im Stil von Disk Inventory X, die als Container auf einer **Synology DS1522+** (x86_64, DSM 7, Container Manager) läuft. Das Repository ist `hjochman/inventoryx-synology` (vom Fork gelöst, Remote `upstream` = [DanITman/inventoryx](https://github.com/DanITman/inventoryx), GPL-3.0-or-later). Es wird für Synology umgebaut. Der Ausgangscode ist für Unraid geschrieben.

Das Cargo-Paket heißt `inventoryx-synology`, das Binary `inventoryx`. Die Unraid-Plugin-Dateien sind entfernt.

Stand: siehe „Stand und nächste Schritte“ am Ende von `PLAN.md`, die Phasentabelle dort und den obersten Abschnitt im Changelog. Kurz: Phasen 0 bis 6 sind im Code fertig (Phase 4 = Hardlinks), von Phase 7 sind Teil a (`IX_AUTH=off`, nur ohne `IX_DELETE_ROOTS`) und Teil b (Löschen auf der Synology, Backend) und Teil c (Lösch-Dialoge in `web/`) im Code fertig, die `.env` wird bei jedem Start vom Programm selbst gelesen. Die Anmeldung per Dialog, Sitzungs-Cookie und DSM-Gruppe (`PLAN-LOGIN.md`, L1 bis L5) ist im Code fertig (129 Tests). Als Nächstes kommen der Test auf der NAS (L6) und die Prüfung der Dialoge im Browser (bisher nur `node --check`, Schlüsselvergleich und Auslieferung geprüft). Auf der NAS ist noch nichts gestartet getestet.

## Entscheidungen des Nutzers (final, nicht erneut aufrollen)

- Antworten und Dokumente auf **Deutsch**, Code, Bezeichner, Commit-Titel englisch.
- **Commit und Push nur nach ausdrücklicher Zustimmung.** Vorher fragen, der Nutzer bestätigt bisher jedes Mal.
- **Nichts Privates ins Repository.** Der Nutzer hat ein lokales Backup-Skript und einen Ordner `backup/` nur zur Besprechung angelegt und wieder gelöscht: nie einchecken. Der `README.md`-Abschnitt zum `scp`-Kopieren stammt vom Nutzer und bleibt.
- Kein GitHub Actions. Gebaut wird im Container Manager der NAS.
- Beide externen Platten werden als **ext4** neu formatiert, gesichert wird komplett mit **Hyper Backup** (Paragon extFS für den Notfall am Mac). Das `rsync --link-dest`-Skript entfällt. Hardlinks (Phase 4) sind zurückgestellt.
- Anmeldung mit Dialog und Sitzungs-Cookie, geprüft bei DSM (HTTPS mit Zertifikat-Pinning), Zugriff über eine DSM-Gruppe; HTTPS zum Browser über den DSM-Reverse-Proxy. UI zweisprachig. `@eaDir`, `#snapshot`, `@sharesnap` standardmäßig ausblenden, `#recycle` zählen. Löschen standardmäßig aus (Details in `PLAN.md`).
- Host-Port 5858, Image `ubi9/ubi` (Builder und Laufzeit), Compose mit `.env` (`IX_AUTH`, `IX_DSM_*`, `IX_USER`, `IX_PASSWORD`, `IX_ALLOWED_HOSTS`, `IX_DELETE_ROOTS`), die das Programm selbst liest (`IX_ENV_FILE=/config/.env`), und `IX_HOST_ROOT=/host`.

## Umgebungsvariablen und Schnittstellen

| Variable | Wirkung |
|---|---|
| `IX_AUTH` | `dsm` (Standard), `local` (`on` ist ein Alias) oder `off`. Leer: `local`, wenn `IX_USER` oder `IX_PASSWORD` gesetzt ist, sonst `dsm`. `off` nur ohne `IX_DELETE_ROOTS` (sonst Startfehler) |
| `IX_DSM_URL`, `IX_DSM_GROUP`, `IX_DSM_CERT_SHA256` | `IX_AUTH=dsm` (`src/dsm.rs`): nur `https://` (Standard `https://host.docker.internal:5001`, Compose setzt `extra_hosts`), Gruppe (Standard `administrators`). Das Zertifikat wird nicht über Zertifikatsketten, sondern über seinen SHA-256-Fingerabdruck geprüft (`rustls`, eigener `ServerCertVerifier`): beim ersten Mal gemerkt (Trust on first use, Datei `dsm-cert.sha256` im Datenordner) oder fest über `IX_DSM_CERT_SHA256`. Login per `SYNO.API.Auth` (Sitzung `InventoryX`, mit `otp_code` bei Zwei-Faktor), Gruppenprüfung über drei API-Wege nacheinander (`SYNO.Core.User get`, `SYNO.Core.User.Group get`, `SYNO.Core.Group.Member list`), der funktionierende wird gemerkt. **Nicht auf einer echten NAS geprüft** (`PLAN-LOGIN.md`, L6) |
| `IX_USER`, `IX_PASSWORD` oder `IX_PASSWORD_FILE` | nur `IX_AUTH=local`: ein Benutzer mit Passwort; unvollständig = Startfehler |
| `IX_SESSION_HOURS` | längste Dauer einer Sitzung, 1 bis 720 Stunden (Standard 12); dazu 2 Stunden Leerlauf, höchstens 50 Sitzungen, alle nur im Speicher |
| `IX_KEEP_SCANS` | Zahl der ungepinnten gespeicherten Scans pro Ziel (Standard 30, 0 = alle behalten; ungültig = Startfehler). Rotation beim Start, nach jedem Scan und alle 24 Stunden im Hintergrund; gepinnte Scans bleiben |
| `IX_ALLOWED_HOSTS` | kommagetrennte Host-Namen ohne Port; ohne Liste wird der Host-Header nur ohne Login geprüft |
| `IX_ENV_FILE` | Pfad der Einstellungsdatei (Compose: `/config/.env`). Wird bei jedem Start gelesen und überschreibt die Container-Umgebung; fehlt die Datei, gelten die Vorgaben, ist sie unlesbar, ist das ein Startfehler. Deshalb wirkt eine geänderte `.env` nach einem Neustart |
| `IX_HOST_ROOT` | schaltet die Synology-Erkennung ein (Compose: `/host`) |
| `IX_DELETE_ROOTS` | kommagetrennte absolute Container-Pfade, in denen gelöscht werden darf (z. B. `/host/volumeUSB1/usbshare1-1`); braucht Login und `IX_HOST_ROOT`, der Mount muss ohne `:ro` sein; leer = Löschen aus |

Ohne Login erreichbar: `GET /api/ping` (Healthcheck), `GET /api/session` (Modus, Gruppe, ob dieser Browser angemeldet ist), `POST /api/login` (JSON `user`, `password`, `otp`; setzt das Cookie `ix_session`), `POST /api/logout`. Fehler als JSON `{error, code}`, Codes: `bad_login`, `locked` (429), `not_in_group`, `otp_required`, `otp_wrong`, `dsm_unreachable`, `dsm_cert_changed`, `dsm_blocked`, `group_unknown`, `session_expired` (401 für alles andere ohne Sitzung). Nie `WWW-Authenticate`.

Routen (alle hinter dem Login): `GET /api/status`, `GET /api/targets`, `POST /api/scan`, `POST /api/open`, `POST /api/forget`, `POST /api/cancel`, `POST /api/unload`, `POST /api/delete` (Synology, nur in `IX_DELETE_ROOTS`, nur bei offenem Fenster), `POST /api/delete-enable` und `POST /api/delete-disable` (30-Minuten-Fenster), `GET /api/delete-check`, dazu die Leseroutinen für Baum, Treemap, Statistik und Suche.

## Umgebung und Befehle

Rust ist per Homebrew installiert (`rustup`, keg-only). In jeder neuen Shell zuerst:

```sh
export PATH=/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH
```

| Zweck | Befehl |
|---|---|
| alle Tests | `cargo test` |
| einzelner Test | `cargo test <name>` |
| lokaler Server | `IX_AUTH=off cargo run -- serve` (nur `127.0.0.1:7878`; ohne `IX_AUTH=off` verlangt der Standard `dsm` eine NAS) |
| JS prüfen | `node --check web/app.js` |
| Linux-Binary | `./scripts/build.sh` (Ziel `x86_64-unknown-linux-musl`, braucht `rustup target add`) |

Docker ist lokal nicht installiert (nur `podman`). Der Container-Build läuft auf der Synology.

## „CI“ und Build

Es gibt **keine GitHub Actions**. Die Qualitätssicherung ist `cargo test` lokal und im `Dockerfile` des Container-Builds. Schlägt ein Test fehl, muss der Image-Build fehlschlagen. Das Image basiert auf Red Hat UBI 9 (`ubi9/ubi` zum Bauen, `ubi9/ubi` auch zur Laufzeit, der Healthcheck ist `inventoryx health`). Gebaut wird im Container Manager der Synology (Projekt mit `build:`), die Quellen liegen unter `/volume1/docker/inventoryx`.

## Aufbau

| Pfad | Inhalt |
|---|---|
| `src/main.rs`, `src/http.rs` | Start, eigener minimaler HTTP-Server mit Host-, Origin- und Cookie-Prüfung |
| `src/dsm.rs` | Client für DSM: HTTPS mit Fingerabdruck-Prüfung, Login, Gruppenprüfung, Passwort erneut prüfen; Tests mit einem TLS-Fake-DSM |
| `src/envfile.rs`, `src/health.rs`, `src/log.rs` | Einlesen der `.env`; Unterbefehl `inventoryx health` (Healthcheck); Log-Zeilen mit UTC-Zeit |
| `src/auth.rs` | Anmeldung (`dsm` oder `local`), Sitzungen im Speicher, Sperre nach Fehlversuchen (5 je Benutzer in 60 s, 50 insgesamt) |
| `src/api.rs` | Routen, Scan-Verwaltung, Lösch-Ablauf |
| `src/persist.rs`, `src/known.rs` | mehrere gespeicherte Scans pro Ziel (`scan-<Hash>-<ms>.ixindex`, Kopf: Byte 9 = angeheftet, Byte 10 = mit Systemordnern), Rotation `IX_KEEP_SCANS`; gemerkte externe Laufwerke (`drives.json`) |
| `src/platform.rs` | welche Ziele es gibt (Synology über `IX_HOST_ROOT` und die Mount-Tabelle; sonst Rechner und Home-Ordner zum Entwickeln) |
| `src/scan.rs` | paralleler Scanner, Mount-Regeln, Hardlinks |
| `src/index.rs` | Index im Speicher |
| `src/layout.rs`, `src/stats.rs`, `src/kinds.rs` | Treemap, Statistik, Dateiarten |
| `src/guard.rs`, `src/remove.rs` | Regeln und Ausführung des Löschens |
| `web/` | Oberfläche (Vanilla-JS, in das Binary eingebettet) |

Abhängigkeiten sind absichtlich knapp: `libc`, `memchr`, `serde_json`, dazu `rustls` (mit `ring`; nur für die HTTPS-Verbindung zu DSM mit Fingerabdruck-Prüfung) und `ring` (SHA-256); `rcgen` nur als Dev-Abhängigkeit für das Test-Zertifikat. Neue Crates nur mit Begründung.

## Regeln

- **Kommunikation und Texte** auf Deutsch. Die UI wird zweisprachig (Deutsch/Englisch). Code, Bezeichner und Commit-Titel bleiben englisch, wie im Bestand.
- **Minimal ändern.** Nur das, was die Aufgabe verlangt. Der Plan in `PLAN.md` legt die Reihenfolge fest, ändere ihn nur nach Absprache.
- **Lizenz:** GPL-3.0-or-later. Urheberhinweise der Ausgangsdateien bleiben stehen. Eigene Änderungen an übernommenen Dateien kommen in den Changelog.
- **Changelog pflegen:** Jede fachliche Änderung bekommt einen Eintrag unter „Unveröffentlicht“ (Hinzugefügt, Geändert, Behoben, Entfernt).
- **Tests:** Vor dem Abschluss `cargo test` ausführen und das Ergebnis nennen. Neue Logik bekommt Tests nach dem Muster der vorhandenen (Fixtures über `scan::testutil`).
- **Kein Commit, kein Push** ohne ausdrückliche Zustimmung (vorher fragen).
- Nach Code-Änderungen `cargo test` und, bei Änderungen an `web/`, `node --check web/app.js`. Ehrlich sagen, was nicht prüfbar war (NAS, Browser, hängender Treiber).

## Sicherheit (nicht aufweichen)

- **Standard ist nur lesend.** Das Löschen ist aus. Es wird später nur über das UI aktivierbar, befristet (30 Minuten), mit erneuter Passworteingabe (bei DSM das DSM-Passwort des angemeldeten Kontos), Bestätigungshaken und Laufwerksname. Jeder Löschvorgang verlangt das erneute Eintippen des vollständigen Pfads.
- **Kein Test darf je etwas löschen.** In Test-Builds ersetzt ein Recorder den echten Löscher (`default_remover`). Das bleibt so.
- **Der Server prüft selbst.** Regeln gelten serverseitig, nicht nur in der Oberfläche.
- Anmeldung ist die Vorgabe (`dsm`); `IX_AUTH=off` ist nur ohne `IX_DELETE_ROOTS` erlaubt. Der Server fragt DSM nur per HTTPS, die Sitzung hängt an einem `HttpOnly`-Cookie (`SameSite=Strict`, bei HTTPS `Secure`). `.env` mit den Zugangsdaten ist ignoriert. Pfad-Scans bleiben auf die erkannten Wurzeln beschränkt.
- Zugangsdaten gehören nicht ins Repository, nur in Umgebungsvariablen oder Secret-Dateien.
- **Keine privaten Daten im Git:** Share-Namen, Pfade, Hostnamen und Benutzernamen der echten NAS bleiben draußen. Rohe Messdaten liegen in `testdata/private/` (ignoriert). Test-Fixtures im Repo verwenden erfundene Namen.

## Fachliche Besonderheiten

### Hardlinks (Backup-Laufwerk)

Das externe SATA-Backup-Laufwerk nutzt **`rsync --link-dest`** auf **HFS+**. Hardlinks müssen korrekt behandelt werden:

- Der Schlüssel eines Hardlinks ist `(dev, ino)` mit `nlink > 1`.
- Die Zuordnung, welches Vorkommen zählt, muss **deterministisch** sein (nicht vom Thread-Wettlauf abhängen). Umgesetzt: Es zählt der alphabetisch erste Pfad (`scan::assign_links`), alle Links behalten ihre echte Größe (`Node::full_*`), die Link-Tabelle liegt in `Index::links`.
- Gezeigt werden „einmal zählen“ (wie `du`) und „jeden Link voll zählen“.
- Für das Löschen zählt der tatsächlich freigegebene Platz: nur Inodes, deren **alle** Links im gewählten Teilbaum liegen.

### HFS+ unter Linux (DSM)

- Linux hängt journalisiertes HFS+ meist **nur lesend** ein. Löschen ist dort damit von selbst ausgeschlossen, auch wenn die Software es erlauben würde.
- HFS+ ist standardmäßig **nicht zwischen Groß- und Kleinschreibung unterscheidend**. Das betrifft das Zusammenführen und die Suche.
- Die Hardlink-Darstellung (Inode-Nummern, Link-Anzahl, verstecktes Verzeichnis `.HFS+ Private Directory Data`) ist **auf dem echten Laufwerk zu prüfen**, bevor man sich auf sie verlässt. Das gilt als Pflichtprüfpunkt in Phase 4.

### Synology

- Shared Folders sind Btrfs-Subvolumes mit eigener `st_dev`. Der Scanner betritt sie über `/proc/self/mountinfo`.
- Externe Laufwerke liegen unter `/volumeUSB<n>/usbshare<d>-<p>` und `/volumeSATA<n>/satashare<d>-<p>`. Das Backup mit den Hardlinks ist ein HFS+-Laufwerk (read-only eingehängt). Docker ist 24.0.2: `:ro` gilt bei Bind-Mounts nur für den obersten Mount, Laufwerke deshalb einzeln einhängen.
- Standardmäßig ausgeblendet: `@eaDir`, `#snapshot`, `@sharesnap`. `#recycle` wird gezählt.

## Bekannte Stolperfallen auf der NAS

- Der HFS+-Treiber von DSM hat beim Schreiben einen Deadlock (Hyper-Backup-Ziel `satashare2-1`, seit Wochen hängende Kernel-Prozesse, `dmesg` zeigt immer wieder dieselbe Kette `hfsplus_file_extend → hfsplus_ext_read_extent → hfsplus_find_init`). HFS+ nie mit Schreiblast an der NAS betreiben. Beide Platten werden deshalb auf ext4 umgestellt.
- Das Laufwerk `satashare2-1` (Hyper Backup) hing früher im Kernel, ein Container-Start mit diesem Mount blieb stecken. Laut Nutzer hängt es nicht mehr, es ist wieder in der Compose-Datei eingehängt. Hängt ein Mount erneut (`runc` im Zustand `D`), den Eintrag wieder auskommentieren und die Regeln unten beachten.
- Der Container Manager startet alle paar Sekunden `docker-compose … ps -qa`; bei hängendem Daemon stauen sich diese Prozesse (`sudo pkill -f 'docker-compose -p inventoryx'`). `sudo synopkg restart ContainerManager` hilft nur, solange kein `runc` in `D` steht.
- Der Legacy-Builder der Synology scheitert bei mehreren `COPY --from`-Schritten hintereinander (`failed to get layer`): ein einziges `COPY --from=build /rootfs/ /` verwenden.
- Der Scan als PID 1 ignoriert SIGTERM (`init: true` in Compose).
- Hängende Container nie mit wiederholtem `docker rm -f` oder Neustarts des Container Managers bearbeiten, wenn `ps` einen `runc`-Prozess im Zustand `D` zeigt.

## Offene Punkte

Siehe „Stand und nächste Schritte“ und „Risiken und Prüfpunkte auf dem NAS“ in `PLAN.md`. Was ohne echtes NAS nicht prüfbar ist (Start auf der NAS, Reverse-Proxy-Host, hängender Treiber, RAM-Bedarf, Aussehen im Browser), nicht als erledigt melden.
