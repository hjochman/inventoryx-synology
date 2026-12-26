# Changelog

Alle nennenswerten Änderungen an diesem Projekt stehen hier. Das Format folgt [Keep a Changelog](https://keepachangelog.com/de/1.1.0/), die Versionierung [Semantic Versioning](https://semver.org/lang/de/).

Das Projekt geht aus [DanITman/inventoryx](https://github.com/DanITman/inventoryx) hervor (Stand `4f03bc5`, Release 2026.11.12e). Die Versionsnummern hier zählen unabhängig davon neu. Änderungen am Ausgangsprojekt stehen in dessen Historie.

## [Unveröffentlicht]

### Hinzugefügt
- `PLAN.md`: Plan für die Anpassung an Synology (DS1522+, DSM 7, Container Manager), inklusive Laufwerkserkennung, Hardlink-Behandlung, abgesichertem Löschen und zweisprachiger Oberfläche.
- `agent.md`: Hinweise für KI-Agenten und Mitwirkende (Aufbau, Befehle, Regeln, Besonderheiten zu Hardlinks und HFS+).
- Plan: Abschnitte zu HFS+ auf dem Backup-Laufwerk und zur Repository-Strategie (vom Fork lösen, umbenennen, Herkunft ausweisen).
- `CHANGELOG.md`: dieses Dokument.
- `Dockerfile` (Multi-Stage auf Red Hat UBI 9: Builder `ubi9/ubi` mit `rust-toolset` führt `cargo test` aus und baut das Release-Binary, Endimage `ubi9/ubi-micro` ohne Paketmanager und Shell, mit `/licenses/LICENSE`), `.dockerignore` und `docker-compose.yml` für den Container Manager (Host-Dateisystem lesend unter `/host`, `/data` für Scans, `read_only`, nur `DAC_READ_SEARCH`). Der Server lauscht noch auf `127.0.0.1`, von außen erreichbar wird er erst mit der Anmeldung in Phase 2.

### Behoben
- `Dockerfile`: Das Endimage bekommt Binary, `libgcc_s`, `/data` und Lizenz mit einem einzigen `COPY` aus `/rootfs`. Beim ersten Build auf der Synology scheiterte der Export des Images (`failed to get layer`) nach mehreren aufeinanderfolgenden `COPY --from`-Schritten.

- `docker-compose.yml`: Explizite Mounts statt `/:/host:ro,rslave`. DSM lehnt `rslave` auf dem Root-Dateisystem ab, auch `/volume1` und die externen Laufwerke sind `private`. Eingetragen sind `/volume1`, `/volumeSATA1/satashare1-1` und `/volumeSATA2/satashare2-1`.

### Geändert
- `README.md` komplett neu geschrieben: Herkunft, Ziele, Status und Entwicklungs-Hinweise. Das Ausgangsprojekt ist verlinkt.
- Repository vom Fork gelöst und in `inventoryx-synology` umbenannt. Das Ausgangsprojekt ist als Remote `upstream` eingetragen.
- `Cargo.toml`: Paket heißt jetzt `inventoryx-synology`, die Beschreibung nennt Synology und das Ausgangsprojekt. Das Binary heißt weiter `inventoryx`.

### Entfernt
- Unraid-Plugin-Teile: `plugin/` (PHP-Seiten, Standardkonfiguration), `plugins/`, `inventoryx.plg`, `ca_profile.xml`, `PUBLISHING.md`.
- Skripte `scripts/package.sh`, `scripts/deploy-dev.sh`, `scripts/install-plugin.sh`, `scripts/set-owner.sh`.
- `screenshots/` (Unraid-Aufnahmen des Ausgangsprojekts). Neue Screenshots kommen mit dem Synology-Stand.

### Hinweise
- Der Rust-Code ist unverändert gegenüber dem Ausgangsstand (Unraid-Logik in `platform.rs` und `api.rs` bleibt bis zu den Phasen 2 und 3 bestehen). `cargo test`: 54 Tests, alle grün (macOS, Rust 1.101).
