# Hinweise für Agenten und Mitwirkende

Lies diese Datei zuerst, dann [`CHANGELOG.md`](CHANGELOG.md) für den Stand. Die früheren Plan-Dokumente (`PLAN.md`, `PLAN-LOGIN.md`) sind entfallen, ihre Entscheidungen, Messwerte und offenen Punkte stehen unten in „Entwurf und Hintergründe“ und „Offene Punkte“.

## Projekt

Web-Oberfläche im Stil von Disk Inventory X, die als Container auf einer **Synology DS1522+** (x86_64, DSM 7, Container Manager) läuft. Das Repository ist `hjochman/inventoryx-synology` (vom Fork gelöst, Remote `upstream` = [DanITman/inventoryx](https://github.com/DanITman/inventoryx), GPL-3.0-or-later). Es wird für Synology umgebaut. Der Ausgangscode ist für Unraid geschrieben.

Das Cargo-Paket heißt `inventoryx-synology`, das Binary `inventoryx`. Die Unraid-Plugin-Dateien sind entfernt.

Stand: Alle geplanten Phasen sind im Code fertig: Synology-Erkennung mit gemerkten Laufwerken, mehrere gespeicherte Scans pro Ziel, Hardlinks, Systemordner ausblenden, Deutsch/Englisch, Löschen (Backend und Dialoge), die `.env`, die das Programm bei jedem Start selbst liest, und die Anmeldung per Dialog mit Sitzungs-Cookie und DSM-Gruppe. `cargo test` ist grün (128 Tests). Der Nutzer hat gemeldet, dass seine Tests (auf der NAS) erfolgreich waren, ohne Einzelheiten; welche Punkte aus „Offene Punkte“ damit abgedeckt sind, ist nicht festgehalten und beim Nutzer zu erfragen. Das **Löschen ist nie an echten Daten gelaufen**.

## Entscheidungen des Nutzers (final, nicht erneut aufrollen)

- Antworten und Dokumente auf **Deutsch**, Code, Bezeichner, Commit-Titel englisch.
- **Commit und Push nur nach ausdrücklicher Zustimmung.** Vorher fragen, der Nutzer bestätigt bisher jedes Mal.
- **Nichts Privates ins Repository.** Der Nutzer hat ein lokales Backup-Skript und einen Ordner `backup/` nur zur Besprechung angelegt und wieder gelöscht: nie einchecken. Der `README.md`-Abschnitt zum `scp`-Kopieren stammt vom Nutzer und bleibt.
- Kein GitHub Actions. Gebaut wird im Container Manager der NAS.
- Beide externen Platten werden als **ext4** neu formatiert, gesichert wird komplett mit **Hyper Backup** (Paragon extFS für den Notfall am Mac). Das `rsync --link-dest`-Skript entfällt. Hardlinks (Phase 4) sind zurückgestellt.
- Anmeldung mit Dialog und Sitzungs-Cookie, geprüft bei DSM (HTTPS mit Zertifikat-Pinning), Zugriff über eine DSM-Gruppe; HTTPS zum Browser über den DSM-Reverse-Proxy. UI zweisprachig. `@eaDir`, `#snapshot`, `@sharesnap` standardmäßig ausblenden, `#recycle` zählen. Löschen standardmäßig aus (Regeln unten).
- Host-Port 5858, Image `ubi9/ubi` (Builder und Laufzeit), Compose mit `.env` (`IX_AUTH`, `IX_DSM_*`, `IX_USER`, `IX_PASSWORD`, `IX_ALLOWED_HOSTS`, `IX_DELETE_ROOTS`), die das Programm selbst liest (`IX_ENV_FILE=/config/.env`), und `IX_HOST_ROOT=/host`.

## Umgebungsvariablen und Schnittstellen

| Variable | Wirkung |
|---|---|
| `IX_AUTH` | `dsm` (Standard), `local` (`on` ist ein Alias) oder `off`. Leer: `local`, wenn `IX_USER` oder `IX_PASSWORD` gesetzt ist, sonst `dsm`. `off` nur ohne `IX_DELETE_ROOTS` (sonst Startfehler) |
| `IX_DSM_URL`, `IX_DSM_GROUP`, `IX_DSM_CERT_SHA256` | `IX_AUTH=dsm` (`src/dsm.rs`): nur `https://` (Standard `https://host.docker.internal:5001`, Compose setzt `extra_hosts`), Gruppe (Standard `administrators`). Das Zertifikat wird nicht über Zertifikatsketten, sondern über seinen SHA-256-Fingerabdruck geprüft (`rustls`, eigener `ServerCertVerifier`): beim ersten Mal gemerkt (Trust on first use, Datei `dsm-cert.sha256` im Datenordner) oder fest über `IX_DSM_CERT_SHA256`. Login per `SYNO.API.Auth` (Sitzung `InventoryX`, mit `otp_code` bei Zwei-Faktor), Gruppenprüfung über drei API-Wege nacheinander (`SYNO.Core.User get`, `SYNO.Core.User.Group get`, `SYNO.Core.Group.Member list`), der funktionierende wird gemerkt. Ob der Gruppen-Aufruf auf der echten NAS klappt, steht unter „Offene Punkte“ |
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
- **Minimal ändern.** Nur das, was die Aufgabe verlangt. Größere Umbauten nur nach Absprache.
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
- Das Programm fängt SIGTERM und SIGINT selbst ab (`stop_on_signals` in `main.rs`) und beendet sich sofort. Als PID 1 würde es sonst `docker stop` ignorieren. Ein laufender Löschvorgang bricht dabei ab wie bei einem Kill; die Audit-Zeile `started` steht dann ohne `ok`.
- Hängende Container nie mit wiederholtem `docker rm -f` oder Neustarts des Container Managers bearbeiten, wenn `ps` einen `runc`-Prozess im Zustand `D` zeigt.

## Entwurf und Hintergründe

Aus den früheren Plan-Dokumenten übernommen. Was im Code steht, gilt vor diesem Text.

### Backup-Laufwerke (ext4, Hyper Backup)

- Hintergrund: HFS+ war wegen Hardlinks und direktem Lesen am Mac gewählt. Unter DSM ist es zum Schreiben nicht belastbar (Deadlock, siehe Stolperfallen).
- Entschieden: beide Platten als ext4 neu formatieren, nur noch Hyper Backup. Das alte `rsync --link-dest`-Skript ist verworfen und gehört nicht ins Repository (es enthielt echte Pfade).
- Reihenfolge ohne Lücke: (1) Hyper-Backup-Zeitpläne deaktivieren, NAS neu starten. (2) `satashare2-1` (bisheriges Hyper-Backup-Ziel) zuerst als ext4 formatieren. (3) Neues Hyper-Backup-Ziel einrichten, erste Sicherung laufen lassen und am Mac mit dem Hyper Backup Explorer eine Datei zurückholen (der eigentliche Test). (4) Erst danach `satashare1-1` (altes rsync-Backup, nur lesend) formatieren und als zweites Ziel nutzen. Nie beide gleichzeitig. Wer die 30 Tage Historie behalten will, kopiert sie vorher mit `rsync -aH` (`-H` erhält die Hardlinks).
- Mac im Notfall: Hyper-Backup-Ordner (`*.hbk`) sind Chunks mit Datenbank, der Finder öffnet sie nicht. Möglich sind Synologys Hyper Backup Explorer (macOS, laut hbkit nur Intel, läuft über Rosetta), das Drittwerkzeug hbkit (`brew`, auch Apple Silicon, ungeprüft), Paragon extFS für eine ext4-Platte direkt am Mac, oder SMB von der NAS.
- Was InventoryX von einem Hyper-Backup-Laufwerk zeigt: Füllstand (`statvfs`), Dateisystem, Gerät, Schreibschutz, Größe jedes `.hbk`-Ordners als ein Block. Nicht machbar ohne Format-Kenntnis: Versionsliste, Datum der letzten erfolgreichen Sicherung, Inhalt (bei verschlüsselten Backups gar nicht). Der Fehlerstatus von Hyper Backup liegt im DSM-Protokoll und ist aus dem Container nicht erreichbar. SMART und Temperatur sind bewusst weggelassen (bräuchten `/dev` und mehr Rechte).
- Freiwillige Idee, nicht gebaut: Hinweis „seit N Tagen nicht gesichert“ aus der Änderungszeit des `.hbk`-Ordners. Sie zeigt nur, dass dort zuletzt etwas geschrieben wurde, keine erfolgreiche Sicherung.

### Gemessene Mount-Struktur der DS1522+

Rohdaten: `testdata/private/mountinfo-ds1522plus.txt` (nur lokal, nicht im Git, echte Share-Namen). Die Test-Fixtures haben erfundene Namen.

- Externe Laufwerke heißen `/volumeSATA1/satashare1-1` und `/volumeSATA2/satashare2-1` (`<Platte>-<Partition>`), Einschübe 4 und 5 (`/dev/sata4p1`, `/dev/sata5p1`), bisher HFS+.
- Der Schreibschutz kann allein in den Super-Block-Optionen stehen (letztes Feld der `mountinfo`-Zeile): `sata4p1` war `ro`, obwohl die Mount-Optionen `rw` zeigten. Die Erkennung liest beide Felder (`parse_mounts`).
- `/volume1` ist Btrfs (`subvol=/@syno`), jede Shared Folder ein Subvolume mit eigener `st_dev`.
- Der Container Manager hängt unter `/volume1/@appdata/ContainerManager/all_shares/` jeden Share und jedes externe Laufwerk ein zweites Mal ein. Der Scanner betritt diese Mount-Punkte nicht (`may_enter` erlaubt nur Btrfs-Subvolumes ohne eigenen Mount und ZFS-Datasets), sonst zählte alles doppelt.
- Propagation: Nur `/volume1/@docker` ist `shared`. `/`, `/volume1` und die externen Laufwerke sind `private`, `rslave` geht nirgends (DSM lehnt es ab). Deshalb werden Volumes und Laufwerke einzeln eingehängt, und neue Laufwerke brauchen einen Neustart des Projekts. Idee, nicht gebaut: ein Aufgabenplaner-Skript, das `/proc/mounts` vergleicht und neu startet.
- Docker 24.0.2: `:ro` gilt bei Bind-Mounts nur für den obersten Mount.
- `/volumeUSB1` existiert ohne eingehängtes Laufwerk. Der Name eines künftigen USB-Mounts ist nicht gemessen.
- Messung auf der NAS (Image `inventoryx-synology:local`, UBI 9): Build in etwa 3 Minuten. Das Backup-Laufwerk (HFS+, read-only) hatte 725.124 Dateien und 7.573.222.191.104 Byte, Scan 77 s, Index 78 MB, 0 nicht lesbar, und `du -s --block-size=1` lieferte dieselbe Zahl auf das Byte. Das beweist nicht die Hardlink-Erkennung. Ob der Linux-HFS+-Treiber `st_nlink`/`st_ino` richtig liefert, zeigt `find -links +1` (Dateien gegen verschiedene Inodes).
- Folge für die Software: Ein hängendes Dateisystem darf den Container nicht lahmlegen. Die Laufwerksliste fragt jedes Laufwerk in einem eigenen Thread mit 5 s Zeitlimit ab, ein Hänger erscheint als „not responding“.

### Ziele, Gruppen und Erkennung

- Ziel-IDs: `vol:volume1`, `ext:volumeSATA1/satashare1-1`, `share:volume1/<name>`, `path:/volume1/...`. `spec_for` schlägt sie in der aktuellen Mount-Tabelle nach. Ein Pfad außerhalb der erkannten Laufwerke ist ein unbekanntes Ziel (`..` und Symlinks werden aufgelöst).
- Shared Folders: oberste Ordner eines Volumes ohne `.`, `@`, `#` am Anfang und ohne `lost+found`.
- Gruppennamen („Volumes“, „External drives“, „Shared folders“) und Detailtexte kommen englisch vom Server und werden in der UI übersetzt. Fehler kommen englisch mit einem stabilen `code` (bisher nur für die Anmeldung), die UI übersetzt über den `code`.
- Gemerkte Laufwerke (`drives.json`, `src/known.rs`): Mount-Name als Schlüssel, geschrieben nur bei Änderung oder nach einer Stunde, ein Laufwerk ohne Antwort (Größe 0) ändert nichts. Vereinfachung: Wird im selben Einschub ein anderes Laufwerk gesteckt, gilt es als dasselbe. Ein fehlendes Laufwerk ist grau („Not connected, last seen …“), sein letzter Scan bleibt über `POST /api/open` offen, `POST /api/forget` entfernt Eintrag und eigene Scan-Datei.
- Gespeicherte Scans: Dateiformat Version 3, Rotation und Pinnen wie oben in der Tabelle. Version 2 wird nicht mehr gelesen.
- Bei „Freier Platz“ und „Anderer Platz“ zählt die Platte eine Datei nur einmal; im Modus „jeden Link zählen“ sind beide aus, und bei Shared Folders gibt es sie nicht (kein eigener freier Platz).

### Hardlinks (Umsetzung)

- Worker sammeln pro Ordner nur `(dev, ino, nlink, Eintrag)`. Nach dem Scan (`scan::assign_links`) zählt je Inode der alphabetisch erste Pfad, die übrigen bekommen `F_HARDLINK_DUP`. Gleiche Daten ergeben immer gleiche Größen (Test: acht Scans).
- Jeder Knoten hat `logical`/`physical` (Link einmal gezählt) und `full_logical`/`full_physical` (jeder Link voll), dazu `nlink`. `Node` ist 64 statt 48 Byte, der Index braucht etwa ein Drittel mehr Speicher. Die Link-Tabelle `Index::links` hat 24 Byte je verlinkter Datei, nach Inode gruppiert, der zählende Link zuerst.
- `Index::freed(id)` liefert den freigegebenen Platz: nur Inodes, deren alle Links im Teilbaum liegen. `Index::mark_removed` gibt die Zählung eines gelöschten zählenden Links an den ersten verbleibenden weiter.
- API: `/api/links?node=`, `links=1` für `/api/treemap`, `/api/stats`, `/api/search`; `/api/delete-check` meldet `frees` und `frees_less`. Die UI hat den Schalter „Jeden Hardlink zählen“ und „Hardlink, N Links“ in der Statuszeile.
- Geprüft: Fixtures (rsnapshot-artige Bäume, Teil-Scan mit Links nach außen, Wiederholbarkeit) und die Summe auf zwei echten Ordnern gleich `du`.
- Lokal prüfbar für HFS+: ein Image mit `hdiutil create -fs HFS+`, befüllt mit `rsync --link-dest`. Das Verhalten des Linux-Treibers ersetzt das nicht. Zählt der Treiber falsch, wird das Verzeichnis `.HFS+ Private Directory Data` wie `#snapshot` übersprungen und die Summe mit `du` verglichen.

### Löschen (Regeln im Backend)

- `IX_DELETE_ROOTS` braucht `IX_HOST_ROOT` und die Anmeldung. Die Pfade werden bei jeder Nutzung neu aufgelöst (`canonicalize`), Nicht-Vorhandenes zählt nicht. Gelöscht wird nur dort, wo der Container schreibend einhängt (`ST_RDONLY`), sonst „Laufwerk ist schreibgeschützt“.
- Immer gesperrt: Volume- und Laufwerkswurzeln, Mount-Punkte, `@`-Systemordner, `lost+found`, `#snapshot`, der Host-Root, DSM-Pfade, der Scan-Root und die Roots selbst.
- `POST /api/delete-enable`: Passwort erneut (bei DSM erneuter Login), Haken `understood`, Laufwerksname (der NAS-Pfad eines Roots, z. B. `/volumeUSB1/usbshare1-1`). Das Fenster gilt global 30 Minuten oder bis zum Neustart, `POST /api/delete-disable` nimmt es zurück, Fehlversuche zählen zur Sperre. Ohne offenes Fenster antworten `delete-check` und `delete` mit 403.
- Pro Vorgang: `confirm_path` muss der angezeigte Pfad sein, Zeichen für Zeichen. Direkte Kinder eines Roots und ganze Shares verlangen zusätzlich das Passwort. Der Server prüft Token, unveränderten Zustand seit dem Scan und Symlink-Umleitung.
- `recycle: true` verschiebt per `rename` nach `<Share>/#recycle/<relativer Pfad>` (gleiches Dateisystem, Kollision bekommt `.1`, `.2`, …, kein Folgen von Symlinks). Geht das nicht, gibt es einen Fehler, nie ein stilles Löschen. Das Verschieben gibt keinen Platz frei, der Index zeigt den Eintrag danach nicht unter `#recycle`.
- Audit-Log `/data/audit.log` (Index-Ordner, Modus 0600, tabulatorgetrennt: Zeit UTC, Benutzer, Aktion, Pfad, Dateien, Bytes, Ergebnis). Ein Löschvorgang schreibt `started` und danach `ok` oder `failed: …`, Ablehnungen `refused: …`, dazu `enable`/`disable`. Lässt sich `started` nicht schreiben, passiert nichts. Ohne Index-Ordner (`--index-dir off`) gibt es kein Löschen. Das Passwort wird nie protokolliert.
- Zusammenspiel mit der Anmeldung: `IX_AUTH=off` mit `IX_DELETE_ROOTS` ist ein Startfehler. Mit `IX_AUTH=off` entfallen die Host-Prüfung und die Sperre, der Origin-Check für POST bleibt, im Log steht eine Warnung.
- Zum Löschen ein Laufwerk in `docker-compose.yml` ohne `:ro` einhängen und `DAC_OVERRIDE` und `FOWNER` aktivieren (beides als Kommentar vorbereitet). `read_only: true` gilt nur für das Dateisystem des Containers, nicht für die Laufwerke.

### Anmeldung (Entwurf und Risiken)

- Ablauf: Die Seite und ihre Skripte sind ohne Anmeldung erreichbar. `GET /api/session` sagt, ob und wie man sich anmelden muss. `POST /api/login` prüft bei DSM (`auth.cgi login` mit `session=Core`, bei Misserfolg ein zweiter Versuch mit der Sitzung `InventoryX`), fragt die Gruppen des Kontos, meldet sich bei DSM wieder ab und setzt das Cookie. Antwortet DSM mit Code 403, fragt der Dialog den Zwei-Faktor-Code nach; 407 meldet der Dialog als Sperre der Adresse bei DSM.
- Zertifikat: Fingerabdruck beim ersten Kontakt merken (Datei `dsm-cert.sha256` im Datenordner, ohne Datenordner nur bis zum Neustart). Danach wird nur dieses Zertifikat angenommen. Bei Änderung lehnt der Server ab, und das Log nennt alten und neuen Fingerabdruck und die Abhilfe (Datei löschen oder `IX_DSM_CERT_SHA256` setzen). Beim Start läuft einmal ein Test gegen DSM (`probe`), damit das Log zeigt, ob Adresse und Zertifikat stimmen.
- Gruppen-Aufruf: unbestätigt, drei Kandidaten nacheinander (siehe Tabelle). Der erste mit `success:true` wird gemerkt und im Log genannt. Ohne Treffer wird abgelehnt, das Log nennt die Fehlercodes. Scheitern alle drei, kommt ein vierter Weg dazu (zum Beispiel `SYNO.Core.Desktop.Initdata`).
- Rückfall, falls `rustls` nicht gewünscht ist: `curl --insecure` als Unterprozess (Zugangsdaten über `--config -` von stdin). Schwächer: kein sauberes Pinning, ein Prozess je Anmeldung.
- Sperre: 5 Fehlversuche je Benutzername in 60 s, dazu 50 insgesamt, damit ein Angreifer nicht die Anmeldung aller sperrt.
- Das Passwort beim Löschen wird gegen die Quelle geprüft (`Auth::check_password`): bei DSM erneuter `login` und `logout` ohne Gruppenprüfung, bei `local` Vergleich in konstanter Zeit. Den Zwei-Faktor-Fehler 403 nimmt der Code dort als „Passwort richtig“ (geraten, ungeprüft).
- Im Log: Benutzer, Erfolg oder Grund der Ablehnung, welcher Gruppen-Aufruf klappte, die gefundenen Gruppen. Nie das Passwort, nie das Sitzungstoken.
- Risiken: Die DSM-Firewall und die automatische Blockierung müssen den Docker-Netzbereich auf Port 5001 zulassen (DSM zählt Fehlversuche pro Adresse, hier die Docker-Brücke). Jede Anmeldung erscheint im DSM-Protokoll. Sitzungen sind flüchtig (Neustart = neu anmelden). Hinter dem DSM-Reverse-Proxy sieht der Server nur dessen Adresse, `X-Forwarded-Proto` dient nur dem `Secure`-Flag, nie einer Zugriffsentscheidung. Erneuert DSM sein Zertifikat, sperrt das Pinning bis zur Freigabe, das ist gewollt.

### Container, Build und Betrieb

- Dockerfile mit zwei Stufen: Builder `registry.access.redhat.com/ubi9/ubi` mit `rust-toolset` (kein Red-Hat-Abo nötig), führt `cargo test --locked` aus und prüft per `ldd` die Bibliotheken. Endimage `ubi9/ubi` (mit Shell, Binary, `libgcc_s`, `/licenses/LICENSE`). UBI 9 statt 10, weil UBI 10 die CPU-Basis x86-64-v3 voraussetzt. Das Binary ist dynamisch gegen glibc gelinkt. Die Red Hat Hardened Images (distroless, nicht UBI-basiert) kämen nur in Frage, wenn UBI nicht genügt.
- Compose: `build: .`, `restart: unless-stopped`, Port 5858 auf 7878, `read_only`, `cap_drop: ALL` mit `DAC_READ_SEARCH`, `no-new-privileges`, `IX_HOST_ROOT=/host`, `IX_ENV_FILE=/config/.env`, einzelne Mounts, `extra_hosts` für `host.docker.internal`, Healthcheck `inventoryx health` (fragt `GET /api/ping`).
- Update auf der NAS: `cd /volume1/docker/inventoryx && git pull`, `.env` aus `.env.example` anlegen (Passwörter ohne `$` und `#`), `sudo docker compose up -d --build`. Der Build prüft `cargo test` und `ldd`. Eine `.env`-Änderung gilt nach einem Neustart des Containers, Neu-Erstellen nur für Änderungen an der Compose-Datei. `.env` muss im Projektordner liegen (der `rsync`-Befehl der README kopiert sie nicht).
- Danach auf `http://<NAS>:5858` prüfen: Liste der Volumes und Laufwerke, Scan eines Shares, Scan des Backup-Laufwerks, Verhalten bei einem getrennten Laufwerk. Hängt ein Mount erneut (zum Beispiel `satashare2-1`), den Eintrag in der Compose-Datei auskommentieren.
- Beim Start schreibt der Server ausführliche Zeilen ins Log (`src/log.rs`): Version, Einstellungsdatei, Anmeldung, erlaubte Hosts, Laufwerke, gespeicherte Scans, Löschmodus.
- Offen für später: GitHub-Issues aktivieren.

## Offene Punkte

Nicht als erledigt melden, was ohne echtes NAS nicht prüfbar ist (Start auf der NAS, Reverse-Proxy-Host, hängender Treiber, RAM-Bedarf, Aussehen im Browser). Der Nutzer hat eine erfolgreiche Testrunde gemeldet, ohne zu sagen, welche Punkte sie abdeckte; vor dem Abhaken nachfragen.

- **Anmeldung (NAS):** welcher der drei Gruppen-Aufrufe klappt, das echte DSM-Zertifikat und das Merken des Fingerabdrucks, Firewall und automatische Blockierung aus dem Container, ein Konto mit Zwei-Faktor (auch die Annahme zu Fehler 403 beim erneuten Passwort), falsche Gruppe, abgelaufene Sitzung, `Secure`-Cookie und Host hinter dem Reverse-Proxy (`IX_ALLOWED_HOSTS`).
- **Browser:** Login-Dialog, Lösch-Dialoge und die grauen Karten sind nur auf Syntax, Schlüsselgleichheit und Auslieferung geprüft.
- **Löschen:** Test auf der NAS mit einem Testordner (nie mit echten Daten zuerst).
- **Container:** Start und Gesundheit auf der NAS, der Docker-Build mit `ring` und der `ldd`-Check nach der Umstellung auf `rustls` (Docker lokal nicht vorhanden).
- **Laufwerke:** Zeitlimit bei einem echten Hänger (kein Test), Name eines künftigen USB-Mounts, Größen auf der NAS gegen DSM, Hardlinks auf dem echten ext4-Backup-Laufwerk, RAM bei Millionen Dateien.
- **Freiwillig, nicht gebaut:** Hinweis „seit N Tagen nicht gesichert“, Aufgabenplaner-Skript für Hot-Plug.
- **Hyper-Backup-Archive (`.hbk`) lesen und Dateien wiederherstellen:** geplant, nichts gebaut. Plan, Phasen, Aufwand und die Fragen für die gemeinsame Abstimmung der Oberfläche stehen in [`PLAN-HYPERBACKUP.md`](PLAN-HYPERBACKUP.md). Erst Phase 0 (Klärung am echten Archiv) und 0b (früh eigene Testarchive beschaffen und die Format-Annahmen prüfen), keine Oberfläche vor der Abstimmung.
- **Sprache:** Fehlertexte des Servers außerhalb der Anmeldung und Dateiarten mit Eigennamen bleiben englisch.
