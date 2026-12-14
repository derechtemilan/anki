# Anki-Alternative (Apple-nativ): Plan und Stack

Dec 14, 2026 · @Milan Berger  
Status: Repo-Prüfung gegen Anki-Fork abgeschlossen · `ankicore-ffi` (C-ABI, `.apkg`-Inspector, Swift-Codegen & XCFramework-Skript) implementiert

## Ziel und Leitentscheidungen

Eine native Mac-App (später iPhone und iPad), die Ankis Decks und Lernfortschritt vollständig übernimmt, deutlich besser zu bedienen ist und Agenten wie Claude Code oder Codex sicher Karten erstellen, bearbeiten und sortieren lässt.

| Bereich | Entscheidung | Grund |
| --- | --- | --- |
| Plattform | SwiftUI, macOS zuerst, iOS/iPadOS danach aus derselben Codebasis | Beste Navigation und Performance, ein UI-Code |
| Kern | Ankis Rust-Backend (`rslib`) per `ankicore-ffi` (C-ABI + Protobuf) einbinden | Import/Export, Note Types, FSRS und Review-Historie nicht neu bauen |
| Kartenanzeige | `WKWebView` für Karten-Templates (HTML, CSS, JS) + `ts/reviewer` + MathJax | Bestehende Decks rendern wie in Anki |
| Agent | Eingebauter MCP-Server plus Provider-Schicht (Claude Code CLI, Codex CLI, API-Key) | Abo-Nutzung über die lokale CLI, ohne dass die App Tokens anfasst |
| Änderungen durch Agenten | Erst Vorschlag mit Diff, dann Übernahme als ein Undo-Schritt (`MergeUndoEntries`) | Ein Agent darf nie unbemerkt ein Deck umbauen |
| Sync | Anki-Sync-Protokoll mit eigenem Multi-Tenant-Server auf Basis von `anki::sync`, nach dem lokalen MVP | Kompatibel mit AnkiWeb-Welt, kein Lock-in |
| Lizenz | AGPL-3.0 | Erlaubt die Nutzung von `rslib` |
| Distribution | Notarisiertes Direct-Download für macOS, nicht Mac App Store | Sandbox blockiert das Starten der CLI, AGPL und App Store passen schlecht zusammen |

Der Anki-Code wird als eigener Fork eingebunden und die Logik von `rslib` vollständig übernommen. Wo eine eigene Oberfläche zu teuer wäre (konkret Deck-Optionen/FSRS), wird Ankis bestehendes Svelte-Frontend eingebettet.

## Tech-Stack

Swift und SwiftUI für alles Sichtbare, Rust nur als eingebetteter Kern, Anki-kompatible SQLite-Datenbank als Speicher.

| Schicht | Wahl | Geprüfter Stand im Anki-Fork |
| --- | --- | --- |
| UI | SwiftUI mit `NavigationSplitView`, Mindestversion macOS 15 und iOS 18 | Neue APIs nutzen statt ältere Systeme zu stützen |
| Kern | Ankis `rslib` als statische Bibliothek (`ankicore-ffi`), Aufruf über `Backend::run_service_method` | Bestätigt (`pylib/rsbridge/lib.rs` nutzt genau `init_backend` + `run_service_method`) |
| Bridge & Codegen | `ankicore-ffi` (C99-ABI) + `ankicore-gen-swift` + `SwiftProtobuf` (`AnkiCoreBridge.swift`) | Da `(service, method)`-Indizes erst zur Build-Zeit berechnet werden, erzeugt `ankicore-gen-swift` die Dispatch-Tabelle direkt aus `descriptors.bin` |
| Speicher | SQLite-Collection im Anki-Format, Medien im Medienordner | Direkte Kompatibilität, Export zurück nach Anki bleibt trivial |
| Scheduling | FSRS aus `rslib` | Kein eigener Algorithmus |
| Kartenanzeige | `WKWebView` mit eigenem URL-Scheme für Medien, getrenntem Origin/Token und `ts/reviewer` | Templates, Cloze und AV-Tags aus `rslib`; MathJax und Image Occlusion über `ts/reviewer` + MathJax-Bundle |
| Editor | Phase 1: nativer Feldeditor mit Cloze-Syntax und Live-Vorschau; Phase 2: Rich-Text (vorzugsweise nativ) | `ts/routes/editor` hängt an >12 `FrontendService`-RPCs und ~20 `bridgeCommand`-Callbacks aus Qt |
| Deck-Optionen & FSRS | Einbettung von `ts/routes/deck-options` in `WKWebView` | Sehr sauber einbettbar: 0 `bridgeCommand`-Aufrufe, nur 3 Host-Endpoints (`updateDeckConfigs`, `deckOptionsReady`, `deckOptionsRequireClose`) + `AnkiCoreBackendClient.runWebCommand` |
| Agent-Server | Offizielles Swift-SDK für MCP, lokal auf `127.0.0.1` mit Token | Siehe Abschnitt Agent-Layer |
| Prozesse | `Process` aus Foundation startet die CLI und liest den JSON-Stream | Nur möglich ohne App-Sandbox |
| Updates | Sparkle | Standard für Apps außerhalb des App Store |
| Tests | Rust C-ABI-Integrationstests, Golden-File-Tests mit echten `.apkg`-Dateien, UI-Tests mit XCUITest | Import-Qualität ist das größte technische Risiko |

Warum nicht Tauri oder Electron: Das wäre plattformübergreifend, aber die Navigation und das Gefühl einer Mac-App sind das Hauptargument. Windows und Android bleiben bewusst außerhalb.

### Geprüfte Details zu Fork, Build und Einbettung

1. **Minimaler Fork-Fußabdruck (`ankicore-ffi/`):**  
   Außer dem Workspace-Eintrag `"ankicore-ffi"` in `Cargo.toml` bleibt der restliche Anki-Tree unverändert. Upstream-Releases lassen sich per Merge nachziehen; danach erzeugt `ankicore-gen-swift` alle Swift-Dispatch-Methoden neu.
2. **TLS & Apple-Cross-Compile:**  
   `rslib` aktiviert für `reqwest` standardmäßig kein TLS-Backend. `ankicore-ffi` exponiert `--features rustls` (empfohlen für macOS/iOS, vermeidet OpenSSL) und `--features native-tls`.
3. **Übersetzungen (FTL) sind einkompiliert:**  
   `rslib/i18n` bettet alle `.ftl`-Dateien via `phf::Map` direkt in das Binary ein (`BackendInit.locale_folder_path` wird nicht mehr verwendet). Vor jedem Build müssen die Submodule `ftl/core-repo` und `ftl/qt-repo` initialisiert sein. Eigene App-Strings können später optional über `EXTRA_FTL_ROOT` ergänzt werden.
4. **Threading & Concurrency:**  
   `BackendInner` schützt die geöffnete Collection über genau einen `Mutex<Option<Collection>>`. Parallele Aufrufe von UI und MCP-Server sind dadurch thread-safe, blockieren sich bei langen Operationen (Import, Sync, FSRS-Optimierung) aber gegenseitig. `AnkiCoreBackendClient.runAsync` lagert alle Calls vom `@MainActor` aus; `LatestProgress` und `SetWantsAbort` nutzen einen separaten Mutex und bleiben während langer Operationen reaktionsfähig.
5. **`.apkg`-Vorschau vor dem Import:**  
   `rslib` bietet in `import_export.proto` keinen Dry-Run-/Preview-RPC (`GetImportAnkiPackagePresets` liefert nur gespeicherte Import-Optionen). `ankicore-ffi` schließt diese Lücke über `ankicore_inspect_apkg`, das ZIP, `meta`, `MediaEntries`/Legacy-Media-JSON und die temporäre SQLite-Datei lesend auswertet und JSON (`ApkgInspection`) an Swift liefert.
6. **Karten-Rendering & LaTeX:**  
   `RenderExistingCard` / `RenderUncommittedCard` übernimmt Template-Parsing, Cloze, Markdown, Antwortvergleich (`CompareAnswer`) und AV-/TTS-Tag-Extraktion. Klassisches `[latex]`/`[$]` ersetzt `rslib` nur durch `<img class=latex src="latex-<sha1>.png|svg">`. Vorhandene Bilder aus importierten Decks werden sofort angezeigt; das *Neurendern* klassischer `[latex]`-Tags setzt ein lokales TeX-System voraus (unter iOS nicht möglich). Für neue Karten sollte daher klar auf MathJax gesetzt werden.
7. **Sicherheit in `WKWebView`:**  
   Importierte Karten und Medien sind nicht vertrauenswürdiger Code (z. B. JS in Templates oder SVGs). Anki trennt Medien per strikter `UNTRUSTED_MEDIA_CSP` und schützt `POST /_anki/*` per Host-Header- und Bearer-Token-Prüfung. Karten-Reviewer und eingebettete Deck-Optionen müssen getrennte URL-Schemes/Origins verwenden, sodass fremdes Karten-JS niemals API-Requests an `AnkiCore` absetzen kann.

## Architektur

Oberfläche, Kern und Agent sind getrennt: Nur `AnkiCore` spricht mit `rslib`, und der Agent ändert nie direkt.

Lesende Tools greifen über `AnkiCore` auf die Collection zu. Schreibende Tools erzeugen Vorschläge, die der Nutzer in der Oberfläche prüft und über `AnkiCore` übernimmt.

Repo-Struktur (ein Xcode-Workspace, Swift Package Manager + Anki-Fork als Submodul/Vendor):

- `AnkiCore`: Swift-Fassade um `AnkiCoreFFI.xcframework`, `AnkiCoreBridge.swift`, generiertes `AnkiBackendGenerated.swift` + `SwiftProtobuf`-Modelle
- `CardRenderer`: `WKWebView`, isoliertes Medien-URL-Scheme (`UNTRUSTED_MEDIA_CSP`), `ts/reviewer` + MathJax-Assets
- `AgentHost`: MCP-Server, Provider (`ClaudeCodeCLI`, `CodexCLI`), Changeset-Speicher
- `AppUI`: SwiftUI-Ansichten, geteilt zwischen macOS und iOS
- `Tests/GoldenDecks`: echte `.apkg`-Dateien mit erwarteten Ergebnissen
- `vendor/anki/ankicore-ffi`: isoliertes FFI- & Codegen-Crate im Anki-Fork:
  - `src/ffi.rs` & `include/ankicore_ffi.h` / `include/module.modulemap`
  - `src/apkg_inspect.rs` (Pre-Import-Vorschau für `Latest`- und Legacy-`.apkg`)
  - `src/swift_gen.rs` & `src/bin/gen_swift.rs` (`ankicore-gen-swift`)
  - `swift/AnkiCoreBridge.swift` & `swift/AnkiBackendGenerated.swift`
  - `scripts/build-xcframework.sh` (baut `AnkiCoreFFI.xcframework` für macOS Universal + iOS Device/Simulator)

## Agent-Layer

Der Agent schreibt nie direkt in die Collection. Er legt Änderungsvorschläge an, die der Nutzer als Diff prüft und übernimmt.

1. Die App startet beim Öffnen des Agent-Panels einen lokalen MCP-Server auf `127.0.0.1` mit zufälligem Port und einem Token pro Sitzung.
2. Sie startet die CLI des Nutzers (Claude Code oder Codex) als Subprozess. Die MCP-Konfiguration zeigt auf den lokalen Server, erlaubt sind nur die Tools der App, das Arbeitsverzeichnis ist ein leerer Ordner.
3. Lesende Tools antworten direkt. Schreibende Tools legen einen Changeset an und ändern nichts.
4. Die UI zeigt den Changeset als Diff: neue, geänderte, verschobene und gelöschte Karten, einzeln oder gesamt annehmbar.
5. Vor dem Anwenden wird per `CreateBackup` ein Snapshot erzeugt; die Übernahme läuft über `AddCustomUndoEntry` → Batch-Mutationen → `MergeUndoEntries` als ein einziger Undo-Schritt.

| Tool | Art | Zweck | Konkretes `rslib`-Mapping |
| --- | --- | --- | --- |
| `list_decks` | lesen | Deckbaum mit Kartenzahlen | `DeckTree` |
| `search_notes` | lesen | Anki-Suchsyntax, mit Limit und wählbaren Feldern | `SearchNotes` + Paging in Swift |
| `get_notes` | lesen | Gezielt per ID, nur benötigte Felder | `GetNote` (In-Process-FFI pro ID) |
| `list_note_types` | lesen | Felder und Templates | `GetNotetypeNamesAndCounts` + `GetNotetype` |
| `get_stats` | lesen | Lernstand pro Deck oder Tag | `Graphs` (mit Suchstring, liefert auch TrueRetention & Retrievability) |
| `propose_create_notes` | Vorschlag | Neue Notizen in Batches | `AddNotes` |
| `propose_update_notes` | Vorschlag | Felder oder Tags ändern | `UpdateNotes` (bzw. `AddNoteTags`/`RemoveNoteTags`) |
| `propose_move_cards` | Vorschlag | Zwischen Decks verschieben, sortieren | `SetDeck` |
| `propose_delete` | Vorschlag | Löschen gibt es nur als Vorschlag, nie direkt | `RemoveNotes` / `RemoveCards` |

**Wichtiges Detail zu Single-Step-Undo (`UNDO_LIMIT = 30`):**  
`rslib` hält im `UndoManager` maximal 30 Schritte (`rslib/src/undo/mod.rs`). Wenn ein Changeset mehr als 29 einzelne Schreib-RPCs absetzt, fällt der Start-Marker aus der Queue und `MergeUndoEntries` schlägt fehl. Deshalb **immer** die Batch-RPCs (`AddNotes`, `UpdateNotes`, `SetDeck`, `RemoveNotes`) verwenden und bei vielen einzelnen Gruppen alle ~15 Calls einen Zwischen-Merge auf den Start-Marker ausführen. Da Ankis Undo nur im Arbeitsspeicher liegt, vor größeren Agent-Übernahmen zusätzlich `CreateBackup` ausführen.

Provider-Schicht: Ein Protokoll `AgentProvider` mit den Implementierungen `ClaudeCodeCLI` und `CodexCLI` im MVP, `APIKey` danach. Dieselben Tools stehen auch extern bereit, damit Nutzer ihr eigenes Claude Desktop oder Claude Code per MCP verbinden können. Wenn eine Anbieter-Regel kippt, fällt nur ein Provider weg, nicht das Feature.

Schutz vor Prompt-Injection: Kartentexte aus importierten Decks sind fremde Daten. Weil jede Änderung eine Freigabe braucht, kann ein bösartiger Kartentext keinen Schaden anrichten, den der Nutzer nicht im Diff sieht. Zusätzlich gilt: Agenten arbeiten nur in Decks, die der Nutzer freigegeben hat.

Verbrauch: Der Stream der CLI liefert Token-Angaben. Die App zeigt sie pro Aktion an und hält Tool-Antworten klein (Batches, Feldauswahl, Seitenlimit), weil die Abo-Nutzung auf das normale Limit des Nutzers zählt.

## Sync und Cloud

Sync kommt nach dem lokalen MVP, und zwar über das Anki-Sync-Protokoll mit eigenem Server. Die lokale Collection bleibt immer die Quelle der Wahrheit, die App funktioniert vollständig offline.

| Option | Vorteil | Nachteil |
| --- | --- | --- |
| Anki-Sync-Protokoll, eigener Server auf Basis von `anki::sync` | Client-Seite steckt in `rslib`, Konflikte sind gelöst, kompatibel mit Anki-Clients | Eigener Serverbetrieb (Kosten, Datenschutz); als AGPL-Dienst muss der Server-Quellcode öffentlich sein |
| CloudKit | Kein eigener Server, im Apple-Konto enthalten | Nur Apple, eigene Konfliktlogik nötig, nicht Anki-kompatibel |
| Collection-Datei in iCloud Drive | Sehr einfach | SQLite-Datenbank in Cloud-Ordnern droht Beschädigung |

**Geprüfter Stand zu `anki-sync-server` im Repo:**  
`rslib/sync` (`SimpleServer`, Axum/Tokio) enthält einen vollständigen Sync-Server für Dev und Self-Hosting (`SYNC_USER1`, `/sync/*`, `/msync/*`). Für einen Cloud-Dienst mit vielen Nutzern und E-Mail-Konten ist `SimpleServer` jedoch nicht direkt geeignet:
1. Nutzer werden nur statisch beim Start über `SYNC_USER*`-Env-Vars geladen (keine DB, kein Signup).
2. Ein einziger globaler `Mutex` blockiert alle Nutzer gegenseitig, und geöffnete `Collection`-Handles werden nie wieder geschlossen (Speicher-/FD-Wachstum).
3. `derive_hkey` nutzt nur `SHA1("user:pass")` mit festem Salt bei Klartext-Passwörtern.

**Konsequenz:** Für lokale Entwicklung und frühe Tests wird `anki-sync-server` unverändert genutzt. Für die produktive Cloud entsteht ein schlanker Multi-Tenant-Axum-Server, der die öffentlichen Bausteine aus `anki::sync` (`SyncProtocol`, `MediaSyncProtocol`, `server_meta`, `server_start`, `server_apply_changes`, `server_chunk`, `handle_received_upload`, `server_download`) direkt wiederverwendet und um Account-DB, Token-Auth, Per-User-Locking und Collection-Idle-Eviction ergänzt.

## Navigation und UI

Drei Spalten, alles per Tastatur erreichbar und eine Befehlspalette, die Ankis verstreute Menüs ersetzt.

| Bereich | Umsetzung |
| --- | --- |
| Sidebar | Deckbaum mit Ordnern und Drag-and-drop, Zähler für fällig und neu, gespeicherte Suchen als Smart Folders, Tags, Agent-Verlauf |
| Mittelspalte | Kartenliste mit wählbaren Spalten, Mehrfachauswahl, Sortierung, Inline-Vorschau |
| Detailspalte | Editor und gerenderte Karte nebeneinander, darunter Karten-Statistik |
| Befehlspalette | `⌘K`: Deck wechseln, Karte suchen, Import, Agent-Aktion starten |
| Lernmodus | Fokusansicht ohne Ablenkung, Tasten 1 bis 4, Undo, Intervallvorschau auf den Buttons |
| Agent-Panel | Rechter Inspector zum Ein- und Ausblenden: Chat, Verbrauch, Review des Changesets |
| Statistik | Retention, Tagesverlauf, Prognose und Heatmap mit Swift Charts (Daten direkt aus `StatsService.Graphs`) |
| Import und Export | `.apkg` auf das Fenster ziehen, Vorschau vor dem Import über `ankicore_inspect_apkg` (neue Decks, Note Types, Medien) |
| Deck-Optionen | Eingebettetes `ts/routes/deck-options` über `WKWebView` + `runWebCommand` + 3 Host-Callbacks |
| Allgemein | Dark Mode, Dynamic Type, VoiceOver, Tastaturkürzel in den Menüs sichtbar |

iOS und iPadOS: Das iPad nutzt dieselben drei Spalten. Das iPhone bekommt eine Tab-Leiste (Heute, Decks, Suche, Statistik) und Lernen im Vollbild. Der Agent läuft dort nicht, weil sich eine CLI auf iOS nicht starten lässt.

## Lizenz und Distribution

AGPL-3.0 macht `rslib` nutzbar, schränkt aber den Vertrieb ein: Der Mac läuft als notarisiertes Direct-Download, für iOS ist die Frage offen und muss vor dem Release geklärt werden.

| Thema | Entscheidung oder Stand |
| --- | --- |
| Lizenz | AGPL-3.0 für die App und den Sync-Server. Quellcode öffentlich, auch für Server-Änderungen |
| Beiträge | Contributor License Agreement von Anfang an, damit später eine zusätzliche Lizenz möglich bleibt |
| Abhängigkeiten | `ankicore-ffi` nutzt nur bestehende `rslib`-Workspace-Abhängigkeiten; Swift-Pakete (`SwiftProtobuf`, `MCP-SDK`, `Sparkle`) vor dem ersten Release prüfen |
| macOS | Developer ID, Hardened Runtime, Notarisierung, Updates über Sparkle, keine App-Sandbox |
| Warum keine Sandbox | Die App muss `claude` und `codex` aus dem Benutzerordner starten können |
| iOS | Offen: AGPL-Code im App Store ist problematisch, weil Apples Bedingungen die Weitergabe-Freiheit der AGPL einschränken. Optionen: Genehmigung der Rechteinhaber von Anki einholen, eigenen Swift-Kern prüfen oder zunächst nur den Mac ausliefern |
| Name und Marke | Den Namen „Anki“ nicht im Produktnamen verwenden, „kompatibel mit Anki“ nur sachlich nennen |
| Datenschutz | Sync-Server in der EU, Auftragsverarbeitung klären, klar zeigen, dass Kartentexte an den KI-Anbieter der gewählten CLI gehen |

## Roadmap & Spike-Kriterien (Woche 1)

Die Mac-Beta mit Agent dauert geschätzt 16 Wochen Teilzeit, Sync und iOS folgen danach.

### Phase 1: Spike (Woche 1 — Go/No-Go-Gate)
- [x] **Linux-Vorarbeit im Fork (erledigt):** `ankicore-ffi` mit C-ABI, `ankicore_inspect_apkg`, `ankicore-gen-swift`, `AnkiCoreBridge.swift` und `build-xcframework.sh` angelegt und per `cargo test` geprüft.
- [ ] **Apple-XCFramework bauen (Mac):** `./ankicore-ffi/scripts/build-xcframework.sh` erzeugt fehlerfrei `AnkiCoreFFI.xcframework` für macOS (`arm64` + `x86_64`) und iOS (`arm64` + Simulator) inkl. `Swift/Protos`.
- [ ] **SwiftPM-Integration (`AnkiCore`):** Ein minimales Swift-Package mit `AnkiCoreFFI.xcframework`, `SwiftProtobuf`, `AnkiCoreBridge.swift` und `AnkiBackendGenerated.swift` kompiliert für macOS und iOS.
- [ ] **Golden-`.apkg`-Roundtrip in XCTest:** Eine echte `.apkg`-Datei wird über `inspectApkg` vorgeschaut, über `importAnkiPackage` importiert, per `renderExistingCard` gerendert und per `addCustomUndoEntry` + `addNotes` + `mergeUndoEntries` + `undo` sauber zurückgerollt.
- [ ] **`WKWebView`-Bridge Proof-of-Concept:** `ts/routes/deck-options` lädt im lokalen `WKURLSchemeHandler` und speichert eine Änderung über `runWebCommand` + `updateDeckConfigs`.

### Phasen 2–5 (nach bestandenem Spike)
- **Phase 2 (Wochen 2–5): Kern & Navigation** — Collection-Verwaltung, Deckbaum, Kartenliste, einfacher Feldeditor, `CardRenderer` mit MathJax und `UNTRUSTED_MEDIA_CSP`.
- **Phase 3 (Wochen 6–9): Lernmodus & Statistik** — Fokus-Reviewer, FSRS-Scheduling über `rslib`, Swift-Charts-Statistik auf `StatsService.Graphs`, Deck-Optionen in `WKWebView`.
- **Phase 4 (Wochen 10–13): Agent-Layer** — Lokaler MCP-Server (`127.0.0.1`), `ClaudeCodeCLI` & `CodexCLI`, Changeset-Diff-Inspector mit Single-Step-Undo und automatischem `CreateBackup`.
- **Phase 5 (Wochen 14–16): Härtung & Mac-Beta** — 20 Golden-Decks in XCTest, Notarisierung, Sparkle-Updates, Beta-Test mit 5–10 Nutzern. Danach Multi-Tenant-Sync-Server und iOS/iPadOS.

## Risiken und geprüfte Annahmen

| Risiko / Annahme | Geprüfter Stand | Gegenmaßnahme |
| --- | --- | --- |
| `rslib` aus Swift (C-ABI + Protobuf) | **Technisch gelöst im Fork (`ankicore-ffi`)**, Apple-Cross-Compile im Spike auf dem Mac zu prüfen | `ankicore-gen-swift` generiert Indizes aus `descriptors.bin`; `rustls` vermeidet OpenSSL; `AnkiCore` isoliert die Fassade |
| `SimpleServer` als Sync-Server | **Geprüft:** Für Dev/Self-Hosting bereit, für SaaS mit E-Mail-Konten nicht direkt nutzbar | Eigenen Multi-Tenant-Axum-Server auf Basis von `anki::sync` bauen |
| Einbettung der `ts/`-Frontends | **Geprüft:** `deck-options` sehr sauber einbettbar; `editor` stark an Qt gekoppelt | `deck-options` einbetten; Editor nativ in SwiftUI bauen |
| `.apkg`-Vorschau vor Import | **Geprüft:** Fehlte in `rslib`, in `ankicore-ffi` als `ankicore_inspect_apkg` ergänzt | Vorschau-UI direkt auf `ApkgInspection` aufsetzen |
| Importqualität | Cloze, Image Occlusion, eigene Note Types und JS in Karten bleiben komplex | 20 echte Decks als Golden-File-Tests, Fehler im Import sichtbar melden |
| Karten rendern & LaTeX | `ts/reviewer` + MathJax-Bundle nötig; klassisches `[latex]` braucht TeX auf dem Gerät | `ts/reviewer` + MathJax in `CardRenderer` bündeln; bestehende LaTeX-Bilder zeigen, neue Formeln als MathJax empfehlen |
| `UNDO_LIMIT = 30` beim Agenten | **Geprüft:** Mehr als 29 Einzel-Calls verdrängen den Merge-Marker | Immer Batch-RPCs nutzen (`AddNotes`, `UpdateNotes`, `SetDeck`) + `CreateBackup` |
| Anbieter-Regeln & CLI-Flags | Anthropic-Regeln und CLI-JSON-Streams können sich jederzeit ändern | `AgentProvider`-Protokoll, `APIKey` als Fallback, Start-Integrationstest gegen installierte CLI |
| iOS-Lizenz (AGPL vs. App Store) | Weiterhin rechtlich offen | Vor iOS-Release juristisch klären; Mac-Beta zuerst per Direct-Download ausliefern |
| Aufwand (Solo neben dem Studium) | Scope diszipliniert halten | Rich-Text-Editor, iOS und Cloud bewusst nach dem Mac-MVP |
