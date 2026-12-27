# Hinweise für Agenten und Mitwirkende

Lies diese Datei zuerst, dann [`PLAN.md`](PLAN.md) für Ziele und Phasen und [`CHANGELOG.md`](CHANGELOG.md) für den Stand.

## Projekt

Web-Oberfläche im Stil von Disk Inventory X, die als Container auf einer **Synology DS1522+** (x86_64, DSM 7, Container Manager) läuft. Das Repository ist `hjochman/inventoryx-synology` (vom Fork gelöst, Remote `upstream` = [DanITman/inventoryx](https://github.com/DanITman/inventoryx), GPL-3.0-or-later). Es wird für Synology umgebaut. Der Ausgangscode ist für Unraid geschrieben.

Das Cargo-Paket heißt `inventoryx-synology`, das Binary `inventoryx`. Die Unraid-Plugin-Dateien sind entfernt.

Stand: siehe oberster Abschnitt im Changelog und die Phasentabelle in `PLAN.md`.

## Umgebung und Befehle

Rust ist per Homebrew installiert (`rustup`, keg-only). In jeder neuen Shell zuerst:

```sh
export PATH=/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH
```

| Zweck | Befehl |
|---|---|
| alle Tests | `cargo test` |
| einzelner Test | `cargo test <name>` |
| lokaler Server | `cargo run -- serve` (nur `127.0.0.1:7878`) |
| Linux-Binary | `./scripts/build.sh` (Ziel `x86_64-unknown-linux-musl`, braucht `rustup target add`) |

Docker ist lokal nicht installiert (nur `podman`). Der Container-Build läuft auf der Synology.

## „CI“ und Build

Es gibt **keine GitHub Actions**. Die Qualitätssicherung ist `cargo test` lokal und im `Dockerfile` des Container-Builds. Schlägt ein Test fehl, muss der Image-Build fehlschlagen. Das Image basiert auf Red Hat UBI 9 (`ubi9/ubi` zum Bauen, `ubi9/ubi` auch zur Laufzeit, wegen `curl` für den Healthcheck). Gebaut wird im Container Manager der Synology (Projekt mit `build:`), die Quellen liegen unter `/volume1/docker/inventoryx`.

## Aufbau

| Pfad | Inhalt |
|---|---|
| `src/main.rs`, `src/http.rs` | Start, eigener minimaler HTTP-Server mit Host-, Anmelde- und Origin-Prüfung |
| `src/auth.rs` | Basic Auth (`IX_USER`, `IX_PASSWORD`/`IX_PASSWORD_FILE`), Sperre nach Fehlversuchen |
| `src/api.rs` | Routen, Scan-Verwaltung, Lösch-Ablauf |
| `src/platform.rs` | welche Ziele es gibt (Unraid; Synology über `IX_HOST_ROOT` und die Mount-Tabelle) |
| `src/scan.rs` | paralleler Scanner, Mount-Regeln, Hardlinks |
| `src/index.rs`, `src/persist.rs` | Index im Speicher, gespeicherter Scan |
| `src/layout.rs`, `src/stats.rs`, `src/kinds.rs` | Treemap, Statistik, Dateiarten |
| `src/guard.rs`, `src/remove.rs` | Regeln und Ausführung des Löschens |
| `web/` | Oberfläche (Vanilla-JS, in das Binary eingebettet) |

Abhängigkeiten sind absichtlich knapp: `libc`, `memchr`, `serde_json`. Neue Crates nur mit Begründung.

## Regeln

- **Kommunikation und Texte** auf Deutsch. Die UI wird zweisprachig (Deutsch/Englisch). Code, Bezeichner und Commit-Titel bleiben englisch, wie im Bestand.
- **Minimal ändern.** Nur das, was die Aufgabe verlangt. Der Plan in `PLAN.md` legt die Reihenfolge fest, ändere ihn nur nach Absprache.
- **Lizenz:** GPL-3.0-or-later. Urheberhinweise der Ausgangsdateien bleiben stehen. Eigene Änderungen an übernommenen Dateien kommen in den Changelog.
- **Changelog pflegen:** Jede fachliche Änderung bekommt einen Eintrag unter „Unveröffentlicht“ (Hinzugefügt, Geändert, Behoben, Entfernt).
- **Tests:** Vor dem Abschluss `cargo test` ausführen und das Ergebnis nennen. Neue Logik bekommt Tests nach dem Muster der vorhandenen (Fixtures über `scan::testutil`).
- **Kein Commit, kein Push** ohne ausdrücklichen Auftrag.

## Sicherheit (nicht aufweichen)

- **Standard ist nur lesend.** Das Löschen ist aus. Es wird später nur über das UI aktivierbar, befristet (30 Minuten), mit erneuter Passworteingabe, Bestätigungshaken und Laufwerksname. Jeder Löschvorgang verlangt das erneute Eintippen des vollständigen Pfads.
- **Kein Test darf je etwas löschen.** In Test-Builds ersetzt ein Recorder den echten Löscher (`default_remover`). Das bleibt so.
- **Der Server prüft selbst.** Regeln gelten serverseitig, nicht nur in der Oberfläche.
- Nicht-Loopback-Betrieb nur mit Anmeldung (Basic Auth); der Server startet sonst nicht. `.env` mit den Zugangsdaten ist ignoriert. Pfad-Scans bleiben auf die erkannten Wurzeln beschränkt.
- Zugangsdaten gehören nicht ins Repository, nur in Umgebungsvariablen oder Secret-Dateien.
- **Keine privaten Daten im Git:** Share-Namen, Pfade, Hostnamen und Benutzernamen der echten NAS bleiben draußen. Rohe Messdaten liegen in `testdata/private/` (ignoriert). Test-Fixtures im Repo verwenden erfundene Namen.

## Fachliche Besonderheiten

### Hardlinks (Backup-Laufwerk)

Das externe SATA-Backup-Laufwerk nutzt **`rsync --link-dest`** auf **HFS+**. Hardlinks müssen korrekt behandelt werden:

- Der Schlüssel eines Hardlinks ist `(dev, ino)` mit `nlink > 1`.
- Die Zuordnung, welches Vorkommen zählt, muss **deterministisch** sein (nicht vom Thread-Wettlauf abhängen).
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

- Der HFS+-Treiber von DSM hat beim Schreiben einen Deadlock (Hyper-Backup-Ziel `satashare2-1`, seit Wochen hängende Kernel-Prozesse). HFS+ nie mit Schreiblast an der NAS betreiben.
- Das Laufwerk `satashare2-1` (Hyper Backup, HFS+) hat hängende Kernel-Prozesse. **Nicht in den Container einhängen**, bis es repariert ist. Ein Container-Start mit diesem Mount bleibt im Kernel stecken und lässt sich nur durch einen NAS-Neustart beenden.
- Hängende Container nie mit wiederholtem `docker rm -f` oder Neustarts des Container Managers bearbeiten, wenn `ps` einen `runc`-Prozess im Zustand `D` zeigt.

## Offene Punkte

Siehe „Risiken und Prüfpunkte auf dem NAS“ in `PLAN.md`. Was ohne echtes NAS nicht prüfbar ist (`rslave`-Mount, HFS+-Hardlinks, RAM-Bedarf), nicht als erledigt melden.
