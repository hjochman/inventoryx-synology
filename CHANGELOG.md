# Changelog

Alle nennenswerten Änderungen an diesem Projekt stehen hier. Das Format folgt [Keep a Changelog](https://keepachangelog.com/de/1.1.0/), die Versionierung [Semantic Versioning](https://semver.org/lang/de/).

Das Projekt geht aus [DanITman/inventoryx](https://github.com/DanITman/inventoryx) hervor (Stand `4f03bc5`, Release 2026.11.12e). Die Versionsnummern hier zählen unabhängig davon neu. Änderungen am Ausgangsprojekt stehen in dessen Historie.

## [Unveröffentlicht]

### Hinzugefügt
- Phase 7, Teil a: **Anmeldung abschaltbar.** `IX_AUTH=off` in der `.env` schaltet die Anmeldung ab, solange alles nur lesend eingebunden ist (`Auth::setup`, `Access.auth_off`). Dann darf der Server auch auf einer Nicht-Loopback-Adresse lauschen, die Host-Prüfung entfällt (außer mit `IX_ALLOWED_HOSTS`), beim Start steht eine Warnung im Protokoll. `IX_AUTH=off` zusammen mit `IX_DELETE_ROOTS` ist ein **Startfehler**, ebenso `IX_DELETE_ROOTS` ohne Zugangsdaten und ein unbekannter Wert wie `IX_AUTH=of`. `docker-compose.yml` verlangt `IX_USER`/`IX_PASSWORD` nicht mehr beim Compose-Start (der Server prüft sie selbst), `.env.example` beschreibt den Schalter. `IX_DELETE_ROOTS` wird bisher nur geprüft.
- Phase 4: **Hardlinks.** Welcher Link einer Datei zählt, wird nach dem Scan entschieden und hängt nicht mehr vom Thread-Wettlauf ab: es zählt der alphabetisch erste Pfad (`scan::assign_links`). Alle Links behalten ihre echte Größe, jeder Knoten hat zusätzlich `full_logical`/`full_physical` (jeder Link voll gezählt) und `nlink`. Neue Link-Tabelle `Index::links` mit `Index::link_group` und `Index::freed` (freigegebener Platz). Der gemeinsame Hardlink-Satz mit 64 Sperren im Scanner entfällt, der Fortschritt zählt einen Inode über seine Links einmal.
- API: `/api/links?node=` (weitere Pfade), `links=1` für `/api/treemap`, `/api/stats`, `/api/search`; Knoten melden `full_logical`, `full_physical`, `nlink`; `/api/delete-check` meldet `frees` und `frees_less`; `/api/status` meldet `full_logical`/`full_physical`.
- Oberfläche: Schalter „Jeden Hardlink zählen“, „Hardlink, N Links“ samt weiteren Pfaden in der Statuszeile, „Gibt X frei“ im Löschdialog.
- Phase 6: **Zweisprachige Oberfläche.** Neue Datei `web/i18n.js` mit Wörterbüchern Deutsch und Englisch (`t()`, Mehrzahl, Zahlenformat je Sprache). Der Umschalter „DE/EN“ sitzt auf der Startseite und in der Werkzeugleiste, die Vorgabe richtet sich nach der Browser-Sprache, die Wahl steht in `localStorage`. Alle festen Texte in `index.html` (`data-i18n`, `data-i18n-title`, `data-i18n-ph`), `app.js` und `outline.js` laufen über das Wörterbuch. Gruppennamen, Laufwerksdetails („read-only“, „not responding“) und die festen Dateiarten übersetzt die UI. Neue Route `GET /i18n.js` in `src/api.rs`. Noch englisch: Fehlermeldungen des Servers und Dateiarten mit Eigennamen.
- Plan: `IX_AUTH=off` (Anmeldung abschaltbar, solange alles nur lesend eingebunden ist; mit `IX_DELETE_ROOTS` ein Startfehler) für Phase 7 eingetragen.
- Phase 5: **Synology-Systemordner ausblenden.** Der Scanner überspringt Ordner namens `@eaDir`, `#snapshot` und `@sharesnap` (`scan::start_with`), solange `POST /api/scan` kein `system: true` enthält. Auf der Startseite gibt es dafür das Häkchen „Include Synology system folders“. `#recycle` wird immer gezählt. Ein Test mit erfundenem Dateibaum.
- Phase 3 (zweiter Teil): **Ein gespeicherter Scan pro Ziel.** `persist.rs` schreibt `scan-<Hash>.ixindex` statt einer einzigen `last-scan.ixindex`; ein neuer Scan überschreibt nur das eigene Ziel. Dateiformat Version 2 (die Kopfdaten für die Liste stehen am Dateianfang, ältere Dateien werden ignoriert und neu angelegt). Beim Start öffnet sich der zuletzt fertige Scan.
- Phase 3: **Bekannte Laufwerke** (`src/known.rs`, `drives.json` im Datenordner). Externe Laufwerke, die einmal angeschlossen waren, bleiben grau mit „Not connected, last seen …“ in der Liste. Die Datei wird nur bei Änderung oder nach einer Stunde neu geschrieben. Ein Laufwerk, das nicht antwortet (Größe 0), ändert nichts an den gemerkten Werten. Der Schlüssel ist der Mount-Name; wird in demselben Einschub ein anderes Laufwerk gesteckt, gilt es als dasselbe.
- Phase 3: `POST /api/open` öffnet den gespeicherten Scan eines Ziels ohne neuen Scan, `POST /api/forget` entfernt ein nicht angeschlossenes Laufwerk samt seinem gespeicherten Scan (nur die eigene Datei des Programms). `GET /api/targets` meldet pro Ziel `present` und `saved` (Zeitpunkt, Dateien, Größe des letzten Scans).
- Oberfläche: Karten zeigen „Open last scan (…)“, nicht angeschlossene Laufwerke sind grau und haben „Forget“.
- Phase 3: 6 neue Tests (Scan pro Ziel, Liste, bekannte Laufwerke, ein Ablauf über die Schnittstelle mit einem Laufwerk, das aus der Mount-Tabelle verschwindet).
- Phase 3 (erster Teil): `Platform` kennt Synology (`IX_HOST_ROOT`, in Compose `/host`). Die Ziele kommen aus `/proc/self/mountinfo`: Volumes (`/volumeN`), externe Laufwerke (`/volumeUSBn/usbshare…`, `/volumeSATAn/satashare…`) und die Shared Folders oberhalb der Volumes. Zu jedem Laufwerk zeigt die Liste Größe, freien Platz, Dateisystem, Quellgerät und „read-only“ (aus den Mount-Optionen oder den Super-Block-Optionen). Neue Mounts, die nicht zu diesen Namen passen (`@docker`, die zweiten Mounts der Shares unter `@appdata/ContainerManager/all_shares`, `/proc`), erscheinen nicht.
- Phase 3: Die Laufwerksliste fragt jedes Laufwerk in einem eigenen Thread mit Zeitlimit (5 s) ab. Ein Dateisystem, dessen Treiber hängt, erscheint mit „not responding“ und hält die Seite nicht an.
- Phase 3: Bei Synology sind Scans auf die erkannten Laufwerke beschränkt. Ein eingegebener Pfad (`path:`) wird aufgelöst (`..`, Symlinks) und muss auf einem Volume oder Laufwerk liegen, sonst gilt er als unbekanntes Ziel.
- Phase 3: 8 neue Tests mit einer erfundenen `mountinfo` und einem erfundenen Dateibaum.
- `README.md`: Abschnitt mit dem `rsync`-Befehl, um den aktuellen Stand auf die NAS zu kopieren.
- `.env.example`: Vorlage für `IX_USER`, `IX_PASSWORD` und `IX_ALLOWED_HOSTS` (nur erfundene Werte).
- `docker-compose.yml`: `healthcheck` (alle 30 s, `curl` mit Anmeldung auf `/api/status`).
- `PLAN.md`: Plan für die Anpassung an Synology (DS1522+, DSM 7, Container Manager), inklusive Laufwerkserkennung, Hardlink-Behandlung, abgesichertem Löschen und zweisprachiger Oberfläche.
- `agent.md`: Hinweise für KI-Agenten und Mitwirkende (Aufbau, Befehle, Regeln, Besonderheiten zu Hardlinks und HFS+).
- Plan: Abschnitte zu HFS+ auf dem Backup-Laufwerk und zur Repository-Strategie (vom Fork lösen, umbenennen, Herkunft ausweisen).
- `CHANGELOG.md`: dieses Dokument.
- `Dockerfile` (Multi-Stage auf Red Hat UBI 9: Builder `ubi9/ubi` mit `rust-toolset` führt `cargo test` aus und baut das Release-Binary, Endimage `ubi9/ubi-micro` ohne Paketmanager und Shell, mit `/licenses/LICENSE`), `.dockerignore` und `docker-compose.yml` für den Container Manager (Host-Dateisystem lesend unter `/host`, `/data` für Scans, `read_only`, nur `DAC_READ_SEARCH`). Der Server lauscht noch auf `127.0.0.1`, von außen erreichbar wird er erst mit der Anmeldung in Phase 2.
- Phase 2: Anmeldung per HTTP Basic Auth (`src/auth.rs`, neu). Zugangsdaten über `IX_USER` und `IX_PASSWORD` oder `IX_PASSWORD_FILE`, Vergleich in konstanter Zeit. Nach 5 Fehlversuchen innerhalb von 60 s antwortet der Server bis zum Ablauf des Fensters mit 429 (auch bei richtigem Passwort). Alle Routen sind geschützt, auch die Oberfläche.
- Phase 2: `IX_ALLOWED_HOSTS` (kommagetrennte Namen) begrenzt den `Host`-Header. POST-Anfragen mit einem `Origin` einer anderen Seite werden mit 403 abgewiesen (Schutz vor Anfragen aus fremden Webseiten).
- Phase 2: 10 neue Tests für Base64, Anmeldung, Sperre, Host-Liste, Origin-Prüfung und den Start ohne Zugangsdaten.

### Behoben
- `Dockerfile`: Das Endimage bekommt Binary, `libgcc_s`, `/data` und Lizenz mit einem einzigen `COPY` aus `/rootfs`. Beim ersten Build auf der Synology scheiterte der Export des Images (`failed to get layer`) nach mehreren aufeinanderfolgenden `COPY --from`-Schritten.

- `docker-compose.yml`: Explizite Mounts statt `/:/host:ro,rslave`. DSM lehnt `rslave` auf dem Root-Dateisystem ab, auch `/volume1` und die externen Laufwerke sind `private`. Eingetragen sind `/volume1`, `/volumeSATA1/satashare1-1` und `/volumeSATA2/satashare2-1`.

- `docker-compose.yml`: Host-Port 5858 statt 7878, weil 7878 auf der NAS belegt ist. `init: true`, damit das Programm als PID 1 Signale (`docker stop`) nicht ignoriert.

- `docker-compose.yml`: `satashare2-1` ist nicht mehr eingehängt. Der Mount blockierte im Kernel, weil dort ein Hyper-Backup-Job seit 37 Tagen hing.

### Geändert
- Gespeicherte Scans: Dateiformat **Version 3** (Link-Tabelle, größerer `Node`). Gespeicherte Scans der Version 2 werden nicht mehr gelesen und müssen neu gescannt werden. Der Index braucht je Knoten 64 statt 48 Byte.
- Oberfläche: Unraid-Texte entfernt („Show in File Manager“, Unraid-Hinweis im Löschdialog, Unraid-Meldung bei 401), Platzhalter des Ordnerfelds ist `/volume1/Media/Movies`.
- `Dockerfile`: Das Endimage ist jetzt `ubi9/ubi` statt `ubi9/ubi-micro`, damit `curl` für den Healthcheck vorhanden ist. Der Build prüft mit `curl --version`, dass es da ist. Das Image wird dadurch größer und enthält Shell und Paketmanager.
- `--listen` akzeptiert jetzt jede Adresse (z. B. `0.0.0.0:7878`), aber nur mit Zugangsdaten. Ohne sie startet der Server nur auf einer Loopback-Adresse (Verhalten wie bisher, dort gilt weiter der Host-Check auf `localhost`/`127.0.0.1`/`::1`). Unvollständige Zugangsdaten (nur Benutzer oder nur Passwort) sind ein Startfehler. `src/http.rs`: Der Unix-Socket-Betrieb für Unraid ist unverändert.
- `docker-compose.yml`: Der Server lauscht im Container auf `0.0.0.0:7878`, `IX_USER` und `IX_PASSWORD` kommen aus einer `.env`-Datei (nicht im Repository).
- `README.md` komplett neu geschrieben: Herkunft, Ziele, Status und Entwicklungs-Hinweise. Das Ausgangsprojekt ist verlinkt.
- Repository vom Fork gelöst und in `inventoryx-synology` umbenannt. Das Ausgangsprojekt ist als Remote `upstream` eingetragen.
- `Cargo.toml`: Paket heißt jetzt `inventoryx-synology`, die Beschreibung nennt Synology und das Ausgangsprojekt. Das Binary heißt weiter `inventoryx`.

### Entfernt
- Unraid-Plugin-Teile: `plugin/` (PHP-Seiten, Standardkonfiguration), `plugins/`, `inventoryx.plg`, `ca_profile.xml`, `PUBLISHING.md`.
- Skripte `scripts/package.sh`, `scripts/deploy-dev.sh`, `scripts/install-plugin.sh`, `scripts/set-owner.sh`.
- `screenshots/` (Unraid-Aufnahmen des Ausgangsprojekts). Neue Screenshots kommen mit dem Synology-Stand.

### Hinweise
Ungeprüft: die Zeitlimit-Behandlung eines hängenden Dateisystems. Kein Test simuliert einen hängenden Treiber, und die NAS wurde damit noch nicht getestet.
- Phase 2 ändert `src/http.rs`, `src/main.rs` und fügt `src/auth.rs` hinzu. Die Unraid-Logik in `platform.rs` und `api.rs` bleibt bis zur Phase 3 bestehen. `cargo test`: 65 Tests, alle grün (macOS, Rust 1.101).
- Der Healthcheck in `docker-compose.yml` ruft `/api/status` mit `curl` und den Zugangsdaten auf. Ein Healthcheck als Unterbefehl des Programms ist nicht nötig.
