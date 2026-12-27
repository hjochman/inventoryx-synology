# Plan: Hyper-Backup-Archive (`.hbk`) lesen und Dateien wiederherstellen

Stand: Plan, **nichts umgesetzt**. Die Umsetzung folgt später, Phase für Phase und jeweils nach Freigabe. Die Einbindung in die Oberfläche wird **vor Phase 3 gemeinsam abgestimmt** (siehe Abschnitt „Abstimmung der Oberfläche“); bis dahin entsteht kein UI-Code.

## 1. Ziele

| Stufe | Inhalt | Status |
|---|---|---|
| A | Versionsliste und Zustand eines Hyper-Backup-Ziels (`Complete`/`Failure`, Zeitpunkt, `diff_size`) | Ziel |
| B | **Inhaltsansicht**: Dateibaum einer Sicherungsversion als Index (Treemap, Statistik, Suche wie bei einem normalen Scan) | Ziel |
| C | **Wiederherstellen**: einzelne Dateien und Ordner aus dem Archiv lesen, prüfen und ausgeben | **festes Zusatzziel**, wird beim Design von Anfang an berücksichtigt |
| D | Verschlüsselte Archive (Passwort, Dateinamen und Inhalte entschlüsseln) | optional, nur wenn gewünscht |

Nicht-Ziele: Das Archiv wird nie verändert, nie „repariert“, nie mit Hyper Backup selbst gestartet. Kein Zurückspielen in die Quellordner ohne ausdrücklichen, getrennt freigegebenen Zielordner. Keine Unterstützung für das Schreiben von `.hbk`.

Warum Stufe C jetzt mit bedacht wird: Es braucht dieselben Daten wie die Inhaltsansicht (`mode`, `size`, `mtime`, `off_virtual_file`, Version, Share, Pfad), und ein nachträglicher Umbau des Lesers wäre teurer als ein sauberer Zuschnitt von Anfang an.

## 2. Ausgangslage und Quellen

- **hbkit** ([YordiLorenzo/hbkit](https://github.com/YordiLorenzo/hbkit), MIT, Python): Formatbeschreibung [`FORMAT.md`](https://github.com/YordiLorenzo/hbkit/blob/main/FORMAT.md). Jede Aussage trägt eine Güte-Marke (verifiziert, aus Disassemblierung, vermutet, unbekannt). Das ist unsere **Hauptquelle** für Aufbau und Wiederherstellung. Der Code ist Python und wird nicht übernommen, wir schreiben neu in Rust.
- **teamy-hyper-backup-explorer** ([TeamDman](https://github.com/TeamDman/teamy-hyper-backup-explorer), MPL-2.0, Rust): als Bibliothek **nicht** brauchbar (zieht `eframe`, `tokio`, `facet`, `eyre`, `rusqlite`, `sqlite-vfs` und mehr, Edition 2024, auf Windows ausgerichtet). Brauchbar sind nur Ideen: SQLite schreibgeschützt und `immutable=1` öffnen, bei nicht leerer `-wal`-Datei verweigern, Datei unter 64 MB in den Speicher laden; Filter `status = 'N'` und größte `version_id`. Es wird **kein Code kopiert** (sonst blieben die MPL-Hinweise an den Dateien).
- **Die beiden Quellen beschreiben unterschiedliche Layouts.** hbkit: eine Datei `Config/@Share/<share>/<version>.db` je Version, Versionsliste in `Config/version_info.db` (Hyper Backup 4.1/4.2, DSM 7). teamy: eine Datenbank je Share mit den Spalten `version_id` und `status`, dazu `Guard/local_file.db`, `Config/candidate_chunk.db` und `@cand_file/` (Gerät mit älterem Hyper Backup). Das Format hängt also von der Hyper-Backup-Version ab. **Der Leser muss das Layout erkennen und bei Unbekanntem sauber ablehnen**, nie raten.
- Die Spezifikation stützt sich auf wenige Archive. Alles mit Marke „aus Disassemblierung“ (alte 16/12-Byte-Layouts, zlib, `file_pool`) gilt bei uns als **ungeprüft**, bis ein echtes Archiv es bestätigt.

## 3. Phase 0: Klärung am echten Archiv (vor jeder Zeile Code)

Ziel: wissen, welches Layout unsere Archive haben, und ob sie verschlüsselt sind. Der Nutzer führt aus, nichts davon verändert etwas. Die Ausgaben **nicht ins Repository** (gehören nach `testdata/private/`, ist ignoriert; Fixtures im Repo verwenden erfundene Namen).

Lesend, auf der NAS (`<ziel>` = der Ordner `<name>.hbk` auf dem Laufwerk; Dateien tragen oft ein Suffix `.1`, `.2`, das jeweils höchste ist gültig):

```sh
ls -la "<ziel>" "<ziel>/Config" "<ziel>/Config/@Share"
# nur diese beiden Zeilen aus der Task-Datei, nichts sonst (sie enthält Schlüsselmaterial):
grep -E '^(enable_data_encrypt|data_compress_type)=' "<ziel>/_Syno_TaskConfig"
# SQLite nur lesend und ohne Schreibzugriff auf das Archiv:
sqlite3 -readonly "file:<ziel>/Config/version_info.db?immutable=1" ".schema" "select id,timestamp,status,diff_size from version_info;"
# Schema und Zeilenzahl eines Share-Baums (Dateiname und Suffix aus dem ls oben):
sqlite3 -readonly "file:<ziel>/Config/@Share/<share>/<id>.db.<n>?immutable=1" ".schema version_list" "select count(*) from version_list;"
```

Fehlt `sqlite3` auf der NAS, die beiden `.db`-Dateien auf den Mac kopieren und dort öffnen.

Ergebnis hält der Nutzer oder ich in einer kurzen Notiz fest (ohne Namen): Layout (hbkit oder teamy), verschlüsselt ja/nein, Kompression, Anzahl Versionen und Stände (`Complete`/`Failure`), Größenordnung der Zeilen. **Entscheidet über Umfang und Reihenfolge der weiteren Phasen.** Aufwand: etwa 0,5 Tage zusammen.

## 3a. Phase 0b: Testdaten früh beschaffen und die Format-Annahmen bestätigen

Die Formatbeschreibung stammt aus wenigen Archiven und enthält Aussagen aus Disassemblierung, die nie an echten Bytes geprüft wurden. Deshalb brauchen wir **früh** Testdaten, mit denen wir jede Annahme belegen oder widerlegen, bevor Code darauf aufbaut. Das erste, was später im Code getestet wird, sind diese Archive.

### Zwei Arten von Testdaten

| Art | Inhalt | Ablage | Ins Repository? |
|---|---|---|---|
| **Eigene Testarchive** | kleine Hyper-Backup-Aufgaben mit **erfundenem** Quellordner, auf der NAS erzeugt | `testdata/hbk/<variante>/` | nur nach Prüfung und mit Zustimmung (siehe unten) |
| **Echte Archive** des Nutzers (Backup-Laufwerk) | die vorhandenen Sicherungen, **nur lesend** benutzt, höchstens kleine Metadaten-Kopien | `testdata/private/` (ignoriert) | **nie** |

### Eigene Testarchive (Vorschlag)

- **Quellordner mit erfundenem Inhalt**, so gewählt, dass jede Besonderheit des Formats vorkommt: leere Datei, winzige Datei (unter einem Chunk), Datei über mehrere Chunks (z. B. 20 MB Zufall), Datei aus lauter Nullen (Sparse-Prüfung), zweimal derselbe Inhalt (Deduplizierung, auch über Dateien hinweg), Umlaute, lange und seltsame Namen, Symlink, ein Ordner `@eaDir`, tiefe Verschachtelung, viele kleine Dateien.
- **Wahrheitsliste vor der Sicherung:** für den Quellordner wird vorab eine Liste (Pfad, Größe, `mtime`, MD5) erzeugt und aufgehoben (`expected`). Gegen sie prüfen später alle Tests. So ist das Ergebnis unabhängig von hbkit und von unserem Code belegt.
- **Varianten** (je ein eigenes kleines Archiv, Ziel ein lokaler Ordner auf der NAS, nicht das Backup-Laufwerk):
  1. unverschlüsselt, Komprimierung an (LZ4)
  2. unverschlüsselt, Komprimierung aus (`data_compress_type` 0)
  3. verschlüsselt mit einem **Testpasswort** (nur für diese Archive, nie ein echtes)
  4. mehrere Versionen: Datei ändern, hinzufügen, löschen, dazwischen je eine Sicherung; dazu eine Version, die **fehlschlägt** (z. B. Lauf abbrechen) und eine „teilweise abgeschlossene“ (Quellordner umbenennen)
  5. mehrere Shares in einer Aufgabe
- **Ältere Layouts** (16-Byte-`chunk_index`, 12-Byte-Bucket-Index, teamy-Schema mit `version_id`/`status`) lassen sich auf unserer NAS nicht erzeugen. Dafür reichen Metadaten-Kopien (`.db`-Dateien und Shard-Kopfzeilen) von Dritten, falls jemand sie liefert (hbkit hat dazu offene Fälle); sonst bleibt es **ungeprüft und wird abgelehnt**.

### Was in `testdata/hbk/` ins Repository darf

- Nur Archive aus erfundenen Quellen, kleine Größe (Richtwert wenige MB je Archiv, sonst nur die Anleitung zum Erzeugen).
- **Vorher prüfen und bereinigen:** `_Syno_TaskConfig` und `Config/*` können NAS-Namen, Pfade, Benutzer und Schlüsselmaterial enthalten (bei verschlüsselten Archiven auch den `unikey`). Ein Archiv kommt erst ins Repository, wenn das gesichtet ist und der Nutzer zugestimmt hat. Echte Archive und Ausgaben davon bleiben ausschließlich in `testdata/private/`.
- Zu jedem Archiv gehören die Wahrheitsliste (`expected`), eine kurze Beschreibung der Variante und die Hyper-Backup-Version, mit der es erzeugt wurde.

### Gegenprobe und Wegwerf-Spike

- **hbkit als Gegenprobe:** dieselben Archive mit hbkit lesen und mit der Wahrheitsliste vergleichen. Stimmen beide überein, ist die Beschreibung für diese Variante belegt; weichen sie ab, wissen wir früh, wo das Format anders ist.
- **Wegwerf-Spike** (außerhalb des Repositorys, kein Produktivcode): ein kleines Skript, das die Lesekette einmal komplett durchgeht (SQLite → `virtual_file` → `file_chunk` → `chunk_index` → Bucket → LZ4 → MD5/CRC32) und eine Datei byteweise gegen den Quell-MD5 prüft. Es beantwortet die offenen Fragen billig, bevor die Architektur festgelegt wird.
- Auch am **echten** Archiv (nur lesend): eine Datei auswählen, wiederherstellen und gegen die noch vorhandene Quelldatei auf der NAS vergleichen.

### Tabelle der Format-Annahmen (wird in 0b ausgefüllt)

Jede Zeile bekommt ein Ergebnis: bestätigt, abweichend (mit Beobachtung) oder nicht prüfbar. Das Ergebnis wandert in diesen Plan und, soweit allgemeingültig, als Hinweis in die Kommentare des Codes.

| Annahme | Quelle | Prüfen an | Ergebnis |
|---|---|---|---|
| Alle Zahlen Big-Endian, Shard-Kopf 64 Byte, Satzgröße in Wort 4 | hbkit §3 | Variante 1 | offen |
| Generationssuffixe `.n`, höchstes gilt; `._*` und `_dup` ignorieren | hbkit §1, §5.1 | Variante 4 | offen |
| `version_list` je Version in `<id>.db`, `version_info`-Spalten | hbkit §5 | Variante 4 | offen |
| Schema mit `version_id`/`status = 'N'` (teamy) statt je Version eine Datei | teamy | echtes Archiv, falls älter | offen |
| `chunk_index` 29 Byte (v3), indirekter Eintrag, Schleifenschutz | hbkit §4.3 | Variante 1, Dedup-Dateien | offen |
| Bucket-Adresse `dir = id >> 11`, `file = id & 0x7FF` | hbkit §4.4 | Datei über viele Buckets | offen |
| Bucket-Index 32 Byte (MD5, CRC32 über Bytes 0–27) | hbkit §4.5 | Variante 1 | offen |
| LZ4-Block (kein Frame), Komprimierung aus (`data_compress_type` 0), zlib | hbkit §4.6 | Variante 1, 2 | offen |
| `off_virtual_file = -1` (Whole-File-Dedup) kommt vor und ist nicht lesbar | hbkit §4.1 | Variante 1 (identische Dateien), echtes Archiv | offen |
| 12-Byte-Kopf vor der Chunk-Liste und letzte 4 Byte des `chunk_index`: Inhalt | hbkit §8 | Spike | offen (nur beobachten) |
| Stoppregel: Summe der entpackten Chunklängen = `size` | hbkit §4.2 | Variante 1 | offen |
| Versionsstatus `Complete`/`Failure`, „teilweise abgeschlossen“ = `Complete` mit `missing_src` | hbkit §5.1 | Variante 4 | offen |
| Verschlüsselung: Schlüsselableitung, Chunk- und Namens-Entschlüsselung | hbkit §7 | Variante 3 | offen (nur Stufe D) |
| Ältere Layouts (16/12 Byte) | hbkit §4.3, §4.5 | nur wenn jemand Daten liefert | offen, sonst ablehnen |

Die Ergebnisse legen fest, was Phase 1 bis 4 ablehnen müssen und was sie lesen dürfen.

## 4. Architektur

Neues Modul `src/hbk/`, getrennt vom Scanner. Es liefert einen `Index` (siehe `src/index.rs`), alles danach (Treemap, Statistik, Suche, gespeicherte Scans) bleibt unverändert.

| Datei | Aufgabe | Phase |
|---|---|---|
| `hbk/files.rs` | **ein** Zugriffspunkt auf Dateien im Archiv: Auflösen der Generationssuffixe (`name`, `name.1`, `name.2`, höchste gewinnt), `._`-Dateien und `_dup` ausfiltern, nur lesend. Hinter einem kleinen Trait, damit Tests mit Fixtures arbeiten | 1 |
| `hbk/archive.rs` | erkennen (`_Syno_TaskConfig`, `Config/version_info.db`), Einstellungen lesen (`enable_data_encrypt`, `data_compress_type`), Layout bestimmen oder mit Code ablehnen | 1 |
| `hbk/db.rs` | SQLite schreibgeschützt öffnen (`immutable=1`, bei nicht leerer `-wal` verweigern, kleine Dateien in den Speicher laden); die einzige Stelle mit `rusqlite` | 1 |
| `hbk/versions.rs` | Versionsliste, Standardversion = neueste `Complete`; `Failure` nie als Vorgabe | 1 |
| `hbk/tree.rs` | Dateibaum einer Version und eines Shares als `Index` aufbauen | 2 |
| `hbk/chunks.rs` | Kette `virtual_file` → `file_chunk` → `chunk_index` → Bucket-Index → Bucket, mit Prüfung | 4 |
| `hbk/restore.rs` | Dateien als Lese-Strom, Prüfmodus, Kopie in einen Zielordner | 4 und 5 |
| `hbk/crypt.rs` | nur Stufe D: Schlüsselableitung, Namen und Chunks entschlüsseln | 6 |

### Entwurfsentscheidungen (damit Stufe C nicht verbaut wird)

1. **Der Baum behält, was die Wiederherstellung braucht.** Beim Lesen von `version_list` werden `mode`, `size`, `mtime_sec` und `off_virtual_file` gelesen, nicht nur Name und Größe. `off_virtual_file = -1` (Whole-File-Dedup, im Format nicht dekodiert) wird markiert und später als „nicht wiederherstellbar“ gemeldet, nie als Fehler verschluckt.
2. **Wiederherstellen löst über den Pfad auf, nicht über gespeicherte Verweise.** Ein `Index` bekommt dafür nur die Quelle mit (`Archivpfad`, `Share`, `Version`); beim Wiederherstellen wird der Pfad in der Datenbank der Version Schritt für Schritt über `pname_id_v2` → `name_id_v2` aufgelöst. Dadurch bleibt `Node` bei 64 Byte, das Dateiformat der gespeicherten Scans (`.ixindex`) unverändert, und ein gespeicherter Scan bleibt gültig, solange das Archiv unverändert ist. (Ändert sich die Version oder fehlt sie, meldet die Wiederherstellung das klar.)
3. **Eine Lesefunktion für beides.** Der Kern ist ein `Read`-Strom über die Chunks einer Datei (je Chunk lesen, entpacken, MD5 und CRC32 prüfen, weiterreichen). Download im Browser, Kopie in einen Zielordner und der reine Prüfmodus sind dünne Schichten darüber. Prüfung ist **immer an**: lieber laut scheitern als falsche Daten liefern (das Format erlaubt es: jeder Chunk hat MD5, jeder Bucket-Eintrag CRC32).
4. **Naht für Verschlüsselung.** Namen und Chunks laufen durch je einen kleinen Entschlüsselungsschritt (bei unverschlüsselt: durchreichen). Verschlüsselte Archive werden bis Stufe D mit Code `hbk_encrypted` abgelehnt, nicht halb gelesen. Das Passwort wird nie gespeichert und nie protokolliert (nur Speicher, je Sitzung).
5. **Nur lesend, serverseitig.** Der Index einer Inhaltsansicht ist schreibgeschützt: `guard.rs` und `/api/delete` lehnen ihn serverseitig ab. Der Container läuft ohnehin mit `read_only`, die Mounts der Laufwerke ohne Schreibrecht.
6. **Größen.** Gezeigt wird die **logische** Größe der Version (vor Deduplizierung und Kompression). Der echte Platz auf der Platte bleibt Sache des normalen Scans des `.hbk`-Ordners. Die Oberfläche muss das unterscheiden (siehe Abstimmung). `diff_size` aus `version_info` ist eine zusätzliche Kennzahl je Version.
7. **Schlechte Eingaben dürfen nicht abstürzen oder hängen.** Rekursion in `chunk_index` begrenzen (Schleifenschutz), Größenangaben prüfen, Speicherbedarf des Baums begrenzen (ca. 64 Byte je Datei plus kurzzeitig eine Zuordnung `name_id` → Knoten).
8. **`@eaDir`, `@SynoEAStream`, `@SynoResource`** werden wie bisher über „Systemordner ausblenden“ behandelt (im Referenzarchiv knapp die Hälfte der Zeilen, aber nur ein Prozent der Bytes).
9. **Schema-Erkennung.** `hbk/archive.rs` entscheidet am Vorhandensein der Dateien und Spalten, nicht an der Hyper-Backup-Version. Unbekannt → Code `hbk_unknown_layout` mit der Liste dessen, was gefunden wurde (ohne Pfade der NAS im Fehlertext).

### Neue Fehlercodes (Vorschlag, wie `bad_login` usw.)

`hbk_not_archive`, `hbk_unknown_layout`, `hbk_encrypted`, `hbk_no_complete_version`, `hbk_busy` (Sicherung läuft gerade, Datenbank nicht lesbar), `hbk_corrupt` (Prüfsumme falsch), `hbk_not_restorable` (z. B. `off_virtual_file = -1`).

## 5. Phasen, Aufwand, Abnahme

Der Aufwand gilt für unverschlüsselte Archive im Layout nach hbkit. Zahlen sind Schätzungen in Personentagen.

| Phase | Inhalt | Aufwand | Abnahme |
|---|---|---|---|
| 0 | Klärung am echten Archiv (Abschnitt 3) | 0,5 | Notiz zu Layout, Verschlüsselung, Versionen |
| 0b | **Testdaten beschaffen und Format-Annahmen prüfen** (Abschnitt 3a): eigene kleine Testarchive auf der NAS, Wahrheitsliste je Archiv, Gegenprobe mit hbkit, Wegwerf-Spike über die ganze Lesekette | 1–2 (großteils Warten auf Sicherungsläufe) | Tabelle der Format-Annahmen mit Ergebnis je Zeile; Testarchive liegen bereit (`testdata/hbk/` und `testdata/private/`) |
| 1 | Grundlagen: `rusqlite` einbinden, `files`, `archive`, `db`, `versions`; Route für Versionsliste; optional Hinweis „seit N Tagen nicht gesichert“ auf Basis des letzten `Complete` | 2 | Tests mit Fixtures (erfundene Namen), Ablehnung bei Unbekanntem, `cargo test` grün |
| 2 | Dateibaum → `Index`; Auswahl Share und Version; Markierung schreibgeschützt | 2–3 | Test: kleiner Fixture-Baum ergibt erwarteten `Index`; Test: Löschen wird serverseitig abgelehnt; Probe mit echtem Archiv (RAM, Dauer) |
| 3 | **Oberfläche** (erst nach Abstimmung, Abschnitt 6): Aufruf, Versionswahl, Anzeige, Texte DE/EN | 1,5–2 | `node --check web/app.js`, Abnahme im Browser durch den Nutzer |
| 4 | Wiederherstellungskern: Kette bis zum Chunk, LZ4, MD5, CRC32, Lese-Strom, **Prüfmodus** („Datei oder Version prüfen, ohne etwas auszugeben“) | 3–5 | Test mit eigens gebauten Fixture-Buckets (nur Literal-LZ4, kein Packer nötig), Fehlerfälle (falsche Prüfsumme, Schleife, abgeschnittene Datei), Probe an einer echten großen Datei gegen eine Kopie |
| 5 | Ausgabe: (a) Download im Browser, dafür **Streaming** im HTTP-Server (`Response` hat heute nur `body: Vec<u8>`, Dateien von mehreren GB brauchen einen Strom); (b) Kopie in einen Zielordner; Regeln und Dialoge | 3–4 | Test mit Aufzeichner statt echter Schreibaktion, wie beim Löschen; Probe auf der NAS mit einem Testordner |
| 6 | Verschlüsselung (nur auf Wunsch): Argon2i, X25519-Sealed-Box, AES-256-CBC, MD5, SHA-256; Passwortdialog; Namen und Inhalte | 4–6 | Test mit eigener kleiner verschlüsselter Fixture, falsches Passwort wird sofort erkannt (öffentlicher Schlüssel stimmt nicht) |

Summen: Stufen A und B (Phase 0–3 mit 0b) etwa **7–10 Tage**; Stufe C (Phase 4–5) etwa **6–9 Tage** zusätzlich; Stufe D etwa **4–6 Tage** zusätzlich. Phase 2 und 4 hängen am Layout aus Phase 0. Phase 0b spart später Zeit: Die Tests in Phase 1, 2 und 4 laufen gegen dieselben Testarchive.

### Regeln für das Wiederherstellen (Phase 5)

- **Eigene Freigabe, getrennt vom Löschen.** Neue Einstellung `IX_RESTORE_ROOTS` (kommagetrennte absolute Container-Pfade als Ziele), standardmäßig leer = Kopie in einen Ordner aus. Braucht Login. Der Zielmount muss ohne `:ro` eingehängt sein. Der **Download im Browser** schreibt nichts auf die NAS und braucht diese Einstellung nicht.
- Das Ziel darf **nie** innerhalb eines `.hbk`-Ordners oder auf dem Laufwerk des Archivs liegen, nie ein vorhandenes Verzeichnis überschreiben und standardmäßig nie eine vorhandene Datei überschreiben (Konflikt melden). Pfade werden serverseitig geprüft (kein `..`, keine Symlink-Sprünge), wie in `guard.rs`.
- Erneute Passwortabfrage und ein Protokolleintrag je Vorgang (Benutzer, Quelle, Ziel, Ergebnis, Anzahl Dateien/Bytes), wie beim Löschen. Nie Passwörter ins Log.
- `mtime` und Rechte werden gesetzt, wenn sie sicher bekannt sind; Eigentümer (`uid`/`gid`) nicht, solange der Container ohne passende Rechte läuft.
- Ordner: Dateien einzeln, bei Fehler einer Datei weitermachen und am Ende die Fehlerliste melden.
- Tests schreiben nie an einen echten Ort: nur in temporäre Ordner, der Zielschreiber wird wie beim Löschen durch einen Aufzeichner ersetzt.

## 6. Abstimmung der Oberfläche (vor Phase 3 gemeinsam)

**Es wird keine Oberfläche gebaut, bevor wir das zusammen durchgesprochen haben.** Phase 1 und 2 liefern nur Routen und Tests. Fragen für die gemeinsame Sitzung:

1. **Einstieg:** Wo wird die Inhaltsansicht gestartet? Eigener Eintrag in der Zielliste („Hyper-Backup-Inhalt“), ein Knopf an einem erkannten `.hbk`-Ordner in der Treemap, oder ein eigener Reiter?
2. **Versionswahl:** Auswahl der Version (Datum, Status, Größe)? Standard = neueste vollständige; zeigen wir `Failure`-Versionen (grau, mit Warnhinweis) oder blenden wir sie aus?
3. **Share-Wahl:** Mehrere Shares je Version: ein Index je Share oder alle als gemeinsame Wurzel?
4. **Größen:** Wie kennzeichnen wir „logische Größe in der Sicherung“ gegenüber „Platz auf der Platte“? Beschriftung, Farbe oder Symbol? Zeigen wir beides nebeneinander?
5. **Gespeicherte Scans:** Wird eine Inhaltsansicht wie ein Scan gespeichert, angeheftet, rotiert (`IX_KEEP_SCANS`)? Dafür müsste der Kopf der `.ixindex`-Datei eine Art „Hyper-Backup“ kennen (Byte 9/10 sind belegt).
6. **Schreibschutz sichtbar machen:** Wie erscheint, dass hier nicht gelöscht werden kann (Knöpfe grau, Hinweis)?
7. **Wiederherstellen (Phase 5):** Wo (Rechtsklick auf Datei/Ordner, Knopf in der Detailansicht)? Download oder Kopie in Zielordner als erste Variante? Dialog nach dem Muster der Lösch-Dialoge (Passwort, Haken, Pfad eintippen)? Fortschritt und Abbruch bei großen Dateien? Anzeige des Prüfergebnisses („alle Prüfsummen stimmen“)?
8. **Verschlüsselte Archive (Stufe D):** Hinweis in der Oberfläche, Passwortdialog, erst wenn gebaut.
9. **Texte:** Neue Meldungen und Fehlercodes in Deutsch und Englisch (`web/`-Übersetzung); Rückfrage bei Begriffen („Sicherung“, „Version“, „Hyper Backup“).
10. **Hinweis „seit N Tagen nicht gesichert“:** gewünscht, und wenn ja, wo erscheint er (an der Karte des Laufwerks)?

Vorgehen: Ich skizziere vorab Varianten (Text oder einfache HTML-Skizze), wir wählen aus, erst dann beginnt Phase 3.

## 7. Abhängigkeiten (Begründung für agent.md, „Neue Crates nur mit Begründung“)

| Crate / Eigenbau | Zweck | Phase | Anmerkung |
|---|---|---|---|
| `rusqlite` mit `bundled` | SQLite lesen | 1 | statt eigenem B-Baum-Leser: beide Referenzprojekte nutzen echtes SQLite, die Fallen (WAL, Schemaabweichungen) sind dort gelöst. Baut C-Code; im UBI-9-Builder ist ein C-Compiler vorhanden (`ring` braucht ihn schon). Der musl-Build (`scripts/build.sh`) muss geprüft werden |
| LZ4-Block | Chunks entpacken | 4 | Entscheidung dann: Eigenbau (ca. 60 Zeilen, Sicherheitsprüfungen nötig) oder `lz4_flex` (reines Rust). Der Block ist **kein** LZ4-Frame |
| MD5 | Chunk-Prüfsumme | 4 | `ring` hat kein MD5; kleiner Eigenbau oder `md-5` |
| CRC32 | Bucket-Eintrag prüfen | 4 | Eigenbau (Tabelle, ca. 15 Zeilen) |
| zlib (Inflate) | Archive mit `data_compress_type` 4 oder 0 | 4 | nur wenn Phase 0 es verlangt; sonst klar ablehnen |
| `argon2`, `crypto_box`/`xsalsa20poly1305`, `aes`+`cbc` | Verschlüsselung | 6 | nur Stufe D |

## 8. Sicherheit und Regeln (unverändert aus agent.md)

- Standard bleibt **nur lesend**. Löschen bleibt aus, und eine Inhaltsansicht ist nie löschbar.
- Der Server prüft Regeln selbst, nicht nur die Oberfläche.
- **Nichts Privates ins Repository:** keine Share-Namen, Pfade, Hostnamen, keine Auszüge aus `_Syno_TaskConfig` (enthält Schlüsselmaterial). Fixtures mit erfundenen Namen; echte Archivdaten nur unter `testdata/private/`.
- Das Archiv wird nie geöffnet mit Schreibzugriff, nie werden SQLite-Hilfsdateien daneben angelegt (`immutable=1`).
- Läuft gerade eine Sicherung, kann das Lesen scheitern oder uneinheitlich sein: `hbk_busy` melden, nicht mitten in einer Sicherung raten.
- Hängt ein Laufwerk im Kernel (HFS+, siehe agent.md), darf das Lesen den Server nicht blockieren. Das Zeitlimit bei echtem Hänger ist ohnehin ein offener Punkt der Laufwerke und gilt hier auch.
- **Commit und Push nur nach ausdrücklicher Zustimmung.**

## 9. Definition of Done je Phase

- `cargo test` grün, Ergebnis genannt; bei Änderungen an `web/` zusätzlich `node --check web/app.js`.
- Neue Logik hat Tests nach dem Muster der vorhandenen (`scan::testutil`, Fixtures mit erfundenen Namen).
- Eintrag im `CHANGELOG.md` unter „Unveröffentlicht“.
- `agent.md` aktualisiert: Aufbau-Tabelle, Umgebungsvariablen, Routen, neue Crates mit Begründung, offene Punkte.
- Ehrlich genannt, was nur auf der NAS prüfbar ist (echtes Archiv, RAM, Dauer, Browser).

## 10. Risiken und offene Fragen

- **Layout unseres Archivs ist unbekannt** (hbkit-Layout oder älteres): Phase 0 klärt das und kann den Plan verschieben.
- **Wenig Testmaterial in der Spezifikation:** neuere und ältere Hyper-Backup-Versionen können abweichen; Unbekanntes wird abgelehnt, nicht erraten. Gegenmittel ist Phase 0b: eigene Testarchive und die Prüfung der Format-Annahmen (Abschnitt 3a) **vor** dem Code, nicht erst am Ende.
- **RAM:** Baum mit Millionen Dateien (64 Byte je Knoten plus Aufbaukarte). Passt voraussichtlich, ist nicht gemessen.
- **`off_virtual_file = -1`** und der 12-Byte-Kopf vor der Chunk-Liste sind im Format nicht dekodiert: einzelne Dateien können nicht wiederherstellbar sein. Das wird angezeigt, nicht verschwiegen.
- **Teilweise abgeschlossene Versionen:** laut Quelle als `Complete` aufgezeichnet, aber mit fehlender Quelle (`missing_src`). Anzeige und Hinweis zu klären (Abschnitt 6).
- **Streaming im HTTP-Server** ist ein Eingriff in `src/http.rs` (Antwort heute nur im Speicher, Anfragekörper maximal 1 MB). Klein halten, getrennt testen.
- **Format von Synology nicht dokumentiert:** Eine Änderung durch ein künftiges Hyper-Backup-Update kann den Leser brechen; der Prüfmodus und die strikte Ablehnung begrenzen den Schaden.

## 11. Nächste Schritte

1. Phase 0 am echten Archiv durchführen (Abschnitt 3) und das Ergebnis hier ergänzen.
2. **Testdaten früh beschaffen und die Format-Annahmen prüfen** (Phase 0b, Abschnitt 3a), noch vor dem eigentlichen Code.
3. Danach über Reihenfolge und Umfang entscheiden (nur A und B, oder gleich bis C).
4. Phase 1 starten. Die Oberfläche (Phase 3) wird erst nach der gemeinsamen Abstimmung angefasst.
