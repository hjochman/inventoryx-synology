# Plan: InventoryX für Synology (DS1522+, DSM 7.x, Container Manager)

Status: **final, bereit zur Umsetzung.** Basis ist dieser Fork von `DanITman/inventoryx` (GPL-3.0-or-later).
Baseline: `cargo test` läuft lokal (macOS, Rust 1.101 über `brew install rustup`) mit 54 grünen Tests.

## Ziel

Ein Web-Interface im Stil von Disk Inventory X, das als Container auf der Synology läuft.

- Interne Volumes und externe Laufwerke (USB, eSATA) erscheinen automatisch als Scan-Ziele.
- Hardlinks, wie sie Backup-Laufwerke mit `rsync --link-dest` oder `rsnapshot` benutzen, werden korrekt und nachvollziehbar behandelt.
- Standardmäßig nur lesend. Löschen ist aus und lässt sich nur mit mehrfacher Absicherung einschalten.
- UI zweisprachig (Deutsch/Englisch).
- Gebaut wird im Container Manager, ohne GitHub Actions.

## Entscheidungen

| Frage | Entscheidung |
|---|---|
| Externe Laufwerke | automatisch anzeigen **und merken**: zuletzt gesehene Laufwerke bleiben mit ihrem letzten Scan sichtbar (offline markiert) |
| Authentifizierung | HTTP Basic Auth (ein Benutzer), HTTPS über den DSM-Reverse-Proxy |
| Systemordner | `@eaDir`, `#snapshot` und `@sharesnap` standardmäßig ausgeblendet, per Schalter sichtbar. `#recycle` wird gezählt |
| Sprache | Deutsch und Englisch, Umschalter im UI, Vorgabe nach Browser-Sprache |
| Löschen | **standardmäßig aus**, im UI einschaltbar, nur mit Prüfungen und Sicherheitsabfragen (siehe unten) |
| Rust lokal | ist installiert (`export PATH=/opt/homebrew/opt/rustup/bin:$PATH`) |

## Rahmenbedingungen

| Punkt | Wert |
|---|---|
| Hardware | DS1522+ (AMD Ryzen R1600, x86_64), nur `linux/amd64` nötig |
| Dateisystem | Btrfs-Volumes, jede Shared Folder ist ein Subvolume (eigene `st_dev`) |
| Backup-Laufwerk | externes SATA-Laufwerk mit **HFS+**, befüllt per `rsync --link-dest` (Hardlinks) |
| Build | Container Manager, Projekt mit `build:`. Das Dockerfile führt `cargo test` aus |

## Architektur

```mermaid
flowchart LR
  B[Browser] -->|HTTPS| RP[DSM Reverse Proxy]
  RP -->|Basic Auth| C["Container inventoryx serve --listen 0.0.0.0:7878"]
  C -->|"/host read-only, rslave"| H["Host-/ : volume1, volumeUSB1, volumeSATA1"]
  C --> D[("/data: Scans, bekannte Laufwerke, Einstellungen, Audit-Log")]
```

Der Scanner (`scan.rs`) behandelt Btrfs-Subvolumes über `/proc/self/mountinfo` bereits korrekt.

## Gemessene Mount-Struktur der DS1522+

Messdaten: `testdata/private/mountinfo-ds1522plus.txt` (**nur lokal, nicht im Git**, weil sie echte Share-Namen enthalten). Für die Tests in Phase 3 entsteht daraus eine bereinigte Fixture mit erfundenen Namen. Daraus folgt:

- **Externe Laufwerke** heißen `/volumeSATA1/satashare1-1` und `/volumeSATA2/satashare2-1` (`<Platte>-<Partition>`), nicht `satashare`. Sie sind **Laufwerke in den Einschüben** (`/dev/sata4p1`, `/dev/sata5p1`), beide **HFS+**.
- **Schreibschutz steckt in den Super-Block-Optionen** (letztes Feld der `mountinfo`-Zeile): `sata4p1` ist `ro`, `sata5p1` ist `rw`, obwohl beide Mount-Optionen `rw` zeigen. Die Erkennung muss beide Felder lesen (oder `statvfs`/`ST_RDONLY`).
- **`/volume1`** ist Btrfs (`subvol=/@syno`). Die Shared Folders sind Unterverzeichnisse (Subvolumes) im selben Mount.
- **Doppelte Sicht durch den Container Manager:** Unter `/volume1/@appdata/ContainerManager/all_shares/` hängt er jeden Share *und* jedes externe Laufwerk ein zweites Mal ein. Ein Scan von `/volume1` darf `@appdata/ContainerManager/all_shares` nicht betreten, sonst wird alles doppelt gezählt.
- **Propagation:** Nur `/volume1/@docker` ist `shared:1`. `/`, `/volume1` und die externen Laufwerke sind `private`. `rslave` geht nirgends, neue Laufwerke brauchen einen Neustart des Projekts.
- **Rollen der Laufwerke:** `satashare1-1` (read-only) ist das **Backup-Laufwerk mit den Hardlinks** (`rsync --link-dest`), also der Hauptfall für Phase 4 und wegen des Schreibschutzes ohnehin nicht löschbar. `satashare2-1` (schreibbar) enthält Hyper-Backup-Daten und wird voraussichtlich auf ein eigenes Backup-Skript umgestellt. Hyper-Backup-Ordner (`.hbk`) sind große, undurchsichtige Containerdateien und erscheinen in der Treemap als ein Block.
- **USB:** `/volumeUSB1` existiert, aber ohne eingehängtes Laufwerk. Der Name eines künftigen USB-Mounts ist noch nicht gemessen.
- **Docker-Falle:** Bei Docker vor 25 (Container Manager 24.x) gilt `:ro` bei einem Bind-Mount nur für den obersten Mount. Untermounts in `/volume1` (die `all_shares`) blieben schreibbar. Die Software schreibt dort nie, die Rechte sind auf `DAC_READ_SEARCH` begrenzt, und wir betreten `@appdata` nicht. Sicherheitshalber werden die externen Laufwerke einzeln eingehängt. **Bestätigt:** Der Container Manager nutzt Docker 24.0.2, die Einschränkung gilt also.
- **Idee für Hot-Plug:** Ein Aufgabenplaner-Skript auf der NAS vergleicht alle paar Minuten `/proc/mounts` und startet den Container neu, wenn sich die externen Laufwerke ändern. Optional, nicht Teil der ersten Version.

### Erste Messungen auf der NAS (Image `inventoryx-synology:local`, UBI 9)

- Container-Build in etwa 3 Minuten, 55 Tests im Build grün, Image startet und scannt.
- **Backup-Laufwerk (HFS+, read-only):** 725.124 Dateien, 7.573.222.191.104 Byte belegt, 77 s, Index 78 MB RAM, 0 nicht lesbar. `du -s --block-size=1` liefert **dieselbe Zahl auf das Byte genau**.
- Das beweist nur die Übereinstimmung mit `du`, nicht die Hardlink-Erkennung (beide zählen gleich). Ob der Linux-HFS+-Treiber `st_nlink`/`st_ino` richtig liefert, prüft `find -links +1` (Anzahl Dateien gegen Anzahl verschiedener Inodes).
- Beim Scan als PID 1 ignoriert das Programm SIGTERM (`timeout`/`docker stop` greifen nicht). Gegenmaßnahme: `init: true` in Compose, später ein eigener Signal-Handler.
- **Hänger beim Container-Start, Ursache gefunden:** Nicht `/volume1`, sondern `satashare2-1` (`sata5p1`, HFS+, rw). Dort hängen vier Hyper-Backup-`img_worker` im Kernel (Zustand `DN`) seit 37 Tagen. Jeder Mount dieses Dateisystems blockiert (`runc` im Zustand `D`, `dmesg`: `do_mount → down_write`), der Container bleibt auf `Created` und lässt sich bis zum NAS-Neustart nicht entfernen. Das Laufwerk wird nicht eingehängt, bis es gesund ist. Ob `/volume1` allein unproblematisch ist, zeigt der Test nach dem Neustart.
- **Endgültige Ursache (aus `dmesg`):** Ein Deadlock im HFS+-Treiber von DSM (Linux 4.4.302). Beim Schreiben ruft `hfsplus_file_extend` über `hfsplus_ext_read_extent` und `hfsplus_bmap_reserve` wieder `hfsplus_file_extend` auf und wartet in `hfsplus_find_init` auf die Sperre, die es selbst hält. Keine I/O-Fehler. Nur ein NAS-Neustart löst das. **HFS+ ist unter DSM zum Schreiben nicht belastbar**, das Hyper-Backup-Ziel und ein künftiges `rsync --link-dest`-Skript gehören auf ext4/Btrfs. Das HFS+-Backup-Laufwerk bleibt an der NAS nur lesend.
- **Folgerung für die Software:** Ein hängendes Dateisystem darf den ganzen Container nicht lahmlegen. Die Laufwerksliste muss ohne Zugriff auf blockierte Mounts auskommen (kein `statvfs`/`stat` im Hauptthread ohne Zeitlimit, Scans einzelner Ziele in eigenen Threads).

## Automatische Erkennung der Laufwerke

Der Container bekommt das Host-Root-Dateisystem lesend unter `/host` eingehängt, mit `rslave`. Später eingesteckte USB-Platten erscheinen dadurch ohne Neustart.

Die neue Plattform `Synology` (Erkennung über `IX_HOST_ROOT` oder `/host/etc/synoinfo.conf`) liest `/proc/self/mountinfo`:

| Mount-Pfad (Host) | Anzeige | Gruppe |
|---|---|---|
| `/volume1`, `/volume2` … | „Volume 1“ | Volumes |
| `/volumeUSB<n>/usbshare<d>-<p>` … | „USB n“ mit Gerät und Label | Externe Laufwerke |
| `/volumeSATA<n>/satashare<d>-<p>` … | „SATA n“ mit Gerät und Label | Externe Laufwerke |
| `/` (DSM-System) | „System (DSM)“ | System, standardmäßig ausgeblendet |

- Pro Volume werden die obersten Shared Folders als eigene Ziele angeboten (Gruppe „Shared Folders“).
- Gefiltert werden Pseudo-Dateisysteme, `@docker`-Mounts und Mounts unter `/host/proc`, `/host/sys` und `/host/dev`.
- Totalgröße und freier Platz kommen aus `statvfs`. Die Anzeige entfernt das Präfix `/host`.

### Bekannte Laufwerke merken

- `/data/drives.json` speichert pro externem Laufwerk einen Fingerabdruck (Dateisystemtyp, Gesamtgröße, Quellgerät, Mount-Name) und den Zeitpunkt des letzten Sichtens.
- Das Laufwerk fehlt aktuell: es wird grau mit „nicht angeschlossen“ angezeigt, und der letzte Scan lässt sich weiter ansehen.
- Dafür speichert `persist.rs` künftig **einen Scan pro Ziel** statt nur des zuletzt gemachten.
- Vergessen lässt sich ein Laufwerk im UI.

### Fallback, falls `rslave` auf DSM nicht klappt

Docker verweigert `rslave`, wenn der Quell-Mount nicht „shared“ oder „slave“ ist. Dann hängen wir `/volume1`, `/volume2`, `/volumeUSB1/usbshare` und `/volumeSATA1/satashare` explizit ein. Die Erkennung bleibt über `mountinfo` gleich. Neu eingesteckte Platten brauchen dann einen Container-Neustart. Das ist der erste Test auf dem echten NAS.

## Hardlinks (Backup-Laufwerk)

**Ist-Stand:** `scan.rs` merkt sich `(dev, ino)` aller Dateien mit `nlink > 1` in einem Set. Das erste gesehene Vorkommen zählt, jedes weitere bekommt Größe 0 und `F_HARDLINK_DUP`.

Das hat bei Backup-Laufwerken drei Probleme:

1. **Nicht deterministisch:** Die Worker-Threads laufen parallel. Welcher Snapshot-Ordner die Daten „besitzt“, hängt vom Zufall ab, und zwei Scans können unterschiedliche Ordnergrößen liefern.
2. **Kein Bezug zur Frage „was gibt das Löschen frei?“:** Ein Snapshot mit 500 GB scheinbarer Größe gibt vielleicht nur 2 GB frei, weil der Rest in anderen Snapshots hängt. Der Treemap-Wert 0 für Duplikate hilft dabei nicht.
3. **Speicher:** Das Set hält jede Hardlink-Inode bis zum Scan-Ende. Bei Millionen Dateien sind das hunderte MB.

**Lösung:**

| Punkt | Umsetzung |
|---|---|
| Deterministische Zuordnung | Die Worker sammeln nur `(dev, ino, nlink, Knoten)`. Nach dem Scan wird in fester Reihenfolge (Pfad-Reihenfolge des Index) entschieden, welches Vorkommen zählt. Gleiche Daten ergeben immer gleiche Ergebnisse |
| Echte Größe behalten | Duplikate behalten ihre echte Größe im Index und tragen nur die Markierung `F_HARDLINK_DUP`. Die Summen werden aus den gezählten Vorkommen gebildet |
| Zwei Ansichten im UI | „Hardlinks einmal zählen“ (wie `du`, Standard) und „Jeden Link voll zählen“ (scheinbare Größe). Zur Umschaltung braucht das Layout beide Summen pro Knoten |
| Link-Anzahl sichtbar | Im Inspector und Tooltip: „Hardlink, N Links“. Eine Seitentabelle `ino → Knoten` (nur für `nlink > 1`) liefert „Weitere Pfade dieser Datei“ |
| **Freigegebener Platz** | `/api/delete-check` und der Inspector zeigen „gibt frei: X“. Das ist die Summe der Inodes, bei denen **alle** Links im gewählten Teilbaum liegen. Der Rest bleibt wegen Links an anderen Stellen erhalten |
| Speicher begrenzen | Einträge, deren Links alle gesehen wurden (`gesehen == nlink`), werden sofort aus der Tabelle entfernt. Hardlinks außerhalb des Scan-Bereichs bleiben eingetragen |
| Geräte-Schlüssel | Der Schlüssel bleibt `(dev, ino)`. Hardlinks können nicht über Btrfs-Subvolumes hinweg existieren, das passt also |

### HFS+ als Besonderheit

Das Backup-Laufwerk ist HFS+ (nicht Ext4/Btrfs). Unter Linux/DSM gilt dafür:

- **Meist nur lesend:** Journalisiertes HFS+ wird von Linux in der Regel schreibgeschützt eingehängt. Das Löschen ist dort damit technisch ausgeschlossen. Die UI muss das erkennen (`ST_RDONLY`) und „Laufwerk ist schreibgeschützt“ anzeigen, statt einen Löschversuch anzubieten.
- **Hardlinks:** `rsync --link-dest` erzeugt normale Datei-Hardlinks, die HFS+ über ein verstecktes Verzeichnis (`.HFS+ Private Directory Data`) mit `iNode<N>`-Dateien abbildet. Ob der Linux-Treiber der DSM-Version dafür gleiche Inode-Nummern (`st_ino`) und richtige `st_nlink`-Werte liefert und das versteckte Verzeichnis ausblendet, ist **auf dem echten Laufwerk zu prüfen**. Kommt es doppelt oder falsch gezählt vor, behandeln wir das Verzeichnis wie `#snapshot` (überspringen) und vergleichen die Summe mit `du`.
- **Groß-/Kleinschreibung:** HFS+ ist standardmäßig nicht unterscheidend. Das betrifft das Zusammenführen und die Suche.
- **Lokal prüfbar:** Auf dem Mac legen wir ein HFS+-Image an (`hdiutil create -fs HFS+`), befüllen es mit `rsync --link-dest` und prüfen die Zählung. Das Verhalten des Linux-Treibers ersetzt das nicht und bleibt Prüfpunkt auf dem NAS.


Tests (Fixtures): rsnapshot-artige Bäume mit mehreren Snapshots, Teil-Scan (Links nach außerhalb), Wiederholbarkeit über mehrere Läufe, Summe gegen `du`. Auf dem NAS wird zusätzlich gegen `du -s` und `btrfs filesystem du` verglichen.

## Löschen: standardmäßig aus, mit Sicherheitsabfragen

Das Löschen ist eine eigene, später umgesetzte Phase. Vorher bleibt der bestehende Unraid-Zweig deaktiviert.

1. **Voraussetzungen:** Das Löschen ist nur möglich für Laufwerke, die der Container schreibend sieht (Prüfung über `statvfs`/`ST_RDONLY`). Die Standard-Compose-Datei hängt alles `:ro` ein. Wer löschen will, hängt gezielt ein Laufwerk oder Volume schreibend ein, über `IX_DELETE_ROOTS`. Alles außerhalb davon bleibt gesperrt.
2. **Einschalten im UI:** Ein Einstellungsdialog mit Warnhinweis. Zum Aktivieren sind nötig:
   - das Passwort erneut eingeben,
   - einen Haken „Ich weiß, dass Löschen endgültig ist“,
   - den Namen des Laufwerks eintippen.
   Die Aktivierung gilt **30 Minuten** (oder bis zum Neustart) und lässt sich jederzeit zurücknehmen.
3. **Pro Löschvorgang:**
   - Der Dialog zeigt vollständigen Pfad, Anzahl Dateien, Größe und den **tatsächlich freigegebenen Platz** (hardlink-bewusst).
   - Bestätigung durch **erneutes Eintippen des vollständigen Pfads** (kein Ja/Nein). Bei Volumes oder Shared Folders zusätzlich das Passwort.
   - Der Server prüft alles selbst (Token, unveränderter Zustand seit dem Scan, keine Symlink-Umleitung), wie im bestehenden Code.
4. **Immer gesperrt:** Volume-Wurzeln, Mount-Punkte, `@`-Systemordner, `#snapshot`, `/host`-Root und DSM-Systempfade.
5. **Papierkorb:** Wenn die Shared Folder einen `#recycle` hat, wird optional dorthin verschoben statt gelöscht. Das ist eine Auswahl im Dialog.
6. **Protokoll:** Jeder Vorgang wird nach `/data/audit.log` geschrieben (Zeit, Benutzer, Pfad, Anzahl, Bytes, Ergebnis).

Die vorhandenen Test-Hilfen (`remover`-Recorder, Panik bei echtem Löschen im Testbetrieb) bleiben, damit kein Test je etwas löscht.

## Mehrsprachigkeit

- Neue Datei `web/i18n.js` mit Wörterbüchern `de` und `en`, Umschalter im UI, Vorgabe nach `navigator.language`, Speicherung in `localStorage`.
- Der Server liefert Fehler weiterhin englisch, zusätzlich mit einem stabilen `code`. Die UI übersetzt über `code`, damit Texte nicht doppelt gepflegt werden.

## Änderungen am Code

1. `http.rs`, `main.rs`: `--listen` erlaubt Nicht-Loopback-Adressen. Der Host-Check ist konfigurierbar (`IX_ALLOWED_HOSTS`).
2. Neue Datei `auth.rs`: Basic Auth über `IX_USER` und `IX_PASSWORD` (oder `IX_PASSWORD_FILE`), Vergleich in konstanter Zeit, Sperre nach mehrfachen Fehlversuchen. Ohne Zugangsdaten startet der Server auf Nicht-Loopback-Adressen nicht. Alle Routen sind geschützt. POST-Anfragen prüfen zusätzlich `Origin`/`Host`.
3. `platform.rs`: `Platform::Synology` mit Erkennung, bekannten Laufwerken und `spec_for` für `vol:`, `ext:` und `share:`.
4. `platform.rs`, `api.rs`: `path:` nur noch unter den erkannten Roots (`..` und Symlinks auflösen).
5. `scan.rs`: Synology-Ordner (`@eaDir`, `#snapshot`, `@sharesnap` überspringen) und die neue Hardlink-Logik.
6. `index.rs`, `persist.rs`: Seitentabelle für Hardlinks, Scans pro Ziel, Dateiformat-Version erhöhen.
7. `stats.rs`, `layout.rs`, `api.rs`: Summen in beiden Hardlink-Modi, „gibt frei“.
8. `web/`: Unraid-Texte entfernen, i18n, Hardlink-Anzeige, Schalter für Systemordner und Hardlink-Modus, Dialoge fürs Löschen.
9. Entfernen: `plugin/`, `plugins/`, `inventoryx.plg`, `ca_profile.xml`, `PUBLISHING.md`, `scripts/package.sh`, `scripts/deploy-dev.sh`, `scripts/install-plugin.sh`, `scripts/set-owner.sh`. `README.md` wird auf Synology umgeschrieben.

## Container und Build im Container Manager

- `Dockerfile` (Multi-Stage):
  1. Builder `registry.access.redhat.com/ubi9/ubi` mit `rust-toolset` aus den UBI-Repos (Rust 1.97, kein Red-Hat-Abo nötig; unsere Abhängigkeiten verlangen höchstens 1.71). Führt `cargo test` aus. Schlägt ein Test fehl, schlägt der Build fehl. Prüft per `ldd`, dass das Binary nur erwartete Bibliotheken braucht.
  2. Das Endimage ist `registry.access.redhat.com/ubi9/ubi` (mit Shell und `curl` für den Healthcheck; `ubi9/ubi-micro` wäre kleiner, hat aber beides nicht) mit Binary, `libgcc_s` und `/licenses/LICENSE`. Der Build prüft `curl --version`.
  - UBI 9 statt 10, weil UBI 10 die CPU-Basis x86-64-v3 voraussetzt. Das Binary ist dynamisch gegen glibc gelinkt, nicht mehr statisch (musl).
  - Alternative: *Red Hat Hardened Images* (distroless, seit Mai 2026 verfügbar) sind nicht UBI-basiert. Sie kämen nur in Frage, wenn UBI-Micro nicht genügt.
- `docker-compose.yml` für ein Container-Manager-Projekt:
  - `build: context: .`, `restart: unless-stopped`, Port `5858` (Host) auf `7878` (Container).
  - Volumes: `/:/host:ro,rslave` und `/volume1/docker/inventoryx:/data`.
  - Umgebung: `IX_USER`, `IX_PASSWORD`, `IX_HOST_ROOT=/host`.
  - `read_only: true`, `cap_drop: [ALL]` mit `cap_add: [DAC_READ_SEARCH]` (root ohne diese Capability kann fremde, restriktiv geschützte Dateien nicht lesen), `security_opt: [no-new-privileges:true]`. Für das Löschen (Phase 7) wären zusätzlich `DAC_OVERRIDE` und `FOWNER` nötig, und zwar nur in einer eigenen Compose-Datei.
- Quellcode auf dem NAS: Der Fork liegt unter `/volume1/docker/inventoryx/src` (per `git clone` über SSH oder ZIP). Falls der Container Manager `build: context: <git-URL>` unterstützt, nehmen wir das.
- Update: `git pull`, dann im Projekt „Neu erstellen“ (Build ohne Cache).
- Betrieb: HTTPS über den DSM-Reverse-Proxy (Systemsteuerung → Anmeldeportal → Erweitert). Der Healthcheck in der Compose-Datei ruft `/api/status` mit `curl` und den Zugangsdaten auf.

## Phasen

| # | Inhalt | Prüfung |
|---|---|---|
| 0 | **erledigt:** Unraid-Ballast entfernt, Repo `inventoryx-synology`, `README.md`, `agent.md`, `CHANGELOG.md` | `cargo test`: 54 grün |
| 1 | **Dateien angelegt**; erster Build auf der DS1522+: Tests (55) und Release-Build grün, `ldd`-Prüfung grün, Export des Endimages scheiterte (`failed to get layer`), ein `COPY` statt vier hat das behoben; Image gebaut, Start scheiterte an `rslave` (Fallback mit expliziten Mounts) | Image baut, Tests im Build grün |
| 2 | **Code fertig:** Listener, Basic Auth (`auth.rs`, Sperre nach 5 Fehlversuchen), Host-Liste (`IX_ALLOWED_HOSTS`), Origin-Prüfung für POST; Compose mit `command` und `.env`. Healthcheck per `curl`. Offen: Start auf der NAS, SIGTERM-Handler | 65 Tests grün, lokaler Test mit `curl`: 401/200/400/403/429 |
| 3 | **Teil 1 fertig:** `Platform` mit Synology-Erkennung (`IX_HOST_ROOT`), Volumes, USB/SATA, Shared Folders, `ro`-Anzeige, Zeitlimit pro Laufwerk, Pfad-Beschränkung. **Offen:** bekannte Laufwerke merken (`drives.json`), ein Scan pro Ziel (`persist.rs`) | 73 Tests grün (Fixture-`mountinfo`, erfundene Namen), dann echtes NAS |
| 4 | **Hardlinks:** deterministische Zuordnung, beide Ansichten, Link-Anzeige, „gibt frei“ | Fixture-Tests, Vergleich mit `du` auf dem Backup-Laufwerk |
| 5 | Synology-Ordner (`@eaDir`, `#snapshot`, `#recycle`) | Größen gegen DSM-Speicher-Manager prüfen |
| 6 | i18n Deutsch/Englisch, UI-Feinschliff | manuelle Prüfung im Browser |
| 7 | Löschen mit Aktivierungsdialog, Pfad-Bestätigung, Audit-Log, optional `#recycle` | Tests mit Recorder, manueller Test mit Testordner |

Phase 4 steht vor dem Löschen, weil „gibt frei“ Voraussetzung für einen sinnvollen Lösch-Dialog auf dem Backup-Laufwerk ist.

## Risiken und Prüfpunkte auf dem NAS

1. ~~`rslave`~~ **geklärt:** DSM lehnt es ab, und weder `/volume1` noch die externen Laufwerke sind `shared`/`slave`. Es gelten explizite Mounts, neue Laufwerke brauchen einen Neustart des Projekts (siehe „Gemessene Mount-Struktur“).
2. Verhalten der Btrfs-Subvolumes im Container (Mount-Punkt-Zuordnung in `mountinfo`) und der `all_shares`-Doppelmounts.
3. **RAM und Scandauer** bei Millionen Dateien und Hardlinks. Der Index liegt im Speicher, die DS1522+ hat standardmäßig 8 GB. Die Messung kommt in Phase 4.
4. Der Build von `build: context: <git-URL>` im Container Manager.
5. HFS+ auf dem Backup-Laufwerk: Inode-/Link-Werte des Linux-Treibers, verstecktes Verzeichnis, Schreibschutz (siehe „HFS+ als Besonderheit“).
6. DSM-ACLs: Als root im Container ist alles lesbar. Nicht eingehängte, verschlüsselte Shares fehlen.
7. Das Projekt ist jung (wenige Commits). Wir übernehmen die Pflege selbst.

## Repository und Dokumentation

**Entschieden und umgesetzt:** Das Repo ist vom Fork gelöst und heißt `hjochman/inventoryx-synology`. Remote `upstream` zeigt auf das Original. Begründung und Folgen:

1. **Vorhandenes Repo behalten und vom Fork lösen** (GitHub: *Settings → Danger Zone → Leave fork network*). Die gesamte Git-Historie mit den Urhebern bleibt erhalten, was die GPL (Urheberhinweise, Änderungsvermerke) und die Redlichkeit gegenüber dem Original sauber erfüllt. Ein Neu-Anlegen ohne Historie wäre schlechter.
2. **Umbenennen**, damit niemand das Original verwechselt. Der Name `InventoryX` gehört dem Ausgangsprojekt. Ein Vorschlag ist z. B. `inventoryx-synology`. Der Name muss im Code (`Cargo.toml`, Image, Meldungen) angepasst werden.
3. **Remote `upstream`** auf `DanITman/inventoryx` anlegen, um Fehlerbehebungen bei Bedarf zu übernehmen (`git cherry-pick`). Ein Merge ist wegen des Umbaus unrealistisch.
4. **Herkunft sichtbar machen:** `README.md` verlinkt das Original (erledigt), `LICENSE` und Quelltext-Urheberhinweise bleiben, `CHANGELOG.md` nennt den Ausgangsstand (`4f03bc5`), und wesentlich geänderte Dateien bekommen einen Hinweis auf die Änderung (GPL §5a).
5. **Issues aktivieren** (bei Forks standardmäßig aus): *Settings → Features*.
6. **Eine Folge:** Nach dem Lösen sind Pull Requests an das Original nicht mehr direkt möglich. Soll die Hardlink-Korrektur zurück an das Original gehen, legen wir dafür kurzzeitig einen eigenen Fork an. Das ist optional.
7. Das Lösen vom Fork-Netzwerk ist **nicht umkehrbar**. Die Entscheidung trifft der Repo-Eigentümer, das Umbenennen und Lösen kann ich nicht für dich auslösen.

## Offene Detailfragen

Keine. Noch zu tun auf GitHub: Issues aktivieren (Punkt 5).
