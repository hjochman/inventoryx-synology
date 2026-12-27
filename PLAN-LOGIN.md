# Plan: Anmeldung mit den DSM-Konten (Login-Dialog, HTTPS, Gruppe)

Stand: **umgesetzt bis L5** (129 Tests grün, `node --check`, Schlüsselvergleich en/de). **L6 (Test auf der NAS und im Browser) ist offen.** Der Plan hat den ungepushten Zwischenstand `IX_AUTH=dsm` mit Basic-Auth, Konten-Liste und Klartext-HTTP ersetzt. Abweichungen und Ergänzungen bei der Umsetzung: Sperre je Benutzername (5 in 60 s) plus 50 insgesamt; zusätzlicher Fehlercode `group_unknown` (503); `IX_AUTH=on` bleibt Alias für `local`; neue Variable `IX_SESSION_HOURS`; `IX_DSM_CERT_SHA256` (fester Fingerabdruck); der Fingerabdruck liegt in `<Datenordner>/dsm-cert.sha256`; der Unix-Socket (Unraid) ist inzwischen entfernt; `rustls::crypto::ring::default_provider` ist ab 0.23.48 als veraltet markiert und deshalb in `dsm.rs` gekapselt.

## Vorgaben des Nutzers

1. Es gibt **keine Liste von Benutzern** in der Konfiguration. Wer hinein darf, bestimmt eine **DSM-Gruppe**.
2. Die Anfrage an DSM geht **per HTTPS**. Das **selbstsignierte Zertifikat der NAS** wird angenommen.
3. Ein **richtiger Login-Dialog** (Benutzer, Passwort) mit dem Hinweis, dass gegen die Synology geprüft wird. Keine Browser-Abfrage per Basic-Auth mehr.
4. **Löschen** lässt sich auch mit dieser Anmeldung aktivieren.
5. Diese Anmeldung ist **ab jetzt die Vorgabe**.
6. Ob die Gruppenprüfung klappt, soll man **im Log** sehen. Der DSM-Aufruf dafür ist nicht sicher bekannt (siehe „Gruppenprüfung“).

## Entscheidungen und Annahmen

| Thema | Entscheidung | Warum |
|---|---|---|
| Vorgabe `IX_AUTH` | `dsm`. Außerdem `local` (`IX_USER`/`IX_PASSWORD`, ebenfalls mit Login-Dialog) und `off` (wie bisher nur ohne `IX_DELETE_ROOTS`). | DSM wird Standard, das alte Konto bleibt für Setups ohne DSM |
| Alte `.env` | Steht `IX_AUTH` nicht drin, aber `IX_USER`, gilt `local`. `IX_AUTH=off` bleibt aus. | Eine vorhandene `.env` ändert ihr Verhalten nicht still |
| Basic-Auth | entfällt für Menschen. Alle drei Modi nutzen Login-Dialog und Sitzung. | eine Anmeldung, weniger Angriffsfläche |
| Gruppe | `IX_DSM_GROUP`, Vorgabe `administrators`. Dieselbe Gruppe darf anmelden und (wenn eingeschaltet) löschen. | einfach, später trennbar |
| Zugriff auf DSM | `IX_DSM_URL`, Vorgabe `https://host.docker.internal:5001`. Dafür trägt die Compose-Datei `extra_hosts: ["host.docker.internal:host-gateway"]` ein. Ersatz: der Name der NAS (`https://ds9.fritz.box:5001`, auf deiner NAS erreichbar bestätigt). `127.0.0.1` geht im Container nicht. | läuft ohne Kenntnis des Namens |
| Zertifikat | Fingerabdruck beim ersten Kontakt merken (Trust on first use). Danach nur dieses Zertifikat annehmen. | selbstsigniert wird angenommen, ein Tausch fällt aber auf |
| Sitzung | Zufälliges Token im Cookie, nur im Speicher. Leerlauf 2 Stunden, höchstens 12 Stunden (`IX_SESSION_HOURS`). Neustart des Containers = neu anmelden. | kein Passwort im Browser, einfach |
| Zwei-Faktor | Der Dialog fragt den Code nach, wenn DSM ihn verlangt (Code 403). | der Dialog macht es möglich, Basic konnte es nicht |

## Gruppenprüfung

Der Aufruf, der die Gruppen eines Kontos liefert, ist **nicht bestätigt**. In der inoffiziellen Dokumentation (`synology-api`) gibt es drei Kandidaten. Der Server probiert sie nach dem Login der Reihe nach, nimmt den ersten, der `success:true` liefert, und **schreibt ins Log, welcher es war** und was er geliefert hat:

1. `SYNO.Core.User` `get`, `type=local`, `name=<Konto>`, `additional=["groups"]`
2. `SYNO.Core.User.Group` `get`, `user=<Konto>`
3. `SYNO.Core.Group.Member` `list`, `group=<IX_DSM_GROUP>`, `ingroup=true` (Konto in der Mitgliederliste?)

- Ohne passendes Ergebnis wird **abgelehnt** (Fehler schließt, nie öffnet) und das Log nennt die Fehlercodes der drei Versuche.
- Der erste funktionierende Weg wird für die weiteren Anmeldungen gemerkt. Die Versionsnummern kommen aus `SYNO.API.Info`.
- Die Anmeldung geschieht mit `session=Core`, weil Core-APIs mitunter nur dafür antworten. Ohne Erfolg ein zweiter Versuch mit der Sitzung `InventoryX` (Log).
- Nach der Prüfung meldet sich der Server bei DSM wieder ab (`logout`).

## Ablauf der Anmeldung

```mermaid
sequenceDiagram
  participant B as Browser
  participant S as InventoryX
  participant D as DSM (HTTPS, Port 5001)
  B->>S: GET / (Seite und Skripte, ohne Anmeldung)
  B->>S: GET /api/session
  S-->>B: {mode:"dsm", logged_in:false, dsm_host, group}
  B->>S: POST /api/login {user, password, otp?}
  S->>D: auth.cgi login (session=Core)
  D-->>S: sid | Fehlercode (403 = Code nötig)
  S->>D: Gruppen des Kontos (siehe oben)
  S->>D: auth.cgi logout
  S-->>B: Set-Cookie ix_session (HttpOnly, SameSite=Strict) und {user}
  B->>S: weitere /api/* mit Cookie
```

## Bausteine

### 1. HTTPS zu DSM (`src/dsm.rs` neu)

- Neue Abhängigkeit: **`rustls`** mit dem Provider **`ring`** (braucht beim Bauen einen C-Compiler, `gcc` ist im Dockerfile schon da). Keine eigene TLS-Implementierung. Die Binärdatei wird etwa 1 bis 2 MB größer, `Cargo.lock` wächst, der Build braucht weiter Zugriff auf crates.io wie heute.
- Ein eigener `ServerCertVerifier` (rustls-Gefahren-API) prüft statt einer Zertifikatskette den **SHA-256-Fingerabdruck** des Zertifikats (aus `ring`) und die Signaturen des Handshakes (`verify_tls12/13_signature` mit den Algorithmen des Providers).
- **Fingerabdruck-Speicher:** Datei `dsm-cert.sha256` im Ordner der gespeicherten Scans (`/data`). Ist kein Ordner da, gilt die Vertrauensstellung nur bis zum Neustart (Log). `IX_DSM_CERT_SHA256` setzt den Wert von Hand. Ändert sich das Zertifikat (neues selbstsigniertes oder erneuertes), lehnt der Server ab und das Log nennt alten und neuen Fingerabdruck sowie die Abhilfe (Datei löschen oder Wert setzen).
- Eigene kleine HTTP/1.0-Anfrage über `rustls::StreamOwned` (wie jetzt über `TcpStream`), Zeitlimits 5 s Verbinden, 8 s Lesen. Entfernt wird die Konten-Liste (`IX_DSM_USERS`) und die Klartext-URL.
- **Alternative, falls die Abhängigkeit nicht gewünscht ist:** `curl --insecure` als Unterprozess (UBI hat `curl`, die Zugangsdaten kämen über `--config -` von stdin, nicht über die Kommandozeile). Schwächer: kein sauberes Pinning, ein Prozess pro Anmeldung. Nur als Rückfall.
- **Test beim Start:** Der Server verbindet sich einmal mit DSM, merkt den Fingerabdruck und schreibt „DSM erreichbar, Zertifikat sha256 …, vertraut beim ersten Kontakt“ oder den Fehler. So sieht man im Log, ob Adresse und Zertifikat stimmen, bevor sich jemand anmeldet.

### 2. Sitzungen und HTTP-Schicht (`src/auth.rs`, `src/http.rs`)

- `Request` bekommt `headers` (mindestens Cookie, `X-Forwarded-Proto`) und den angemeldeten Benutzer (`user: Option<String>`). `Response` bekommt zusätzliche Kopfzeilen, damit `Set-Cookie` möglich ist.
- Sitzungsspeicher: Token (32 Zufallsbytes aus `/dev/urandom`, Hexschreibweise), Benutzer, letzte Aktivität, Anfang. Höchstens 50 Sitzungen, abgelaufene werden beim Zugriff entfernt. Die Uhr ist wie bei `App` austauschbar (Tests).
- Cookie: `ix_session`, `HttpOnly`, `SameSite=Strict`, `Path=/`, `Secure` wenn die Anfrage über HTTPS kam (`X-Forwarded-Proto: https`). Die vorhandene Origin-Prüfung für POST bleibt als zweiter Schutz gegen CSRF.
- **Ohne Anmeldung erreichbar:** die Seite und ihre Skripte (`/`, `app.js`, `i18n.js`, `treemap.js`, `outline.js`, `style.css`), `GET /api/session`, `POST /api/login`, `GET /api/ping`. Alles andere unter `/api/` verlangt die Sitzung und antwortet sonst mit **401 und JSON** (nie mit `WWW-Authenticate: Basic`, sonst fragt der Browser selbst).
- Neue Routen: `POST /api/login`, `POST /api/logout`, `GET /api/session`, `GET /api/ping`.
- **Sperre:** wie bisher 5 Fehlversuche in 60 Sekunden, jetzt zusätzlich je Benutzername (damit ein Angreifer nicht die Anmeldung aller sperrt). Antwortet DSM mit 407 (Adresse gesperrt), meldet der Dialog das gesondert.
- **Stabile Fehlercodes** im JSON (`bad_login`, `locked`, `not_in_group`, `otp_required`, `otp_wrong`, `dsm_unreachable`, `dsm_cert_changed`, `dsm_blocked`, `session_expired`), die Oberfläche übersetzt sie. Das erledigt nebenbei den offenen Punkt „stabiler `code` statt englischem Text“ für die Anmeldung.
- `inventoryx health` ruft `GET /api/ping` auf und braucht weder Passwort noch Benutzer. `IX_USER`/`IX_PASSWORD` müssen nicht mehr in der `.env` stehen, damit der Healthcheck läuft.
- Der Modus `local` prüft dasselbe Formular gegen `IX_USER`/`IX_PASSWORD` (Vergleich in konstanter Zeit wie heute).

### 3. Oberfläche (`web/index.html`, `app.js`, `i18n.js`, `style.css`)

- **Login-Ansicht** vor allem anderen: Felder Benutzer und Passwort, Knopf „Anmelden“. Unter dem Titel der Text: *„Die Anmeldung wird bei der Synology (DSM, `<Adresse>`) geprüft. Zugelassen ist die Gruppe `<Gruppe>`.“* Das Feld für den Zwei-Faktor-Code erscheint nur, wenn DSM ihn verlangt.
- Läuft die Seite über unverschlüsseltes HTTP und nicht auf `localhost`, zeigt der Dialog eine Warnung (Passwort geht im Klartext durchs Netz; HTTPS über den DSM-Reverse-Proxy).
- In der Werkzeugleiste: Benutzername und „Abmelden“. Antwortet irgendein Aufruf mit 401, zeigt die Seite wieder den Login (Sitzung abgelaufen).
- Alle Texte Deutsch und Englisch, Fehlermeldungen nach Codes.

### 4. Löschen mit der DSM-Anmeldung (`src/api.rs`)

- Die Aktivierung und das Löschen ganzer Shares fragen das Passwort erneut. Für DSM und `local` gilt: **gegen die Quelle prüfen**, nicht gegen einen Zwischenspeicher: `check_password(sitzungsbenutzer, passwort)` ruft bei DSM erneut `login` und `logout` (ohne Gruppenprüfung, die Sitzung hat sie schon bestanden), bei `local` vergleicht es mit `IX_PASSWORD`.
- `Auth` kennt den Benutzer der Sitzung, damit der **Audit-Log** den echten Namen schreibt (`audit.log` bisher: festes `IX_USER`).
- Die Startregeln bleiben: `IX_AUTH=off` mit `IX_DELETE_ROOTS` ist ein Fehler. **Neu:** `IX_AUTH=dsm` mit `IX_DELETE_ROOTS` ist erlaubt (der Fehler aus dem Zwischenstand entfällt). Die Vorgabe `dsm` ohne erreichbares DSM gilt als Anmeldung „an“, auch wenn gerade niemand hinein kann.
- Löschen bleibt **ungetestet**, die Warnung in der `README.md` bleibt oben stehen.

### 5. Konfiguration, Vorgabe, Compose

- `.env.example`: `IX_AUTH=dsm` als Vorgabe (zuvor `off`), `IX_DSM_URL`, `IX_DSM_GROUP`, `IX_DSM_CERT_SHA256` (optional), `IX_SESSION_HOURS`. `IX_USER`/`IX_PASSWORD` unter „Alternative `IX_AUTH=local`“.
- `docker-compose.yml`: `extra_hosts` für `host.docker.internal`. Der Healthcheck wertet `/api/ping`.
- `README.md`: Abschnitt „Anmeldung“, Hinweis zur DSM-Firewall (Container darf Port 5001 der NAS erreichen), zum Zertifikat und zum Reverse-Proxy mit HTTPS.
- Startzeilen im Log: Modus, DSM-Adresse, Gruppe, Zertifikat (Fingerabdruck, vertraut oder geändert), Erreichbarkeit.
- Beim Anmelden im Log: Benutzer, Erfolg oder Grund der Ablehnung (Fehlercode von DSM), welcher Gruppen-Aufruf funktionierte, die gefundenen Gruppen. **Nie das Passwort, nie das Sitzungstoken.**

## Reihenfolge

| Schritt | Inhalt | Prüfung |
|---|---|---|
| L1 | `rustls` einbauen, `dsm.rs` neu (HTTPS, Fingerabdruck, Anmeldung, Gruppen-Probe, Abmeldung, Start-Test) | Fake-DSM über TLS mit selbstsigniertem Zertifikat (dafür `rcgen` als Entwicklungs-Abhängigkeit), Tests für Tausch des Zertifikats und für jeden der drei Gruppen-Wege |
| L2 | Sitzungen, Cookie, `Request`/`Response` erweitern, Routen, Sperre je Benutzer, `/api/ping`, Health | Tests mit angepasster Uhr (Ablauf, Höchstdauer), 401 als JSON, Origin und Cookie |
| L3 | Login-Ansicht, Abmelden, Fehlercodes, 2FA-Feld, Texte DE/EN | `node --check`, gleiche Schlüssel in beiden Wörterbüchern, Test der Auslieferung. Der Browser selbst ist ungeprüft. |
| L4 | Löschen: Passwort erneut gegen DSM, Benutzername im Audit-Log | Tests mit Recorder und Fake-DSM, Startregeln |
| L5 | Vorgaben umstellen, `.env.example`, Compose, README, `agent.md`, `PLAN.md`, `CHANGELOG.md` | `cargo test`, Release-Build ohne Warnungen |
| L6 | **Test auf der NAS** mit Testkonto: welcher Gruppen-Weg geht, Zertifikat, Firewall, 2FA-Konto, falsche Gruppe, abgelaufene Sitzung | Auswertung des Logs |

Schritte L1 bis L5 lassen sich lokal prüfen. L6 und alles im Browser geht nur auf der NAS.

## Risiken und offene Punkte

- **Gruppen-API unbekannt:** Alle drei Kandidaten könnten auf deiner DSM-Version scheitern. Dann lehnt der Server ab (sicher) und das Log zeigt die Codes. Ein vierter Weg (zum Beispiel `SYNO.Core.Desktop.Initdata`) käme nach dem Log dazu.
- **Neue Abhängigkeit:** `rustls`/`ring` sind der größte Zuwachs im Projekt. Ohne sie bleibt nur der Unterprozess `curl`.
- **DSM-Firewall und Auto-Block:** Der Container muss Port 5001 der NAS erreichen. Fehlversuche zählt DSM pro Adresse (hier die Docker-Brücke). Unsere Sperre soll das verhindern, ein Restrisiko bleibt.
- **Jede Anmeldung** erscheint im DSM-Protokoll. Sitzungen im Server sorgen dafür, dass nicht jede Anfrage eine Anmeldung bei DSM ist.
- **Sitzungen sind flüchtig:** Nach einem Neustart des Containers muss man sich neu anmelden. Absicht, kein Speichern der Sitzungen.
- **Zertifikat getauscht:** Erneuert DSM sein Zertifikat, sperrt unser Pinning, bis man den Fingerabdruck freigibt. Das ist gewollt, die Anleitung steht im Log und in der README.
- **Reverse-Proxy:** Hinter dem DSM-Reverse-Proxy sieht der Server nur dessen Adresse. Die Sperre je Benutzername ist deshalb wichtig. `X-Forwarded-Proto` wird nur für das `Secure`-Flag benutzt, nie für eine Zugriffsentscheidung.
- **Bestehende NAS:** Dort steht jetzt `IX_AUTH=off`. Die Umstellung ist eine Änderung der `.env` und ein Neustart des Containers.
- **Zwischenstand im Arbeitsbaum:** erledigt, der Basic-Auth-Code ist ersetzt und entfernt (siehe Changelog, „Entfernt“).
