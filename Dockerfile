# InventoryX für Synology — Container-Build auf Red Hat UBI 9.
# Wird im Container Manager der Synology gebaut (Projekt mit `build: .`).
#
#   Stufe 1 (ubi9/ubi):        Rust-Toolchain aus den UBI-Repos (rust-toolset), `cargo test`,
#                              Release-Build. Schlägt ein Test fehl, schlägt der Build fehl.
#   Stufe 2 (ubi9/ubi):        Laufzeit mit Shell und `curl` für den Healthcheck der Compose-Datei.
#                              (ubi9/ubi-micro wäre kleiner, hat aber weder Shell noch `curl`.)
#
# Warum UBI 9 und nicht 10: UBI 10 setzt als CPU-Basis x86-64-v3 voraus, UBI 9 nur v2.
# Das ist die sicherere Wahl für ein NAS mit älterem Kernel und wechselnder Hardware.
# Zum Festschreiben (reproduzierbar) die Image-Digests in FROM ergänzen: `ubi9/ubi@sha256:...`.
# GPL-3.0-or-later.

FROM registry.access.redhat.com/ubi9/ubi AS build
RUN dnf install -y --setopt=install_weak_deps=false --nodocs rust-toolset gcc \
 && dnf clean all \
 && rm -rf /var/cache/dnf
WORKDIR /src

# Abhängigkeiten zuerst, damit spätere Builds sie aus dem Cache nehmen.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs \
 && cargo build --release --locked \
 && rm -rf src target/release/inventoryx target/release/deps/inventoryx* target/release/.fingerprint/inventoryx*

COPY src ./src
COPY web ./web
RUN cargo test --locked
RUN cargo build --release --locked

# Das Binary darf nur Bibliotheken brauchen, die das Endimage (oder diese Datei unten) liefert.
RUN ! ldd target/release/inventoryx | awk '{print $1}' \
    | grep -vE '^(linux-vdso\.so\.1|libgcc_s\.so\.1|libc\.so\.6|libm\.so\.6|/lib64/ld-linux-x86-64\.so\.2)$'

# Alles für das Endimage in einem Verzeichnis sammeln, damit dort ein einziges COPY genügt.
# libgcc_s wird für das Rust-Binary gebraucht; gleicher Stand wie die Toolchain dieser Stufe.
COPY LICENSE /rootfs/licenses/LICENSE
RUN mkdir -p /rootfs/usr/lib64 /rootfs/usr/local/bin /rootfs/data \
 && cp /usr/lib64/libgcc_s.so.1 /rootfs/usr/lib64/ \
 && cp target/release/inventoryx /rootfs/usr/local/bin/

FROM registry.access.redhat.com/ubi9/ubi
# Der Healthcheck braucht `curl`; fehlt es, soll der Build scheitern und nicht erst der Container.
RUN curl --version
LABEL name="inventoryx-synology" \
      summary="Disk usage treemap for Synology NAS" \
      description="Web interface in the style of Disk Inventory X. Based on InventoryX by DanITman." \
      vendor="hjochman" \
      url="https://github.com/hjochman/inventoryx-synology" \
      io.k8s.display-name="InventoryX Synology" \
      license="GPL-3.0-or-later"
COPY --from=build /rootfs/ /
# root, damit alle Dateien lesbar sind; die Rechte beschränkt compose (cap_drop ALL).
USER 0
VOLUME /data
EXPOSE 7878
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/local/bin/inventoryx"]
# Ohne Zugangsdaten nur Loopback; die Compose-Datei setzt `--listen 0.0.0.0:7878` und die Anmeldung.
CMD ["serve", "--listen", "127.0.0.1:7878", "--index-dir", "/data"]
