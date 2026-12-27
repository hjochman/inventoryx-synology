# Plan: InventoryX für Synology (DS1522+, DSM 7.x, Container Manager)

Status: **in Umsetzung, Phasen 0 bis 6 und Phase 7 Teil a (`IX_AUTH`), Teil b (Löschen, Backend) und Teil c (Lösch-Dialoge in `web/`) sind im Code fertig, als Nächstes kommen der Test auf der NAS und die Prüfung im Browser.** Siehe „Stand und nächste Schritte“ am Ende. Basis ist dieser Fork von `DanITman/inventoryx` (GPL-3.0-or-later).
Baseline: `cargo test` läuft lokal (macOS, Rust 1.101 über `brew install rustup`), Ausgangsstand 54, jetzt 80 grüne Tests.

> **Nächster Schritt:** Die neue Anmeldung (DSM-Konten, Login-Dialog, HTTPS mit Zertifikat-Pinning, Gruppe, siehe [`PLAN-LOGIN.md`](PLAN-LOGIN.md)) ist bis Schritt L5 im Code fertig (129 Tests). Offen ist L6: der Test auf der NAS (welcher Gruppen-Weg geht, echtes DSM-Zertifikat, Zwei-Faktor, DSM-Firewall) und die Prüfung der Oberfläche im Browser.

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
| Authentifizierung | **Standard: `IX_AUTH=dsm`** (seit `PLAN-LOGIN.md`): Anmeldedialog mit Sitzungs-Cookie, Prüfung bei DSM per HTTPS mit Zertifikat-Pinning, Zugriff über eine DSM-Gruppe (Vorgabe `administrators`); `IX_AUTH=local` mit `IX_USER`/`IX_PASSWORD` (ein Benutzer), HTTPS zum Browser über den DSM-Reverse-Proxy; mit `IX_DELETE_ROOTS` Pflicht. Die frühere Vorgabe „aus“ gilt nicht mehr. **Abschaltbar, solange alles nur lesend eingebunden ist:** `.env` bekommt `IX_AUTH=off`. Sobald das Löschen aktiviert wird (`IX_DELETE_ROOTS` gesetzt), ist die Anmeldung **zwingend**, `IX_AUTH=off` führt dann zum Startfehler (siehe „Löschen“). Umgesetzt wird das in Phase 7, vorher bleibt die Anmeldung für jede Nicht-Loopback-Adresse Pflicht |
| Systemordner | `@eaDir`, `#snapshot` und `@sharesnap` standardmäßig ausgeblendet, per Schalter sichtbar. `#recycle` wird gezählt |
| Sprache | Deutsch und Englisch, Umschalter im UI, Vorgabe nach Browser-Sprache |
| Löschen | **standardmäßig aus**, im UI einschaltbar, nur mit Prüfungen und Sicherheitsabfragen (siehe unten) |
| Rust lokal | ist installiert (`export PATH=/opt/homebrew/opt/rustup/bin:$PATH`) |
| Backup-Laufwerke | **beide externen Platten werden als ext4 neu formatiert, gesichert wird komplett mit Hyper Backup** (siehe „Entscheidung: Backup-Laufwerke“). Das eigene `rsync --link-dest`-Skript entfällt. Für den Notfall am Mac ist Paragon extFS vorhanden |
| Hardlinks (Phase 4) | bleiben im Plan, sind aber **nach hinten gerückt** (nach den Phasen 5 und 6, vor dem Löschen), weil der Hauptanlass (rsync-Backup auf HFS+) wegfällt |
| Port, Image | Host-Port **5858** (7878 ist belegt), im Container 7878. Image `ubi9/ubi` auch zur Laufzeit (mit Shell; der Healthcheck ist `inventoryx health`) |
| Zugangsdaten | `.env` neben der Compose-Datei (`IX_USER`, `IX_PASSWORD`, optional `IX_ALLOWED_HOSTS`, später `IX_AUTH=off`), Vorlage `.env.example`. `.env` ist in `.gitignore` und `.dockerignore` |
| Arbeitsregeln | **Nichts Privates ins Repository** (Share-Namen, Hostname, Benutzer, Pfade der echten NAS; Fixtures mit erfundenen Namen). **Kein GitHub Actions.** **Commit und Push nur nach ausdrücklicher Zustimmung des Nutzers.** Der `README.md`-Abschnitt zum Kopieren per `scp` stammt vom Nutzer und bleibt |

## Rahmenbedingungen

| Punkt | Wert |
|---|---|
| Hardware | DS1522+ (AMD Ryzen R1600, x86_64), nur `linux/amd64` nötig |
| Dateisystem | Btrfs-Volumes, jede Shared Folder ist ein Subvolume (eigene `st_dev`) |
| Backup-Laufwerke | zwei externe SATA-Laufwerke in den Einschüben 4 und 5, bisher **HFS+** (eines mit `rsync --link-dest`-Hardlinks, eines mit Hyper Backup). Künftig ext4 (siehe unten) |
| Build | Container Manager, Projekt mit `build:`. Das Dockerfile führt `cargo test` aus |

## Entscheidung: Backup-Laufwerke (ext4, Hyper Backup)

Warum HFS+ bisher: Hardlinks und direktes Lesen am Mac. Unter DSM ist HFS+ zum Schreiben nicht belastbar (Deadlock, siehe „Erste Messungen“). Entschieden:

- **Beide Platten als ext4 neu formatieren**, Backup nur noch mit **Hyper Backup**. Das alte Skript (`rsync --link-dest`, 30 Tages-Snapshots, nur ein Share) ist verworfen und gehört nicht ins Repository (es enthielt echte Pfade).
- **Reihenfolge ohne Lücke:** (1) Hyper-Backup-Zeitplan deaktivieren, NAS neu starten. (2) `satashare2-1` (bisheriges Hyper-Backup-Ziel) zuerst als ext4 formatieren. (3) Neues Hyper-Backup-Ziel einrichten, erste Sicherung laufen lassen, am Mac mit dem Hyper Backup Explorer eine Datei zurückholen (das ist der eigentliche Test). (4) Erst danach `satashare1-1` (altes rsync-Backup, nur lesend eingehängt) formatieren und als zweites Ziel nutzen. Vorher nie beide gleichzeitig.
- Wer die 30 Tage Historie behalten will, kopiert sie vorher mit `rsync -aH` (das `-H` erhält die Hardlinks, sonst wächst der Platzbedarf stark).
- **Mac-Zugriff im Notfall:** Hyper-Backup-Ordner (`*.hbk`) sind Chunks mit Datenbank, der Finder öffnet sie nicht. Kostenlos geht es mit Synologys **Hyper Backup Explorer** (macOS, nach Angabe von hbkit nur als Intel-Version, läuft über Rosetta) oder dem Drittwerkzeug **hbkit** (`brew`, auch Apple Silicon, ungeprüft). Platte direkt am Mac: ext4 per Paragon extFS (kostenpflichtig, vorhanden), sonst über das Netzwerk (SMB) von der NAS.
- **Was InventoryX von einem Hyper-Backup-Laufwerk zeigen kann (Phase 3, umgesetzt bzw. sicher machbar):** Füllstand (`statvfs`), Dateisystem, Gerät, Schreibschutz, Größe jedes `.hbk`-Ordners (ein Block in der Treemap), Zeitpunkt der letzten Änderung am `.hbk`-Ordner (Hinweis „seit N Tagen nicht gesichert“, **noch nicht gebaut**). **Nicht** machbar ohne Format-Kenntnis: Versionsliste, Datum der letzten erfolgreichen Sicherung, Inhalt (bei verschlüsselten Backups gar nicht). Das Format ist bei hbkit beschrieben, als spätere, freiwillige Erweiterung vormerken. Der Fehlerstatus von Hyper Backup liegt im DSM-Protokoll und ist aus dem Container nicht erreichbar. SMART und Temperatur: bewusst weggelassen (bräuchte `/dev` und mehr Rechte).

## Architektur

```mermaid
flowchart LR
  B[Browser] -->|HTTPS| RP[DSM Reverse Proxy]
  RP -->|Login-Dialog, Cookie| C["Container inventoryx serve --listen 0.0.0.0:7878"]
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
- **Hänger beim Container-Start, Ursache gefunden:** Nicht `/volume1`, sondern `satashare2-1` (`sata5p1`, HFS+, rw). Dort hängen vier Hyper-Backup-`img_worker` im Kernel (Zustand `DN`) seit 37 Tagen. Jeder Mount dieses Dateisystems blockiert (`runc` im Zustand `D`, `dmesg`: `do_mount → down_write`), der Container bleibt auf `Created` und lässt sich bis zum NAS-Neustart nicht entfernen. Das Laufwerk war deshalb ausgehängt; laut Nutzer hängt es nicht mehr und ist wieder eingehängt. Ob `/volume1` allein unproblematisch ist, zeigt der Test nach dem Neustart.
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

### Bekannte Laufwerke merken (umgesetzt)

- `/data/drives.json` (`src/known.rs`) speichert pro externem Laufwerk Mount-Name (Schlüssel), Anzeigename, Detailtext, Gesamtgröße und den Zeitpunkt des letzten Sichtens. Geschrieben wird nur bei Änderung oder nach einer Stunde. Ein Laufwerk ohne Antwort (Größe 0) ändert nichts. **Vereinfachung:** Wird im selben Einschub ein anderes Laufwerk gesteckt, gilt es als dasselbe (der Schlüssel ist der Mount-Name, kein Fingerabdruck aus Gerät oder Größe).
- Das Laufwerk fehlt aktuell: grau mit „Not connected, last seen …“, der letzte Scan lässt sich über „Open last scan“ weiter ansehen.
- `persist.rs` speichert **mehrere Scans pro Ziel** (`scan-<Hash des Ziels>-<Zeit in ms>.ixindex`, Dateiformat Version 3, Kopfdaten für die Liste am Dateianfang; Byte 9 = angeheftet, Byte 10 = mit Systemordnern; der alte Name ohne Zeit wird weiter gelesen). Rotation: pro Ziel bleiben die neuesten `IX_KEEP_SCANS` (Standard 30) ungepinnten Scans, angeheftete bleiben immer, beschädigte Dateien (älter als 1 Stunde) werden entfernt. Sie läuft beim Start, nach jedem Scan und alle 24 Stunden im Hintergrund, ohne Neustart. API: `GET /api/scans`, `POST /api/pin`, `POST /api/scan-remove`, `POST /api/open` mit `finished_ms`. Alte Beschreibung: Beim Start öffnet sich der zuletzt fertige Scan.
- Schnittstellen: `POST /api/open {target}` (gespeicherten Scan öffnen, 404 wenn keiner da ist), `POST /api/forget {target}` (nur getrennte `ext:`-Laufwerke, entfernt Eintrag und eigene Scan-Datei), `GET /api/targets` liefert pro Ziel `present`, `saved {finished, files, physical}` und bei getrennten Laufwerken `last_seen`.

### Umgesetzte Erkennung (Abweichungen vom Entwurf oben)

- Erkennung nur über die Umgebungsvariable `IX_HOST_ROOT` (Compose setzt `/host`), nicht über `synoinfo.conf`. Kein Ziel „System (DSM)“, kein `rslave`: Volumes und Laufwerke werden einzeln unter `/host/...` eingehängt.
- Ziel-IDs: `vol:volume1`, `ext:volumeSATA1/satashare1-1`, `share:volume1/<name>`, `path:/volume1/...`. `spec_for` schlägt sie in der aktuellen Mount-Tabelle nach, ein Pfad außerhalb der erkannten Laufwerke ist ein unbekanntes Ziel (`..` und Symlinks werden aufgelöst).
- Shared Folders: oberste Ordner eines Volumes ohne `.`, `@`, `#` am Anfang und ohne `lost+found`.
- Zeitlimit 5 s pro Laufwerksliste (ein Thread pro Laufwerk), ein hängender Treiber zeigt „not responding“ und hält die Seite nicht an. **Ungetestet** gegen einen echten Hänger.
- Die Gruppennamen („Volumes“, „External drives“, „Shared folders“) und die Detailtexte kommen englisch vom Server und werden in der UI übersetzt (Phase 6).
- Die zweiten Mounts der Shares unter `@appdata/ContainerManager/all_shares` sind Mount-Punkte und werden vom Scanner nicht betreten (`may_enter` erlaubt nur Btrfs-Subvolumes ohne eigenen Mount und ZFS-Datasets). Dadurch zählt nichts doppelt.
- Hot-Plug: neue Laufwerke brauchen einen Neustart des Projekts (Idee: Aufgabenplaner-Skript, das `/proc/mounts` vergleicht und neu startet, optional).

### Fallback, falls `rslave` auf DSM nicht klappt

Docker verweigert `rslave`, wenn der Quell-Mount nicht „shared“ oder „slave“ ist. Dann hängen wir `/volume1`, `/volume2`, `/volumeUSB1/usbshare` und `/volumeSATA1/satashare` explizit ein. Die Erkennung bleibt über `mountinfo` gleich. Neu eingesteckte Platten brauchen dann einen Container-Neustart. Das ist der erste Test auf dem echten NAS.

## Hardlinks (Backup-Laufwerk)

**Ist-Stand vor Phase 4 (jetzt ersetzt, siehe unten „Umgesetzt“):** `scan.rs` merkte sich `(dev, ino)` aller Dateien mit `nlink > 1` in einem Set. Das erste gesehene Vorkommen zählt, jedes weitere bekommt Größe 0 und `F_HARDLINK_DUP`.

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

**Umgesetzt (Phase 4):**
- Die Worker sammeln pro Ordner nur `(dev, ino, nlink, Eintrag)`. Nach dem Scan (`scan::assign_links`) zählt je Inode der **alphabetisch erste Pfad** (Dateien und Unterordner gemischt nach Name, Tiefensuche), die übrigen bekommen `F_HARDLINK_DUP`. Test: acht Scans liefern gleiche Größen.
- Jeder Knoten hat `logical`/`physical` (Link einmal gezählt, Vorgabe) und `full_logical`/`full_physical` (jeder Link voll). `Node` ist dadurch **64 statt 48 Byte**, der Index braucht etwa ein Drittel mehr Speicher. `Node::nlink` hält die Link-Anzahl.
- `Index::links` ist die Seitentabelle (24 Byte je verlinkter Datei, nach Inode gruppiert, der zählende Link zuerst). Gespeichert wird sie in Dateiformat **Version 3**; ältere gespeicherte Scans werden verworfen und neu gescannt.
- `Index::freed(id)` liefert den freigegebenen Platz (Zählwert des Teilbaums minus Dateien, die noch einen Link außerhalb haben). `/api/delete-check` meldet `frees` und `frees_less`, `/api/links?node=` die weiteren Pfade.
- Abweichung vom Entwurf: Die frühe Entfernung vollständig gesehener Inodes aus einer Tabelle entfällt, weil es während des Scans keine gemeinsame Tabelle mehr gibt (kein Mutex-Wettlauf). Speicher: Tabelle plus Sortierung nur für verlinkte Dateien. Die Messung bei Millionen Dateien steht noch aus.
- UI: Schalter „Jeden Hardlink zählen“ (Treemap, Liste, Inspector, Suche), „Hardlink, N Links“ in der Statuszeile mit den weiteren Pfaden als Tooltip, „Gibt X frei“ im Löschdialog. Im Modus „jeden Link zählen“ sind „Freier Platz“ und „Anderer Platz“ aus, weil der Datenträger eine Datei nur einmal zählt. Die Reihenfolge der Kinder in der Liste bleibt die der Vorgabe-Ansicht.
- Bekannte Grenze: `Index::mark_removed` (Löschen in Phase 7) zieht den Eintrag ab, ordnet aber nicht neu zu, welcher Link zählt, wenn der zählende Link gelöscht wird und ein anderer bleibt. **Behoben in Phase 7 Teil b:** Der erste verbleibende Link (Pfadreihenfolge) übernimmt die Zählung, Summen und `links` bleiben stimmig.
- Offen: Prüfung auf dem echten Backup-Laufwerk (ext4), RAM-Messung bei Millionen Dateien.

### HFS+ als Besonderheit

Das Backup-Laufwerk ist HFS+ (nicht Ext4/Btrfs). Unter Linux/DSM gilt dafür:

- **Meist nur lesend:** Journalisiertes HFS+ wird von Linux in der Regel schreibgeschützt eingehängt. Das Löschen ist dort damit technisch ausgeschlossen. Die UI muss das erkennen (`ST_RDONLY`) und „Laufwerk ist schreibgeschützt“ anzeigen, statt einen Löschversuch anzubieten.
- **Hardlinks:** `rsync --link-dest` erzeugt normale Datei-Hardlinks, die HFS+ über ein verstecktes Verzeichnis (`.HFS+ Private Directory Data`) mit `iNode<N>`-Dateien abbildet. Ob der Linux-Treiber der DSM-Version dafür gleiche Inode-Nummern (`st_ino`) und richtige `st_nlink`-Werte liefert und das versteckte Verzeichnis ausblendet, ist **auf dem echten Laufwerk zu prüfen**. Kommt es doppelt oder falsch gezählt vor, behandeln wir das Verzeichnis wie `#snapshot` (überspringen) und vergleichen die Summe mit `du`.
- **Groß-/Kleinschreibung:** HFS+ ist standardmäßig nicht unterscheidend. Das betrifft das Zusammenführen und die Suche.
- **Lokal prüfbar:** Auf dem Mac legen wir ein HFS+-Image an (`hdiutil create -fs HFS+`), befüllen es mit `rsync --link-dest` und prüfen die Zählung. Das Verhalten des Linux-Treibers ersetzt das nicht und bleibt Prüfpunkt auf dem NAS.


Tests (Fixtures): rsnapshot-artige Bäume mit mehreren Snapshots, Teil-Scan (Links nach außerhalb), Wiederholbarkeit über mehrere Läufe, Summe gegen `du`. Auf dem NAS wird zusätzlich gegen `du -s` und `btrfs filesystem du` verglichen.

## Löschen: standardmäßig aus, mit Sicherheitsabfragen

Das Löschen ist Phase 7. **Stand: Backend (Teil b) und Oberfläche (Teil c) im Code fertig, Test auf der NAS und Prüfung im Browser offen.** Der Unraid-Zweig (Lösch-Einstellungen, `boot_config`, Schutzlisten) ist entfernt. Die Pro-Löschvorgang-Regeln unten gelten wie beschrieben, mit diesen Festlegungen des Backends:

- `IX_DELETE_ROOTS`: kommagetrennte absolute Container-Pfade (z. B. `/host/volumeUSB1/usbshare1-1`), ohne `..`, nicht `/`. Pflicht dafür: `IX_HOST_ROOT` und Login. Die Pfade werden bei jeder Nutzung neu aufgelöst (`canonicalize`), nicht Vorhandenes zählt nicht.
- Aktivierung (`POST /api/delete-enable`) gilt global für alle Roots, 30 Minuten oder bis zum Neustart, `POST /api/delete-disable` nimmt sie zurück. „Name des Laufwerks“ ist der NAS-Pfad eines Roots ohne Host-Root, z. B. `/volumeUSB1/usbshare1-1`. Ohne offenes Fenster antworten `delete-check` und `delete` mit 403.
- Pro Löschvorgang: `confirm_path` muss der angezeigte vollständige Pfad sein (Zeichen für Zeichen). Direkte Kinder eines Roots und ganze Shared Folders (`volume1/<share>`) verlangen zusätzlich das Passwort. Die frühere Größenregel („DELETE“ eintippen) entfällt, weil der Pfad immer getippt wird.
- `recycle: true` verschiebt per `rename` nach `<Share>/#recycle/<relativer Pfad>` (gleiches Dateisystem, Kollision bekommt `.1`, `.2`, …, kein Folgen von Symlinks). Geht das nicht, gibt es einen Fehler, nie ein stilles Löschen. Der Verschiebe-Vorgang gibt keinen Platz frei; der Index zeigt den Eintrag danach nicht unter `#recycle` (dafür neu scannen).
- Audit-Log `/data/audit.log` (im Index-Ordner, Modus 0600, eine Zeile je Ereignis, tabulatorgetrennt: Zeit UTC, Benutzer, Aktion, Pfad, Dateien, Bytes, Ergebnis). Ein echter Löschvorgang schreibt `started` und danach `ok`/`failed: …`, Ablehnungen `refused: …`, dazu `enable`/`disable`. Lässt sich die Zeile `started` nicht schreiben, passiert nichts. Ohne Index-Ordner (`--index-dir off`) gibt es kein Löschen. Das Passwort wird nie protokolliert.
- Oberfläche (Teil c): Dialog „Löschen aktivieren“ in der Werkzeugleiste (nur bei `can_delete`), Banner mit Restzeit und „Deaktivieren“, Löschdialog je Eintrag mit Pfad-Eingabe, Passwort nur bei `needs_password`, Papierkorb-Haken nur bei `recycle_available`; Texte Deutsch/Englisch. Die frühere Wartezeit von 1,5 s entfällt, weil der Pfad getippt werden muss.
- Offen: Test auf der NAS mit einem Testordner, Prüfung der Dialoge in einem echten Browser, und der Compose-Hinweis, dass der Container zum Löschen zusätzlich `DAC_OVERRIDE` und `FOWNER` braucht (und `read_only: true` nur für das Wurzeldateisystem gilt) und deshalb eine eigene Compose-Datei nötig ist.

1. **Voraussetzungen:** Das Löschen ist nur möglich für Laufwerke, die der Container schreibend sieht (Prüfung über `statvfs`/`ST_RDONLY`). Die Standard-Compose-Datei hängt alles `:ro` ein. Wer löschen will, hängt gezielt ein Laufwerk oder Volume schreibend ein, über `IX_DELETE_ROOTS`. Alles außerhalb davon bleibt gesperrt.
   **Zusammenspiel mit der Anmeldung:** Die Anmeldung lässt sich in `.env` mit `IX_AUTH=off` abschalten, aber nur, solange alle Laufwerke nur lesend eingebunden sind. Ist `IX_DELETE_ROOTS` gesetzt (Löschen möglich), erzwingt das die Anmeldung: `IX_AUTH=off` zusammen mit `IX_DELETE_ROOTS` ist ein **Startfehler**, und `IX_USER`/`IX_PASSWORD` sind Pflicht. Ohne `IX_DELETE_ROOTS` gibt es keine Lösch-Route. Der Server prüft das selbst beim Start, nicht nur die Oberfläche. Mit `IX_AUTH=off` entfallen auch Host-Prüfung mit Login-Pflicht und die Sperre nach Fehlversuchen. Der Origin-Check für POST bleibt. Beim Start steht eine Warnung im Protokoll.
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
2. Neue Datei `auth.rs`: Basic Auth über `IX_USER` und `IX_PASSWORD` (oder `IX_PASSWORD_FILE`), Vergleich in konstanter Zeit, Sperre nach mehrfachen Fehlversuchen. Ohne Zugangsdaten startet der Server auf Nicht-Loopback-Adressen nicht, **außer** mit `IX_AUTH=off` bei rein lesendem Betrieb (Phase 7; `IX_AUTH=off` mit `IX_DELETE_ROOTS` startet nie). Alle Routen sind geschützt. POST-Anfragen prüfen zusätzlich `Origin`/`Host`.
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
  2. Das Endimage ist `registry.access.redhat.com/ubi9/ubi` (mit Shell; `ubi9/ubi-micro` wäre kleiner, hat aber keine) mit Binary, `libgcc_s` und `/licenses/LICENSE`.
  - UBI 9 statt 10, weil UBI 10 die CPU-Basis x86-64-v3 voraussetzt. Das Binary ist dynamisch gegen glibc gelinkt, nicht mehr statisch (musl).
  - Alternative: *Red Hat Hardened Images* (distroless, seit Mai 2026 verfügbar) sind nicht UBI-basiert. Sie kämen nur in Frage, wenn UBI-Micro nicht genügt.
- `docker-compose.yml` für ein Container-Manager-Projekt:
  - `build: context: .`, `restart: unless-stopped`, Port `5858` (Host) auf `7878` (Container).
  - Volumes: `/:/host:ro,rslave` und `/volume1/docker/inventoryx:/data`.
  - Umgebung: `IX_USER`, `IX_PASSWORD`, `IX_HOST_ROOT=/host`.
  - `read_only: true`, `cap_drop: [ALL]` mit `cap_add: [DAC_READ_SEARCH]` (root ohne diese Capability kann fremde, restriktiv geschützte Dateien nicht lesen), `security_opt: [no-new-privileges:true]`. Für das Löschen (Phase 7) wären zusätzlich `DAC_OVERRIDE` und `FOWNER` nötig, und zwar nur in einer eigenen Compose-Datei.
- Quellcode auf dem NAS: Der Fork liegt unter `/volume1/docker/inventoryx/src` (per `git clone` über SSH oder ZIP). Falls der Container Manager `build: context: <git-URL>` unterstützt, nehmen wir das.
- Update: `git pull`, dann im Projekt „Neu erstellen“ (Build ohne Cache).
- Betrieb: HTTPS über den DSM-Reverse-Proxy (Systemsteuerung → Anmeldeportal → Erweitert). Der Healthcheck in der Compose-Datei ruft `inventoryx health` auf (das Programm fragt sich selbst, mit der Anmeldung aus der `.env`). Die Einstellungen (`IX_AUTH`, `IX_USER`, `IX_PASSWORD`, `IX_ALLOWED_HOSTS`, `IX_DELETE_ROOTS`) liest das Programm bei jedem Start aus `IX_ENV_FILE=/config/.env` (Projektordner, nur lesend als `/config` eingehängt). Eine Änderung der `.env` gilt damit nach einem Neustart des Containers, ein Neu-Erstellen ist nur für Änderungen an der Compose-Datei nötig. Beim Start schreibt der Server ausführliche Zeilen ins Log (`src/log.rs`: Version, Einstellungsdatei, Anmeldung, erlaubte Hosts, Laufwerke, gespeicherte Scans, Löschmodus).

## Phasen

| # | Inhalt | Prüfung |
|---|---|---|
| 0 | **erledigt:** Unraid-Ballast entfernt, Repo `inventoryx-synology`, `README.md`, `agent.md`, `CHANGELOG.md` | `cargo test`: 54 grün |
| 1 | **Dateien angelegt**; erster Build auf der DS1522+: Tests (55) und Release-Build grün, `ldd`-Prüfung grün, Export des Endimages scheiterte (`failed to get layer`), ein `COPY` statt vier hat das behoben; Image gebaut, Start scheiterte an `rslave` (Fallback mit expliziten Mounts) | Image baut, Tests im Build grün |
| 2 | **Code fertig und gepusht:** Listener auf Nicht-Loopback nur mit Login, Basic Auth (`auth.rs`, nach 5 Fehlversuchen in 60 s 429 für 60 s), Host-Liste (`IX_ALLOWED_HOSTS`), Origin-Prüfung für POST (403); Compose mit `command`, `.env`, `.env.example`, Healthcheck (später auf `inventoryx health` umgestellt). **Offen:** Start auf der NAS, SIGTERM-Handler (bis dahin `init: true`) | 65 Tests grün, lokaler Test mit `curl`: 401/200/400/403/429 |
| 3 | **Teil 1 fertig:** `Platform` mit Synology-Erkennung (`IX_HOST_ROOT`), Volumes, USB/SATA, Shared Folders, `ro`-Anzeige, Zeitlimit pro Laufwerk, Pfad-Beschränkung. **Teil 2 fertig:** bekannte Laufwerke (`known.rs`, `drives.json`), ein Scan pro Ziel (`persist.rs`), `/api/open`, `/api/forget`, Oberfläche. Offen: Test auf der NAS | 79 Tests grün (Fixture-`mountinfo`, erfundene Namen), dann echtes NAS |
| 5 | **Code fertig:** `scan::start_with(.., hide_system)` überspringt Ordner namens `@eaDir`, `#snapshot`, `@sharesnap` (Dateien gleichen Namens nicht). `POST /api/scan` nimmt `system: true`, Startseite hat dazu ein Häkchen. `#recycle` wird immer gezählt. Die ausgeblendeten Ordner fehlen in der Summe (sie weicht dann von `du` ab). Offen: Größen auf der NAS gegen DSM prüfen | 80 Tests grün (Fixture mit erfundenen Namen) |
| 6 | **Code fertig:** `web/i18n.js` (Deutsch/Englisch, Umschalter „DE/EN“ auf Startseite und Werkzeugleiste, Vorgabe nach Browser-Sprache, Speicherung in `localStorage`), alle festen UI-Texte, Mehrzahl, Zahlen- und Zeitformat je Sprache. Unraid-Texte und „Show in File Manager“ entfernt, 401-Meldung neutral. Gruppen, Laufwerksdetails und die festen Dateiarten übersetzt die UI. **Offen:** Fehlertexte des Servers bleiben englisch (der geplante `code` fehlt noch, die Lösch-Fehler entstehen in Phase 7 neu); Dateiarten mit Eigennamen (z. B. „Matroska Video“) bleiben englisch; Aussehen im Browser ungeprüft | `node --check`, Wörterbuch-Test unter Node (beide Sprachen gleiche Schlüssel), 80 Tests grün |
| 4 | **Hardlinks: Code fertig** (Reihenfolge 5, 6, 4, 7): deterministische Zuordnung, beide Ansichten, Link-Anzeige, „gibt frei“, Dateiformat v3. Tests: Reihenfolge, echte Größen, „gibt frei“, Speichern, API; Summe gleich `du` auf zwei echten Ordnern. **Offen:** Test auf dem echten Laufwerk, RAM bei Millionen Dateien | `cargo test` (84), `du`-Vergleich |
| 7b+ | **Anmeldung mit Dialog und DSM-Konten (`IX_AUTH=dsm`, Vorgabe) im Code fertig** (`PLAN-LOGIN.md` L1 bis L5): `src/dsm.rs` (HTTPS mit Fingerabdruck-Prüfung, Gruppen-Probe), `src/auth.rs` (Sitzungen), Dialog in `web/`, Löschen mit Passwort-Prüfung bei DSM und Benutzer im Audit-Log. **Offen (L6):** Test auf der NAS (Gruppen-Weg, echtes Zertifikat, 2FA-Konto, DSM-Firewall aus dem Container) und Prüfung im Browser | 129 Tests, darunter ein TLS-Fake-DSM mit selbst signiertem Zertifikat |
| 7 | Löschen mit Aktivierungsdialog, Pfad-Bestätigung, Audit-Log, optional `#recycle`. Dazu `IX_AUTH=off` (Anmeldung abschaltbar nur ohne `IX_DELETE_ROOTS`, sonst Startfehler). **Teil a fertig:** `IX_AUTH`-Schalter und Startregel (`Auth::setup`, `Access.auth_off`, Compose, `.env.example`); `IX_DELETE_ROOTS` wird bisher nur geprüft, noch nicht ausgewertet. **Teil b Backend fertig:** `IX_DELETE_ROOTS` ausgewertet, Guard für Synology (Roots, Volumes, Mount-Punkte, `@`-Ordner, `#snapshot`), `ST_RDONLY`-Prüfung, `POST /api/delete-enable`/`delete-disable` (Passwort, Haken, Laufwerksname, 30 Minuten), Pfad-Bestätigung, Passwort bei Shares, `#recycle`, `/data/audit.log`, Neuzuordnung des zählenden Hardlinks in `mark_removed`; (inzwischen 96 Tests). **Teil c Oberfläche im Code fertig:** Aktivierungsdialog, Banner mit Restzeit, Löschdialog mit Pfad-Eingabe, Passwort und Papierkorb-Haken, zweisprachig (`node --check`, Schlüsselvergleich en/de, 94 Tests, Auslieferung per `curl` geprüft). **Offen:** Test auf der NAS, Prüfung im Browser, eigene Compose-Datei mit `DAC_OVERRIDE`/`FOWNER` | Tests mit Recorder (auch: Start mit `IX_AUTH=off` und `IX_DELETE_ROOTS` schlägt fehl), manueller Test mit Testordner |

Phase 4 steht vor dem Löschen, weil „gibt frei“ Voraussetzung für einen sinnvollen Lösch-Dialog auf dem Backup-Laufwerk ist.

## Risiken und Prüfpunkte auf dem NAS

1. ~~`rslave`~~ **geklärt:** DSM lehnt es ab, und weder `/volume1` noch die externen Laufwerke sind `shared`/`slave`. Es gelten explizite Mounts, neue Laufwerke brauchen einen Neustart des Projekts (siehe „Gemessene Mount-Struktur“).
2. Verhalten der Btrfs-Subvolumes im Container (Mount-Punkt-Zuordnung in `mountinfo`) und der `all_shares`-Doppelmounts.
3. **RAM und Scandauer** bei Millionen Dateien und Hardlinks. Der Index liegt im Speicher, die DS1522+ hat standardmäßig 8 GB. Die Messung kommt in Phase 4.
4. Der Build von `build: context: <git-URL>` im Container Manager.
5. ~~HFS+ auf dem Backup-Laufwerk~~ **erledigt durch die Entscheidung, auf ext4 umzustellen.** Nur noch relevant, solange `satashare1-1` als HFS+ lesend an der NAS hängt (Messung: Summe stimmt mit `du` überein).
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

## Stand und nächste Schritte

**Gepusht:** Phasen 0, 1, 2, Phase 3 Teil 1 (Commit `a2f0e0f`). Phase 3 Teil 2 (Commit `b8a24f3`). **Lokal fertig, noch nicht auf GitHub:** Phase 5 (Systemordner ausblenden), Phase 6 (i18n) und Phase 4 (Hardlinks); 84 Tests grün, `node --check` ok, Summe auf zwei echten Ordnern gleich `du`. Dazu Phase 7 Teil a (`IX_AUTH=off`) und Teil b (Löschen, Backend; 94 Tests). Dazu Phase 7 Teil c (Lösch-Dialoge in `web/`). Als Nächstes: Test auf der NAS und Prüfung der Dialoge im Browser.

**Zustand der NAS (Stand der letzten Meldung):** Der NAS-Neustart läuft, der festhängende Container `festive_hamilton` verschwindet damit. Das Projekt `inventoryx` ist angelegt. Auf der NAS liegt das Repo unter `/volume1/docker/inventoryx` (dort wurde `docker-compose.yml` per `sed` geändert, vor `git pull` also `git checkout docker-compose.yml`). Die Hyper-Backup-Zeitpläne sind zu deaktivieren, bis die Platten neu formatiert sind.

**Ablauf auf der NAS nach dem Neustart:**
1. `cd /volume1/docker/inventoryx && git checkout docker-compose.yml && git pull`
2. `.env` aus `.env.example` anlegen (Passwort ohne `$` und `#`).
3. Projekt neu bauen und starten (`sudo docker compose up -d --build`). Der Build prüft `cargo test` und `ldd`. Beim ersten Mal ist die Compose-Datei neu zu erstellen (neuer Mount `/config`), danach genügt für `.env`-Änderungen ein Neustart; `.env` muss im Projektordner liegen (der `rsync`-Befehl der README kopiert sie nicht).
4. `http://<NAS>:5858` öffnen, anmelden. Prüfen: Liste der Volumes/Laufwerke, Scan eines Shares, Scan des Backup-Laufwerks (`satashare1-1`), Verhalten bei einem getrennten Laufwerk.
5. `satashare2-1` ist wieder im Compose eingehängt (hängt laut Nutzer nicht mehr). Hängt der Mount erneut, den Eintrag auskommentieren.

**Offene Punkte (nicht als erledigt melden):**
- Start und Gesundheit des Containers auf der NAS, Verhalten hinter dem DSM-Reverse-Proxy (welchen `Host` er weiterreicht; sonst `IX_ALLOWED_HOSTS` anpassen).
- Aussehen der grauen Karten im Browser, nur Syntax geprüft.
- Zeitlimit-Behandlung bei einem echten Hänger, kein Test dafür.
- SIGTERM-Handler (Scan als PID 1 ignoriert SIGTERM, `init: true` fängt es ab).
- Hinweis „Backup seit N Tagen nicht gesichert“ (Änderungszeit des `.hbk`-Ordners).
- GitHub: Issues aktivieren (Punkt 5 oben).
