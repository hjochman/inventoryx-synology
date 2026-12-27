# InventoryX für Synology

*Disk-usage treemap for Synology NAS, running as a container. Documentation is in German; the web UI will be German and English.*

Zeigt, was auf deiner Synology Platz belegt. Jede Datei ist ein Rechteck, dessen Fläche der belegte Platz ist, und die Farbe zeigt die Dateiart. Große Brocken fallen sofort auf. Die Darstellung folgt [Disk Inventory X](https://www.derlien.com/) von Tjark Derlien: Ordnerbaum, Cushion-Treemap und Dateiarten-Liste, die gegenseitig verknüpft sind.

> **Status: in Entwicklung.** Der Code stammt noch zum großen Teil vom Ausgangsprojekt und läuft bisher nur unter Unraid. Die Synology-Anpassung ist geplant, siehe [`PLAN.md`](PLAN.md). Der Stand der Arbeit steht im [`CHANGELOG.md`](CHANGELOG.md). Alles, was unter „Ziele“ steht, ist **noch nicht fertig**.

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
- **Nur lesend** als Standard. Löschen ist aus und lässt sich nur im UI einschalten, mit Passwort, Bestätigung und Eingabe des vollständigen Pfads.
- **Synology-Ordner** wie `@eaDir` und `#snapshot` sind ausgeblendet, `#recycle` wird mitgezählt.
- **Deutsch und Englisch** in der Oberfläche.
- **Geschützt** durch Anmeldung (Basic Auth), gedacht für den Betrieb hinter dem DSM-Reverse-Proxy mit HTTPS.

Was das Ausgangsprojekt schon kann und hier erhalten bleibt:

- Scan mit mehreren Threads, Fortschritt mit Restzeit, Scan läuft weiter, wenn die Seite geschlossen wird.
- Treemap und Dateiliste nebeneinander, Zoomen, Brotkrumen-Navigation.
- Dateiarten nach Gesamtgröße, die größten Dateien, Suche nach Namen.
- Btrfs-Subvolumes werden betreten, andere Dateisysteme nicht. Die Summen entsprechen `du`.
- Gespeicherter Scan, der einen Neustart überlebt.

## Installation auf der Synology

Noch nicht verfügbar. Geplant ist ein Projekt im Container Manager, das aus diesem Repository baut. Der Ablauf steht in [`PLAN.md`](PLAN.md), Abschnitt „Container und Build“. Die fertige Anleitung kommt, sobald der erste lauffähige Stand vorliegt.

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
- Die `.env` mit `IX_USER` und `IX_PASSWORD` wird **nicht** mitkopiert. Einmalig aus der Vorlage anlegen: `rsync .env.example <benutzer>@<nas>:/volume1/docker/inventoryx/.env`, dann auf der NAS die Werte eintragen.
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
cargo run -- serve   # lokaler Server auf http://127.0.0.1:7878
```

`cargo run -- serve` funktioniert auf jedem Unix-System und scannt dort beliebige Ordner, solange noch kein Synology-Modus vorhanden ist. Hinweise für die Arbeit am Code, auch für KI-Agenten, stehen in [`agent.md`](agent.md).

## Lizenz

GNU General Public License v3 oder neuer, siehe [`LICENSE`](LICENSE). Das Ausgangsprojekt steht unter derselben Lizenz, und die Urheberhinweise im Quelltext bleiben erhalten.
