# InventoryX für Synology

*Disk-usage treemap for Synology NAS, running as a container. Documentation is in German; the web UI is German and English.*

Zeigt, was auf deiner Synology Platz belegt. Jede Datei ist ein Rechteck, dessen Fläche der belegte Platz ist, und die Farbe zeigt die Dateiart. Große Brocken fallen sofort auf. Die Darstellung folgt [Disk Inventory X](https://www.derlien.com/) von Tjark Derlien: Ordnerbaum, Cushion-Treemap und Dateiarten-Liste, die gegenseitig verknüpft sind.

> **Status: in Entwicklung, auf der NAS noch kaum erprobt.** Der Code für Synology ist geschrieben und besteht seine automatischen Tests (auf dem Mac). Auf einer echten NAS ist er erst in Teilen gelaufen. Der Stand steht im [`CHANGELOG.md`](CHANGELOG.md), Entwurf und offene Punkte in [`agent.md`](agent.md).

> ## ⚠️ Löschen ist NICHT GETESTET
>
> Die Funktion zum **Löschen von Dateien und Ordnern** ist neu und wurde **noch nie an echten Daten ausprobiert**. Sie hat nur automatische Tests, die nichts wirklich löschen. Gelöschtes ist **endgültig weg**, es sei denn, du wählst den Papierkorb `#recycle`.
>
> - Das Löschen ist **standardmäßig aus** und ohne Zutun nicht erreichbar: Die Standard-Compose-Datei hängt alle Laufwerke nur lesend (`:ro`) ein, gibt dem Container keine Schreibrechte und lässt `IX_DELETE_ROOTS` leer.
> - **Nicht einschalten**, solange es nicht an einem Testordner geprüft wurde, und nie zuerst an Daten ohne Sicherung.
> - Wer es trotzdem testen will: nur mit einem eigens angelegten Testordner, einer eigenen Compose-Datei und einer Sicherung. Siehe „Löschen (ungetestet)“ unten.
>
> Die Software kommt ohne jede Gewähr, siehe [`LICENSE`](LICENSE).

## Herkunft

Dieses Projekt baut auf [**InventoryX von DanITman**](https://github.com/DanITman/inventoryx) auf, einem Linux-Port von Disk Inventory X für Unraid. Von dort stammen Scanner, Treemap-Layout, Web-Oberfläche und die Absicherungen gegen versehentliches Löschen. Wir passen das Ganze an Synology und einen Container an und entwickeln es eigenständig weiter. Dieses Repository ist bewusst kein Fork mehr, die Git-Historie des Ausgangsprojekts ist aber vollständig erhalten.

Ausgangsprojekt und Dank:

- [DanITman/inventoryx](https://github.com/DanITman/inventoryx), der Port, auf dem wir aufbauen.
- [Disk Inventory X](https://www.derlien.com/) von Tjark Derlien, das Vorbild für die Darstellung. Der Treemap-Algorithmus geht auf Bruls, Huizing und van Wijk sowie van Wijk und van de Wetering zurück.

Änderungen gegenüber dem Ausgangsprojekt sind im Changelog und in der Git-Historie dokumentiert. Die Historie des Ausgangsprojekts ist erhalten.

## Ziele

- **Läuft als Container** auf einer Synology mit DSM 7 (Container Manager). Gebaut wird direkt dort, ohne externe CI.
- **Laufwerke automatisch**: interne Volumes, Shared Folders sowie externe USB- und eSATA-Laufwerke erscheinen als Scan-Ziele. Zuletzt gesehene externe Laufwerke bleiben mit ihrem letzten Scan sichtbar.
- **Hardlinks korrekt**: Backups mit `rsync --link-dest` werden nachvollziehbar dargestellt, mit stabilen Größen, der Link-Anzahl und der Angabe, wie viel Platz das Löschen eines Ordners tatsächlich freigibt.
- **Nur lesend** als Standard. Löschen ist aus (**ungetestet**, siehe Warnung oben) und braucht Konfiguration, Passwort, Bestätigung und die Eingabe des vollständigen Pfads.
- **Synology-Ordner** wie `@eaDir` und `#snapshot` sind ausgeblendet, `#recycle` wird mitgezählt.
- **Deutsch und Englisch** in der Oberfläche.
- **Anmeldung** mit Dialog und Sitzungs-Cookie. Vorgabe ist die Anmeldung mit den **DSM-Konten**: Die Synology prüft Benutzer und Passwort, hinein darf, wer in einer DSM-Gruppe ist (Vorgabe `administrators`). Ohne Anmeldung (`IX_AUTH=off`) geht es nur mit nur lesend eingehängten Laufwerken im eigenen Netz. Mit Löschen ist die Anmeldung Pflicht.

Was das Ausgangsprojekt schon kann und hier erhalten bleibt:

- Scan mit mehreren Threads, Fortschritt mit Restzeit, Scan läuft weiter, wenn die Seite geschlossen wird.
- Treemap und Dateiliste nebeneinander, Zoomen, Brotkrumen-Navigation.
- Dateiarten nach Gesamtgröße, die größten Dateien, Suche nach Namen.
- Btrfs-Subvolumes werden betreten, andere Dateisysteme nicht. Die Summen entsprechen `du`.
- Gespeicherter Scan, der einen Neustart überlebt.

## Installation auf der Synology

Ein Projekt im Container Manager baut das Image direkt auf der NAS aus diesem Repository (Dockerfile auf Basis von Red Hat UBI 9) und führt dabei `cargo test` aus. Schlägt ein Test fehl, schlägt der Build fehl. Die Quellen liegen auf der NAS unter `/volume1/docker/inventoryx`, wie sie dorthin kommen, steht unten.

### Konfiguration (`.env`)

Die Datei `.env` liegt neben `docker-compose.yml` auf der NAS und gehört **nicht** ins Repository. Die Vorlage ist [`.env.example`](.env.example). Mit der Vorlage meldet sich der Server **bei der Synology** an (siehe „Anmeldung“).

| Variable | Bedeutung | Vorgabe |
| --- | --- | --- |
| `IX_AUTH` | `dsm`: Konten der NAS. `local`: ein Benutzer aus `IX_USER`/`IX_PASSWORD`. `off`: keine Anmeldung. `on` gilt als `local`. Leer: `local`, wenn `IX_USER` oder `IX_PASSWORD` gesetzt ist, sonst `dsm`. **`off` geht nur, solange alles nur lesend eingehängt ist**: mit `IX_DELETE_ROOTS` startet der Server dann nicht. | `dsm` |
| `IX_DSM_URL` | Adresse der NAS aus dem Container, nur `https://`. | `https://host.docker.internal:5001` |
| `IX_DSM_GROUP` | DSM-Gruppe, deren Mitglieder hinein dürfen. | `administrators` |
| `IX_DSM_CERT_SHA256` | Fester SHA-256-Fingerabdruck des DSM-Zertifikats (64 Hex-Zeichen). Ohne ihn wird das Zertifikat beim ersten Mal gemerkt. | nicht gesetzt |
| `IX_SESSION_HOURS` | Wie lange eine Anmeldung höchstens gilt (1 bis 720). Nach 2 Stunden ohne Zugriff endet sie früher. | `12` |
| `IX_USER`, `IX_PASSWORD` (oder `IX_PASSWORD_FILE`) | Nur für `IX_AUTH=local`: ein Benutzer mit Passwort. | nicht gesetzt |
| `IX_KEEP_SCANS` | Wie viele gespeicherte Scans pro Laufwerk behalten werden (Standard `30`, `0` = alle). Die ältesten werden einmal am Tag und nach jedem Scan gelöscht, ohne Neustart. Scans, die du mit „Scan behalten“ anheftest, bleiben immer |
| `IX_ALLOWED_HOSTS` | Namen, unter denen die Seite erreichbar ist (ohne Port). Ist die Liste gesetzt, werden andere Host-Header mit „Bad request“ abgewiesen. Im Zweifel leer lassen oder auskommentieren. | leer |
| `IX_DELETE_ROOTS` | **Ungetestet.** Ordner, in denen gelöscht werden darf. Erzwingt die Anmeldung. | leer (kein Löschen) |

Ohne Anmeldung sieht jeder, der den Port erreicht, die Datei- und Ordnernamen deiner Laufwerke. Den Port deshalb nicht ins Internet weiterleiten. HTTPS kommt vom DSM-Reverse-Proxy (Anmeldeportal → Erweitert → Reverse Proxy); ohne HTTPS gehen Benutzername und Passwort im Klartext durchs Netz. Die Anmeldeseite warnt davor, wenn sie über `http://` (außer `localhost`) geöffnet wird.

### Anmeldung

- Die Seite zeigt einen Anmeldedialog. Der Server prüft Benutzer und Passwort bei DSM (`SYNO.API.Auth`, Sitzung `InventoryX`) und fragt, ob das Konto in der Gruppe `IX_DSM_GROUP` ist. Danach gilt ein Sitzungs-Cookie (`HttpOnly`, `SameSite=Strict`, bei HTTPS `Secure`); das DSM-Passwort wird nicht gespeichert. Die Sitzungen liegen nur im Arbeitsspeicher: Ein Neustart des Containers meldet alle ab.
- Konten mit **Bestätigung in zwei Schritten** werden nach dem Code gefragt.
- Nach 5 Fehlversuchen je Benutzer innerhalb einer Minute (und 50 insgesamt) wird die Anmeldung kurz gesperrt.
- **DSM-Firewall:** Der Container erreicht die NAS über `host.docker.internal` (steht in `docker-compose.yml`). Die DSM-Firewall und die automatische Blockierung müssen Anfragen aus dem Docker-Netz auf Port 5001 zulassen, sonst meldet die Seite „Synology nicht erreichbar“.
- **Zertifikat:** DSM hat meist ein selbst signiertes Zertifikat. Der Server merkt sich beim ersten Anmelden den Fingerabdruck (Datei `dsm-cert.sha256` im Datenordner) und akzeptiert danach nur dieses Zertifikat. Hat die NAS ein neues Zertifikat, meldet die Seite „Zertifikat geändert“; dann die Datei löschen oder `IX_DSM_CERT_SHA256` setzen. Beim allerersten Mal wird nicht geprüft, ob wirklich die NAS antwortet (Trust on first use).
- **Ungeprüft auf einer echten NAS:** welcher DSM-Aufruf die Gruppen liefert (drei Wege werden der Reihe nach probiert und im Log genannt) und wie DSM bei Zwei-Faktor-Konten antwortet. Siehe „Offene Punkte“ in [`agent.md`](agent.md).
- Lokal entwickeln: `IX_AUTH=off cargo run -- serve` (eine NAS gibt es dort nicht).

### Änderungen an der `.env`: Neustart genügt

Das Programm liest die `.env` bei **jedem Start selbst** (der Projektordner ist dafür nur lesend unter `/config` eingehängt). Nach einer Änderung also den Container **neu starten**, ein Neu-Erstellen ist nicht nötig. Das Protokoll nennt beim Start die gelesene Datei und die Namen der Einstellungen (nie die Werte). Fehlt die Datei, gelten die Vorgaben (Anmeldung per DSM, kein Löschen). Nur Änderungen an `docker-compose.yml` selbst (Volumes, Ports, Capabilities) brauchen „Neu erstellen“.

### Aktualisieren

1. Neuen Stand auf die NAS bringen (per `git pull` auf der NAS oder per `rsync`, siehe unten).
2. `.env` prüfen. Neue Einträge sind optional, die alten Werte gelten weiter: Steht dort noch `IX_USER`, gilt `local` (ein Benutzer). Ohne `IX_AUTH` und ohne `IX_USER` gilt jetzt `dsm`: dann `extra_hosts` aus der neuen `docker-compose.yml` übernehmen und die DSM-Firewall prüfen (Abschnitt „Anmeldung“). Soll die Anmeldung aus sein, `IX_AUTH=off` setzen. Die neue `docker-compose.yml` hängt den Projektordner als `/config` ein; sie muss dafür neu erstellt werden (einmalig).
3. Im Container Manager das Projekt neu erstellen (Aktion → Erstellen bzw. Neu erstellen), damit das Image neu gebaut wird.
4. **Gespeicherte Scans in `data/`** aus älteren Ständen werden nicht mehr gelesen (neues Dateiformat) und müssen neu gescannt werden. Das ist kein Fehler.
5. Der Index braucht etwa ein Drittel mehr Arbeitsspeicher als früher (64 statt 48 Byte je Datei oder Ordner). Bei sehr vielen Dateien den Speicher beobachten.

### Löschen (ungetestet)

Nur für Mutige und nur an Testdaten. Ablauf, soweit im Code umgesetzt:

1. Eigene Compose-Datei, in der **genau ein** Testordner ohne `:ro` eingehängt ist und der Container zusätzlich die Capabilities `DAC_OVERRIDE` und `FOWNER` hat.
2. `IX_DELETE_ROOTS` auf den Pfad dieses Ordners im Container setzen. Die Anmeldung muss an sein (`IX_AUTH=off` entfernen); gelöscht wird mit dem angemeldeten Konto.
3. In der Oberfläche „Löschen aktivieren“: Passwort des angemeldeten Kontos (bei DSM das DSM-Passwort), Haken, Name des Laufwerks. Die Freigabe gilt 30 Minuten.
4. Beim Löschen den vollständigen Pfad eintippen, bei ganzen Shares zusätzlich das Passwort. Optional nach `#recycle` verschieben.
5. Jede Aktion steht mit dem Benutzer in `/data/audit.log`. Kann das Log nicht geschrieben werden, wird nicht gelöscht.

Fehler und Erfahrungen bitte melden, bevor sich jemand darauf verlässt.

### Aktuellen Stand per `rsync` auf die NAS kopieren

Der Container wird auf der NAS gebaut, die Quellen liegen dort unter `/volume1/docker/inventoryx` (siehe [`docker-compose.yml`](docker-compose.yml)).

Einmalig in DSM einrichten:

1. **SSH einschalten:** Systemsteuerung → Terminal & SNMP → Terminal → „SSH-Dienst aktivieren“ (Port 22). Per SSH dürfen sich nur Mitglieder der Gruppe `administrators` anmelden.
2. **rsync-Dienst einschalten:** Systemsteuerung → Dateidienste → Reiter „rsync“ → „rsync-Dienst aktivieren“. Ohne ihn bricht `rsync` über SSH mit „Permission denied, please try again“ ab, obwohl die Anmeldung klappt. Die Ursache steht nur auf der NAS: `rsync service is no running` (Code 43).
3. Der Benutzer braucht Schreibrechte auf `/volume1/docker/inventoryx`.

Die Anmeldung geht mit dem DSM-Passwort des Benutzers. Ein SSH-Schlüssel ist nicht nötig.

`<benutzer>` und `<nas>` (Name oder IP) durch die eigenen Werte ersetzen. Im Repository-Ordner ausführen:

```sh
rsync -avR --delete --exclude .DS_Store \
  Cargo.toml Cargo.lock Dockerfile docker-compose.yml .dockerignore LICENSE src web \
  <benutzer>@<nas>:/volume1/docker/inventoryx/
```

- Es wird nur übertragen, was der Build braucht (nicht `target/`, `.git/`, `testdata/`). Wiederholte Läufe senden nur Änderungen.
- `-R` behält die Ordnerstruktur, `--delete` entfernt auf der NAS Dateien in `src/` und `web/`, die es lokal nicht mehr gibt. Andere Dateien im Zielordner (`.env`, `data/`) bleiben unberührt, weil sie nicht in der Quellliste stehen.
- Mit `-n` (Trockenlauf) zeigt der Befehl vorher an, was sich ändern würde.
- Beim ersten Mal den Ordner anlegen: `ssh <benutzer>@<nas> 'mkdir -p /volume1/docker/inventoryx/data'`.
- Die `.env` wird **nicht** mitkopiert (Vorlage: [`.env.example`](.env.example), Abschnitt „Konfiguration“). Einmalig aus der Vorlage anlegen: `rsync .env.example <benutzer>@<nas>:/volume1/docker/inventoryx/.env`, dann auf der NAS die Werte eintragen.
- Danach im Container Manager das Projekt neu bauen und starten (Aktion → Erstellen bzw. Neu erstellen). Der Build führt `cargo test` aus und schlägt bei einem Fehler fehl.

## Entwicklung

Voraussetzung ist Rust (`rustup`). Auf macOS:

```sh
brew install rustup
export PATH=/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH
rustup default stable
```

```sh
cargo test           # alle Tests
IX_AUTH=off cargo run -- serve   # lokaler Server auf http://127.0.0.1:7878 (ohne Anmeldung)
```

`cargo run -- serve` funktioniert auf jedem Unix-System und scannt dort beliebige Ordner. Der Synology-Modus (Laufwerksliste) schaltet sich nur mit `IX_HOST_ROOT` ein. Hinweise für die Arbeit am Code, auch für KI-Agenten, stehen in [`agent.md`](agent.md).

## Lizenz

GNU General Public License v3 oder neuer, siehe [`LICENSE`](LICENSE). Das Ausgangsprojekt steht unter derselben Lizenz, und die Urheberhinweise im Quelltext bleiben erhalten.
